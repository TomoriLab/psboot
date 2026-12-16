//! Every root: the image list's runtime, unpacked into RAM, makes it with its [`METHOD`], by the method contract
//! ([`CONTRACT`], in the images repository's README).
use crate::config::{METHOD_DISK, config};
use crate::mounts::mount_points;
use crate::platform::names;
use crate::root::Root;
use crate::store::{Layout, SOURCE, registry_of};
use crate::{Res, dev_name, log, me, out, progress, run, step};
use psboot_registry::{checked, find_layer};
use std::ffi::CString;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

/// Where the runtime is unpacked, the method's mounts under it.
pub const DIR: &str = "/run/psboot-install-runtime";
/// The method contract the installer speaks: the method's `contract` says the same, and the method checks it in
/// METHOD_CONTRACT.
pub const CONTRACT: &str = "3";
/// In the runtime: `METHOD install --image IMAGE [--source oci:DIR] --part PART [--esp ESP | --shared-esp ESP]
/// --filesystem FS --backend BACKEND --label LABEL [-- ARGS]` makes the root's file system on PART (and a FAT on ESP;
/// a shared ESP keeps the platform's loader and is not formatted, composefs's boot files go beside it), mounts it on
/// [`TARGET`] writable, installs IMAGE there (from the OCI image layout DIR, [`crate::store::SOURCE`], when given),
/// and writes to [`TREE`] where the installed system's tree is. It leaves its mounts; the label is the installer's
/// to set, last: a root without it is unfinished.
pub const METHOD: &str = "/usr/libexec/psboot-install/method";
pub const TARGET: &str = "/target";
pub const TREE: &str = "/run/psboot-install/tree";
/// In the runtime, METHOD_PLATFORM: a copy of the installer, which does the platform's steps the method asks for
/// ([`crate::platform::Platform::step`]).
pub const PLATFORM: &str = "/run/psboot-install/platform";
const FS_IOC_SETFSLABEL: libc::Ioctl = 0x4100_9432;
const WATCH_INTERVAL: Duration = Duration::from_secs(20);
/// How often [`watch`] looks, for the progress it shows.
const LOOK: Duration = Duration::from_millis(250);
/// How long a busy mount is given, and how often it is tried.
const BUSY: Duration = Duration::from_secs(5);
const BUSY_AGAIN: Duration = Duration::from_millis(250);

fn mounts_under(dir: &Path) -> Vec<PathBuf> {
    mount_points().into_iter().filter(|p| p.starts_with(dir)).collect()
}

/// Unmounts what is mounted under dir, deepest first: umount -R, which busybox has not. A busy one is tried again
/// for [`BUSY`]: a loop device lets go of its file, and udev of a partition it probes, a moment after the unmount
/// before.
pub fn unmount(dir: &Path) -> Res {
    let end = Instant::now() + BUSY;
    let mut quiet = false;
    loop {
        let mut m = mounts_under(dir);
        m.sort_by_key(|p| std::cmp::Reverse(p.as_os_str().len()));
        for p in &m {
            let mut c = Command::new("umount");
            if quiet {
                c.stderr(Stdio::null());
            }
            let _ = c.arg(p).status();
        }
        match mounts_under(dir).first() {
            None => return Ok(()),
            Some(p) if Instant::now() >= end => return Err(format!("{} is still mounted", p.display())),
            Some(_) => thread::sleep(BUSY_AGAIN),
        }
        quiet = true;
    }
}

/// Unmounts what is under dir; removes dir only when nothing is left.
fn clean(dir: &Path) -> Res {
    unmount(dir)?;
    match fs::remove_dir_all(dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(format!("{}: {e}", dir.display())),
        _ => Ok(()),
    }
}

fn unpack(r: impl Read, dir: &Path) -> io::Result<()> {
    let mut a = tar::Archive::new(r);
    a.set_preserve_permissions(true);
    a.set_preserve_ownerships(true);
    a.unpack(dir)
}

/// The runtime into dir from a store's layout, checked already.
fn unpack_stored(runtime: &str, l: &Layout, dir: &Path) -> Res {
    step("Unpacking the installer");
    log(&format!("unpacking the installer runtime {runtime} from {l}"));
    let layer = psboot_registry::store::first_layer(&l.dir, &l.image)?;
    let tar = File::open(&layer).and_then(psboot_registry::unzstd).map_err(|e| format!("{}: {e}", layer.display()))?;
    unpack(tar, dir).map_err(|e| format!("{runtime}: {e}"))
}

