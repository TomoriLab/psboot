//! What a platform brings to the installer: its names, its targets by the settings' `target=`, its boot files after
//! the method, and the steps the method asks it for. Its installer sets it first.
use crate::Res;
use crate::target::Target;
use std::path::Path;
use std::sync::OnceLock;

/// A platform's names, in paths and messages.
pub struct Names {
    /// The catalog's list of its images, which image stores are read for.
    pub list: &'static str,
    /// The installer's command.
    pub command: &'static str,
    /// The installer in an OS image, relative to /: what it runs as when the running program cannot be read.
    pub installer: &'static str,
    /// The runtime an OS image names for the installer in it, relative to /: one line.
    pub runtime: &'static str,
    /// At the root of the installer's initramfs, from the loader: the settings `auto` follows, and the time in unix
    /// seconds.
    pub settings: &'static str,
    pub time: &'static str,
    /// The progress page's title, and the system its restart button starts.
    pub title: &'static str,
    pub restart_into: &'static str,
    /// How to have an image and the runtime without the network.
    pub store_how: &'static str,
    /// How to store an image again with this installer's catalog.
    pub store_again: &'static str,
    /// What takes an image from a store this installer wrote.
    pub store_users: &'static str,
}

/// What runs with the installed tree mounted, after the method: the boot files where the platform's loader reads
/// them.
pub type Then = Box<dyn FnOnce(&Path) -> Res>;

/// The drive `method --target T` names: the method's arguments for it, what the method may write (no image store is
/// looked for there), and what follows a method that installed a tree.
pub struct Drive {
    pub args: Vec<String>,
    pub parts: Vec<String>,
    pub then: Option<Then>,
}

pub trait Platform: Sync {
    fn names(&self) -> &'static Names;
    /// The target the settings name with `target=`, by the platform's values: never a default. Writes nothing.
    fn target(&self, settings: &str) -> Res<Box<dyn Target>>;
    /// What the disk named (as the kernel names it) is when it is the one the platform installs to, where no image
    /// store is looked for or put.
    fn installs_to(&self, disk: &str) -> Option<&'static str>;
    /// The Wi-Fi the loader handed over, for when the settings name none: (name, passphrase).
    fn handed_wifi(&self) -> Option<(String, Option<String>)>;
    /// The drive `method --target T` names.
    fn drive(&self, target: &str) -> Res<Drive>;
    /// A step the method asks for, run as the runtime's METHOD_PLATFORM ([`crate::runtime::PLATFORM`]).
    fn step(&self, step: &[String]) -> Res;
    /// Whether `auto` serves its progress page (`serve-log`, its own process, which stays after it): by default, for a
    /// loader whose screen shows the page's address and not the log.
    fn progress_page(&self) -> bool {
        true
    }
    /// After a failed install, how to try again: a loader's install, by default, which starts with the loader.
    fn retry(&self) -> &'static str {
        "start the loader again to retry"
    }
    /// The kernel bundle an image whose kernel is not one the machine runs gets in its /var ([`crate::kernel`]): an
    /// artifact's reference. None by default.
    fn kernel_bundle(&self) -> Option<String> {
        None
    }
}

static PLATFORM: OnceLock<&'static dyn Platform> = OnceLock::new();

/// Before anything else.
pub fn set(p: &'static dyn Platform) {
    let _ = PLATFORM.set(p);
}

pub fn platform() -> &'static dyn Platform {
    *PLATFORM.get().expect("the installer sets its platform first")
}

pub fn names() -> &'static Names {
    platform().names()
}
