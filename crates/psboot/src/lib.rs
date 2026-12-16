//! A kexec boot loader: finds the roots and their BLS entries, shows a menu when there is a screen, kexecs
//! into the entry picked. Everything else, a machine's needs too, is a [`Plugin`].
mod bli;
#[cfg(feature = "bt")]
mod bluetooth;
#[cfg(feature = "commands")]
mod commands;
#[cfg(any(feature = "bt", feature = "wifi"))]
mod connection;
mod firmware;
#[cfg(feature = "handoff")]
mod handoff;
#[cfg(any(feature = "install", feature = "live"))]
pub mod install;
mod keys;
#[cfg(feature = "live")]
mod live;
mod measure;
mod menu;
#[cfg(feature = "net")]
mod network;
#[cfg(feature = "plugins")]
mod plugins;
mod program;
#[cfg(feature = "remote")]
mod remote;
mod scratch;
#[cfg(feature = "plugins")]
mod so;
#[cfg(any(feature = "install", feature = "live"))]
mod stores;
mod stub;
mod typed;
#[cfg(feature = "uefi")]
mod uefi;
#[cfg(any(feature = "luks", feature = "lvm"))]
mod volumes;
#[cfg(feature = "wifi")]
mod wifi;

pub use psboot_core::{MNT, bls, cmdline, disk, kexec, log, modules, name, set_name};
pub use psboot_ui as ui;

use disk::Root;
use std::fs;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, exit};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::sleep;
use std::time::{Duration, Instant};
use stub::Stub;

pub fn fail(msg: impl std::fmt::Display) -> ! {
    ui::quiet(false);
    log!("{msg}");
    // When it is init, its end panics the kernel, which does not wait for the console.
    unsafe { libc::tcdrain(1) };
    exit(1)
}

/// What may change what boots. Locked down (Secure Boot) kexec takes only signed kernels, which boot as they
/// are, and there is no editor or command line; loader.conf's `editor no` takes those two away, as in systemd-boot.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Policy {
    pub locked: bool,
    /// `e`: an entry changed for this boot.
    pub edit: bool,
    /// `c`: the command line.
    pub console: bool,
    /// psboot.shell, sh, and modules loaded by hand.
    pub shell: bool,
    /// Kernel arguments from psboot's command line, psboot/config and PsbootOptionsOneShot.
    pub extra_args: bool,
    /// A kernel typed at the command line or handed over by a plugin.
    pub typed_boot: bool,
}

impl Policy {
    pub const fn new(locked: bool, editor: bool) -> Policy {
        let free = !locked;
        Policy {
            locked,
            edit: editor && free,
            console: editor && free,
            shell: free,
            extra_args: free,
            typed_boot: free,
        }
    }
}

pub(crate) fn policy() -> Policy {
    Policy::new(kexec::locked_down(), bli::editor())
}

/// psboot's kernel's own, quiet for its logo (psboot-build's UKI has them): the entry's say how quiet its boot is.
const NOT_PASSED: [&str; 2] = ["quiet", "loglevel"];

/// What psboot-stub adds for psboot's kernel on an arm64 spin-table machine. A stub that does not name it in
/// StubOptionsAdded (psboot-stub 0.1.0) adds it at the end of the line, so psboot drops each such word there.
const ONE_CPU: &str = "nr_cpus=1";

/// An entry asked for: by the id systemd-boot gives it, which may be a glob, or by psboot's.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Want {
    pub name: String,
    /// Not one out of tries (LoaderEntryPreferred).
    pub good: bool,
    /// For this boot only: it may also be to restart or shut down.
    pub once: bool,
}

/// What the command line asks of the boot loader ([`OWN`] names every option); a plugin reads its own with
/// [`psboot_core::option`]. `pass` is for the entry's kernel.
#[derive(Default)]
pub struct Opts {
    pub root: Option<String>,
    pub(crate) entry: Option<String>,
    /// `entry` is for this boot only (LoaderEntryOneShot).
    pub(crate) once: bool,
    /// What the menu starts on, the first of them there is: LoaderEntryPreferred, LoaderEntryDefault and
    /// loader.conf's ([`bli`]).
    pub(crate) default: Vec<Want>,
    /// Seconds the boot menu waits; 0: no menu, [`bli::FOREVER`]: no countdown; none: nothing says yet, and
    /// [`bli::apply`] makes it systemd-boot's own, the hidden menu.
    pub(crate) menu: Option<u64>,
    /// The 0 is systemd-boot's timeout, not psboot.menu=: a key held as psboot starts shows the menu.
    pub(crate) hidden: bool,
    pub wait: Option<u64>,
    pub(crate) shell: bool,
    pub(crate) pass: Vec<String>,
}

impl Opts {
    pub(crate) fn menu_secs(&self) -> u64 {
        self.menu.unwrap_or(0)
    }
}

pub(crate) fn opts() -> Opts {
    let (mut o, allowed) = (Opts::default(), policy());
    let all = cmdline();
    // Locked down, the disk's words come first ([`cmdline`]) and add no kernel arguments: only psboot's options.
    let unsigned = match allowed.extra_args {
        false => all.split_whitespace().count() - psboot_core::kernel_cmdline().split_whitespace().count(),
        true => 0,
    };
    let kernel = psboot_core::kernel_cmdline();
    let at = match kexec::locked_down() {
        true => all.split_whitespace().count().saturating_sub(kernel.split_whitespace().count()),
        false => 0,
    };
    let added = stub_added(&kernel, stub_added_var().as_deref());
    let one_cpu = unnamed_one_cpu(&kernel, added);
    let stub = at..at + added;
    let mut dashes = false;
    for (n, arg) in all.split_whitespace().enumerate() {
        let (k, v) = psboot_core::config::key_value(arg);
        dashes |= arg == "--";
        match (own(k), v) {
            _ if stub.contains(&n) => {}
            (Some("root"), Some(v)) => o.root = Some(v.into()),
            (Some("entry"), Some(v)) => o.entry = Some(v.into()),
            (Some("menu"), Some(v)) => o.menu = v.parse().ok().or(o.menu),
            (Some("wait"), Some(v)) => o.wait = v.parse().ok(),
            (Some("shell"), None) => o.shell = allowed.shell,
            (Some(_), _) => {}
            // "--" would hand the rest to systemd.
            (None, None) if ["--", "rw", "ro", "rootwait"].contains(&k) => {}
            (None, Some(_))
                if ["root", "rootflags", "rootfstype", "init", "rdinit", "initrd", "BOOT_IMAGE"].contains(&k)
                    || (one_cpu && arg == ONE_CPU) => {}
            // After "--" the system's, whatever a plugin says.
            (None, _)
                if !dashes && (NOT_PASSED.contains(&k) || plugins().iter().any(|p| p.not_passed().contains(&k))) => {}
            (None, _) if n >= unsigned => o.pass.push(arg.into()),
            (None, _) => {}
        }
    }
    o
}

/// How many words at the start of psboot's kernel command line psboot-stub added (`lockdown=integrity` under Secure
/// Boot, [`ONE_CPU`] on an arm64 spin-table machine): those `added` names, when the line starts with them.
fn stub_added(kernel: &str, added: Option<&str>) -> usize {
    let added: Vec<&str> = added.unwrap_or_default().split_whitespace().collect();
    match kernel.split_whitespace().take(added.len()).eq(added.iter().copied()) {
        true => added.len(),
        false => 0,
    }
}

/// Whether [`ONE_CPU`] is dropped wherever it is: on arm64, when the `added` first words of the kernel command line
/// do not have it.
fn unnamed_one_cpu(kernel: &str, added: usize) -> bool {
    cfg!(target_arch = "aarch64") && !kernel.split_whitespace().take(added).any(|w| w == ONE_CPU)
}

/// psboot-stub's StubOptionsAdded, set this boot: volatile, for boot and runtime services.
fn stub_added_var() -> Option<String> {
    use psboot_core::efivar::{PSBOOT, name, path};
    let v = fs::read(path(&name("StubOptionsAdded", PSBOOT))).ok()?;
    let text = v.strip_prefix(&6u32.to_le_bytes()[..])?.as_chunks::<2>().0.iter().map(|&c| u16::from_le_bytes(c));
    Some(String::from_utf16_lossy(&text.take_while(|&c| c != 0).collect::<Vec<_>>()))
}

/// `psboot.<key>=` that says where the boot comes from or goes: locked down, only the kernel's command line's.
#[cfg(any(feature = "net", feature = "handoff"))]
pub(crate) fn signed_option(key: &str) -> Option<String> {
    if policy().locked { psboot_core::kernel_option(key) } else { psboot_core::option(key) }
}

/// `key` without psboot.: one of psboot's own.
fn own(key: &str) -> Option<&str> {
    key.strip_prefix("psboot.")
}