/// A runtime a registry is asked for is named by its digest: under a tag the registry gives what it has now, which
/// would run as root. A build with the tests' hooks takes a tag.
pub(crate) fn by_digest(runtime: &str) -> Res {
    let digest = runtime.split_once("@sha256:").map(|(_, d)| d);
    if digest.is_some_and(|d| d.len() == 64 && d.bytes().all(|b| b.is_ascii_hexdigit())) {
        return Ok(());
    }
    if cfg!(feature = "test-hooks") {
        log("the runtime is named by a tag, not a digest: whatever the registry has under it now");
        return Ok(());
    }
    Err(format!("the installer runtime {runtime} is named by a tag, not by its digest (name@sha256:…): not run"))
}

/// The runtime into dir, by way of a file beside it: unpacked as root only once its digest is checked.
fn fetch(runtime: &str, dir: &Path) -> Res {
    by_digest(runtime)?;
    step("Downloading the installer");
    log(&format!("getting the installer runtime {runtime} from {}", registry_of(runtime)));
    let blob = find_layer(runtime)?;
    let packed = dir.with_extension("tar.zst");
    let r = checked(&blob, &packed).and_then(|tar| unpack(tar, dir).map_err(|e| e.to_string()));
    let _ = fs::remove_file(&packed);
    r.map_err(|e| format!("{runtime}: {e}"))
}

/// Runs cmd chrooted into the runtime, logging its output as it comes.
pub fn inside(root: &Path, cmd: &str, args: &[&str]) -> Res {
    match inside_code(root, cmd, args, false, &[])? {
        0 => Ok(()),
        c => Err(format!("{cmd} {} failed (exit status: {c})", args.join(" "))),
    }
}

/// cmd chrooted into the runtime, with the method contract's environment and env. The disk, when one is named,
/// goes along for [`PLATFORM`].
fn chrooted(root: &Path, cmd: &str, args: &[&str], terminal: bool, env: &[(&str, &str)]) -> Res<Command> {
    let dir = CString::new(root.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    let mut c = Command::new(cmd);
    c.args(args)
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin")
        .env("HOME", "/root")
        .env("TERM", if terminal { "linux" } else { "dumb" })
        .env("LANG", "C.UTF-8")
        .env("METHOD_CONTRACT", CONTRACT)
        .env("METHOD_PLATFORM", PLATFORM)
        .envs(env.iter().copied())
        .envs(config().disk.as_deref().map(|d| (METHOD_DISK, d)));
    unsafe {
        c.pre_exec(move || {
            if libc::chroot(dir.as_ptr()) != 0 || libc::chdir(c"/".as_ptr()) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        })
    };
    Ok(c)
}

/// Like [`inside`], but returns the exit status instead of failing on one that is not 0. At the terminal: with
/// its stdin, output not logged.
pub fn inside_code(root: &Path, cmd: &str, args: &[&str], terminal: bool, env: &[(&str, &str)]) -> Res<i32> {
    let mut c = chrooted(root, cmd, args, terminal, env)?;
    if !terminal {
        c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    }
    let mut child = c.spawn().map_err(|e| format!("{cmd}: {e}"))?;
    if !terminal {
        let err = child.stderr.take().unwrap();
        let t = thread::spawn(move || BufReader::new(err).lines().map_while(Result::ok).for_each(|l| out(&l)));
        BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok).for_each(|l| out(&l));
        let _ = t.join();
    }
    let s = child.wait().map_err(|e| format!("{cmd}: {e}"))?;
    s.code().ok_or_else(|| format!("{cmd} {} failed ({s})", args.join(" ")))
}

