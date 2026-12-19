#[cfg(feature = "install")]
use crate::install;
use crate::{Boot, Opts, Power, PowerMenu, Root, bls, ui};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Where in the menu a plugin's items go.
#[derive(Clone, Copy, PartialEq)]
pub enum Place {
    /// After the entries.
    Entries,
    /// In the Advanced menu.
    Advanced,
    /// Small icons in the corner; asked again each second.
    Corner,
    /// Behind the power icon.
    Power,
    /// In a plugin's own menu ([`Submenu`]) of this id, after its entries.
    Menu(&'static str),
}

/// A menu of a plugin's own, opened by its item last in Advanced: the entries of the roots it has
/// [`Plugin::behind`] it, then the plugins' items for [`Place::Menu`] of its `id`. When the root to boot is
/// behind it, the countdown is there.
pub struct Submenu {
    /// Its [`Place::Menu`]; the plugin files' place of that name too, if they have one.
    pub id: &'static str,
    pub item: ui::Item,
}

/// What picking an item brought.
pub enum Picked {
    Nothing,
    Roots(Vec<Root>),
    /// The disks changed: scan them again.
    Rescan,
}

/// A part of psboot: what a feature or a machine adds. Every hook has a default that does nothing; they run
/// in the order the plugins were given to [`run`](crate::run).
pub trait Plugin: Sync {
    fn name(&self) -> &'static str;

    /// The `psboot.<key>` options it reads, for the command line's `set` to know them.
    fn options(&self) -> &'static [&'static str] {
        &[]
    }

    /// Kernel arguments on psboot's own command line that are no entry's to get, by key, with a value or not;
    /// after `--` they are.
    fn not_passed(&self) -> &'static [&'static str] {
        &[]
    }

    /// How the systems it knows lay out an entry's tree on their roots.
    fn layout(&self) -> Option<&'static dyn bls::Layout> {
        None
    }

    /// No menu this time, whatever the command line says.
    fn no_menu(&self) -> bool {
        false
    }

    /// Whether it has drivers for `group`: "bt" (Bluetooth adapters), "net", "wifi".
    fn has_modules(&self, _group: &str) -> bool {
        false
    }

    /// Loads its drivers for `group` ("menu": screen and input, too); returns the ones that failed.
    fn load_modules(&self, _group: &str) -> Vec<String> {
        vec![]
    }

    /// First thing, before the disks are looked for.
    fn early(&self, _o: &Opts) {}

    /// psboot's own directory ([`psboot_core::home`]), when the machine knows it: its file system's node,
    /// and the directory on it.
    fn home(&self) -> Option<(PathBuf, PathBuf)> {
        None
    }

    /// Makes the block devices it knows of (logical volumes), before each look at the disks.
    fn devices(&self) {}

    /// Where the block device `name` (`sda`, `nvme0n1p2`) comes in the order the disks are looked at, lower
    /// first, for a machine that knows better than psboot: 0 for the disk its image was started from, 1 for
    /// removable and USB ones, 2 for the rest.
    fn disk_rank(&self, _name: &str) -> Option<u8> {
        None
    }

    /// The LBA of the GPT header on the whole disk `disk`, when its platform keeps one where UEFI puts none: asked
    /// for a disk without a GPT at LBA 1 or its end, and what is there is checked like any GPT.
    fn gpt_at(&self, _disk: &Path) -> Option<u64> {
        None
    }

    /// No root is found once the devices have settled: None when it hides none, else whether it showed more (asked a
    /// passphrase, say).
    fn unlock(&self) -> Option<bool> {
        None
    }

    /// Whether the machine's UEFI is one psboot runs behind and stands in for (U-Boot's, started by a shim): its
    /// setup is psboot's menu, psboot reports the entries as its boot manager would, and it enrolls no keys.
    fn uefi_stand_in(&self) -> bool {
        false
    }

    /// The root found to boot, before psboot reads what bootctl and systemctl asked of this boot ([`bli`](crate::bli)).
    fn found(&self, _dev: &Path) {}

    /// The root to boot when nothing is picked in the menu; else psboot.root=, else, without it, one by its
    /// partition type (see [`find_root`](crate::find_root)).
    fn find_root(&self, _o: &Opts) -> Option<PathBuf> {
        None
    }

    /// Each file system while the disks are scanned: `dev` mounted on `root`.
    fn scanning(&self, _dev: &Path, _root: &Path) {}

    /// The disks are scanned.
    fn scanned(&self, _roots: &[Root]) {}

    /// Roots besides the disks', after the scan.
    fn roots(&self) -> Vec<Root> {
        vec![]
    }

    /// Roots that have come since: asked when the menu is about to show, and each second while it is up.
    fn late(&self) -> Vec<Root> {
        vec![]
    }

    /// Its own menu, now: none, or none yet.
    fn submenu(&self) -> Option<Submenu> {
        None
    }

    /// Whether `root`'s entries are in its [`Plugin::submenu`], not among the menu's own, while it has one.
    fn behind(&self, _root: &Root) -> bool {
        false
    }

    /// Why entry `n` of `root` is not to be trusted, a line or more: its icon is marked, and picked in the
    /// menu it boots only once that is read and agreed to.
    fn untrusted(&self, _root: &Root, _n: usize) -> Option<String> {
        None
    }

    /// Every root found; returns kernel arguments for the entry, unless the command line has them already.
    fn arguments(&self, _roots: &[Root]) -> Vec<String> {
        vec![]
    }

    /// The roots are scanned and the menu is up.
    fn start(&self) {}

    /// Its items in a part of the menu, now.
    fn items(&self, _place: Place) -> Vec<ui::Item> {
        vec![]
    }

    /// Item `n` of [`Plugin::items`] for `place` was picked.
    fn picked(&self, _place: Place, _n: usize) -> Picked {
        Picked::Nothing
    }

    /// Its command line, opened by `c` in the menu and Ctrl-c in the entry editor.
    fn console(&self) -> Option<fn()> {
        None
    }

    /// The platform's installer, which "Install Linux…" runs (the install feature).
    #[cfg(feature = "install")]
    fn installer(&self) -> Option<&'static dyn install::Installer> {
        None
    }

    /// The entry's files on `root` (as the entry names them), before they are read.
    fn fetch(&self, _root: &Path, _files: &[String]) -> Result<(), String> {
        Ok(())
    }

    /// The root is mounted on /mnt: change the entry, keep files there.
    fn prepare(&self, _b: &mut Boot) {}

    /// Boots it another way; returns when it does not.
    fn boot(&self, _b: &Boot) {}

    /// The entry's kernel is loaded; the kexec is next.
    fn stop(&self) {}

    /// The kexec is now: /mnt and what the plugins mounted are unmounted, all is synced. Not when /mnt stays
    /// mounted.
    fn kexec(&self) {}

    /// Restarts or shuts down the machine its own way: true when it took it, and then it returns only when that
    /// failed.
    fn power(&self, _p: Power) -> bool {
        false
    }
}