/// The entry picked, about to be kexec'd.
pub struct Boot {
    pub dev: PathBuf,
    /// How psboot.root= names the root.
    pub spec: String,
    pub id: String,
    pub title: String,
    pub kernel: PathBuf,
    pub initrd: PathBuf,
    /// The entry's own, then `extra`; or as edited in the menu.
    pub options: Vec<String>,
    /// Kernel arguments from the boot loader's command line and the plugins.
    pub extra: Vec<String>,
    /// Named in errors: the entry's file.
    pub file: PathBuf,
    /// A disk's entry as it is, a signed UKI when locked down: what it boots may have secrets, the LUKS
    /// passphrases. Not one typed, edited, from a network or handed over by a plugin.
    #[cfg_attr(not(feature = "luks"), allow(dead_code))]
    pub(crate) trusted: bool,
    pub(crate) stub: Stub,
}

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
/// in the order the plugins were given to [`run`].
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

    /// The root found to boot, before psboot reads what bootctl and systemctl asked of this boot ([`bli`]).
    fn found(&self, _dev: &Path) {}

    /// The root to boot when nothing is picked in the menu; else psboot.root=, else, without it, one by its
    /// partition type (see [`find_root`]).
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

static SETUP: OnceLock<(&'static str, Vec<&'static dyn Plugin>)> = OnceLock::new();

/// psboot's own `psboot.<key>` options and the menu's.
#[cfg_attr(not(feature = "commands"), allow(dead_code))]
pub(crate) const OWN: [&str; 11] =
    ["root", "entry", "menu", "wait", "shell", "count", "theme", "ui", "rotate", "keymap", "kexec_device_timeout"];

/// The ones psboot/config comes too late for: only the kernel's command line sets them.
#[cfg_attr(not(feature = "commands"), allow(dead_code))]
pub(crate) const KERNEL_ONLY: [&str; 4] = ["dir", "quiet", "logo_log", "screen_top_offset"];

/// Every `psboot.<key>` option psboot/config takes: [`OWN`], then `plugins`'.
#[cfg_attr(not(feature = "commands"), allow(dead_code))]
pub(crate) fn options_of(plugins: &[&'static dyn Plugin]) -> Vec<&'static str> {
    OWN.into_iter().chain(plugins.iter().flat_map(|p| p.options().iter().copied())).collect()
}

#[cfg_attr(not(feature = "commands"), allow(dead_code))]
pub(crate) fn options() -> Vec<&'static str> {
    options_of(plugins())
}

/// Over the menu.
pub(crate) fn title() -> &'static str {
    SETUP.get().map_or("psboot", |s| s.0)
}

pub(crate) fn plugins() -> &'static [&'static dyn Plugin] {
    SETUP.get().map_or(&[], |s| &s.1)
}

/// This psboot's version, as its UKI's .psbver says it: the crate's, with BUILD where it was built with BUILD=
/// (build/psboot.sh).
pub(crate) fn version() -> String {
    let build = option_env!("PSBOOT_BUILD_ID").or(option_env!("BUILD"));
    psboot_core::uki::version(env!("CARGO_PKG_VERSION"), build.unwrap_or_default())
}

pub(crate) fn uefi_stand_in() -> bool {
    plugins().iter().any(|p| p.uefi_stand_in())
}

