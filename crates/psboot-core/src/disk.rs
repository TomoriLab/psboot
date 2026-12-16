//! Roots: finding, mounting and listing them.
use std::fs;
use std::path::Path;

mod entries;
mod look;
mod mount;
mod scan;

pub use entries::{Entry, Root, dir_root, spec};
pub use mount::{
    fs_root, hibernated, loop_device, mount, mount_at, mount_ro, peek, peek_at, remount_ro_at, remount_rw_at,
    subvolume, umount, unwritable, whole,
};
pub(crate) use mount::{peek_as, sys_mount};
pub use scan::{
    boot_partition, bootable, by_type, by_type_unlisted, find, for_root, gpt_auto_root, mapped, node, scan,
};

/// What a root's `dev` names.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    /// A block device with a file system: mounted, and what counts a boot or keeps a seed is written there.
    Disk,
    /// A directory with entries (fetched from a network, a plugin's): bound, never written.
    Dir,
    /// Nothing that is there: a root a plugin named and has not brought.
    Absent,
}

impl Kind {
    pub fn of(dev: &Path) -> Kind {
        match fs::metadata(dev) {
            Ok(m) if m.is_dir() => Kind::Dir,
            Ok(_) => Kind::Disk,
            Err(_) => Kind::Absent,
        }
    }
}
