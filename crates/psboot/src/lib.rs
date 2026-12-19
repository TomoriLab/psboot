//! A kexec boot loader: finds the roots and their BLS entries, shows a menu when there is a screen, kexecs
//! into the entry picked. Everything else, a machine's needs too, is a [`Plugin`].
mod bli;
#[cfg(feature = "bt")]
mod bluetooth;
mod boot;
#[cfg(feature = "commands")]
mod commands;
#[cfg(any(feature = "bt", feature = "wifi"))]
mod connection;
mod firmware;
#[cfg(feature = "handoff")]
mod handoff;
mod host;
#[cfg(any(feature = "install", feature = "live"))]
pub mod install;
mod kernel;
mod keys;
#[cfg(feature = "live")]
mod live;
mod measure;
mod menu;
#[cfg(feature = "net")]
mod network;
mod opts;
#[cfg(feature = "plugins")]
mod plugins;
mod power;
mod program;
#[cfg(feature = "remote")]
mod remote;
mod scratch;
mod search;
#[cfg(feature = "plugins")]
mod so;
#[cfg(any(feature = "install", feature = "live"))]
mod stores;
mod stub;
mod themes;
mod typed;
#[cfg(feature = "uefi")]
mod uefi;
#[cfg(any(feature = "luks", feature = "lvm"))]
mod volumes;
#[cfg(feature = "wifi")]
mod wifi;

pub use boot::Boot;
pub(crate) use boot::{Files, arguments, entry_on, failed_boot, mount};
use boot::{LATE, boot_entry, picked_on};
#[cfg(any(feature = "bt", feature = "net"))]
pub(crate) use host::has_modules;
pub use host::{Picked, Place, Plugin, Submenu, Systems, builtin, stop};
use host::{SETUP, each};
pub(crate) use host::{load_modules, plugins, title, uefi_stand_in};
pub use opts::Opts;
#[cfg(any(feature = "net", feature = "handoff"))]
pub(crate) use opts::signed_option;
pub(crate) use opts::{Want, one_shot, opts, policy};
pub(crate) use power::reboot;
pub use power::{Power, power};
use power::{PowerMenu, power_button};
pub use psboot_core::{MNT, bls, cmdline, disk, kexec, log, modules, name, set_name};
pub use psboot_ui as ui;
pub use search::find_root;
pub(crate) use search::{Behind, Step};
use search::{default_root, scan};

use disk::Root;
use std::fs;
use std::path::Path;
use std::process::exit;
use std::sync::atomic::Ordering;

pub fn fail(msg: impl std::fmt::Display) -> ! {
    ui::quiet(false);
    log!("{msg}");
    // When it is init, its end panics the kernel, which does not wait for the console.
    unsafe { libc::tcdrain(1) };
    exit(1)
}

/// This psboot's version, as its UKI's .psbver says it: the crate's, with BUILD where it was built with BUILD=
/// (build/psboot.sh).
pub(crate) fn version() -> String {
    let build = option_env!("PSBOOT_BUILD_ID").or(option_env!("BUILD"));
    psboot_core::uki::version(env!("CARGO_PKG_VERSION"), build.unwrap_or_default())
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
            let look = menu::look_of(&roots, &dev, &list, at);
            menu::Chosen { dev, list, at, edited: None, look }
        }
    };
    if o.shell {
        fail("psboot.shell is set; root is mounted on /mnt".to_string());
    }
    boot_entry(&o, &roots, &args, chosen)
}
