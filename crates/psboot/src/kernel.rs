//! Another kernel (README): an entry whose image's kernel is not one the machine runs boots the kernel bundle in
//! its root's /var ([`psboot_core::kernel_bundle`]) instead, with the entry's own initramfs and the bundle's
//! archive after it.
use crate::{Boot, MNT, Plugin, bls, disk, log};
use psboot_core::kernel_bundle::{self as bundle, configs, native, words};
use std::ffi::CStr;
use std::fs;
use std::path::{Path, PathBuf};

/// Where the root is mounted when the entries came from another file system (a /boot partition, an ESP).
const ROOT: &str = "/run/psboot-kernel-root";
const ROOT_C: &CStr = c"/run/psboot-kernel-root";
/// Where the ESP psboot was started from is mounted for the bundle's [`bundle::ESP`] files.
const ESP: &str = "/run/psboot-kernel-esp";
const ESP_C: &CStr = c"/run/psboot-kernel-esp";

/// psboot.kernel=: `auto` (the default) boots the bundle for an image whose kernel is not one the machine runs,
/// `bundle` for any entry with one, `entry` never.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    Auto,
    Bundle,
    Entry,
}

impl Mode {
    /// psboot's own option, else the entry's.
    fn of(options: &[String]) -> Mode {
        let entry = || options.iter().rev().find_map(|a| a.strip_prefix("psboot.kernel=")).map(String::from);
        match psboot_core::option("kernel").or_else(entry).as_deref() {
            Some("bundle") => Mode::Bundle,
            Some("entry") => Mode::Entry,
            Some("auto") | None => Mode::Auto,
            Some(other) => {
                log!("psboot.kernel={other}: not auto, bundle or entry; auto");
                Mode::Auto
            }
        }
    }
}

/// A bundle's files.
struct Bundle {
    kernel: PathBuf,
    archive: PathBuf,
    args: Vec<String>,
    native: Vec<String>,
    esp: Vec<String>,
}

impl Bundle {
    fn at(dir: &Path) -> Option<Bundle> {
        let (kernel, archive) = (dir.join("vmlinuz"), dir.join("bundle.img"));
        if !kernel.is_file() || !archive.is_file() {
            return None;
        }
        let read = |name: &str| words(&fs::read_to_string(dir.join(name)).unwrap_or_default());
        Some(Bundle { kernel, archive, args: read("cmdline"), native: read("native"), esp: read(bundle::ESP) })
    }
}

/// `more` added to the entry's arguments, each whose key the entry does not name already; as extra arguments too,
/// which a platform's trampoline adds to the entry's own.
fn add_args(options: &mut Vec<String>, extra: &mut Vec<String>, more: &[String]) {
    let key = |a: &str| a.split_once('=').map_or(a, |(k, _)| k).to_string();
    let named: Vec<String> = options.iter().map(|a| key(a)).collect();
    for a in more.iter().filter(|a| !named.contains(&key(a))) {
        options.push(a.clone());
        extra.push(a.clone());
    }
}

/// The root's file system for `options`: /mnt when `has` finds it there, else the one `root=` names, mounted on
/// [`ROOT`].
fn root(options: &[String], has: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    if has(Path::new(MNT)) {
        return Some(MNT.into());
    }
    let dev = options.iter().find_map(|a| a.strip_prefix("root=")).and_then(disk::node)?;
    fs::create_dir_all(ROOT).ok()?;
    disk::mount_at(&dev, ROOT, libc::MS_RDONLY).map_err(|e| log!("{}: {e}", dev.display())).ok()?;
    Some(PathBuf::from(ROOT)).filter(|r| has(r)).or_else(|| {
        disk::umount(ROOT_C);
        None
    })
}

/// The release of a kernel named as distributions install them: `vmlinuz-<release>`, or `<release>/linux` (BLS
/// Type 1 as kernel-install lays it out).
fn release(kernel: &Path) -> Option<String> {
    let name = kernel.file_name()?.to_str()?;
    match name.strip_prefix("vmlinuz-") {
        Some(r) => Some(r.to_string()),
        None if name == "linux" => kernel.parent()?.file_name()?.to_str().map(String::from),
        None => None,
    }
}