fn each(mut f: impl FnMut(&'static dyn Plugin)) {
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

/// Restart and Shut down behind the power icon.
struct PowerMenu;

impl Plugin for PowerMenu {
    fn name(&self) -> &'static str {
        "power"
    }

    fn items(&self, place: Place) -> Vec<ui::Item> {
        let item = |icon, title: &str, id: &str| ui::Item {
            title: title.into(),
            look: ui::Look::system(icon, title, ui::accent::SYSTEM),
            id: id.into(),
            ..Default::default()
        };
        match place {
            Place::Power => {
                vec![item("restart", "Restart", "auto-reboot"), item("power", "Shut down", "auto-poweroff")]
            }
            _ => vec![],
        }
    }

    fn picked(&self, _place: Place, n: usize) -> Picked {
        fail(power(if n == 0 { Power::Restart } else { Power::Off }))
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Power {
    Restart,
    Off,
}

/// Restarts or shuts down: the first plugin whose [`Plugin::power`] takes it, else [`reboot`]. Returns why not.
pub fn power(p: Power) -> String {
    match plugins().iter().find(|x| x.power(p)) {
        Some(x) => format!("the {} plugin did not {}", x.name(), if p == Power::Off { "shut down" } else { "restart" }),
        None => reboot(p),
    }
}

/// Stops every plugin and has the kernel restart the machine or shut it down; returns why it did not.
pub(crate) fn reboot(p: Power) -> String {
    stop();
    unsafe { libc::sync() };
    unsafe { libc::reboot(if p == Power::Off { libc::RB_POWER_OFF } else { libc::RB_AUTOBOOT }) };
    format!("cannot restart or shut down: {}", io::Error::last_os_error())
}

/// How a [`Job`] is asked to stop.
type Stop = Arc<dyn Fn() + Send + Sync>;

/// The work a shutdown must not cut off ([`Job`]).
struct Jobs {
    /// Each one's number.
    running: Vec<(u64, Stop)>,
    next: u64,
    /// The power button was pressed while one ran: the machine shuts down when the last has ended.
    off: bool,
}

static JOBS: Mutex<Jobs> = Mutex::new(Jobs { running: vec![], next: 0, off: false });

impl Jobs {
    fn add(&mut self, stop: Stop) -> u64 {
        self.next += 1;
        self.running.push((self.next, stop));
        self.next
    }

    /// Job `n` has ended: whether the machine shuts down now.
    fn ended(&mut self, n: u64) -> bool {
        self.running.retain(|j| j.0 != n);
        self.off && self.running.is_empty()
    }

    /// The power button: none to shut down now, else whom to ask to stop, each once.
    fn pressed(&mut self) -> Option<Vec<Stop>> {
        if self.running.is_empty() {
            return None;
        }
        let first = !std::mem::replace(&mut self.off, true);
        Some(self.running.iter().filter(|_| first).map(|j| j.1.clone()).collect())
    }
}

/// Work the power button must not cut off, an installer's child that writes a disk: pressed while one is held, it
/// asks each to stop, and the machine shuts down when the last is dropped. Drop it once the work has ended, on any
/// thread.
pub(crate) struct Job(u64);

/// A [`Job`] from now on: `stop` asks its work to end at its next safe point, and does not wait for that.
#[cfg_attr(not(feature = "install"), allow(dead_code))]
pub(crate) fn job(stop: impl Fn() + Send + Sync + 'static) -> Job {
    Job(JOBS.lock().unwrap_or_else(|e| e.into_inner()).add(Arc::new(stop)))
}

impl Drop for Job {
    fn drop(&mut self) {
        if JOBS.lock().unwrap_or_else(|e| e.into_inner()).ended(self.0) {
            log!("power button: shutting down");
            fail(power(Power::Off));
        }
    }
}

fn power_button() {
    let stops = JOBS.lock().unwrap_or_else(|e| e.into_inner()).pressed();
    let Some(stops) = stops else {
        log!("power button: shutting down");
        fail(power(Power::Off))
    };
    if !stops.is_empty() {
        log!("power button: shutting down once what is running has stopped");
    }
    stops.iter().for_each(|stop| stop());
}

/// The plugins built in, by their cargo features. A feature's drivers are in the initramfs or come in a `.psb`.
pub fn builtin() -> Vec<&'static dyn Plugin> {
    vec![
        #[cfg(feature = "plugins")]
        &plugins::FILES,
        #[cfg(any(feature = "luks", feature = "lvm"))]
        &volumes::Volumes,
        #[cfg(feature = "bt")]
        &bluetooth::BT,
        #[cfg(feature = "net")]
        &network::NET,
        #[cfg(feature = "wifi")]
        &wifi::WIFI,
        #[cfg(feature = "commands")]
        &commands::Commands,
        #[cfg(feature = "remote")]
        &remote::REMOTE,
        #[cfg(feature = "handoff")]
        &handoff::Handoff,
        #[cfg(feature = "uefi")]
        &uefi::Uefi,
        #[cfg(feature = "install")]
        &install::INSTALL,
        #[cfg(feature = "live")]
        &live::LIVE,
        #[cfg(feature = "bootc")]
        &Systems { name: "bootc", not_passed: psboot_bootc_layout::NOT_PASSED, layout: &psboot_bootc_layout::Bootc },
        &program::Programs,
        &firmware::Firmware,
        &PowerMenu,
    ]
}

/// How long psboot.root= is waited for when psboot.wait= does not say.
const ROOT_WAIT: Duration = Duration::from_secs(30);
/// How long a root with entries is waited for before one that boots without them is the default: a disk with
/// entries may come later than one without.
const UNLISTED_WAIT: Duration = Duration::from_secs(5);
/// How long the root is looked for at most before the menu, when there is one: then the rest of the wait goes on
/// behind it. Less once the devices [`SETTLED`] with none.
const MENU_AFTER: Duration = Duration::from_secs(3);
/// No device came or went and no driver loaded for this long: a root that is not there yet is no disk's that is
/// being found, and one without entries will do ([`Search::settle`]).
const SETTLED: Duration = Duration::from_secs(1);
/// How long a kexec waits at most for the devices to have [`SETTLED`] when `psboot.kexec_device_timeout=` does not say.
const KEXEC_DEVICE_TIMEOUT: Duration = Duration::from_secs(3);

/// Where [`find_root`] is in its wait: a look when it is time, by the loop that waits for the root or by the
/// menu each second.
pub(crate) struct Search {
    started: Instant,
    until: Instant,
    /// From then on a root without entries will do.
    unlisted_from: Duration,
    /// The block devices at the last look, and when that was.
    seen: Vec<std::ffi::OsString>,
    tried: Option<Instant>,
    /// [`Plugin::unlock`] was asked.
    asked: bool,
    settled: bool,
}

/// What a [`Search::step`] did.
#[derive(Debug, PartialEq)]
pub(crate) enum Step {
    /// It looked: the root, or none yet.
    Looked(Option<PathBuf>),
    /// Not yet time to look.
    Later,
    /// The wait is over.
    Over,
}

impl Search {
    pub(crate) fn new(wait: Duration, now: Instant) -> Search {
        // Looked for once more before the wait is over, however short.
        let unlisted_from = UNLISTED_WAIT.min(wait.saturating_sub(Duration::from_secs(1)));
        Search {
            started: now,
            until: now + wait,
            unlisted_from,
            seen: vec![],
            tried: None,
            asked: false,
            settled: false,
        }
    }

    /// The devices settled at `now`: a root without entries will do from then on, and it looks again at once.
    /// False when they had.
    pub(crate) fn settle(&mut self, now: Instant) -> bool {
        if std::mem::replace(&mut self.settled, true) {
            return false;
        }
        self.unlisted_from = self.unlisted_from.min(now.saturating_duration_since(self.started));
        self.tried = None;
        true
    }

    /// A look at `now` when it is time: the first, a second after the last, or when the block devices changed
    /// (`blocks` is what they are now). `look` is told whether a root without entries will do.
    pub(crate) fn step(
        &mut self,
        now: Instant,
        blocks: Vec<std::ffi::OsString>,
        look: impl FnOnce(bool) -> Option<PathBuf>,
    ) -> Step {
        if self.over(now) {
            return Step::Over;
        }
        if blocks == self.seen && self.tried.is_some_and(|t| now < t + Duration::from_secs(1)) {
            return Step::Later;
        }
        (self.seen, self.tried) = (blocks, Some(now));
        Step::Looked(look(now.saturating_duration_since(self.started) >= self.unlisted_from))
    }

    /// The wait is over at `now`, after one look at least.
    fn over(&self, now: Instant) -> bool {
        self.tried.is_some() && now >= self.until
    }

    /// Whether a passphrase may be asked for after a look at `now` that found no root: once, when the devices
    /// `settled`, so that every locked volume is there to be named and opened. Without that from [`MENU_AFTER`] on,
    /// or at a shorter wait's last look.
    fn asks(&self, now: Instant, settled: bool) -> bool {
        let wait = self.until.saturating_duration_since(self.started);
        let late = MENU_AFTER.min(wait.saturating_sub(Duration::from_secs(1)));
        !self.asked && (settled || now.saturating_duration_since(self.started) >= late)
    }

    /// Whether it looked `after` its start or later.
    fn looked_after(&self, after: Duration) -> bool {
        self.tried.is_some_and(|t| t >= self.started + after)
    }
}

/// The block devices there are now.
fn blocks() -> Vec<std::ffi::OsString> {
    fs::read_dir("/sys/class/block").into_iter().flatten().flatten().map(|e| e.file_name()).collect()
}

/// The first of `specs` there is, else with none the first root by its partition type: with entries, or without
/// them when `unlisted`. The plugins make theirs first ([`Plugin::devices`]).
fn look(specs: &[impl AsRef<str>], unlisted: bool) -> Option<PathBuf> {
    each(|p| p.devices());
    if !specs.is_empty() {
        return specs.iter().find_map(|s| disk::find(s.as_ref()));
    }
    // Its own disk's partitions come first.
    psboot_core::home::find();
    disk::by_type().or_else(|| unlisted.then(disk::by_type_unlisted)?)
}

/// `s` waited out with a look when it is time, until the root is there, the wait is over, it looked `by` its
/// start or later, or with `early` once the devices [`SETTLED`] and a look after found none. One plugin may
/// unlock a volume once when none is there ([`Plugin::unlock`]), when [`Search::asks`] says so.
fn wait_for(specs: &[impl AsRef<str>], s: &mut Search, by: Duration, early: bool) -> Option<PathBuf> {
    while !s.looked_after(by) {
        match s.step(Instant::now(), blocks(), |unlisted| look(specs, unlisted)) {
            Step::Looked(Some(dev)) => return Some(dev),
            Step::Looked(None) => {
                if s.asks(Instant::now(), modules::settled(SETTLED))
                    && let Some(more) = plugins().iter().find_map(|p| p.unlock())
                {
                    s.asked = true;
                    if more {
                        s.tried = None;
                    }
                }
            }
            Step::Later if early && modules::settled(SETTLED) => {
                if !s.settle(Instant::now()) {
                    return None;
                }
            }
            Step::Later => sleep(Duration::from_millis(100)),
            Step::Over => return None,
        }
    }
    None
}

/// The first of `specs` ([`disk::find`]'s names; none: the first root by its partition type, with entries, or
/// after [`UNLISTED_WAIT`] without) there is, looked for once a second and as a block device comes, until `wait`
/// is over. The plugins make theirs before each look ([`Plugin::devices`]), and one may unlock a volume once
/// when none is there ([`Plugin::unlock`]).
pub fn find_root(specs: &[&str], wait: Duration) -> Option<PathBuf> {
    wait_for(specs, &mut Search::new(wait, Instant::now()), wait, false)
}

/// The root looked for behind the menu for the rest of its wait ([`MENU_AFTER`]): the menu steps it each second,
/// and never asks [`Plugin::unlock`], which may ask on the screen.
pub(crate) struct Behind {
    specs: Vec<String>,
    search: Search,
    /// "no root", or "psboot.root=... not".
    what: String,
    wait: Duration,
}

impl Behind {
    /// Why nothing boots yet while it looks: in the log, not on the menu.
    pub(crate) fn note(&self) -> String {
        format!("{} found yet: looking until {}s", self.what, self.wait.as_secs())
    }

    /// Why nothing boots once the wait is over.
    pub(crate) fn over(&self) -> String {
        format!("{} found after {}s", self.what, self.wait.as_secs())
    }

    pub(crate) fn step(&mut self) -> Step {
        let specs = &self.specs;
        self.search.step(Instant::now(), blocks(), |unlisted| look(specs, unlisted))
    }

    /// The rest of the wait, with no menu to look behind.
    pub(crate) fn wait(mut self) -> Result<PathBuf, String> {
        wait_for(&self.specs, &mut self.search, self.wait, false).ok_or_else(|| self.over())
    }
}

/// How long of `wait` the root is looked for before anything else: with a `menu`, the rest is behind it.
fn first_wait(wait: Duration, menu: bool) -> Duration {
    if menu { MENU_AFTER.min(wait) } else { wait }
}

/// psboot.root=, else the first root by its partition type; an error when there is none: no other root stands
/// in for psboot.root=. With a menu to show, the root is looked for until the devices settled, [`MENU_AFTER`] at
/// most: not there by then, the rest of the wait goes on behind the menu ([`menu::behind`]).
fn default_root(o: &Opts) -> Result<PathBuf, String> {
    let wait = o.wait.map_or(ROOT_WAIT, Duration::from_secs);
    let specs: Vec<String> = o.root.iter().cloned().collect();
    let what = o.root.as_ref().map_or("no root".into(), |r| format!("psboot.root={r} not"));
    let menu = !no_menu(o);
    let mut search = Search::new(wait, Instant::now());
    if let Some(dev) = wait_for(&specs, &mut search, first_wait(wait, menu), menu) {
        return Ok(dev);
    }
    let over = search.over(Instant::now());
    let b = Behind { specs, search, what, wait };
    if !menu || over {
        return Err(b.over());
    }
    log!("{} found yet: the boot menu, and the root looked for behind it until {}s", b.what, wait.as_secs());
    let note = b.note();
    menu::behind(b);
    Err(note)
}

/// Every root on the disks, the plugins looking on.
fn scan() -> Vec<Root> {
    each(|p| p.devices());
    if let Some((dev, dir)) = plugins().iter().find_map(|p| p.home()) {
        psboot_core::home::set(dev, dir);
    }
    let roots = disk::scan(&mut |dev, root| each(|p| p.scanning(dev, root)));
    each(|p| p.scanned(&roots));
    roots
}

/// A kernel, its initramfs and its arguments.
pub(crate) type Files = (PathBuf, PathBuf, Vec<String>);

/// Root `dev` mounted on /mnt, its entries, and the one whose file [`bls::loader_id`] names `name`: no other.
/// Of two by that name, the one with psboot's `id`.
pub(crate) fn entry_on(dev: &Path, name: &str, id: &str) -> Result<(Vec<(PathBuf, bls::Entry)>, usize), String> {
    mount(dev).map_err(|e| format!("cannot mount {}: {e}", dev.display()))?;
    let list = bls::mounted().entries();
    let named = |(p, e): &(PathBuf, bls::Entry)| bls::loader_id(p, e) == name;
    let same = |(p, e): &(PathBuf, bls::Entry)| bls::mounted().entry_id(p, e) == id;
    match list.iter().position(|x| named(x) && same(x)).or_else(|| list.iter().position(named)) {
        Some(at) => Ok((list, at)),
        None => {
            disk::umount(psboot_core::MNT_C);
            Err(format!("{name} is no longer on {}", dev.display()))
        }
    }
}

/// Root `dev` mounted on /mnt, its entries, and the first one that one of `wants` names as psboot.entry= does
/// ([`bls::named`]), with tries left where it is to be good; else the first.
fn picked_on(dev: &Path, wants: &[Want]) -> (Vec<(PathBuf, bls::Entry)>, usize) {
    mount(dev).unwrap_or_else(|e| failed_boot(format!("cannot mount {}: {e}", dev.display())));
    let list = bls::mounted().entries();
    if list.is_empty() {
        failed_boot(format!("no BLS entries on {}", dev.display()));
    }
    let local = disk::Kind::of(dev) == disk::Kind::Disk;
    let at = |w: &Want| {
        let named = |(p, e): &(PathBuf, bls::Entry)| {
            bls::named(&bls::mounted().entry_id(p, e), &bls::loader_id(p, e), &w.name)
                && !(w.good && e.tries.is_some_and(|t| t.0 == 0))
                && !(local && e.missing)
        };
        list.iter().position(named)
    };
    let at = wants.iter().find_map(at).unwrap_or_else(|| {
        if let Some(w) = wants.first() {
            log!("no BLS entry {}; booting the default one", w.name);
        }
        0
    });
    (list, at)
}

/// The screen psboot keeps from its start: the kernel's lines and its own off the console unless psboot.quiet=0,
/// the log over the boot logo unless psboot.logo_log=0. Before what takes a while, as loading the drivers does.
pub fn screen() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        psboot_core::hush_by_default();
        ui::hush();
        ui::logo_log();
    });
}

