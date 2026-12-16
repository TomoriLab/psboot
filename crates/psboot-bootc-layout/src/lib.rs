//! bootc's systems. ostree: an entry's tree is the deployment its ostree= links to, whose name stays after
//! updates. composefs: composefs= or composefs.digest= names the image, which is the id; the tree is the image
//! itself, its files' data in the repository's objects.
//!
//! Without the `core` feature the crate has only what reads text (Deployment, origin and the kernel arguments)
//! and does not need psboot-core, for a program that has none (psboot-ps5's payload).
#[cfg(feature = "core")]
use psboot_core::bls::Layout;
#[cfg(feature = "core")]
use psboot_core::disk::{mount_ro, umount};
#[cfg(feature = "core")]
use std::ffi::{CStr, OsStr};
#[cfg(feature = "core")]
use std::fs;
#[cfg(feature = "core")]
use std::io;
#[cfg(feature = "core")]
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

mod deployment;
pub use deployment::Deployment;
#[cfg(feature = "core")]
pub mod count;
#[cfg(feature = "core")]
pub mod next;
pub mod origin;

pub struct Bootc;

/// Kernel arguments of a system that booted this way that are no other entry's to get.
pub const NOT_PASSED: &[&str] = &["ostree", "composefs", "composefs.digest"];

#[cfg(feature = "core")]
fn arg<'a>(args: &[&'a str], key: &str) -> Option<&'a str> {
    args.iter().find_map(|a| a.strip_prefix(key))
}

/// The digest of a composefs entry's image.
#[cfg(feature = "core")]
fn image(args: &[&str]) -> Option<String> {
    match Deployment::of(&args.join(" "))? {
        // A file name in composefs/images: hexadecimal, as composefs names its images.
        Deployment::Composefs(d) => Some(d).filter(|d| !d.is_empty() && d.bytes().all(|c| c.is_ascii_hexdigit())),
        Deployment::Ostree(_) => None,
    }
}

/// An entry of the composefs backend.
pub fn composefs(args: &[impl AsRef<str>]) -> bool {
    args.iter().any(|a| a.as_ref().starts_with("composefs=") || a.as_ref().starts_with("composefs.digest="))
}

/// The entry's /var, relative to the root: its stateroot's, which `ostree=/ostree/boot.<n>/<stateroot>/…` names,
/// or composefs' state.
pub fn var(args: &[impl AsRef<str>]) -> Option<PathBuf> {
    match args.iter().find_map(|a| a.as_ref().strip_prefix("ostree=")) {
        Some(tree) => {
            let stateroot = tree.strip_prefix("/ostree/boot.")?.split('/').nth(1)?;
            Some(Path::new("ostree/deploy").join(stateroot).join("var"))
        }
        None => composefs(args).then(|| "state/os/default/var".into()),
    }
}

#[cfg(feature = "core")]
impl Layout for Bootc {
    fn id(&self, root: &Path, args: &[&str]) -> Option<String> {
        let deployment = arg(args, "ostree=")
            .and_then(|p| {
                let p = Path::new(p.trim_start_matches('/'));
                fs::read_link(psboot_core::rooted::real(root, p.parent()?).ok()?.join(p.file_name()?)).ok()
            })
            .and_then(|l| Some(l.file_name()?.to_string_lossy().into_owned()));
        deployment.or_else(|| image(args))
    }

    fn tree(&self, args: &[&str]) -> Option<String> {
        arg(args, "ostree=").map(String::from)
    }

    fn image(&self, args: &[&str]) -> Option<(String, String)> {
        image(args).map(|d| (format!("composefs/images/{d}"), "composefs/objects".into()))
    }

    fn read_tree(&self, top: &Path, args: &[&str], read: &mut dyn FnMut(&Path)) -> Option<io::Result<()>> {
        let (image, data) = self.image(args)?;
        Some(read_image(top, &image, &data, read))
    }

    /// ostree's deployments. composefs' are EROFS images, and its state/deploy holds only their /etc.
    fn trees(&self, top: &Path) -> Vec<PathBuf> {
        let dirs = |p: PathBuf| fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).collect::<Vec<_>>();
        dirs(top.join("ostree/deploy")).into_iter().flat_map(|os| dirs(os.join("deploy"))).collect()
    }
}

/// Where an entry's EROFS image is mounted, and its tree, the image with its files' data.
#[cfg(feature = "core")]
const IMAGE: &CStr = c"/tmp/psboot-image";
#[cfg(feature = "core")]
const IMAGE_TREE: &CStr = c"/tmp/psboot-image-tree";

#[cfg(feature = "core")]
fn text(c: &CStr) -> &Path {
    Path::new(OsStr::from_bytes(c.to_bytes()))
}