/// An entry's root, its bundle, and whether its image's kernel is one the machine runs (None: not known).
struct Found {
    root: PathBuf,
    bundle: Bundle,
    native: Option<bool>,
}

impl Found {
    /// A system whose layout knows the entry's /var (bootc's) has its image in the entry's tree; else the root is
    /// the image, its kernel the release the entry's kernel file is named by.
    fn of(b: &Boot) -> Option<Found> {
        if let Some(var) = bls::var_of(&b.options) {
            let root = root(&b.options, |r| r.join(&var).join(bundle::DIR).is_dir())?;
            let bundle = Bundle::at(&root.join(&var).join(bundle::DIR))?;
            let mut known = None;
            match bls::tree_of(&b.options) {
                Some(t) => known = native(&configs(&root.join(t.trim_start_matches('/')), None), &bundle.native),
                None => {
                    let read =
                        bls::read_tree(&root, &b.options, &mut |t| known = native(&configs(t, None), &bundle.native));
                    if let Some(Err(e)) = read {
                        log!("{}: its kernel not known ({e})", b.title);
                    }
                }
            }
            return Some(Found { root, bundle, native: known });
        }
        let release = release(&b.kernel)?;
        let root = root(&b.options, |r| r.join("var").join(bundle::DIR).is_dir())?;
        let bundle = Bundle::at(&root.join("var").join(bundle::DIR))?;
        let mut cs = configs(&root, Some(&release));
        cs.push(b.kernel.with_file_name(format!("config-{release}")));
        let known = native(&cs, &bundle.native);
        Some(Found { root, bundle, native: known })
    }
}

/// Boots the bundle in an entry's /var for an image whose kernel is not one the machine runs.
pub struct Kernel;

impl Plugin for Kernel {
    fn name(&self) -> &'static str {
        "kernel-bundle"
    }

    fn options(&self) -> &'static [&'static str] {
        &["kernel"]
    }

    fn prepare(&self, b: &mut Boot) {
        let mode = Mode::of(&b.options);
        if mode == Mode::Entry {
            return;
        }
        let found = Found::of(b);
        let swap = |f: &Found| mode == Mode::Bundle || f.native == Some(false);
        let staged = found.as_ref().filter(|f| swap(f)).map(|f| (stage(&f.bundle, &b.initrd), f.bundle.args.clone()));
        if found.as_ref().is_none_or(|f| f.root.starts_with(ROOT)) {
            // Mounted there or not: a root without a bundle is not left mounted either.
            disk::umount(ROOT_C);
        }
        match staged {
            None => {}
            Some((Ok((kernel, initrd)), args)) => {
                log!("{}: booting the kernel in its /var/{}", b.title, bundle::DIR);
                (b.kernel, b.initrd) = (kernel, initrd);
                add_args(&mut b.options, &mut b.extra, &args);
            }
            Some((Err(e), _)) => log!("the kernel bundle not staged ({e}): booting the entry's"),
        }
    }
}

/// The bundle's kernel and the entry's `initrd` with the archive and the ESP's files after it, in psboot's scratch
/// directory: the root they are on is unmounted before the kexec.
fn stage(bundle: &Bundle, initrd: &Path) -> Result<(PathBuf, PathBuf), String> {
    let scratch = Path::new(psboot_core::SCRATCH);
    let (kernel, out) = (scratch.join("bundle-vmlinuz"), scratch.join("bundle-initrd.img"));
    fs::create_dir_all(scratch).map_err(|e| at(scratch, e))?;
    fs::copy(&bundle.kernel, &kernel).map_err(|e| at(&bundle.kernel, e))?;
    let mut files = vec![initrd.to_path_buf(), bundle.archive.clone()];
    let esp = esp_files(&bundle.esp, scratch);
    files.extend(esp.iter().cloned());
    let joined = bls::joined(&files, &out).map(drop).map_err(|e| at(&out, e));
    esp.iter().for_each(|f| drop(fs::remove_file(f)));
    joined?;
    Ok((kernel, out))
}