/// A plugin that is only how its systems lay out their roots, from a crate that knows them.
pub struct Systems {
    pub name: &'static str,
    /// [`Plugin::not_passed`].
    pub not_passed: &'static [&'static str],
    pub layout: &'static dyn bls::Layout,
}

impl Plugin for Systems {
    fn name(&self) -> &'static str {
        self.name
    }

    fn not_passed(&self) -> &'static [&'static str] {
        self.not_passed
    }

    fn layout(&self) -> Option<&'static dyn bls::Layout> {
        Some(self.layout)
    }
}

pub(crate) static SETUP: OnceLock<(&'static str, Vec<&'static dyn Plugin>)> = OnceLock::new();

/// Over the menu.
pub(crate) fn title() -> &'static str {
    SETUP.get().map_or("psboot", |s| s.0)
}

pub(crate) fn plugins() -> &'static [&'static dyn Plugin] {
    SETUP.get().map_or(&[], |s| &s.1)
}

pub(crate) fn uefi_stand_in() -> bool {
    plugins().iter().any(|p| p.uefi_stand_in())
}

pub(crate) fn each(mut f: impl FnMut(&'static dyn Plugin)) {
    plugins().iter().for_each(|p| f(*p));
}

#[cfg_attr(not(any(feature = "bt", feature = "net")), allow(dead_code))]
pub(crate) fn has_modules(group: &str) -> bool {
    plugins().iter().any(|p| p.has_modules(group))
}

pub(crate) fn load_modules(group: &str) -> Vec<String> {
    plugins().iter().flat_map(|p| p.load_modules(group)).collect()
}

/// Stops every plugin, before a kexec, and has the log over a boot logo drawn to its end.
pub fn stop() {
    each(|p| p.stop());
    ui::logo_log_now();
}

/// The plugins built in, by their cargo features. A feature's drivers are in the initramfs or come in a `.psb`.
pub fn builtin() -> Vec<&'static dyn Plugin> {
    vec![
        // First: the others' prepare sees the kernel that boots.
        &crate::kernel::Kernel,
        #[cfg(feature = "plugins")]
        &crate::plugins::FILES,
        #[cfg(any(feature = "luks", feature = "lvm"))]
        &crate::volumes::Volumes,
        #[cfg(feature = "bt")]
        &crate::bluetooth::BT,
        #[cfg(feature = "net")]
        &crate::network::NET,
        #[cfg(feature = "wifi")]
        &crate::wifi::WIFI,
        #[cfg(feature = "commands")]
        &crate::commands::Commands,
        #[cfg(feature = "remote")]
        &crate::remote::REMOTE,
        #[cfg(feature = "handoff")]
        &crate::handoff::Handoff,
        #[cfg(feature = "uefi")]
        &crate::uefi::Uefi,
        #[cfg(feature = "install")]
        &crate::install::INSTALL,
        #[cfg(feature = "live")]
        &crate::live::LIVE,
        #[cfg(feature = "bootc")]
        &Systems { name: "bootc", not_passed: psboot_bootc_layout::NOT_PASSED, layout: &psboot_bootc_layout::Bootc },
        &crate::program::Programs,
        &crate::firmware::Firmware,
        &PowerMenu,
    ]
}
