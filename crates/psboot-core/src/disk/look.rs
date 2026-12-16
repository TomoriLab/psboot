//! How a root's entries look: read from the trees they boot.
use super::mount::{kind, peek_as, umount};
use super::scan::node;
use crate::{MNT, bls, icon, log, text};
use std::collections::HashMap;
use std::ffi::CStr;
use std::fs;
use std::path::{Path, PathBuf};

/// Where another root is mounted to look at it.
const OTHER: &CStr = c"/tmp/psboot-root";

/// The looks read from other roots in one scan: by device, subvolume, tree and the UKI's os-release.
pub(super) type Looks = HashMap<(PathBuf, Option<String>, Option<String>, Option<String>), icon::Look>;

/// How the entry looks: from its own tree when that has an os-release, else
/// from the root= it names (a root apart from /boot, in a subvolume, on LVM,
/// in an opened LUKS volume), mounted read-only for it.
pub(super) fn look(e: &bls::Entry, dev: &Path, seen: &mut Looks) -> icon::Look {
    let opts = bls::options(e);
    let (rel, image) = (bls::tree_of(&opts), bls::image_of(&opts));
    let (tree, uki) = (tree_on(Path::new(MNT), rel.as_deref()), e.osrel.as_deref());
    let arg = |k: &str| opts.iter().find_map(|a| a.strip_prefix(k));
    let released = tree.as_deref().is_some_and(icon::has_release);
    let other = (!released).then(|| arg("root=").and_then(node)).flatten().filter(|d| d != dev);
    let tree = tree.unwrap_or_else(|| MNT.into());
    let Some(d) = other else { return look_on(Path::new(MNT), rel.as_deref(), &opts, uki) };
    let subvol = arg("rootflags=").and_then(|f| f.split(',').find_map(|o| o.strip_prefix("subvol=")));
    // A root's entries mostly name the one tree: it is mounted and read once.
    let named = rel.clone().or_else(|| image.as_ref().map(|i| i.0.clone()));
    let key = (d.clone(), subvol.map(String::from), named, uki.map(String::from));
    if let Some(l) = seen.get(&key) {
        return l.clone();
    }
    fs::create_dir_all(text(OTHER)).ok();
    if let Err(e) = peek_as(&d, OTHER, subvol.is_some(), kind(&d)) {
        crate::debug!("{}: not mounted to read how its entries look ({e})", d.display());
        return icon::look(&tree, uki);
    }
    let Some(top) = tree_on(Path::new(text(OTHER)), subvol) else {
        umount(OTHER);
        return icon::look(&tree, uki);
    };
    let l = look_on(&top, rel.as_deref(), &opts, uki);
    umount(OTHER);
    seen.insert(key, l.clone());
    l
}

/// The directory `rel` (a tree or a subvolume an entry names) of the root at `top`, as the root sees it, never
/// out of it; the root itself without one. None when it is not there.
fn tree_on(top: &Path, rel: Option<&str>) -> Option<PathBuf> {
    let Some(rel) = rel else { return Some(top.into()) };
    crate::rooted::real(top, rel).inspect_err(|e| crate::debug!("{}: {rel}: {e}", top.display())).ok()
}

/// How the entry's tree on the root at `top` looks: `rel` ([`bls::tree_of`]), else the tree a layout mounts
/// ([`bls::read_tree`]); else the root.
fn look_on(top: &Path, rel: Option<&str>, args: &[String], uki: Option<&str>) -> icon::Look {
    let mut look = None;
    let mounted = match rel {
        None => bls::read_tree(top, args, &mut |tree| look = Some(icon::look(tree, uki))),
        Some(_) => None,
    };
    match (mounted, look) {
        (None, _) => icon::look(&tree_on(top, rel).unwrap_or_else(|| top.into()), uki),
        (Some(Err(e)), _) => {
            log!("{e}; its look is the root's");
            icon::look(top, uki)
        }
        (Some(Ok(())), l) => l.unwrap_or_else(|| icon::look(top, uki)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entrys_tree_is_in_its_root() {
        let d = std::env::temp_dir().join(format!("psboot-tree-on-{}", std::process::id()));
        let root = d.join("root");
        fs::create_dir_all(root.join("a/tree")).unwrap();
        fs::create_dir_all(d.join("outside")).unwrap();
        assert_eq!(tree_on(&root, None), Some(root.clone()));
        assert_eq!(tree_on(&root, Some("/a/tree")), Some(root.join("a/tree")));
        assert_eq!(tree_on(&root, Some("../outside")), None);
        fs::remove_dir_all(&d).unwrap();
    }
}
