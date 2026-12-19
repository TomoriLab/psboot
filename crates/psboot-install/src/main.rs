//! psboot-install: psboot's own installer, psboot_install with the generic platform ([`psboot_install::generic`]),
//! as psboot's "Install Linux…" runs it: a new partition in a drive's free space, nothing on another partition
//! changed but, on a Mac's disk, the number of those after it; `remove` deletes one again; `update` puts
//! psboot's new boot files on its ESP.
use psboot_images::installer::{CONF, KERNEL};
use psboot_images::settings;
use psboot_install::generic::{self, GENERIC};
use psboot_install::platform::{self, Platform};
use psboot_install::runtime::PLATFORM;
use psboot_install::{Res, auto, config, free, kernel, log, me, method, net, registry_hooks, store, update};
use std::path::Path;
use std::process::exit;

const USAGE: &str = "\
Installs a Linux image from an image list in a new partition in a drive's free space, nothing on the drive's
other partitions changed but, on a Mac's disk, the number of those after it: psboot's Install Linux… runs it.

Usage:
  psboot-install auto ROOT --settings FILE [--net IFACE]
                                 install as FILE says (image=, target=free, drive= and drive_size=, size_gib=,
                                 label=..., esp= for composefs); ROOT is LABEL=<the root's label>
  psboot-install remove DRIVE N [--esp PARTITION]
                                 delete partition N of DRIVE (sda, /dev/nvme0n1) and all on it, when this
                                 installer made it (its GPT name starts with psboot:); the partitions after
                                 it get a number one lower
  psboot-install repair DRIVE    write the copy of DRIVE's partition table that a write cut short left damaged
                                 again from its other copy; the partitions stay as they are
  psboot-install store IMAGE --to DRIVE [--live]
                                 store IMAGE and the installer runtime in the image store (psboot/images/) on
                                 DRIVE, a FAT, exFAT or ext4 partition or the directory one is mounted on, for an
                                 install without the network; with IMAGE's live files for psboot's Try Linux…
  psboot-install update --esp PARTITION [--check] [--net IFACE]
                                 psboot's boot files on PARTITION, the ESP psboot was started from, as the
                                 directory the config's update= names has them (its SHA256SUMS): the files that
                                 differ downloaded and checked first, then each replaced; nothing else written
  psboot-install kernel [ROOT]   the kernel bundle in the /var of ROOT (a root mounted there), else of this
                                 system, from the artifact PSBOOT_KERNEL_BUNDLE, the bundle's own or the
                                 config's kernel= names, when it changed; the OS's timer runs it (psboot's README,
                                 \"Another kernel\")
  psboot-install method ARGS...  the image list's own commands, in its runtime (see the list's README)

