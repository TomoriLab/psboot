//! A kernel bundle (psboot's README, "Another kernel") in a root's /var: `psboot-install kernel`, which the OS's
//! timer runs on the bundle's kernel, and an install of an image whose kernel is not one the machine runs.
use crate::platform::platform;
use crate::root::image_root;
use crate::{Res, log};
use psboot_bootc_layout::root_var;
use psboot_core::kernel_bundle::{DIR, ESP, FILES, configs, native, words};
use std::ffi::CString;
use std::fs::{self, File};
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// Beside the bundle's files: the layers they came from, which a newer artifact changes, and that artifact.
const DIGESTS: &str = "digests";
const IMAGE: &str = "image";
/// The artifact, in place of any other.
pub const ENV: &str = "PSBOOT_KERNEL_BUNDLE";

/// The artifact: [`ENV`], else the one the bundle in `var` came from, else `default` (the platform's).
pub fn image(var: Option<&Path>, default: Option<&str>) -> Option<String> {
    let env = std::env::var(ENV).ok();
    let kept = || fs::read_to_string(var?.join(DIR).join(IMAGE)).ok();
    let named = |i: Option<String>| i.map(|i| i.trim().to_string()).filter(|i| !i.is_empty());
    named(env).or_else(|| named(kept())).or_else(|| named(default.map(String::from)))
}

/// `kernel [ROOT]`: the bundle in the /var of ROOT (an install's root, mounted), else of this system, from the
/// artifact [`image`] names.
pub fn command(root: Option<&str>, default: Option<&str>) -> Res {
    let var = match root {
        Some(r) => root_var(Path::new(r))?,
        None => PathBuf::from("/var"),
    };
    let image = image(Some(&var), default).ok_or_else(|| format!("no kernel bundle named: {ENV}= names one"))?;
    fetch(&image, &var).map(drop)
}

/// After an install, `tree` the method's installed tree, its root on /target beside it: the platform's bundle in the
/// root's /var when the image's kernel is not one the machine runs.
pub fn for_install(tree: &Path) -> Res {
    let Some(image) = image(None, platform().kernel_bundle().as_deref()) else { return Ok(()) };
    // An image whose kernel says nothing of itself is booted as it is: no bundle is asked for.
    let configs = configs(&image_root(tree)?, None);
    if !configs.iter().any(|c| c.is_file()) {
        return Ok(());
    }
    let symbols = psboot_registry::files(&image, &["native"])?;
    let symbols = words(&symbols.first().map(|(_, d)| String::from_utf8_lossy(d).into_owned()).unwrap_or_default());
    if symbols.is_empty() {
        return Err(format!("{image} has no native"));
    }
    if native(&configs, &symbols) != Some(false) {
        return Ok(());
    }
    let target = tree.parent().map(|p| p.join("target")).ok_or("the installed tree has no parent")?;
    log(&format!("the image's kernel is not one this machine runs: the kernel bundle {image}"));
    fetch(&image, &root_var(&target)?).map(drop).map_err(|e| format!("the kernel bundle, which the image needs: {e}"))
}

/// image's files into var's bundle, unless it has them already: written beside it, then swapped in whole. Whether
/// they were new.
pub fn fetch(image: &str, var: &Path) -> Res<bool> {
    let dir = var.join(DIR);
    let digests = psboot_registry::digests(image)?;
    if fs::read_to_string(dir.join(DIGESTS)).is_ok_and(|d| d.trim() == digests)
        && FILES.iter().all(|f| dir.join(f).is_file())
    {
        log(&format!("{}: the kernel bundle from {image} is current", dir.display()));
        return Ok(false);
    }
    let names: Vec<&str> = FILES.iter().copied().chain([ESP]).collect();
    let files = psboot_registry::files(image, &names)?;
    if let Some(f) = FILES.iter().find(|f| !files.iter().any(|(n, _)| n == *f)) {
        return Err(format!("{image} has no {f}"));
    }
    let new = dir.with_file_name("kernel.new");
    let at = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    let _ = fs::remove_dir_all(&new);
    fs::create_dir_all(&new).map_err(|e| at(&new, e))?;
    let (digests, named) = (format!("{digests}\n"), format!("{image}\n"));
    let kept = [(DIGESTS, digests.as_bytes()), (IMAGE, named.as_bytes())];
    for (name, data) in files.iter().map(|(n, d)| (n.as_str(), d.as_slice())).chain(kept) {
        let p = new.join(name);
        File::create(&p).and_then(|mut f| f.write_all(data).and_then(|()| f.sync_all())).map_err(|e| at(&p, e))?;
    }
    File::open(&new).and_then(|d| d.sync_all()).map_err(|e| at(&new, e))?;
    if dir.is_dir() {
        exchange(&new, &dir).map_err(|e| at(&dir, e))?;
        fs::remove_dir_all(&new).map_err(|e| at(&new, e))?;
    } else {
        fs::rename(&new, &dir).map_err(|e| at(&dir, e))?;
    }
    let parent = dir.parent().unwrap_or(var);
    File::open(parent).and_then(|d| d.sync_all()).map_err(|e| at(parent, e))?;
    let release =
        files.iter().find(|(n, _)| n == "release").map(|(_, d)| String::from_utf8_lossy(d).trim().to_string());
    log(&format!("{}: the kernel {} from {image}", dir.display(), release.unwrap_or_default()));
    Ok(true)
}

/// Swaps two directories in one step (renameat2 RENAME_EXCHANGE): psboot finds the old bundle or the new one.
fn exchange(a: &Path, b: &Path) -> std::io::Result<()> {
    let c = |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(std::io::Error::other);
    let (a, b) = (c(a)?, c(b)?);
    let r = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    if r == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_artifact_named() {
        let t = std::env::temp_dir().join(format!("psboot-install-kernel-image-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        assert_eq!(image(Some(&t), Some("ghcr.io/a/b:latest")).as_deref(), Some("ghcr.io/a/b:latest"));
        assert_eq!(image(Some(&t), None), None);
        fs::create_dir_all(t.join(DIR)).unwrap();
        fs::write(t.join(DIR).join(IMAGE), "ghcr.io/a/kept:latest\n").unwrap();
        assert_eq!(image(Some(&t), Some("ghcr.io/a/b:latest")).as_deref(), Some("ghcr.io/a/kept:latest"));
        fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn directories_swap() {
        let t = std::env::temp_dir().join(format!("psboot-install-exchange-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        for (d, f) in [("a", "old"), ("b", "new")] {
            fs::create_dir_all(t.join(d)).unwrap();
            fs::write(t.join(d).join(f), "").unwrap();
        }
        exchange(&t.join("a"), &t.join("b")).unwrap();
        assert!(t.join("a/new").is_file() && t.join("b/old").is_file());
        fs::remove_dir_all(&t).unwrap();
    }
}