/// The runtime's method speaks [`CONTRACT`] (its `contract`, which a method from before has not). One from an image
/// store came with the catalog its image was stored by.
fn check_contract(root: &Path, runtime: &str, stored: Option<&Layout>) -> Res {
    let o = chrooted(root, METHOD, &["contract"], false, &[])?.output().map_err(|e| format!("{METHOD}: {e}"))?;
    let theirs = String::from_utf8_lossy(&o.stdout).trim().to_string();
    if !o.status.success() || theirs != CONTRACT {
        let theirs = if o.status.success() && !theirs.is_empty() { theirs.as_str() } else { "none" };
        let (cmd, again) = (names().command, names().store_again);
        let store = stored.map_or(String::new(), |l| {
            format!(
                "; it is from {l}, named by the catalog the image was stored by: store the image again with this \
                 {cmd}'s catalog ({again})"
            )
        });
        return Err(format!(
            "{runtime}'s method speaks method contract {theirs}, this {cmd} {CONTRACT}: the runtime and {cmd} do not match{store}"
        ));
    }
    Ok(())
}

/// The installer, copied into the runtime as [`PLATFORM`].
fn put_platform(root: &Path) -> Res {
    let to = root.join(PLATFORM.trim_start_matches('/'));
    let dir = to.parent().unwrap();
    fs::create_dir_all(dir).and_then(|_| fs::copy(me(), &to)).map_err(|e| format!("{}: {e}", to.display()))?;
    Ok(())
}

/// The interfaces downloads come in on: psboot's network (`--net`), else those of the default routes, else all but
/// the loopback. Not a bridge or a container's: what comes through one came in on another too.
fn interfaces() -> Vec<String> {
    if let Some(n) = &config().net {
        return vec![n.clone()];
    }
    let routes = fs::read_to_string("/proc/net/route").unwrap_or_default();
    let mut v = default_routes(&routes);
    if v.is_empty() {
        let all = fs::read_dir("/sys/class/net").into_iter().flatten().flatten();
        v = all.map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n != "lo").collect();
    }
    v
}

/// /proc/net/route's interfaces with a route to 0.0.0.0/0.
fn default_routes(routes: &str) -> Vec<String> {
    let mut v: Vec<String> = vec![];
    for l in routes.lines().skip(1) {
        let w: Vec<&str> = l.split_whitespace().collect();
        if let [name, "00000000", _, _, _, _, _, "00000000", ..] = w[..]
            && !v.iter().any(|n| n == name)
        {
            v.push(name.to_string());
        }
    }
    v
}

/// Bytes `nets` have received.
fn received(nets: &[String]) -> u64 {
    let rx = |n: &String| fs::read_to_string(format!("/sys/class/net/{n}/statistics/rx_bytes")).ok();
    nets.iter().filter_map(|n| rx(n)?.trim().parse::<u64>().ok()).sum()
}

/// Bytes written to part: its stat's seventh field, in sectors.
fn written(part: &str) -> u64 {
    let stat = dev_name(part).and_then(|n| fs::read_to_string(format!("/sys/class/block/{n}/stat")).ok());
    stat.and_then(|s| s.split_whitespace().nth(6)?.parse::<u64>().ok()).map_or(0, |s| s * 512)
}

/// Logs what was downloaded and written to part every WATCH_INTERVAL while f runs: bootc, for one, prints no
/// progress without a terminal. The registry knows only the compressed size, so the write has no total. From a
/// store nothing is downloaded: the layout's size instead of the registry's. The step is the download, against the
/// registry's size, until that much came; then, as from a store, the install, how far unknown, its progress what was
/// written. What else the machine receives meanwhile counts too, so the download is a guess, and never more than all
/// of it.
fn watch<T>(image: &str, stored: Option<&Layout>, part: &str, f: impl FnOnce() -> T) -> T {
    let from = stored.map(|l| (l.size(), l.dev().to_string()));
    let total = match &from {
        Some(_) => None,
        None => psboot_registry::size(image).ok().filter(|&t| t > 0),
    };
    let (tx, rx) = mpsc::channel::<()>();
    let part = part.to_string();
    let nets = interfaces();
    let t = thread::spawn(move || {
        let (r0, w0) = (received(&nets), written(&part));
        let (mut last, mut at, mut logged) = ((0, 0), Instant::now(), Instant::now());
        let mut installing = from.is_some();
        step(if installing { "Installing the image" } else { "Downloading the image" });
        while rx.recv_timeout(LOOK) == Err(RecvTimeoutError::Timeout) {
            let (r, w) = (received(&nets).saturating_sub(r0), written(&part).saturating_sub(w0));
            match total {
                _ if installing => progress(w, None),
                Some(t) if r >= t => {
                    installing = true;
                    step("Installing the image");
                }
                _ => progress(r, total),
            }
            if logged.elapsed() < WATCH_INTERVAL {
                continue;
            }
            let s = at.elapsed().as_secs_f64() * (1 << 20) as f64;
            let rate = |now: u64, then: u64| now.saturating_sub(then) as f64 / s;
            let of = match total {
                Some(t) if r <= t => format!(" of {} MiB", t >> 20),
                Some(t) => format!(", more than the image's {} MiB with all else received", t >> 20),
                None => String::new(),
            };
            let read = match &from {
                Some((size, dev)) => format!("from the image store on {dev}: {} MiB", size >> 20),
                None => format!("download: {} MiB{of}, {:.1} MiB/s", r >> 20, rate(r, last.0)),
            };
            log(&format!("{read}; write: {} MiB to {part}, {:.1} MiB/s", w >> 20, rate(w, last.1)));
            (last, at, logged) = ((r, w), Instant::now(), Instant::now());
        }
    });
    let r = f();
    drop(tx);
    let _ = t.join();
    r
}