/// First, before the options are read: the plugins are known, and the root of a boot that failed, when the init
/// starts psboot again, is unmounted.
fn setup(title: &'static str, plugins: Vec<&'static dyn Plugin>) {
    let _ = SETUP.set((title, plugins));
    screen();
    self::plugins().iter().filter_map(|p| p.layout()).for_each(bls::add_layout);
    psboot_blk::gpt::elsewhere(|disk| self::plugins().iter().find_map(|p| p.gpt_at(disk)));
    psboot_blk::root::rank(|name| {
        let asked = self::plugins().iter().find_map(|p| p.disk_rank(name));
        asked.or_else(|| psboot_core::home::started_from(name).then_some(0))
    });
    ui::on_power(power_button);
    disk::umount(psboot_core::MNT_C);
}

/// No menu, whatever its seconds: an entry or a shell is asked for, or a plugin says so.
fn never_menu(o: &Opts) -> bool {
    o.entry.is_some() || o.shell || plugins().iter().any(|p| p.no_menu())
}

/// No menu: one is not asked for, or [`never_menu`].
fn no_menu(o: &Opts) -> bool {
    o.menu == Some(0) || never_menu(o)
}

/// systemd-boot's hidden menu: a key held or pressed as psboot starts shows it, and it waits; an entry's own key
/// (`1` to `9`, `l`, `w`, `a`, `s`) boots that entry instead, which the menu finds (this returns the key), and
/// shows it where there is none. So do an entry that did not start ([`failed_boot`]) and no root to boot (`lost`).
fn held(o: &mut Opts, lost: bool) -> Option<ui::Hot> {
    let again = Path::new(scratch::AGAIN).exists();
    if !o.hidden || never_menu(o) {
        return None;
    }
    let key = if again || lost { None } else { ui::held() };
    let entry = key.flatten().filter(|h| matches!(h, ui::Hot::Entry(_) | ui::Hot::Next(_)));
    let why = match (again, lost, key) {
        (true, ..) => "back from an entry or a shell: the boot menu",
        (_, true, _) => "no root: the boot menu",
        (.., Some(_)) if entry.is_some() => "an entry's own key is held: that entry, else the boot menu",
        (.., Some(_)) => "a key is held: the boot menu",
        (.., None) => return None,
    };
    log!("{why}");
    o.menu = Some(bli::FOREVER);
    entry
}

/// The options again, with the config found on the way and what bootctl, systemctl and PsbootOptionsOneShot
/// asked of this boot.
fn reread(dev: Option<&Path>) -> Opts {
    bli::read(dev);
    let mut o = opts();
    bli::apply(&mut o);
    o
}

/// Boots, `title` over the menu, with `plugins` (the [`builtin`] ones, and a machine's own). Returns only by
/// exiting, for the init to drop to a shell.
pub fn run(title: &'static str, plugins: Vec<&'static dyn Plugin>) -> ! {
    setup(title, plugins);
    let o = opts();
    kexec::lock_down();
    if policy().locked {
        log!("locked down (Secure Boot): kexec boots only signed kernels, and there is no shell or command line");
    }
    // A menu psboot.menu= asks for loads its drivers while the root is looked for; the hidden one when it comes.
    let mut screen = (o.menu.is_some() && !no_menu(&o)).then(|| ui::start(|| load_modules("menu")));
    each(|p| p.early(&o));
    let mut dev = match self::plugins().iter().find_map(|p| p.find_root(&o)) {
        Some(d) => Ok(d),
        None => default_root(&o),
    };
    // The root came behind the menu: on as if it had been found in time, with the roots the plugins brought then.
    let mut brought: Option<Vec<Root>> = None;
    let (o, roots, args, chosen) = loop {
        match &dev {
            Ok(d) => each(|p| p.found(d)),
            Err(e) if no_menu(&o) => fail(e),
            Err(_) if menu::looking() => {}
            Err(e) => log!("{e}: nothing boots by itself"),
        }
        fs::create_dir_all(MNT).ok();
        let mut roots = scan();
        let mut o = reread(dev.as_deref().ok());
        let key = held(&mut o, dev.is_err());
        ui::beeps(bli::beep());
        screen = if no_menu(&o) { None } else { screen.or_else(|| Some(ui::start(|| load_modules("menu")))) };
        firmware::auto(screen.is_some());
        roots.extend(brought.take().unwrap_or_else(|| self::plugins().iter().flat_map(|p| p.roots()).collect()));
        // A plugin's root that it then did not bring.
        if let Ok(dev) = &dev
            && disk::Kind::of(dev) != disk::Kind::Disk
            && !roots.iter().any(|r| &r.dev == dev)
        {
            fail(format!("no entries from {}", o.root.as_deref().unwrap_or("the root")));
        }
        let args: Vec<String> = self::plugins().iter().flat_map(|p| p.arguments(&roots)).collect();
        if let (None, Ok(dev)) = (&screen, &dev) {
            menu::pick_item(&roots, dev, &menu::wanted(&o));
        }
        let ended = screen.as_mut().map(|s| menu::choose(s, &mut o, &mut roots, dev.as_deref().ok(), &args, key));
        dev = match ended {
            Some(menu::Ended::Chosen(c)) => break (o, roots, args, Some(c)),
            Some(menu::Ended::Came(d)) => Ok(d),
            // No menu to look behind: the rest of the wait here.
            _ => match menu::take_behind() {
                Some(b) => Ok(b.wait().unwrap_or_else(|e| fail(e))),
                None => break (o, roots, args, None),
            },
        };
        brought = Some(roots.into_iter().filter(|r| r.kind() != disk::Kind::Disk).collect());
    };
    psboot_core::firmware::release();
    let chosen = match (chosen, dev) {
        (Some(c), _) => c,
        (None, Err(e)) => fail(e),
        (None, Ok(dev)) => {
            LATE.store(o.hidden && !never_menu(&o), Ordering::Relaxed);
            if o.shell {
                mount(&dev).unwrap_or_else(|e| fail(format!("cannot mount {}: {e}", dev.display())));
                fail("psboot.shell is set; root is mounted on /mnt".to_string());
            }
            let (list, at) = picked_on(&dev, &menu::wanted(&o));
            menu::Chosen { dev, list, at, edited: None, look: None }
        }
    };
    if o.shell {
        fail("psboot.shell is set; root is mounted on /mnt".to_string());
    }
    boot_entry(&o, &roots, &args, chosen)
}