/// `names` from the ESP psboot was started from, copied into `scratch`: those it has.
fn esp_files(names: &[String], scratch: &Path) -> Vec<PathBuf> {
    if names.is_empty() {
        return vec![];
    }
    let Some(dev) = psboot_core::home::started_on().and_then(|s| disk::node(&s)) else {
        log!("no ESP psboot was started from: the bundle's {} left out", names.join(", "));
        return vec![];
    };
    if let Err(e) = fs::create_dir_all(ESP).and_then(|()| disk::peek_at(&dev, ESP, false)) {
        log!("{}: {e}; the bundle's {} left out", dev.display(), names.join(", "));
        return vec![];
    }
    let mut copied = vec![];
    for (i, name) in names.iter().enumerate() {
        let from = Path::new(ESP).join(name.trim_start_matches('/'));
        let to = scratch.join(format!("bundle-esp-{i}"));
        match fs::copy(&from, &to) {
            Ok(_) => copied.push(to),
            Err(e) => log!("{name} on {}: {e}; left out", dev.display()),
        }
    }
    disk::umount(ESP_C);
    copied
}

fn at(p: &Path, e: std::io::Error) -> String {
    format!("{}: {e}", p.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn o(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn modes() {
        assert_eq!(Mode::of(&o("root=x")), Mode::Auto);
        assert_eq!(Mode::of(&o("psboot.kernel=bundle")), Mode::Bundle);
        assert_eq!(Mode::of(&o("psboot.kernel=bundle psboot.kernel=entry")), Mode::Entry);
        assert_eq!(Mode::of(&o("psboot.kernel=what")), Mode::Auto);
    }

    #[test]
    fn the_entrys_own_arguments_stay() {
        let (mut options, mut extra) = (o("root=x amdgpu.dpm=1 quiet"), o("quiet"));
        add_args(&mut options, &mut extra, &o("amdgpu.dpm=0 idle=halt quiet systemd.gpt_auto=no"));
        assert_eq!(options, o("root=x amdgpu.dpm=1 quiet idle=halt systemd.gpt_auto=no"));
        assert_eq!(extra, o("quiet idle=halt systemd.gpt_auto=no"));
    }

    #[test]
    fn a_kernels_release() {
        assert_eq!(release(Path::new("/mnt/boot/vmlinuz-6.12.48+deb13-amd64")).as_deref(), Some("6.12.48+deb13-amd64"));
        let bls = Path::new("/mnt/boot/abc/7.3.9-200.fc44.x86_64/linux");
        assert_eq!(release(bls).as_deref(), Some("7.3.9-200.fc44.x86_64"));
        assert_eq!(release(Path::new("/mnt/boot/bzImage")), None);
    }

    #[test]
    fn a_bundle_needs_its_kernel_and_archive() {
        let t = std::env::temp_dir().join(format!("psboot-kernel-bundle-at-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        fs::create_dir_all(&t).unwrap();
        assert!(Bundle::at(&t).is_none());
        fs::write(t.join("vmlinuz"), "k").unwrap();
        assert!(Bundle::at(&t).is_none());
        fs::write(t.join("bundle.img"), "a").unwrap();
        assert!(Bundle::at(&t).unwrap().args.is_empty());
        fs::write(t.join("cmdline"), "x=1 # y\n").unwrap();
        fs::write(t.join("native"), "CONFIG_DRM_ASAHI\n").unwrap();
        fs::write(t.join("esp"), "vendorfw/firmware.cpio\n").unwrap();
        let b = Bundle::at(&t).unwrap();
        assert_eq!((b.args, b.native, b.esp), (o("x=1"), o("CONFIG_DRM_ASAHI"), o("vendorfw/firmware.cpio")));
        fs::remove_dir_all(&t).unwrap();
    }
}
