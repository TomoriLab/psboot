//! A platform whose only target is `target=free` ([`crate::free`]), for psboot-install: the catalog's list and its
//! names from the config a platform's build puts in psboot's initramfs ([`psboot_images::installer::CONF`]). No
//! boot files, no Wi-Fi handed over, no drives for the method, no progress page.
use crate::Res;
use crate::free::Free;
use crate::platform::{Drive, Names, Platform};
use crate::target::Target;
use psboot_images::installer::{COMMAND, FREE, KERNEL, LIST, UPDATE};
use psboot_images::settings::{self, get};
use std::path::Path;
use std::sync::OnceLock;

pub struct Generic;

pub static GENERIC: Generic = Generic;

static NAMES: OnceLock<Names> = OnceLock::new();
/// The config's update source ([`psboot_images::installer::update`]), or why it has none.
static SOURCE: OnceLock<Res<String>> = OnceLock::new();
/// The config's kernel bundle ([`KERNEL`]).
static BUNDLE: OnceLock<Option<String>> = OnceLock::new();

fn leak(s: &str) -> &'static str {
    Box::leak(s.into())
}

/// The names the config `conf` gives.
pub fn names_from(conf: &str) -> Res<Names> {
    let list = get(conf, LIST).ok_or("no list= in the installer's config")?;
    Ok(Names {
        list: leak(list),
        command: "psboot-install",
        installer: COMMAND,
        runtime: "usr/lib/psboot/install-runtime",
        settings: "psboot-install.conf",
        time: "psboot-install.time",
        // The progress page's, which this platform does not serve.
        title: "",
        restart_into: "",
        store_how: "store them on a USB drive beforehand (psboot's \"Download to a USB drive\" in Install Linux…, or \
                    psboot-install store IMAGE --to DRIVE in Linux)",
        store_again: "psboot-install store, or psboot's \"Download to a USB drive\"",
        store_users: "psboot-install and psboot's Install Linux…",
    })
}

/// The config at `path`, before the platform is set.
pub fn load(path: &Path) -> Res {
    let conf = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let names = names_from(&conf).map_err(|e| format!("{}: {e}", path.display()))?;
    let _ = NAMES.set(names);
    let _ = SOURCE.set(update_from(&conf).map_err(|e| format!("{}: {e}", path.display())));
    let _ = BUNDLE.set(get(&conf, KERNEL).map(String::from));
    Ok(())
}

/// The update source the config `conf` names.
pub fn update_from(conf: &str) -> Res<String> {
    let url = psboot_images::installer::update(conf)?;
    url.map(String::from).ok_or_else(|| format!("no {UPDATE}= in the installer's config: this platform has no update"))
}

/// The loaded config's update source.
pub fn update() -> Res<&'static str> {
    SOURCE.get().expect("the installer's config is loaded first").as_deref().map_err(Clone::clone)
}

impl Platform for Generic {
    fn names(&self) -> &'static Names {
        NAMES.get().expect("the installer's config is loaded first")
    }

    /// The drive drive= and drive_size= name, with size_gib= of its free space or all of it.
    fn target(&self, conf: &str) -> Res<Box<dyn Target>> {
        match get(conf, settings::TARGET) {
            Some(FREE) => {
                let (name, bytes) = settings::drive(conf)?.ok_or("target=free without drive= and drive_size=")?;
                let esp = get(conf, settings::ESP);
                if let Some(e) = esp {
                    settings::check(settings::ESP, e)?;
                }
                Ok(Box::new(Free::new(name, bytes, settings::size_gib(conf)?, esp)))
            }
            t => Err(format!("the installer settings have target={}, not target={FREE}", t.unwrap_or(""))),
        }
    }

    fn installs_to(&self, _disk: &str) -> Option<&'static str> {
        None
    }

    fn handed_wifi(&self) -> Option<(String, Option<String>)> {
        None
    }

    fn drive(&self, target: &str) -> Res<Drive> {
        Err(format!("--target {target}: this installer names no drives for the method"))
    }

    /// `devices DEV`, which every install asks for, is nothing here: lsblk and bootc read an ordinary GPT
    /// themselves. `devices DEV ESP`, for a root beside psboot on its ESP: a udev database in which that ESP is its
    /// disk's only one ([`crate::free::devices`]). `esp` is a conversion's, which this installer does not do.
    fn step(&self, step: &[String]) -> Res {
        match step.iter().map(String::as_str).collect::<Vec<_>>()[..] {
            ["devices", _] => Ok(()),
            ["devices", dev, esp] => crate::free::devices(dev, esp),
            _ => Err(format!("unknown step: {}", step.join(" "))),
        }
    }

    /// None: psboot's Install Linux… shows the log and cancels the install itself.
    fn progress_page(&self) -> bool {
        false
    }

    /// psboot's Install Linux…, or psboot-install auto, runs it.
    fn retry(&self) -> &'static str {
        "install again to retry"
    }

    fn kernel_bundle(&self) -> Option<String> {
        BUNDLE.get().cloned().flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_by_its_config() {
        let n = names_from("# Apple Silicon Macs\nlist=asahi\n").unwrap();
        assert_eq!(n.list, "asahi");
        assert_eq!(names_from("lists=x\n").err().as_deref(), Some("no list= in the installer's config"));
        assert_eq!(
            update_from("list=asahi\nupdate=https://asahi.psboot.dev/esp/\n"),
            Ok("https://asahi.psboot.dev/esp".into())
        );
        assert_eq!(
            update_from("list=asahi\n"),
            Err("no update= in the installer's config: this platform has no update".into())
        );
        assert_eq!(update_from("update=http://h/esp\n"), Err("update=http://h/esp: not an https:// URL".into()));
        let _ = NAMES.set(n);
        crate::platform::set(&GENERIC);
        let target = |conf: &str| GENERIC.target(conf).map(|t| t.name());
        assert!(target("target=free\ndrive=psboot-none\ndrive_size=1\n").is_ok());
        assert_eq!(target("target=free\n"), Err("target=free without drive= and drive_size=".into()));
        assert_eq!(
            target("target=free\ndrive=sda\ndrive_size=1\nsize_gib=x\n"),
            Err("size_gib=x: not a number of GiB".into())
        );
        assert_eq!(target("target=usb\n"), Err("the installer settings have target=usb, not target=free".into()));
        assert_eq!(
            target("target=free\ndrive=sda\ndrive_size=1\nesp=sda1\n"),
            Err("esp sda1: a partition's device, as /dev/nvme0n1p4".into())
        );
        assert!(target("target=free\ndrive=sda\ndrive_size=1\nesp=/dev/sda1\n").is_ok());
        let step = |s: &[&str]| GENERIC.step(&s.iter().map(|w| w.to_string()).collect::<Vec<_>>());
        assert_eq!(step(&["devices", "/dev/nvme0n1p5"]), Ok(()));
        assert_eq!(step(&["esp"]), Err("unknown step: esp".into()));
        assert!(!GENERIC.progress_page());
    }
}