Options:
  -y, --yes            do not ask
  --name NAME          remove: only while partition N is named NAME
  --to DRIVE           store: where the image store is
  --catalog URL        store: the catalog to read (default: the image list's)
  --live               store: and IMAGE's live files
  --settings FILE      auto: the settings to follow
  --net IFACE          auto, update: the network is up on IFACE already (psboot's): no Wi-Fi or DHCP
  --esp PARTITION      update: the ESP to update; remove: psboot's ESP, where the root's boot entries
                       (composefs's) and the kernels under EFI/Linux that only they name are deleted too
  --check              update: say what would change, and write nothing
  --config FILE        the platform's config (default /etc/psboot/install.conf): list=, its catalog list;
                       update=, the https:// URL of psboot's boot files for update; kernel=, the kernel
                       bundle an image whose kernel the machine does not run gets
  -h, --help           show this";

/// sysexits.h's EX_USAGE. Not 2, which `auto` exits with when there is no network.
const EXIT_USAGE: i32 = 64;

#[derive(Default)]
struct Args {
    yes: bool,
    help: bool,
    live: bool,
    check: bool,
    name: Option<String>,
    to: Option<String>,
    catalog: Option<String>,
    settings: Option<String>,
    net: Option<String>,
    config: Option<String>,
    esp: Option<String>,
    words: Vec<String>,
}

impl Args {
    fn parse(argv: impl IntoIterator<Item = String>) -> Res<Args> {
        let mut a = Args::default();
        let mut argv = argv.into_iter();
        while let Some(arg) = argv.next() {
            if a.words.first().is_some_and(|w| w == "method") {
                a.words.push(arg);
                a.words.extend(argv);
                break;
            }
            let (name, inline) = match arg.split_once('=') {
                Some((n, v)) if n.starts_with("--") => (n, Some(v.to_string())),
                _ => (arg.as_str(), None),
            };
            let mut value = || inline.clone().or_else(|| argv.next()).ok_or_else(|| format!("{name} needs a value"));
            let switch = || inline.is_none().then_some(true).ok_or_else(|| format!("{name} takes no value"));
            match name {
                "-y" | "--yes" => a.yes = switch()?,
                "--live" => a.live = switch()?,
                "--check" => a.check = switch()?,
                "-h" | "--help" => a.help = switch()?,
                "--name" => a.name = Some(value()?),
                "--to" => a.to = Some(value()?),
                "--catalog" => a.catalog = Some(value()?),
                "--settings" => a.settings = Some(value()?),
                "--net" => a.net = Some(value()?),
                "--config" => a.config = Some(value()?),
                "--esp" => a.esp = Some(value()?),
                "--" => {
                    a.words.extend(argv);
                    break;
                }
                n if n.starts_with('-') && n.len() > 1 => return Err(format!("unknown option {n}")),
                _ => a.words.push(arg),
            }
        }
        Ok(a)
    }
}

fn usage_error(msg: &str) -> ! {
    eprintln!("psboot-install: {msg}\n\n{USAGE}");
    exit(EXIT_USAGE)
}

fn main() {
    // The copy in the runtime, which a method runs for the platform's steps: they need no configuration.
    if me() == Path::new(PLATFORM) {
        let step: Vec<String> = std::env::args().skip(1).collect();
        if let Err(e) = GENERIC.step(&step) {
            eprintln!("psboot-install: {e}");
            exit(1);
        }
        return;
    }
    let a = Args::parse(std::env::args().skip(1)).unwrap_or_else(|e| usage_error(&e));
    if a.help {
        println!("{USAGE}");
        exit(0);
    }
    let conf = a.config.clone().or_else(|| config::hook("PLATFORM")).unwrap_or_else(|| format!("/{CONF}"));
    // In the OS too, which has no config: the bundle names its artifact.
    if let ["kernel", ref root @ ..] = a.words.iter().map(String::as_str).collect::<Vec<_>>()[..]
        && root.len() < 2
    {
        let default = std::fs::read_to_string(&conf).ok().and_then(|c| settings::get(&c, KERNEL).map(String::from));
        if let Err(e) = kernel::command(root.first().copied(), default.as_deref()) {
            log(&e);
            exit(1);
        }
        return;
    }
    if let Err(e) = generic::load(Path::new(&conf)) {
        eprintln!("psboot-install: {e}");
        exit(1);
    }
    platform::set(&GENERIC);
    psboot_registry::set_hooks(registry_hooks());
    let mut c = config::Config::from_env();
    c.settings = a.settings.clone().map_or(c.settings, Into::into);
    c.net = a.net.clone().or(c.net);
    config::set(c);
    let r = match a.words.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["store", image] => match &a.to {
            Some(to) => store::command(image, to, a.catalog.as_deref(), a.live),
            None => usage_error("store needs --to DRIVE"),
        },
        _ if unsafe { libc::geteuid() } != 0 => Err("run as root".into()),
        ["remove", drive, n] => match n.parse() {
            Ok(n) => free::remove(drive, n, a.name.as_deref(), a.esp.as_deref(), a.yes),
            Err(_) => usage_error(&format!("{n}: not a partition number")),
        },
        ["repair", drive] => free::repair(drive, a.yes),
        ["method", ref args @ ..] if !args.is_empty() => method::run(args),
        ["auto", root] => auto::run(root),
        ["update"] => match &a.esp {
            Some(esp) => generic::update().and_then(|url| update::command(url, esp, a.check)),
            None => usage_error("update needs --esp PARTITION"),
        },
        [event @ ("deconfig" | "bound" | "renew" | "leasefail" | "nak")] => {
            net::dhcp_event(event);
            Ok(())
        }
        [] => usage_error("no command"),
        _ => usage_error(&format!("unknown command: {}", a.words.join(" "))),
    };
    if let Err(e) = r {
        log(&e);
        exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args() {
        let p = |v: &[&str]| Args::parse(v.iter().map(|s| s.to_string()));
        let a = p(&["remove", "nvme0n1", "6", "--name", "psboot:fedora", "-y"]).unwrap();
        assert_eq!(
            (a.words, a.name.as_deref(), a.yes),
            (vec!["remove".to_string(), "nvme0n1".into(), "6".into()], Some("psboot:fedora"), true)
        );
        let a = p(&["auto", "LABEL=fedora", "--settings=/run/x.conf", "--net", "eth0", "--config", "/c"]).unwrap();
        assert_eq!(
            (a.settings.as_deref(), a.net.as_deref(), a.config.as_deref()),
            (Some("/run/x.conf"), Some("eth0"), Some("/c"))
        );
        let a = p(&["store", "--to", "/dev/sda2", "--live", "--", "img"]).unwrap();
        assert_eq!((a.words, a.to.as_deref(), a.live), (vec!["store".into(), "img".into()], Some("/dev/sda2"), true));
        assert_eq!(p(&["-y", "method", "x", "--yes"]).unwrap().words, ["method", "x", "--yes"]);
        let a = p(&["update", "--esp", "/dev/nvme0n1p4", "--check", "--net=eth0"]).unwrap();
        assert_eq!((a.words, a.esp.as_deref(), a.check), (vec!["update".to_string()], Some("/dev/nvme0n1p4"), true));
        assert_eq!(p(&["update", "--check=1"]).err().as_deref(), Some("--check takes no value"));
        assert_eq!(p(&["auto", "--frob"]).err().as_deref(), Some("unknown option --frob"));
        assert_eq!(p(&["remove", "--name"]).err().as_deref(), Some("--name needs a value"));
    }
}