/// The hidden menu was not asked for as psboot started: a key held when the entry is about to start still shows it
/// ([`late_key_menu`]).
static LATE: AtomicBool = AtomicBool::new(false);

/// A keyboard that came after [`held`] looked (USB ones after a warm reboot, a Mac's seconds late) and a key held on
/// it: psboot again, with the boot menu.
fn late_key_menu() {
    if !LATE.load(Ordering::Relaxed) || !ui::key_down() {
        return;
    }
    log!("a key is held: the boot menu");
    fs::write(scratch::AGAIN, "").ok();
    stop();
    let mut args = std::env::args_os();
    let name = args.next().unwrap_or_else(|| "psboot".into());
    let e = Command::new("/proc/self/exe").arg0(name).args(args).exec();
    fail(format!("cannot start psboot again: {e}"))
}

/// Waits until the devices have [`SETTLED`], [`kexec_device_timeout`] at most: a kexec in the middle of a device's
/// start (a USB-C port's and the adapter behind it, the built-in keyboard's) leaves it half set up to the next
/// kernel, which may not bring it up then.
fn device_wait() {
    let most = kexec_device_timeout(psboot_core::option("kexec_device_timeout").as_deref());
    let end = Instant::now() + most;
    if !modules::settled(SETTLED) && !most.is_zero() {
        log!("devices are still coming: the kexec waits for them, {} s at most", most.as_secs());
    }
    while !modules::settled(SETTLED) && Instant::now() < end {
        sleep(Duration::from_millis(50));
    }
}

/// `psboot.kexec_device_timeout=` in seconds, else [`KEXEC_DEVICE_TIMEOUT`].
fn kexec_device_timeout(v: Option<&str>) -> Duration {
    v.and_then(|v| v.parse().ok()).map_or(KEXEC_DEVICE_TIMEOUT, Duration::from_secs)
}

/// Boots the entry chosen, on its root on /mnt.
fn boot_entry(o: &Opts, roots: &[Root], args: &[String], c: menu::Chosen) -> ! {
    bli::report(&c.list, &menu::item_ids(), &c.list[c.at]);
    launch(chosen(o, roots, args, c).unwrap_or_else(|e| failed_boot(e)))
}

/// What the entry chosen boots, its files fetched and read. An EFI program is started here: its error is why not.
fn chosen(o: &Opts, roots: &[Root], args: &[String], c: menu::Chosen) -> Result<Boot, String> {
    let (conf, e) = &c.list[c.at];
    let dev = c.dev;
    if e.program {
        let file = e.efi.as_deref().and_then(|f| bls::mounted().resolve(f));
        let Some(file) = file.as_deref().and_then(|f| f.strip_prefix(MNT).ok()) else {
            return Err(format!("EFI program of {} not found", conf.display()));
        };
        let (title, file) = (bls::title(conf, e), file.to_string_lossy());
        return Err(program::start(&title, &dev, Path::new(MNT), &file, &e.options.join(" ")));
    }
    if let Some(look) = &c.look {
        ui::logo_entry(look);
    }
    // Locked down, a UKI is verified whole below; a Type #1 entry's initrd and arguments are not.
    let from_disk = disk::Kind::of(&dev) == disk::Kind::Disk && e.uki_url.is_none();
    let trusted = c.edited.is_none() && from_disk && (!policy().locked || bls::mounted().uki_file(e).is_some());
    let e = &uki_url(e.clone())?;
    let (kernel, initrd, options, extra, stub) = match c.edited {
        Some((kernel, initrd, options)) => (kernel, initrd, options, vec![], Stub::entry(None)),
        None => {
            for p in plugins() {
                p.fetch(&dev, &bls::entry_files(e))?;
            }
            let uki = bls::mounted().uki_file(e);
            let image =
                uki.as_deref().map(|u| measure::staged(u, "uki.efi").map_err(|err| format!("{}: {err}", u.display())));
            let image = image.transpose()?;
            let read = &bls::Entry { file: image.clone().or_else(|| e.file.clone()), ..e.clone() };
            let (kernel, initrd, own) = match uki.as_deref().zip(image.as_deref()).filter(|_| policy().locked) {
                Some((u, i)) => signed(u, i, e.profile),
                None => {
                    bls::mounted().boot_files(conf, read, Path::new(psboot_core::SCRATCH)).map(|(k, i)| (k, i, None))
                }
            }?;
            let mut stub = Stub::entry(uki.zip(image).map(|(u, i)| (u, i, e.profile)));
            stub.sealed = own.is_some();
            stub.tree = devicetree(read)?;
            let (initrd, own) = stub.files(initrd, own.unwrap_or_else(|| bls::options(e)));
            let (options, extra) = if stub.sealed { (own, vec![]) } else { arguments(o, args, &dev, own) };
            (kernel, initrd, options, extra, stub)
        }
    };
    let spec = roots.iter().find(|r| r.dev == dev).map_or_else(|| dev.display().to_string(), |r| r.spec.clone());
    let (id, title) = (bls::mounted().entry_id(conf, e), bls::title(conf, e));
    Ok(Boot { spec, id, title, dev, kernel, initrd, options, extra, file: conf.clone(), trusted, stub })
}

/// The entry's own DeviceTree for the next kernel, as systemd-boot installs one: its `devicetree`, which must
/// be there, else its UKI's .dtb. Only arm64 kernels take one, through kexec_load, which lockdown refuses.
fn devicetree(e: &bls::Entry) -> Result<Option<Vec<u8>>, String> {
    let taken = cfg!(target_arch = "aarch64") && !policy().locked;
    let tree = match (&e.devicetree, bls::mounted().uki_file(e)) {
        (Some(_), _) if !taken => {
            log!("the entry's devicetree is left out: only arm64 kernels take one, and not when locked down");
            None
        }
        (Some(p), _) => {
            let file = bls::mounted().resolve(p).ok_or_else(|| io::Error::other("not found"));
            let tree = file.and_then(|f| psboot_core::read_file(f, psboot_core::uki::DTB_MAX));
            Some(tree.map_err(|err| format!("devicetree {p}: {err}"))?)
        }
        (None, Some(u)) if taken => psboot_core::uki::dtb(&u, e.profile, psboot_core::chid::Machine::this())
            .unwrap_or_else(|err| {
                log!("{}: its DeviceTree: {err}; booting with the firmware's", u.display());
                None
            }),
        _ => None,
    };
    if tree.is_some() && !e.overlays.is_empty() {
        log!("the entry's devicetree-overlay is left out: psboot does not apply overlays");
    }
    Ok(tree)
}

/// An entry's `uki-url` fetched to a file, which it then boots.
fn uki_url(e: bls::Entry) -> Result<bls::Entry, String> {
    let Some(url) = e.uki_url.clone() else { return Ok(e) };
    #[cfg(feature = "net")]
    {
        let to = Path::new(psboot_core::SCRATCH).join("uki-url.efi");
        log!("fetching {url}");
        network::fetch(&url, &to)?;
        Ok(bls::Entry { file: Some(to), ..e })
    }
    #[cfg(not(feature = "net"))]
    Err(format!("{url}: psboot is built without the network"))
}

/// A UKI as the firmware starts one under Secure Boot: its kernel and initrd when a Secure Boot key signed it,
/// and its own command line when it has one, which systemd-stub then takes in place of the entry's options.
fn signed(uki: &Path, image: &Path, profile: u32) -> Result<(PathBuf, PathBuf, Option<Vec<String>>), String> {
    let at = |e: io::Error| format!("{}: {e}", uki.display());
    // Read once: what is checked is what boots.
    let b = psboot_core::open_file(image, 0).and_then(|f| psboot_core::read_all(f, psboot_core::room())).map_err(at)?;
    psboot_sig::pe::verify(&b)
        .and_then(|()| psboot_sig::sbat::verify(&b))
        .map_err(|e| format!("Secure Boot refused {}: {e}", uki.display()))?;
    let mut f = io::Cursor::new(&b);
    let own = psboot_core::uki::info_at(&mut f, profile).map_err(at)?.cmdline;
    let (kernel, initrd) = psboot_core::uki::split_at(&mut f, Path::new(psboot_core::SCRATCH), profile).map_err(at)?;
    Ok((kernel, initrd, (!own.is_empty()).then(|| own.split_whitespace().map(String::from).collect())))
}