pub fn set_label(dir: &Path, label: &str) -> Res {
    let f = File::open(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut buf = [0u8; 256];
    buf[..label.len()].copy_from_slice(label.as_bytes());
    if unsafe { libc::ioctl(f.as_raw_fd(), FS_IOC_SETFSLABEL, buf.as_ptr()) } != 0 {
        return Err(format!("label {label}: {}", io::Error::last_os_error()));
    }
    Ok(())
}

/// Mounts under dir stay there. The bind of /dev would otherwise share the host's peer group where / is
/// shared (systemd), and the runtime's tmpfs on dev/shm would cover the host's /dev/shm.
fn make_private(dir: &Path) -> Res {
    let path = CString::new(dir.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    let flags = libc::MS_REC | libc::MS_PRIVATE;
    match unsafe { libc::mount(std::ptr::null(), path.as_ptr(), std::ptr::null(), flags, std::ptr::null()) } {
        0 => Ok(()),
        _ => Err(format!("{}: {}", dir.display(), io::Error::last_os_error())),
    }
}

/// from, a directory, read-only at `to`.
fn bind_ro(from: &Path, to: &Path) -> Res {
    fs::create_dir_all(to).map_err(|e| format!("{}: {e}", to.display()))?;
    let c = |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(|e| e.to_string());
    let (src, dst) = (c(from)?, c(to)?);
    let null = std::ptr::null();
    for flags in [libc::MS_BIND, libc::MS_BIND | libc::MS_REMOUNT | libc::MS_RDONLY] {
        if unsafe { libc::mount(src.as_ptr(), dst.as_ptr(), null, flags, std::ptr::null()) } != 0 {
            return Err(format!("{} on {}: {}", from.display(), to.display(), io::Error::last_os_error()));
        }
    }
    make_private(to)
}

/// The image's layout read-only at [`SOURCE`] in the runtime at root: the method's `--source`.
pub fn bind_source(root: &Path, l: &Layout) -> Res<String> {
    bind_ro(&l.dir, &root.join(SOURCE.trim_start_matches('/')))?;
    Ok(format!("oci:{SOURCE}"))
}

/// Runs f with the runtime unpacked at DIR, ready to chroot into; removes it after. From the store's layout when
/// `stored` is one, else from its registry.
pub fn with_runtime(runtime: Option<&str>, stored: Option<&Layout>, f: impl FnOnce(&Path) -> Res) -> Res {
    let runtime = runtime.ok_or("no runtime named: this needs the image list's (runtime= in the settings)")?;
    let root = Path::new(DIR);
    clean(root)?;
    fs::create_dir_all(root).map_err(|e| format!("{DIR}: {e}"))?;
    let r = (|| {
        match stored {
            Some(l) => unpack_stored(runtime, l, root)?,
            None => fetch(runtime, root)?,
        }
        // bootc's podman wants cgroup v2 and /dev/shm.
        for (at, how) in [
            ("dev", ["-o", "bind", "/dev"]),
            ("dev/shm", ["-t", "tmpfs", "tmpfs"]),
            ("proc", ["-t", "proc", "proc"]),
            ("sys", ["-t", "sysfs", "sysfs"]),
            ("sys/fs/cgroup", ["-t", "cgroup2", "cgroup2"]),
            // Without nosuid, which /run has: SELinux lets bootc's copy of itself there enter install_t.
            ("tmp", ["-t", "tmpfs", "tmpfs"]),
        ] {
            let at = root.join(at);
            fs::create_dir_all(&at).map_err(|e| format!("{}: {e}", at.display()))?;
            run("mount", &[&how[..], &[&*at.to_string_lossy()]].concat(), 0)?;
            make_private(&at)?;
        }
        // bootc bind-mounts these from PID 1's root, which in stage-1 does not have them.
        for d in ["/var/lib/containers", "/var/tmp", "/run/udev"] {
            fs::create_dir_all(d).map_err(|e| format!("{d}: {e}"))?;
        }
        let resolv = root.join("etc/resolv.conf");
        let _ = fs::remove_file(&resolv);
        let _ = fs::copy("/etc/resolv.conf", &resolv);
        check_contract(root, runtime, stored)?;
        put_platform(root)?;
        f(root)
    })();
    let c = clean(root);
    r.and(c)
}

/// The ESP the method is given with a root: one it formats for the root's boot files (`--esp`), or one that keeps
/// the platform's loader, which it puts them beside (`--shared-esp`).
#[derive(Clone, Debug, PartialEq)]
pub enum Esp {
    Format(String),
    Shared(String),
}

/// Makes root on part (and esp) with the runtime's [`METHOD`], labels it, then runs then on the installed tree,
/// mounted.
pub fn install(image: &str, part: &str, esp: Option<&Esp>, r: &Root, then: impl FnOnce(&Path) -> Res) -> Res {
    let s = &r.stored;
    with_runtime(r.runtime.as_deref(), s.runtime_layout.as_ref(), |root| {
        let (fs, backend) = (r.fs.name, r.backend.name());
        let source = s.image.as_ref().map(|l| bind_source(root, l)).transpose()?;
        let mut args = vec!["install", "--image", image];
        if let Some(src) = &source {
            args.extend(["--source", src]);
        }
        args.extend(["--part", part, "--filesystem", fs, "--backend", backend]);
        args.extend(["--label", &r.label]);
        match esp {
            Some(Esp::Format(e)) => args.extend(["--esp", e]),
            Some(Esp::Shared(e)) => args.extend(["--shared-esp", e]),
            None => {}
        }
        if !config().method_args.is_empty() {
            args.push("--");
            args.extend(config().method_args.iter().map(String::as_str));
        }
        watch(image, s.image.as_ref(), part, || inside(root, METHOD, &args))?;
        // Without its label the root is an unfinished install, which the next one overwrites.
        crate::auto::cancel_point()?;
        step("Writing the boot files");
        set_label(&root.join(TARGET.trim_start_matches('/')), &r.label)?;
        let tree = root.join(TREE.trim_start_matches('/'));
        let tree = fs::read_to_string(&tree).map_err(|e| format!("{}: {e}", tree.display()))?;
        then(&root.join(tree.trim().trim_start_matches('/')))?;
        unsafe { libc::sync() };
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn default_routes() {
        let routes = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n\
                      eth0\t00000000\t0102A8C0\t0003\t0\t0\t100\t00000000\t0\t0\t0\n\
                      eth0\t0002A8C0\t00000000\t0001\t0\t0\t100\t00FFFFFF\t0\t0\t0\n\
                      docker0\t000011AC\t00000000\t0001\t0\t0\t0\t0000FFFF\t0\t0\t0\n\
                      wlan0\t00000000\t0101A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0\n";
        assert_eq!(super::default_routes(routes), ["eth0", "wlan0"]);
        assert!(super::default_routes("Iface\tDestination\n").is_empty());
    }

    #[test]
    fn a_runtime_by_its_digest_only() {
        let digest = format!("ghcr.io/o/runtime@sha256:{}", "0a".repeat(32));
        assert_eq!(super::by_digest(&digest), Ok(()));
        for tag in ["ghcr.io/o/runtime:latest", "ghcr.io/o/runtime", "ghcr.io/o/runtime@sha256:0a", "x@sha256:"] {
            assert_eq!(super::by_digest(tag).is_err(), !cfg!(feature = "test-hooks"), "{tag}");
        }
    }
}