/// Calls `read` with the tree of `image` on the root at `top`, mounted as composefs mounts it: an overlay of the
/// image whose files' data are in the directory `data`.
#[cfg(feature = "core")]
fn read_image(top: &Path, image: &str, data: &str, read: &mut dyn FnMut(&Path)) -> io::Result<()> {
    for d in [IMAGE, IMAGE_TREE] {
        fs::create_dir_all(text(d)).ok();
    }
    let options =
        format!("lowerdir={}::{},metacopy=on,redirect_dir=on", text(IMAGE).display(), top.join(data).display());
    let erofs = mount_ro(&top.join(image).to_string_lossy(), IMAGE, c"erofs", None);
    let tree = erofs
        .and_then(|()| mount_ro("composefs", IMAGE_TREE, c"overlay", Some(&options)).inspect_err(|_| umount(IMAGE)));
    if let Err(e) = tree {
        return Err(io::Error::new(e.kind(), format!("{image}: not mounted ({e})")));
    }
    read(text(IMAGE_TREE));
    umount(IMAGE_TREE);
    umount(IMAGE);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(feature = "core")]
    fn ids_and_trees() {
        let d = std::env::temp_dir().join(format!("psboot-bootc-{}", std::process::id()));
        fs::create_dir_all(d.join("ostree/boot.1/os/abc")).unwrap();
        std::os::unix::fs::symlink("../../../deploy/os/deploy/abcdef.0", d.join("ostree/boot.1/os/abc/0")).unwrap();
        let ostree = ["ostree=/ostree/boot.1/os/abc/0", "rw"];
        assert_eq!(Bootc.id(&d, &ostree), Some("abcdef.0".into()));
        assert_eq!(Bootc.tree(&ostree), Some("/ostree/boot.1/os/abc/0".into()));
        assert_eq!(
            (Bootc.id(&d, &["composefs=fed", "quiet"]), Bootc.tree(&["composefs=fed"])),
            (Some("fed".into()), None)
        );
        let v1 = ["root=UUID=2a52", "rw", "composefs.digest=?v1-sha512-12:fed"];
        assert_eq!(Bootc.id(&d, &v1), Some("fed".into()));
        assert_eq!(Bootc.image(&v1), Some(("composefs/images/fed".into(), "composefs/objects".into())));
        assert_eq!(Bootc.image(&ostree), None);
        assert_eq!(Bootc.image(&["composefs=../../x"]), None);
        assert_eq!(Bootc.id(&d, &["root=/dev/sda2"]), None);
        fs::create_dir_all(d.join("ostree/deploy/fedora/deploy/abc.0")).unwrap();
        assert_eq!(Bootc.trees(&d), [d.join("ostree/deploy/fedora/deploy/abc.0")]);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    #[cfg(feature = "core")]
    fn read_trees() {
        let (top, mut n) = (Path::new("/nonexistent"), 0);
        assert!(Bootc.read_tree(top, &["ostree=/ostree/boot.1/os/abc/0"], &mut |_| n += 1).is_none());
        let e = Bootc.read_tree(top, &["composefs=fed"], &mut |_| n += 1).unwrap().unwrap_err();
        assert!(e.to_string().starts_with("composefs/images/fed: not mounted ("), "{e}");
        assert_eq!(n, 0);
    }

    #[test]
    fn vars() {
        let ostree = ["root=LABEL=x", "ostree=/ostree/boot.1/fedora/abc/0", "rw"];
        assert_eq!(var(&ostree), Some("ostree/deploy/fedora/var".into()));
        assert_eq!(var(&["ostree=/ostree/boot.0/default"]), Some("ostree/deploy/default/var".into()));
        for cfs in [&["rw", "composefs=fed"][..], &["composefs.digest=v1-sha512-12:fed"]] {
            assert!(super::composefs(cfs));
            assert_eq!(var(cfs), Some("state/os/default/var".into()));
        }
        assert!(!super::composefs(&ostree));
        for none in [&["root=/dev/sda2"][..], &["ostree=/ostree/boot.1"], &["ostree=/sysroot/x/y", "composefs=fed"]] {
            assert_eq!(var(none), None, "{none:?}");
        }
        assert_eq!(var(&[String::from("composefs=fed")]), Some("state/os/default/var".into()));
    }

    #[test]
    #[cfg(feature = "core")]
    fn composefs() {
        let d = std::env::temp_dir().join(format!("psboot-bootc-cfs-{}", std::process::id()));
        fs::create_dir_all(d.join("composefs/images")).unwrap();
        fs::write(d.join("composefs/images/fed"), "").unwrap();
        fs::create_dir_all(d.join("state/deploy/fed/etc")).unwrap();
        assert!(Bootc.trees(&d).is_empty());
        fs::remove_dir_all(d).unwrap();
    }
}