/// Boots `b`: the plugins change it, one may boot it its own way, else it is kexec'd.
pub(crate) fn launch(mut b: Boot) -> ! {
    bli::forget_counted();
    if let Some(a) = b.stub.before(&b.dev, &b.file) {
        add(&mut b.options, [a.clone()]);
        b.extra.push(a);
    }
    let more = bli::one_shot_args().to_vec();
    each(|p| p.prepare(&mut b));
    add(&mut b.options, more);
    log!("booting {}", b.title);
    if !b.extra.is_empty() {
        log!("extra kernel arguments: {}", b.extra.join(" "));
    }
    each(|p| p.boot(&b));
    exec_boot(&b, &b.kernel, &b.initrd, &b.options.join(" "))
}

/// Kexecs `b` as these files, which a plugin may have made of its own.
pub(crate) fn exec_boot(b: &Boot, kernel: &Path, initrd: &Path, cmdline: &str) -> ! {
    // Not through a shim, whose U-Boot starts the entry's kernel only later.
    let own = kernel == b.kernel;
    let staged =
        |f: &Path, name| measure::staged(f, name).unwrap_or_else(|e| failed_boot(format!("{}: {e}", f.display())));
    let (loaded, initrd) = (staged(kernel, "staged-kernel"), staged(initrd, "staged-initrd"));
    let loaded = checked(b, loaded);
    let measured = || b.stub.loaded(&loaded, &initrd, cmdline);
    let before = || {
        late_key_menu();
        device_wait();
        stop();
        if own {
            bli::exec_time();
        }
    };
    let let_go = std::cell::Cell::new(false);
    let last = || {
        let_go.set(true);
        each(|p| p.kexec())
    };
    let err = kexec::exec(&loaded, &initrd, cmdline, b.stub.tree.as_deref(), &measured, &before, &last).unwrap_err();
    // What a plugin let go of for the kexec (a Mac's USB-C ports) no menu has again.
    if let_go.get() {
        let because = "the plugins let go of the machine for the kexec";
        restart(format!("kexec failed for {}: {err}", b.file.display()), because);
    }
    let unsigned = matches!(
        err.raw_os_error(),
        Some(libc::EPERM | libc::EKEYREJECTED | libc::ENOKEY | libc::EBADMSG | libc::ENODATA)
    );
    if unsigned && policy().locked {
        failed_boot(format!(
            "kexec refused {} ({err}): the kernel is locked down (Secure Boot) and loads only kernels signed by \
             a key it trusts: built in, in the firmware's db, or in shim's MOK list",
            kernel.display()
        ));
    }
    failed_boot(format!("kexec failed for {}: {err}", b.file.display()))
}

/// `kernel` as kexec is to load it. Under Secure Boot a kernel that could not be locked down checks no signature,
/// so psboot checks it as the firmware would, and kexec loads the copy checked; a UKI was checked whole already.
fn checked(b: &Boot, kernel: PathBuf) -> PathBuf {
    if !policy().locked || b.stub.is_uki() || kexec::kernel_locked_down() {
        return kernel;
    }
    let refused = |e: String| -> ! { failed_boot(format!("Secure Boot refused {}: {e}", kernel.display())) };
    let read = psboot_core::open_file(&kernel, 0).and_then(|f| psboot_core::read_all(f, psboot_core::room()));
    let image = read.unwrap_or_else(|e| refused(e.to_string()));
    if let Err(e) = psboot_sig::pe::verify(&image) {
        refused(format!("{e} (the kernel is not locked down: psboot checks what it boots)"));
    }
    let to = Path::new(psboot_core::SCRATCH).join("checked-kernel");
    fs::create_dir_all(psboot_core::SCRATCH)
        .and_then(|()| fs::write(&to, &image))
        .unwrap_or_else(|e| refused(e.to_string()));
    to
}

/// The archive `initrd` over `root`. It is unpacked whole in `staged` first, a new directory on `root`'s file system,
/// so that one that does not unpack (no archive, no memory left for it) leaves `root` as it was; then its files are
/// moved over `root`'s.
#[cfg_attr(not(feature = "plugins"), allow(dead_code))]
fn unpack_over(initrd: &Path, root: &Path, staged: &Path) -> io::Result<()> {
    let _ = fs::remove_dir_all(staged);
    let moved = fs::create_dir_all(staged)
        .and_then(|()| psboot_core::cpio::unpack_file(initrd, staged))
        .and_then(|()| move_over(staged, root, false))
        .and_then(|()| move_over(staged, root, true));
    let _ = fs::remove_dir_all(staged);
    moved
}

/// Moves what is in `from` over what is in `to` when `go`, else only says whether all of it can go there. A
/// directory goes into the one there, through `to`'s own links as an unpack there would; a file or a link takes
/// the place of one.
fn move_over(from: &Path, to: &Path, go: bool) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let refused = |at: &Path, why: &str| io::Error::other(format!("{}: {why}", at.display()));
    let one_fs = fs::metadata(from)?.dev() == fs::metadata(to)?.dev();
    for e in fs::read_dir(from)? {
        let e = e?;
        let (src, dst) = (e.path(), to.join(e.file_name()));
        match (e.file_type()?.is_dir(), fs::symlink_metadata(&dst).ok()) {
            (true, Some(_)) if dst.is_dir() => move_over(&src, &dst, go)?,
            (true, Some(_)) => return Err(refused(&dst, "not a directory")),
            (false, Some(there)) if there.is_dir() => return Err(refused(&dst, "a directory")),
            _ if !one_fs => return Err(refused(&dst, "on another file system")),
            _ if go => fs::rename(&src, &dst)?,
            _ => {}
        }
    }
    Ok(())
}

/// Boots the archive `initrd` on the kernel that runs, without kexec: its files over psboot's initramfs, then its
/// /init as the first process, with no mount of psboot's but /dev, /proc and /sys. psboot is that process, or the
/// one that started psboot said in PSBOOT_SWITCH which exit status has it start /init in its own place (psboot-build's
/// /init does). Returns why not.
pub(crate) fn switch(title: &str, initrd: &Path) -> String {
    let code: Option<i32> = std::env::var("PSBOOT_SWITCH").ok().and_then(|c| c.parse().ok());
    if std::process::id() != 1 && code.is_none() {
        return "psboot's kernel runs only what psboot is the first process of, or its /init's PSBOOT_SWITCH".into();
    }
    log!("booting {title} on psboot's kernel");
    late_key_menu();
    let measured = match measure::switched(initrd) {
        Ok(m) => m,
        Err(e) => return format!("{}: {e}", initrd.display()),
    };
    if let Err(e) = unpack_over(&measured, Path::new("/"), Path::new(scratch::SWITCH)) {
        return format!("{}: {e}", initrd.display());
    }
    let _ = fs::remove_file(initrd);
    let _ = fs::remove_file(measured);
    stop();
    let mounts = fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    let mut points: Vec<&str> = mounts.lines().filter_map(|l| l.split(' ').nth(4)).collect();
    let kept =
        |p: &str| p == "/" || ["/dev", "/proc", "/sys"].iter().any(|k| p == *k || p.starts_with(&format!("{k}/")));
    points.retain(|p| !kept(p));
    // Mounts under others first.
    points.sort_by_key(|p| std::cmp::Reverse(p.len()));
    for p in points {
        let _ = std::ffi::CString::new(p).map(|c| unsafe { libc::umount2(c.as_ptr(), libc::MNT_DETACH) });
    }
    unsafe { libc::sync() };
    if let Some(c) = code.filter(|_| std::process::id() != 1) {
        exit(c);
    }
    let e = Command::new("/init").exec();
    failed_boot(format!("/init: {e}"))
}

/// The entry did not start, for `why`: back to the menu, or the restart loader.conf's reboot-on-error asks
/// for, after 5 s as systemd-boot's.
fn failed_boot(why: String) -> ! {
    fs::write(scratch::AGAIN, "").ok();
    if !bli::restart_on_error() {
        fail(why);
    }
    restart(why, "loader.conf: reboot-on-error")
}

/// Restarts the machine after 5 s, with `why` and `because` on the console until then.
fn restart(why: String, because: &str) -> ! {
    ui::quiet(false);
    log!("{why}");
    log!("restarting in 5s ({because})");
    sleep(Duration::from_secs(5));
    fail(power(Power::Restart))
}

/// Read-only, its journal replayed; without that on a read-only device (LVM, LUKS), which cannot, and when the
/// system hibernated ([`disk::hibernated`]).
pub(crate) fn mount(dev: &Path) -> io::Result<()> {
    disk::mount(dev, libc::MS_RDONLY).or_else(|_| disk::peek(dev))
}

