//! The ABI of psboot's plugins: no_std shared objects that psboot loads and calls with JSON lines; they ask psboot
//! for what they need through [`Host::call`]. [`plugin!`] makes one.
#![no_std]
extern crate alloc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

mod entry;
mod files;
mod host;
mod lines;
mod lock;
mod types;

pub use entry::{Alloc, hook, panicked};
pub use files::{consoles, read_file};
pub use host::{
    RUNNING, ask, boot, busy, call, choose, disks, drives, get, log, mount, open, resolve, restart, secret, set_host,
    spawn, tell, uki,
};
pub use lock::Lock;
pub use types::{
    Answer, Boot, Disk, Drive, FromPlugin, GetError, Hook, Item, Part, Picked, Place, Root, Status, ToPlugin,
};

/// Where plugins are, under the initramfs' root.
pub const DIR: &str = "usr/lib/psboot/plugins";

/// Raised when [`Host`] or what the lines say changes: [`MAJOR`] in the low 16 bits, [`MINOR`] in the high ones, so
/// the plain 5 of older plugins is 5.0.
pub const VERSION: u32 = version(MAJOR, MINOR);

/// Raised when a plugin made before could no longer work: [`Host`] or a line changes or goes away.
pub const MAJOR: u32 = 5;

/// Raised when psboot learns new lines or hooks; a plugin made for an older minor never sends or needs them.
pub const MINOR: u32 = 0;

/// The version that `major` and `minor` make.
pub const fn version(major: u32, minor: u32) -> u32 {
    (major & 0xffff) | minor << 16
}

/// The major and minor of version `v`.
pub const fn split(v: u32) -> (u32, u32) {
    (v & 0xffff, v >> 16)
}

/// Whether psboot of version `host` runs a plugin made for `plugin`: the same major, and no newer minor, since such a
/// plugin may send lines that psboot does not know.
pub const fn fits(host: u32, plugin: u32) -> bool {
    let ((hm, hn), (pm, pn)) = (split(host), split(plugin));
    hm == pm && pn <= hn
}

/// What psboot hands a plugin as it starts it.
#[repr(C)]
pub struct Host {
    pub version: u32,
    pub alloc: unsafe extern "C" fn(usize, usize) -> *mut u8,
    pub free: unsafe extern "C" fn(*mut u8, usize, usize),
    /// A [`FromPlugin`] line; its [`ToPlugin`] answer, allocated by `alloc` with align 1, its length in the last
    /// argument.
    pub call: unsafe extern "C" fn(*const u8, usize, *mut usize) -> *mut u8,
}

/// A plugin; every hook defaults to doing nothing. Hooks run on psboot's main thread, [`Plugin::thread`] on its
/// own, [`Plugin::get`] on any.
pub trait Plugin: Sync {
    /// First thing, before the disks are looked for; for one that comes in a plugin file, as psboot loads it.
    fn early(&self) {}
    /// Each file system while the disks are scanned: `dev` mounted on `root`.
    fn scanning(&self, _dev: &str, _root: &str) {}
    fn scanned(&self, _roots: &[Root]) {}
    /// Roots besides the disks'.
    fn roots(&self) -> Vec<Root> {
        vec![]
    }
    /// Kernel arguments for the entry.
    fn arguments(&self, _roots: &[Root]) -> Vec<String> {
        vec![]
    }
    /// The menu is up.
    fn start(&self) {}
    fn items(&self, _place: Place) -> Vec<Item> {
        vec![]
    }
    /// Its item `id` was picked: the only hook that may show anything.
    fn picked(&self, _place: Place, _id: &str) -> Picked {
        Picked::Nothing
    }
    /// The entry is about to load: change it.
    fn prepare(&self, _b: &mut Boot) {}
    /// The kexec is next.
    fn stop(&self) {}
    /// The kexec is now: psboot's root and the plugins' disks are unmounted, all is synced. Not when the root stays
    /// mounted.
    fn kexec(&self) {}
    /// On its own thread, from [`spawn`].
    fn thread(&self, _id: &str) {}
    /// `url` into the file `to` if it takes such URLs (https://): `max` bytes at most, `headers` to its host only.
    /// The size.
    fn get(&self, _url: &str, _to: &str, _max: u64, _headers: &[String]) -> Option<Result<u64, GetError>> {
        None
    }
    /// An address typed in the Network menu that is no http://, https:// or tftp:// URL (an image's name,
    /// say): None when it does not take such a one, else as [`Plugin::picked`], and it may show what it needs to.
    fn address(&self, _text: &str) -> Option<Picked> {
        None
    }
    /// A file picked in another plugin's file browser that it does not start itself: None when it does not take
    /// such a one, else as [`Plugin::picked`].
    fn open(&self, _file: &str) -> Option<Picked> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(VERSION, 5);
        assert_eq!(split(5), (5, 0));
        assert_eq!(split(version(5, 2)), (5, 2));
        assert!(fits(version(5, 2), 5));
        assert!(fits(version(5, 2), version(5, 2)));
        assert!(!fits(5, version(5, 1)));
        assert!(!fits(version(6, 0), 5));
        assert!(!fits(5, 4));
    }
}