/// `more` at the end of the kernel's arguments in `options`: before a `--`, after which they are init's.
fn add(options: &mut Vec<String>, more: impl IntoIterator<Item = String>) {
    let at = options.iter().position(|a| a == "--").unwrap_or(options.len());
    options.splice(at..at, more);
}

/// The entry's kernel arguments, and after them the extra ones: from the boot
/// loader's command line, the plugins' `args`, and root= if none.
pub(crate) fn arguments(o: &Opts, args: &[String], dev: &Path, mut options: Vec<String>) -> (Vec<String>, Vec<String>) {
    let key = psboot_core::config::key;
    let given = |a: &String| o.pass.iter().any(|x| key(x) == key(a));
    let mut extra = vec![];
    for a in o.pass.iter().chain(args.iter().filter(|a| !given(a))) {
        if !options.contains(a) && !extra.contains(a) {
            extra.push(a.clone());
        }
    }
    if !options.iter().chain(&extra).any(|a| a.starts_with("root=")) {
        extra.extend(disk::gpt_auto_root(dev));
    }
    add(&mut options, extra.iter().cloned());
    (options, extra)
}

/// PsbootOptionsOneShot's words ([`bli`]): psboot's join its command line for this boot, so the options and the
/// plugins see them; returns the others, kernel arguments for the entry booted: locked down, none.
pub(crate) fn one_shot(args: &str) -> Vec<String> {
    log!("{} for this boot: {args}", psboot_core::efivar::OPTIONS_ONE_SHOT);
    let key = psboot_core::config::key;
    let (mine, more): (Vec<&str>, Vec<&str>) = args.split_whitespace().partition(|a| own(key(a)).is_some());
    mine.into_iter().for_each(psboot_core::config::once);
    let more: Vec<String> = more.into_iter().map(String::from).collect();
    if !policy().extra_args && !more.is_empty() {
        log!("Secure Boot: {} left out", more.join(" "));
        return vec![];
    }
    more
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policies() {
        let p = |locked, editor| {
            let p = Policy::new(locked, editor);
            (p.edit, p.console, p.shell, p.extra_args, p.typed_boot)
        };
        assert_eq!(p(false, true), (true, true, true, true, true));
        assert_eq!(p(false, false), (false, false, true, true, true));
        assert_eq!(p(true, true), (false, false, false, false, false), "locked down: no command line");
        assert_eq!(p(true, false), (false, false, false, false, false));
    }

    #[test]
    fn the_stubs_words_are_not_passed_on() {
        let added = Some("lockdown=integrity");
        assert_eq!(stub_added("lockdown=integrity quiet psboot.menu=5", added), 1);
        // A UKI's own .cmdline has it, not first, or it is the only one: the stub added nothing.
        assert_eq!(stub_added("quiet lockdown=integrity", added), 0);
        assert_eq!(stub_added("lockdown=integrity quiet", None), 0);
        assert_eq!(stub_added("lockdown=integrity quiet", Some("")), 0);
        assert_eq!(stub_added("lockdown=integrity", Some("lockdown=integrity nr_cpus=1")), 0);
        let both = Some("lockdown=integrity nr_cpus=1");
        assert_eq!(stub_added("lockdown=integrity nr_cpus=1 quiet nr_cpus=1", both), 2);
        assert_eq!(stub_added("nr_cpus=1 quiet", Some("nr_cpus=1")), 1);
    }

    #[test]
    fn the_kexec_device_timeout_as_the_option_says() {
        assert_eq!(kexec_device_timeout(None), Duration::from_secs(3));
        assert_eq!(kexec_device_timeout(Some("10")), Duration::from_secs(10));
        assert_eq!(kexec_device_timeout(Some("0")), Duration::ZERO);
        assert_eq!(kexec_device_timeout(Some("x")), Duration::from_secs(3));
    }

    #[test]
    fn a_users_nr_cpus_is_passed_on_when_the_stub_names_its_own() {
        let arm = cfg!(target_arch = "aarch64");
        assert!(!unnamed_one_cpu("lockdown=integrity nr_cpus=1 quiet nr_cpus=1", 2));
        assert!(!unnamed_one_cpu("nr_cpus=1 quiet", 1));
        // A stub that does not name it: on arm64 each nr_cpus=1 is dropped.
        assert_eq!(unnamed_one_cpu("quiet nr_cpus=1", 0), arm);
        assert_eq!(unnamed_one_cpu("lockdown=integrity quiet nr_cpus=1", 1), arm);
    }

    #[test]
    fn the_power_button_waits_for_what_runs() {
        let mut j = Jobs { running: vec![], next: 0, off: false };
        let n = j.add(Arc::new(|| {}));
        assert!(!j.ended(n) && j.pressed().is_none(), "nothing runs: it shuts down at once");
        let asked = Arc::new(AtomicBool::new(false));
        let a = asked.clone();
        let (one, two) = (j.add(Arc::new(move || a.store(true, Ordering::Relaxed))), j.add(Arc::new(|| {})));
        let stops = j.pressed().unwrap();
        stops.iter().for_each(|stop| stop());
        assert!(stops.len() == 2 && asked.load(Ordering::Relaxed));
        assert!(j.pressed().is_some_and(|again| again.is_empty()), "pressed again: asked once");
        assert!(!j.ended(one) && j.ended(two), "it shuts down when the last has ended");
    }

    #[test]
    fn extra_arguments_stay_the_kernels() {
        let s = |w: &[&str]| w.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        let o = Opts { pass: s(&["quiet", "root=/dev/x"]), ..Default::default() };
        let (options, extra) = arguments(&o, &s(&["a=1", "quiet"]), Path::new("/"), s(&["ro", "--", "single"]));
        assert_eq!(extra, ["quiet", "root=/dev/x", "a=1"]);
        assert_eq!(options, ["ro", "quiet", "root=/dev/x", "a=1", "--", "single"]);
        let mut options = s(&["ro"]);
        add(&mut options, s(&["psboot.counted=u:/x"]));
        assert_eq!(options, ["ro", "psboot.counted=u:/x"]);
    }

    /// [`wait_for`]'s loop on a clock of its own, 100 ms a pause, `found` saying what a look at a time finds and
    /// `settled` whether the devices settled then (none: no `early`): the root, when it ended, and each look's
    /// time and whether a root without entries would do.
    fn waited(
        s: &mut Search,
        t0: Instant,
        by: Duration,
        found: impl Fn(Duration, bool) -> Option<PathBuf>,
        settled: Option<&dyn Fn(Duration) -> bool>,
    ) -> (Option<PathBuf>, Duration, Vec<(Duration, bool)>) {
        let (mut now, mut looks) = (t0, vec![]);
        while !s.looked_after(by) {
            let at = now - t0;
            let look = |unlisted| {
                looks.push((at, unlisted));
                found(at, unlisted)
            };
            match s.step(now, vec![], look) {
                Step::Looked(Some(dev)) => return (Some(dev), at, looks),
                Step::Looked(None) => {}
                Step::Later if settled.is_some_and(|f| f(at)) => {
                    if !s.settle(now) {
                        return (None, at, looks);
                    }
                }
                Step::Later => now += Duration::from_millis(100),
                Step::Over => return (None, at, looks),
            }
        }
        (None, now - t0, looks)
    }

    const S: fn(u64) -> Duration = Duration::from_secs;
    const MS: fn(u64) -> Duration = Duration::from_millis;

    #[test]
    fn the_root_at_once() {
        let t0 = Instant::now();
        let mut s = Search::new(ROOT_WAIT, t0);
        let (dev, at, looks) =
            waited(&mut s, t0, first_wait(ROOT_WAIT, true), |_, _| Some("/dev/vda2".into()), Some(&|_| true));
        assert_eq!((dev, at, looks), (Some("/dev/vda2".into()), S(0), vec![(S(0), false)]));
    }

    #[test]
    fn the_menu_once_the_devices_settled() {
        let t0 = Instant::now();
        // Settled from the start: one look more, which takes a root without entries, then the menu.
        let mut s = Search::new(ROOT_WAIT, t0);
        let (dev, at, looks) = waited(&mut s, t0, first_wait(ROOT_WAIT, true), |_, _| None, Some(&|_| true));
        assert_eq!((dev, at, looks), (None, S(0), vec![(S(0), false), (S(0), true)]));
        let mut s = Search::new(ROOT_WAIT, t0);
        let unlisted = |_, u: bool| u.then(|| PathBuf::from("/dev/unlisted"));
        let (dev, at, _) = waited(&mut s, t0, first_wait(ROOT_WAIT, true), unlisted, Some(&|_| true));
        assert_eq!((dev, at), (Some("/dev/unlisted".into()), S(0)));
        // Settled at 1.5 s: looked for each second until then, the menu then.
        let mut s = Search::new(ROOT_WAIT, t0);
        let (dev, at, looks) = waited(&mut s, t0, first_wait(ROOT_WAIT, true), |_, _| None, Some(&|at| at >= MS(1500)));
        assert_eq!((dev, at), (None, MS(1500)));
        assert_eq!(looks, [(S(0), false), (S(1), false), (MS(1500), true)]);
        // Behind the menu a second after that look.
        assert_eq!(s.step(t0 + MS(2000), vec![], |_| None), Step::Later);
        assert_eq!(
            s.step(t0 + MS(2600), vec![], |u| u.then(|| "/dev/sda1".into())),
            Step::Looked(Some("/dev/sda1".into()))
        );
        // Never settled: MENU_AFTER at most.
        let mut s = Search::new(ROOT_WAIT, t0);
        let (dev, at, _) = waited(&mut s, t0, first_wait(ROOT_WAIT, true), |_, _| None, Some(&|_| false));
        assert_eq!((dev, at), (None, MENU_AFTER));
    }

    #[test]
    fn the_root_behind_the_menu() {
        let t0 = Instant::now();
        let mut s = Search::new(ROOT_WAIT, t0);
        // Once a second until the menu, the devices never settled.
        let (dev, at, looks) = waited(&mut s, t0, first_wait(ROOT_WAIT, true), |_, _| None, None);
        assert_eq!((dev, at), (None, MENU_AFTER));
        let wanted: Vec<_> = (0..=3).map(|n| (S(n), false)).collect();
        assert_eq!(looks, wanted);
        // The menu's seconds: not before one has gone by, then the root that came.
        let at = |ms| t0 + Duration::from_millis(ms);
        let tick = |s: &mut Search, ms| s.step(at(ms), vec![], |_| (ms >= 6000).then(|| PathBuf::from("/dev/sda1")));
        assert_eq!(tick(&mut s, 3500), Step::Later);
        assert_eq!(tick(&mut s, 4100), Step::Looked(None));
        assert_eq!(tick(&mut s, 5100), Step::Looked(None));
        assert_eq!(tick(&mut s, 6100), Step::Looked(Some("/dev/sda1".into())));
        // A block device that came is looked at before the second is over.
        let mut s = Search::new(ROOT_WAIT, t0);
        let sda = || vec!["sda".into()];
        assert_eq!(s.step(t0, sda(), |_| None), Step::Looked(None));
        assert_eq!(s.step(at(300), sda(), |_| None), Step::Later);
        assert_eq!(s.step(at(300), vec!["sda".into(), "sda1".into()], |_| None), Step::Looked(None));
    }

    #[test]
    fn no_root_in_the_wait() {
        let t0 = Instant::now();
        let mut s = Search::new(ROOT_WAIT, t0);
        waited(&mut s, t0, first_wait(ROOT_WAIT, true), |_, _| None, None);
        // Behind the menu each second to the end: then over, with no look more.
        for n in 4..30 {
            assert_eq!(s.step(t0 + S(n), vec![], |_| None), Step::Looked(None), "{n}s");
        }
        assert_eq!(s.step(t0 + S(30), vec![], |_| panic!("looked after the wait")), Step::Over);
        assert!(s.over(t0 + S(30)) && !s.over(t0 + S(29)));
        // Without a menu the whole wait here, as before.
        let mut s = Search::new(ROOT_WAIT, t0);
        let (dev, at, looks) = waited(&mut s, t0, first_wait(ROOT_WAIT, false), |_, _| None, None);
        assert_eq!((dev, at, looks.len()), (None, ROOT_WAIT, 30));
    }

    #[test]
    fn a_wait_shorter_than_the_menus() {
        // psboot.wait=2: the whole wait before the menu, a root without entries in its last second.
        let (t0, wait) = (Instant::now(), S(2));
        assert_eq!(first_wait(wait, true), wait);
        let mut s = Search::new(wait, t0);
        let (dev, at, looks) = waited(&mut s, t0, first_wait(wait, true), |_, _| None, None);
        assert_eq!((dev, at, looks), (None, wait, vec![(S(0), false), (S(1), true)]));
        assert!(s.over(t0 + at));
        // psboot.wait=0: one look.
        let mut s = Search::new(S(0), t0);
        let (dev, _, looks) = waited(&mut s, t0, first_wait(S(0), true), |_, _| None, None);
        assert_eq!((dev, looks), (None, vec![(S(0), true)]));
    }

    #[test]
    fn a_root_without_entries_after_a_while() {
        // One with entries comes at 7 s; the one without is there all along, and does from 5 s.
        let t0 = Instant::now();
        let found = |at: Duration, unlisted: bool| match (at >= S(7), unlisted) {
            (true, _) => Some(PathBuf::from("/dev/listed")),
            (false, true) => Some(PathBuf::from("/dev/unlisted")),
            (false, false) => None,
        };
        // With a menu, the devices never settled: behind it.
        let mut s = Search::new(ROOT_WAIT, t0);
        assert_eq!(waited(&mut s, t0, first_wait(ROOT_WAIT, true), found, None).0, None);
        assert_eq!(s.step(t0 + S(4), vec![], |u| found(S(4), u)), Step::Looked(None));
        assert_eq!(s.step(t0 + S(5), vec![], |u| found(S(5), u)), Step::Looked(Some("/dev/unlisted".into())));
        let mut s = Search::new(ROOT_WAIT, t0);
        let (dev, at, _) = waited(&mut s, t0, ROOT_WAIT, found, None);
        assert_eq!((dev, at), (Some("/dev/unlisted".into()), UNLISTED_WAIT), "without a menu");
    }

    #[test]
    fn a_passphrase_once_the_devices_settled() {
        let t0 = Instant::now();
        let mut s = Search::new(ROOT_WAIT, t0);
        assert!(!s.asks(t0, false) && s.asks(t0, true), "not while disks still come");
        assert!(!s.asks(t0 + S(2), false) && s.asks(t0 + MENU_AFTER, false), "they never settle");
        s.asked = true;
        assert!(!s.asks(t0 + S(9), true), "once");
        // A wait too short for that: at its last look.
        assert!(Search::new(S(0), t0).asks(t0, false));
        assert!(!Search::new(S(2), t0).asks(t0, false) && Search::new(S(2), t0).asks(t0 + S(1), false));
    }

    #[test]
    fn an_initrd_that_does_not_unpack_leaves_the_root() {
        use psboot_core::cpio::{Entry, FILE, write};
        let d = std::env::temp_dir().join(format!("psboot-switch-{}", std::process::id()));
        let (root, initrd, staged) = (d.join("root"), d.join("initrd"), d.join("root/staged"));
        fs::create_dir_all(root.join("usr/lib")).unwrap();
        std::os::unix::fs::symlink("usr/lib", root.join("lib")).unwrap();
        fs::write(root.join("init"), "old").unwrap();
        let file = |name, data| Entry::new(name, FILE | 0o755, data);
        // What is no archive after its first file, and a file where the root has a directory.
        let mut cut = write([file("init", b"new")]).unwrap();
        cut.extend([b'x'; 128]);
        for bad in [cut, write([file("init", b"new"), file("usr", b"")]).unwrap()] {
            fs::write(&initrd, bad).unwrap();
            assert!(unpack_over(&initrd, &root, &staged).is_err());
            assert_eq!(fs::read(root.join("init")).unwrap(), b"old");
            assert!(!staged.exists());
        }
        fs::write(&initrd, write([file("init", b"new"), file("lib/m", b"m"), file("etc/x", b"x")]).unwrap()).unwrap();
        unpack_over(&initrd, &root, &staged).unwrap();
        let read = |f: &str| fs::read(root.join(f)).unwrap();
        assert_eq!((read("init"), read("usr/lib/m"), read("etc/x")), (b"new".to_vec(), b"m".to_vec(), b"x".to_vec()));
        assert!(!staged.exists());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn one_shot_words() {
        let more = one_shot("psboot.hop=0 quiet psboot.uefi=0 loglevel=7");
        if policy().extra_args {
            assert_eq!(more, ["quiet", "loglevel=7"]);
        }
        let line = psboot_core::config::once_words().join(" ");
        assert_eq!(line, "psboot.hop=0 psboot.uefi=0");
        // Locked down, the kernel's own words win.
        let kernel = psboot_core::kernel_cmdline();
        match policy().locked {
            true => assert!(cmdline().starts_with(&line) && cmdline().ends_with(&kernel)),
            false => assert!(cmdline().starts_with(&kernel) && cmdline().ends_with(&line)),
        }
        assert_eq!(psboot_core::option("uefi").as_deref(), Some("0"));
    }
}
