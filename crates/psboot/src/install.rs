//! "Install Linux…" in the Advanced menu, when the platform's psboot has an installer ([`Installer`], which a
//! plugin hands over by [`crate::Plugin::installer`], or psboot-install where its build put it and its config in the
//! initramfs, [`free`]): the image, the drive, the file system and bootc's backend are chosen here, then the
//! installer installs it in the psboot that is running, erasing the drive, or in a new partition of the size chosen
//! in its free space. With the installer's store command, an image from the network may be saved instead, in the
//! image store on a USB drive's partition picked here, as "Try Linux…" saves the images it boots. "Remove Linux…"
//! deletes a partition psboot-install made, and "Update psboot…" has it put psboot's new boot files on the partition
//! psboot was started from ([`update`]). psboot reads image stores read-only and the catalog into memory; what
//! writes is the installer, started once the drive's erasing, the new partition, what is saved where or what is
//! deleted is agreed to.
#![cfg_attr(not(feature = "install"), allow(dead_code, unused_imports))]
pub(crate) use crate::stores::Layout;
use crate::stores::{part_node, stores_on};
use crate::{Picked, Place, Plugin, log, policy, title, ui};
use psboot_blk::gpt;
use psboot_core::home;
use psboot_images::catalog::{self, List};
use psboot_images::installer::{self, Said};
use psboot_images::oci::Platform;
use psboot_images::settings::{self, Backend, FILESYSTEMS, Filesystem};
use psboot_images::store::{self as layout, DIR};
use std::io::{BufRead, BufReader, Read};
use std::process::Child;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub use psboot_blk::drives::Drive;
pub use psboot_blk::free::Room;

/// A platform's installer, in its psboot.
pub trait Installer: Sync {
    /// The catalog's list of the images it installs: "ps5".
    fn list(&self) -> &'static str;
    /// How to have an image without the network.
    fn store_how(&self) -> &'static str;
    /// Of `drives`, the ones it installs to.
    fn targets(&self, drives: &[Drive]) -> Vec<Target>;
    /// Why `drive` is none of [`Installer::targets`], for the screens to say so; None, the default, says nothing of
    /// it.
    fn not_target(&self, drive: &Drive) -> Option<String> {
        let _ = drive;
        None
    }
    /// The file systems it offers, its default first.
    fn filesystems(&self) -> Vec<&'static Filesystem> {
        FILESYSTEMS.to_vec()
    }
    /// The bootc backends it has for a root of `fs` on `drive`, its default first, each with why it is not offered
    /// there, where it is not; `esp` is the partition psboot was started from.
    fn backends(&self, fs: &Filesystem, drive: &Drive, esp: Option<&str>) -> Vec<(Backend, Option<String>)> {
        let _ = (fs, drive, esp);
        Backend::ALL.map(|b| (b, None)).to_vec()
    }
    /// Starts an install by `settings` (psboot_images::settings' lines), on psboot's network interface `net` when it
    /// has one: its log comes on the child's stdout and stderr, and it exits 0 once installed.
    fn start(&self, settings: &str, net: Option<&str>) -> Result<Child, String>;
    /// The running install or store stops at its next safe point.
    fn cancel(&self);
    /// Whether it has a store command ([`Installer::store`]); without one, nothing is saved on a drive.
    fn stores(&self) -> bool {
        false
    }
    /// Of `drives`, the ones it stores images on: USB drives. Its store command checks its own rules when it starts.
    fn store_drives(&self, drives: &[Drive]) -> Vec<String> {
        drives.iter().filter(|d| d.usb).map(|d| d.name.clone()).collect()
    }
    /// Starts storing `image`, as the catalog names it, with the runtime the catalog names, in the image store
    /// (psboot/images/) on the partition `dev`, and the image's live files beside it when `live`, on psboot's network:
    /// its log as [`Installer::start`]'s, and it writes nothing else on that drive.
    fn store(&self, image: &str, dev: &str, live: bool) -> Result<Child, String> {
        let _ = (image, dev, live);
        Err("the installer has no store command".into())
    }
    /// Where a new partition for the system goes on `drive`, for an installer that installs in a drive's free space
    /// rather than erasing it: None, the default, for one that erases the drive.
    fn room(&self, drive: &Drive) -> Option<Room> {
        let _ = drive;
        None
    }
    /// Whether it removes a system it installed in free space ([`Installer::remove`]).
    fn removes(&self) -> bool {
        false
    }
    /// Starts deleting partition `n` of `drive` (the kernel's name), which it made and named `name`, and its boot
    /// entries on `esp`, the partition psboot was started from: its log as [`Installer::start`]'s.
    fn remove(&self, drive: &str, n: u32, name: &str, esp: Option<&str>) -> Result<Child, String> {
        let _ = (drive, n, name, esp);
        Err("the installer removes nothing".into())
    }
    /// What is wrong with `drive`'s partition table that [`Installer::repair`] puts right, as a sentence without its
    /// full stop; None, the default, where nothing is.
    fn damaged(&self, drive: &Drive) -> Option<String> {
        let _ = drive;
        None
    }
    /// Starts the repair of the partition table of `drive` (the kernel's name), which writes nothing else: its log
    /// as [`Installer::start`]'s.
    fn repair(&self, drive: &str) -> Result<Child, String> {
        let _ = drive;
        Err("the installer repairs nothing".into())
    }
    /// The host it updates psboot's own boot files from ([`Installer::update`]); None, the default, for one that
    /// does not.
    fn updates_from(&self) -> Option<&str> {
        None
    }
    /// Starts updating psboot's boot files on `esp`, the partition psboot was started from, on psboot's network; with
    /// `check`, only saying what would change: its log as [`Installer::start`]'s, its lines as psboot-install update
    /// prints them.
    fn update(&self, esp: &str, check: bool, net: Option<&str>) -> Result<Child, String> {
        let _ = (esp, check, net);
        Err("the installer updates nothing".into())
    }
}

/// A drive an [`Installer`] installs to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Target {
    /// The kernel's name.
    pub drive: String,
    /// What the platform calls it: "USB drive".
    pub what: String,
    /// The settings' lines that name it.
    pub settings: String,
    /// It may be the drive psboot was started from.
    pub running: bool,
}

const ITEM: &str = "Install Linux…";
const REMOVE_ITEM: &str = "Remove Linux…";
const UPDATE_ITEM: &str = "Update psboot…";
/// The most the catalog may have.
#[cfg(feature = "net")]
const JSON_MAX: u64 = 4 << 20;
/// How many of the log's last lines a failure shows.
const FAILED_LINES: usize = 40;
/// How long the child's output is read on after it ended.
const READERS: Duration = Duration::from_secs(1);
/// Where psboot-install's `auto` keeps its whole log, and so a platform's installer on it.
const INSTALL_LOG: &str = "/tmp/psboot-install.log";

pub struct Install;

pub static INSTALL: Install = Install;

/// The installer of the psboot that is running, if it has one: a plugin's, else psboot-install where the initramfs
/// has it.
#[cfg(feature = "install")]
pub(crate) fn installer() -> Option<&'static dyn Installer> {
    crate::plugins().iter().find_map(|p| p.installer()).or_else(free::installer)
}

#[cfg(not(feature = "install"))]
pub(crate) fn installer() -> Option<&'static dyn Installer> {
    None
}

/// The Advanced menu's items of an installer.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Item {
    Install,
    Remove,
    Update,
}

/// The items `i` has, in the menu's order.
fn shown(i: &dyn Installer) -> Vec<Item> {
    let mut v = vec![Item::Install];
    if i.removes() {
        v.push(Item::Remove);
    }
    if i.updates_from().is_some() {
        v.push(Item::Update);
    }
    v
}

impl Plugin for Install {
    fn name(&self) -> &'static str {
        "install"
    }

    /// Not when locked down: what it boots is not signed, and an update is not either.
    fn items(&self, place: Place) -> Vec<ui::Item> {
        let Some(i) = installer().filter(|_| offered(place, true, policy().typed_boot)) else { return vec![] };
        let item = |icon: &str, title: &str, root: String| {
            let look = ui::Look::system(icon, title, ui::accent::SYSTEM);
            ui::Item { title: title.into(), root, look, ..Default::default() }
        };
        let item = |kind| match kind {
            Item::Install => item("disk", ITEM, "On a drive of this machine".into()),
            Item::Remove => item("disk", REMOVE_ITEM, "A system Install Linux… put in free space".into()),
            Item::Update => item("network", UPDATE_ITEM, update_note(i, &crate::version())),
        };
        shown(i).into_iter().map(item).collect()
    }

    fn picked(&self, _place: Place, n: usize) -> Picked {
        let Some(i) = installer() else { return Picked::Nothing };
        let Some(&kind) = shown(i).get(n) else { return Picked::Nothing };
        log!("{} (psboot {})", [ITEM, REMOVE_ITEM, UPDATE_ITEM][kind as usize], crate::version());
        let outcome = match kind {
            Item::Remove => remove_flow(&mut Ui(None), i, &found, &free::system, &free::on_esp),
            Item::Install => flow(&mut Ui(None), i, &found, net().as_deref()),
            Item::Update => {
                update::flow(&mut Ui(None), i, update::esp().as_deref(), net().as_deref(), &crate::version())
            }
        };
        match outcome {
            Outcome::Nothing => Picked::Nothing,
            Outcome::Boot | Outcome::Failed => Picked::Rescan,
            Outcome::Restart => {
                let e = crate::power(crate::Power::Restart);
                ui::tell(title(), "Could not restart", &e);
                Picked::Rescan
            }
        }
    }
}

/// The line under "Update psboot…": where from, and which psboot this is, `this`.
fn update_note(i: &dyn Installer, this: &str) -> String {
    format!("Its new files from {}. This is psboot {this}", i.updates_from().unwrap_or_default())
}

/// Whether "Install Linux…", and with it the downloads, is in `place`: the Advanced menu, with an installer, not when
/// locked down.
fn offered(place: Place, installer: bool, typed_boot: bool) -> bool {
    place == Place::Advanced && installer && typed_boot
}

/// psboot's network: the interface it has an address on.
#[cfg(feature = "net")]
pub(crate) fn net() -> Option<String> {
    psboot_net::lease().map(|(i, _)| i)
}

#[cfg(not(feature = "net"))]
pub(crate) fn net() -> Option<String> {
    None
}

/// What the screens are made of.
#[derive(Default)]
pub(crate) struct Found {
    pub drives: Vec<Drive>,
    /// The drives psboot was started from, and the device on them it was.
    pub running: Vec<String>,
    pub home: Vec<String>,
    pub layouts: Vec<Layout>,
    /// The catalog: None without a network, else what came.
    pub catalog: Option<Result<Vec<u8>, String>>,
    /// The partition psboot was started from, as "Update psboot…" knows it.
    pub esp: Option<String>,
}

/// An image to install.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Image {
    pub name: String,
    /// Its reference, as `image=` names it.
    pub image: String,
    pub tag: String,
    /// The drives that have it in an image store; none: from the network.
    pub stored: Vec<String>,
    /// A store has its runtime too, for this machine: it needs no network.
    pub offline: bool,
}

/// The images to offer: those in image stores, each stored as its own catalog says, in the stores' order; then the
/// catalog's that no store has. Ones not pushed yet are left out.
pub(crate) fn images(layouts: &[Layout], catalog: Option<&List>, list: &str) -> Vec<Image> {
    let mut out: Vec<Image> = vec![];
    for l in layouts {
        let Some(own) = l.catalog.as_deref().and_then(|c| catalog::list(c, list).ok()) else { continue };
        let here = |d: &str, r: &Layout| layout::holds_for(&r.index, d, &Platform::NATIVE) == Ok(true);
        let runtime = own.runtime_digest().is_some_and(|d| layouts.iter().any(|r| here(d, r)));
        let held = |o: &catalog::Offer| o.digest.as_deref().is_some_and(|d| layout::holds(&l.index, d) == Ok(true));
        for o in own.offered().into_iter().filter(held) {
            match out.iter_mut().find(|i| i.image == o.image) {
                Some(i) => {
                    if !i.stored.contains(&l.drive) {
                        i.stored.push(l.drive.clone());
                    }
                    i.offline |= runtime;
                }
                None => {
                    let stored = vec![l.drive.clone()];
                    out.push(Image { name: o.name, image: o.image, tag: o.tag, stored, offline: runtime })
                }
            }
        }
    }
    for o in catalog.map(List::offered).unwrap_or_default() {
        if o.digest.is_some() && !out.iter().any(|i| i.image == o.image) {
            out.push(Image { name: o.name, image: o.image, tag: o.tag, stored: vec![], offline: false });
        }
    }
    out
}

/// A drive to show: the installer's target, the drive, and why it is left out, if it is.
pub(crate) struct Shown<'a> {
    pub target: Target,
    pub drive: &'a Drive,
    pub out: Option<String>,
    /// Where the new partition goes, for an installer that installs in free space ([`Installer::room`]).
    pub room: Option<Room>,
    /// What of its partition table is repaired first ([`Installer::damaged`]).
    pub damaged: Option<String>,
}

/// The installer's targets of `found`'s drives: not the drive psboot was started from unless the installer installs
/// there, nor one with an image store, which erasing it would lose; free space on either is as good as any. Then
/// the drives the installer says why it leaves out ([`Installer::not_target`]).
pub(crate) fn targets<'a>(found: &'a Found, i: &dyn Installer) -> Vec<Shown<'a>> {
    let stores = |d: &str| found.layouts.iter().any(|l| l.drive == d);
    let mut v = vec![];
    for t in i.targets(&found.drives) {
        let Some(drive) = found.drives.iter().find(|d| d.name == t.drive) else { continue };
        let room = i.room(drive);
        let out = if room.is_some() {
            None
        } else if found.running.contains(&t.drive) && !t.running {
            Some("psboot was started from it")
        } else if stores(&t.drive) {
            Some("it has an image store")
        } else {
            None
        };
        v.push(Shown { target: t, drive, out: out.map(String::from), room, damaged: i.damaged(drive) });
    }
    for drive in &found.drives {
        if !v.iter().any(|s| s.drive.name == drive.name)
            && let Some(why) = i.not_target(drive)
        {
            let target = Target { drive: drive.name.clone(), ..Target::default() };
            v.push(Shown { target, drive, out: Some(why), room: None, damaged: None });
        }
    }
    v
}

/// What "Install" does to a drive, as the installer's targets have it.
fn install_note(shown: &[Shown]) -> &'static str {
    let usable = || shown.iter().filter(|t| t.out.is_none());
    match (usable().any(|t| t.room.is_some()), usable().any(|t| t.room.is_none())) {
        (true, false) => "In a drive's free space: nothing on it is erased",
        (false, true) => "On a drive this erases",
        _ => "On a drive of this machine",
    }
}

/// "32 GB", "2.0 TB": as drives are sold.
pub(crate) fn size(bytes: u64) -> String {
    const G: u64 = 1_000_000_000;
    match bytes {
        b if b >= 1000 * G => format!("{:.1} TB", b as f64 / (1000 * G) as f64),
        b if b >= G => format!("{} GB", (b + G / 2) / G),
        b => format!("{} MB", (b + 500_000) / 1_000_000),
    }
}

/// What is on a drive: "blank", or its partitions by label, name or file system.
pub(crate) fn contents(d: &Drive) -> String {
    if d.parts.is_empty() {
        return match (d.fs.is_empty(), d.label.is_empty()) {
            (true, _) if d.table.name().is_empty() => "blank".into(),
            (true, _) => "no partitions".into(),
            (false, true) => d.fs.clone(),
            (false, false) => d.label.clone(),
        };
    }
    d.parts.iter().map(part_name).collect::<Vec<_>>().join(", ")
}

/// A partition by its label, name or file system.
fn part_name(p: &psboot_blk::drives::Partition) -> String {
    [&p.label, &p.name, &p.fs]
        .into_iter()
        .find(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| format!("partition {}", p.n))
}

/// A drive's name in the screens: its model, else the kernel's name.
pub(crate) fn model(d: &Drive) -> String {
    if d.model.is_empty() { d.name.clone() } else { format!("{} ({})", d.model, d.name) }
}

/// The line under a drive: what the platform calls it, its size, what is on it.
pub(crate) fn about(s: &Shown) -> String {
    let what = match (s.target.what.as_str(), s.drive.usb) {
        ("", true) => "USB",
        ("", false) => "Drive",
        (w, _) => w,
    };
    let line = match &s.room {
        None => format!("{what}, {}: {}", size(s.drive.size), contents(s.drive)),
        Some(r) => format!(
            "{what}, {}: {} free {}",
            size(s.drive.size),
            size(r.bytes(s.drive.sector)),
            free::place(s.drive, r)
        ),
    };
    match (&s.out, &s.damaged) {
        (Some(why), _) => format!("{line}. Not this one: {why}"),
        (None, Some(_)) => format!("{line}. Its partition table is repaired first"),
        (None, None) => line,
    }
}

/// The partition table of `drive` repaired once agreed to, where the installer finds a copy of it damaged: whether
/// it is whole, or was. The partitions are the ones psboot read, from the whole copy.
pub(crate) fn repaired(s: &mut dyn Screens, i: &dyn Installer, drive: &Drive) -> bool {
    let Some(why) = i.damaged(drive) else { return true };
    let name = model(drive);
    let what = format!(
        "{why}: a write of it was cut short. The damaged copy is written again from the whole one. The partitions \
         stay as they are, and nothing else on the drive changes. Until then the drive is not changed."
    );
    let confirm = [line("Back", "", "advanced"), line("Repair the partition table", what, "warning")];
    if s.choose(&format!("Repair {name} first?"), &confirm, 0) != Some(1) {
        return false;
    }
    log!("repair: the partition table of {}", drive.name);
    match i.repair(&drive.name) {
        Ok(child) => run_child(s, i, child, &format!("Repairing the partition table of {name}"), Doing::Repair),
        Err(e) => {
            s.tell("The installer did not start", &e);
            false
        }
    }
}

/// The settings the installer is started with.
pub(crate) fn settings_text(
    image: &Image,
    t: &Target,
    fs: &Filesystem,
    backend: Backend,
    runtime: Option<&str>,
) -> Result<String, String> {
    let mut text = String::new();
    for (k, v) in
        [(settings::IMAGE, image.image.as_str()), (settings::FILESYSTEM, fs.name), (settings::BACKEND, backend.name())]
            .into_iter()
            .chain(runtime.map(|r| (settings::RUNTIME, r)))
    {
        settings::check(k, v)?;
        text.push_str(&format!("{k}={v}\n"));
    }
    for l in t.settings.lines().filter(|l| !l.trim().is_empty()) {
        let (k, v) = l.split_once('=').ok_or_else(|| format!("the installer's target line {l}: no key=value"))?;
        settings::check(k, v)?;
        text.push_str(&format!("{l}\n"));
    }
    Ok(text)
}

/// A line of a list on a screen.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Line {
    pub title: String,
    pub sub: String,
    pub icon: &'static str,
    /// Grey: not to be had here, `sub` says why.
    pub off: bool,
}

fn line(title: impl Into<String>, sub: impl Into<String>, icon: &'static str) -> Line {
    Line { title: title.into(), sub: sub.into(), icon, off: false }
}

/// What the installer says it does ([`installer::Said`]), and how far, of 100 when it knows.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Now {
    pub step: String,
    pub percent: Option<f32>,
    pub detail: String,
}

/// An install's log as it comes, what it does now, and whether it ended.
#[derive(Default)]
pub(crate) struct Log {
    pub lines: Mutex<Vec<String>>,
    pub now: Mutex<Now>,
    pub ended: Mutex<bool>,
}

impl Log {
    /// A line of the child's: what it does now, or one of the log's. Whether it is the log's: progress is not.
    pub fn add(&self, line: &str) -> bool {
        let mut now = self.now.lock().unwrap();
        match installer::said(line) {
            Said::Progress(percent, detail) => {
                (now.percent, now.detail) = (percent, detail.to_string());
                return false;
            }
            Said::Step(step) => *now = Now { step: step.to_string(), ..Now::default() },
            Said::Log => {}
        }
        self.lines.lock().unwrap().push(line.to_string());
        true
    }

    pub fn now(&self) -> Now {
        self.now.lock().unwrap().clone()
    }

    pub fn last(&self, n: usize) -> Vec<String> {
        let l = self.lines.lock().unwrap();
        l[l.len().saturating_sub(n)..].to_vec()
    }

    pub fn ended(&self) -> bool {
        *self.ended.lock().unwrap()
    }
}

/// What watching an install ended with.
#[derive(Debug, PartialEq)]
pub(crate) enum Watch {
    Ended,
    /// Esc or Cancel while it runs.
    Cancel,
    /// Its log so far, asked for.
    Log,
}

/// The screens the chooser shows.
pub(crate) trait Screens {
    /// The line picked, None for Esc.
    fn choose(&mut self, head: &str, items: &[Line], default: usize) -> Option<usize>;
    fn tell(&mut self, label: &str, note: &str);
    fn show(&mut self, head: &str, text: &str);
    /// Shown until the next screen.
    fn busy(&mut self, text: &str);
    /// What it does and how far ([`Log::now`]) until it ends, Cancel in its place whatever the log; `stop` is what
    /// Cancel does.
    fn watch(&mut self, head: &str, stop: &str, log: &Log) -> Watch;
    /// Whether to stop the install or the store.
    fn confirm(&mut self, label: &str, note: &str) -> bool;
}

#[derive(Debug, PartialEq)]
pub(crate) enum Outcome {
    Nothing,
    /// An install or a removal failed or was stopped: the drives' partitions may not be the ones the menu read.
    Failed,
    /// The installed system is among the entries once the disks are read again.
    Boot,
    Restart,
}

/// The catalog's list of `found`, when it came and can be read.
pub(crate) fn list(found: &Found, name: &str) -> Option<List> {
    match &found.catalog {
        Some(Ok(b)) => catalog::list(b, name).map_err(|e| log!("install: the catalog: {e}")).ok(),
        Some(Err(e)) => {
            log!("install: no catalog: {e}");
            None
        }
        None => None,
    }
}

/// The drives and their image stores read again, after a store; the catalog as it came.
pub(crate) fn again(look: &dyn Fn(bool) -> Found, old: Found) -> Found {
    Found { catalog: old.catalog, ..look(false) }
}

/// The screens, from the image to the install's end; `look` reads the drives, the stores and, when asked to, the
/// catalog.
pub(crate) fn flow(s: &mut dyn Screens, i: &dyn Installer, look: &dyn Fn(bool) -> Found, net: Option<&str>) -> Outcome {
    s.busy("Looking for images");
    let mut found = look(true);
    let list = list(&found, i.list());
    let mut images = images(&found.layouts, list.as_ref(), i.list());
    if images.is_empty() {
        let net = match &found.catalog {
            None => "No network, and no image stored on a drive here.",
            Some(_) => "None from the catalog, and no image stored on a drive here.",
        };
        s.tell("No image to install", &format!("{net} Connect to a network, or {}.", i.store_how()));
        return Outcome::Nothing;
    }
    loop {
        let lines: Vec<Line> = images
            .iter()
            .map(|m| match (m.stored.is_empty(), m.offline) {
                (true, _) => line(&m.name, format!("{}, from the network", m.tag), "network"),
                (false, true) => line(&m.name, format!("{}, stored on {}", m.tag, m.stored.join(", ")), "disk"),
                (false, false) => line(
                    &m.name,
                    format!("{}, stored on {}; its installer from the network", m.tag, m.stored.join(", ")),
                    "disk",
                ),
            })
            .collect();
        let Some(n) = s.choose("Image", &lines, 0) else { return Outcome::Nothing };
        let image = images[n].clone();
        if image.stored.is_empty() && i.stores() {
            let how = [
                line("Install", install_note(&targets(&found, i)), "disk"),
                line(
                    "Download to a USB drive",
                    format!("Saved in {}/ on it, for later without the network", DIR),
                    "network",
                ),
            ];
            match s.choose(&image.name, &how, 0) {
                Some(1) => {
                    if download(s, i, &found, &image.image, &image.name, false).is_some() {
                        s.busy("Looking for images");
                        found = again(look, found);
                        images = self::images(&found.layouts, list.as_ref(), i.list());
                    }
                    continue;
                }
                Some(_) => {}
                None => continue,
            }
        }
        // The catalog's runtime makes the root; a store that has the image names its own.
        let runtime = list.as_ref().and_then(|l| l.runtime.as_deref());
        match after_image(s, i, &found, &image, runtime, net) {
            Some(o) => return o,
            None => continue,
        }
    }
}

/// From the drive on; None: back to the images.
fn after_image(
    s: &mut dyn Screens,
    i: &dyn Installer,
    found: &Found,
    image: &Image,
    runtime: Option<&str>,
    net: Option<&str>,
) -> Option<Outcome> {
    // Its only store is no target.
    let shown: Vec<Shown> = targets(found, i)
        .into_iter()
        .filter(|t| !(image.stored.len() == 1 && image.stored[0] == t.target.drive))
        .collect();
    let (usable, out): (Vec<&Shown>, Vec<&Shown>) = shown.iter().partition(|t| t.out.is_none());
    if usable.is_empty() {
        let why: Vec<String> =
            out.iter().map(|t| format!("{}: {}", model(t.drive), t.out.as_deref().unwrap_or(""))).collect();
        let note =
            if why.is_empty() { "None of the drives here is one the installer takes.".into() } else { why.join("\n") };
        s.tell("No drive to install to", &note);
        return None;
    }
    // The drives left out after the others, grey, each with why.
    let listed: Vec<&Shown> = usable.iter().chain(&out).copied().collect();
    loop {
        let lines: Vec<Line> =
            listed.iter().map(|t| Line { off: t.out.is_some(), ..line(model(t.drive), about(t), "disk") }).collect();
        let n = s.choose(&format!("Install {} on", image.name), &lines, 0)?;
        let t = listed[n];
        if let Some(why) = &t.out {
            s.tell(&format!("Not on {}", model(t.drive)), why);
            continue;
        }
        if t.damaged.is_some() && !repaired(s, i, t.drive) {
            continue;
        }
        // In free space: how much of it.
        let gib = match &t.room {
            None => None,
            Some(r) => match free::how_much(s, r.bytes(t.drive.sector)) {
                Some(g) => g,
                None => continue,
            },
        };
        let Some(fs) = pick(s, "File system", &i.filesystems(), |f| f.name) else { continue };
        let Some(backend) = pick_backend(s, &i.backends(fs, t.drive, found.esp.as_deref())) else { continue };
        // In free space, composefs's boot files go on psboot's ESP.
        let esp = found.esp.as_deref().filter(|_| t.room.is_some() && backend.uses_esp());
        let (head, confirm) = match &t.room {
            None => {
                let what = if t.target.what.is_empty() { "drive" } else { t.target.what.as_str() };
                let erase = format!("Erase the {what} {}, {}", model(t.drive), size(t.drive.size));
                let gone = match contents(t.drive).as_str() {
                    "blank" => "It is blank.".to_string(),
                    c => format!("All of it goes: {c}."),
                };
                (
                    format!("Erase {}?", model(t.drive)),
                    line(&erase, format!("{gone} Then {} is installed.", image.name), "warning"),
                )
            }
            Some(r) => {
                let new = size(gib.map_or(r.bytes(t.drive.sector), |g| g << 30));
                let beside = esp.map_or(String::new(), |e| {
                    format!(" Its boot entries and kernels go on psboot's ESP, {e}, beside psboot's files.")
                });
                let what = format!(
                    "A new partition of {new} on {}, in the free space {}. {}Nothing on the drive is erased. Then {} \
                     is installed.{beside}",
                    model(t.drive),
                    free::place(t.drive, r),
                    free::renumbered(t.drive, r.slot, true),
                    image.name
                );
                (
                    format!("Install on {}?", model(t.drive)),
                    line(format!("Install {} in free space", image.name), what, "disk"),
                )
            }
        };
        if s.choose(&head, &[line("Back", "", "advanced"), confirm], 0) != Some(1) {
            continue;
        }
        let text = match t.room {
            None => settings_text(image, &t.target, fs, backend, runtime),
            Some(_) => settings_text(image, &t.target, fs, backend, runtime)
                .and_then(|text| free::settings(text, &free::label(&image.name, &found.drives), gib, esp)),
        };
        let text = match text {
            Ok(t) => t,
            Err(e) => {
                s.tell("Cannot install", &e);
                continue;
            }
        };
        return Some(run(s, i, &text, &format!("Installing {} on {}", image.name, model(t.drive)), net));
    }
}

/// A partition an image is saved on: its drive, its device, what it is called, its file system, its size, and why
/// it is left out, if it is.
pub(crate) struct Part<'a> {
    pub drive: &'a Drive,
    pub dev: String,
    pub name: String,
    pub fs: &'static str,
    pub size: u64,
    pub out: Option<&'static str>,
}

/// The FAT and exFAT partitions, or whole disks' file systems, of the drives the installer stores on; not EFI system
/// partitions, and not ext4, which may be a system's root and may have links out of psboot/images/. Not the one psboot
/// was started from: a data partition beside it is as good as another drive's.
pub(crate) fn store_parts<'a>(found: &'a Found, i: &dyn Installer) -> Vec<Part<'a>> {
    let fs = |kind: &str| match kind {
        "vfat" => Some("FAT"),
        "exfat" => Some("exFAT"),
        _ => None,
    };
    let esp = |kind: &str| kind.eq_ignore_ascii_case(gpt::ESP) || kind.eq_ignore_ascii_case("ef");
    let on = i.store_drives(&found.drives);
    let mut v = vec![];
    for d in found.drives.iter().filter(|d| on.contains(&d.name)) {
        let mut add = |dev: String, name: String, kind: &str, size| {
            if let Some(fs) = fs(kind) {
                let out = found.home.contains(&dev).then_some("psboot was started from it");
                v.push(Part { drive: d, dev, name, fs, size, out });
            }
        };
        if d.parts.is_empty() {
            let name = if d.label.is_empty() { d.fs.clone() } else { d.label.clone() };
            add(format!("/dev/{}", d.name), name, &d.fs, d.size);
        }
        for p in d.parts.iter().filter(|p| !esp(&p.kind)) {
            add(part_node(&d.name, p.n), part_name(p), &p.fs, p.size);
        }
    }
    v
}

/// "STORE on SanDisk 3.2Gen1 (sdb)".
pub(crate) fn part_title(p: &Part) -> String {
    format!("{} on {}", p.name, model(p.drive))
}

/// The line under it: its file system, its size, its store, and why it is left out.
fn part_about(found: &Found, p: &Part) -> String {
    let store = if found.layouts.iter().any(|l| l.dev == p.dev) { "; it has an image store" } else { "" };
    let line = format!("{}, {}{store}", p.fs, size(p.size));
    match p.out {
        Some(why) => format!("{line}. Not this one: {why}"),
        None => line,
    }
}

/// Where `image`, named `name`, is saved, with its live files when `live`: a partition picked, then saved there. Its
/// device once saved; None: not saved.
pub(crate) fn download(
    s: &mut dyn Screens,
    i: &dyn Installer,
    found: &Found,
    image: &str,
    name: &str,
    live: bool,
) -> Option<String> {
    let parts = store_parts(found, i);
    let usable: Vec<&Part> = parts.iter().filter(|p| p.out.is_none()).collect();
    if usable.is_empty() {
        let why: Vec<String> = parts.iter().map(|p| format!("{}: {}", part_title(p), p.out.unwrap_or(""))).collect();
        let note = match why.is_empty() {
            true => "Plug in a USB drive with a FAT or exFAT partition.".into(),
            false => why.join("\n"),
        };
        s.tell("No USB drive to save on", &note);
        return None;
    }
    loop {
        let lines: Vec<Line> = usable.iter().map(|p| line(part_title(p), part_about(found, p), "disk")).collect();
        let n = s.choose(&format!("Save {name} on"), &lines, 0)?;
        match save(s, i, usable[n], image, name, live, false) {
            Saved::Back => continue,
            Saved::Yes => return Some(usable[n].dev.clone()),
            Saved::No => return None,
        }
    }
}

/// What saving came to.
#[derive(Debug, PartialEq)]
pub(crate) enum Saved {
    /// Back on the confirmation.
    Back,
    Yes,
    /// It did not start or failed, which was shown.
    No,
}

/// The image `image`, named `name`, saved on `p` once agreed to, with its live files when `live`, the store's log
/// shown; `made`: it is there already, and its live files are made.
pub(crate) fn save(
    s: &mut dyn Screens,
    i: &dyn Installer,
    p: &Part,
    image: &str,
    name: &str,
    live: bool,
    made: bool,
) -> Saved {
    let on = part_title(p);
    let (what, saved, doing) = match made {
        false => (format!("Save {name}"), format!("{name} is saved"), format!("Saving {name}")),
        true => (
            format!("Make {name} ready to try"),
            format!("{name}'s live files are saved"),
            format!("Making {name} ready to try"),
        ),
    };
    let confirm = [
        line("Back", "", "advanced"),
        line(what, format!("{saved} in {DIR}/ on {on}; nothing else on it changes."), "disk"),
    ];
    if s.choose(&format!("Save on {on}?"), &confirm, 0) != Some(1) {
        return Saved::Back;
    }
    log!("store: {image} in the image store on {}{}", p.dev, if live { ", with its live files" } else { "" });
    let child = match i.store(image, &p.dev, live) {
        Ok(c) => c,
        Err(e) => {
            s.tell("The installer did not start", &e);
            return Saved::No;
        }
    };
    match run_child(s, i, child, &format!("{doing} on {on}"), Doing::Store) {
        true => Saved::Yes,
        false => Saved::No,
    }
}

/// One of `choices`, the first by default; with one there is nothing to ask.
fn pick<T: Copy>(s: &mut dyn Screens, head: &str, choices: &[T], name: impl Fn(&T) -> &str) -> Option<T> {
    if choices.len() < 2 {
        return choices.first().copied();
    }
    let lines: Vec<Line> =
        choices.iter().enumerate().map(|(n, c)| line(name(c), if n == 0 { "Default" } else { "" }, "file")).collect();
    s.choose(head, &lines, 0).map(|n| choices[n])
}

/// One of the backends `choices` has, the first that is offered by default; one that is not is grey, with why, and
/// picking it says so. With one, and none grey, there is nothing to ask.
fn pick_backend(s: &mut dyn Screens, choices: &[(Backend, Option<String>)]) -> Option<Backend> {
    let first = choices.iter().position(|c| c.1.is_none())?;
    if choices.len() < 2 {
        return Some(choices[first].0);
    }
    let lines: Vec<Line> = choices
        .iter()
        .enumerate()
        .map(|(n, (b, why))| match why {
            None => line(b.name(), if n == first { "Default" } else { "" }, "file"),
            Some(w) => Line { off: true, ..line(b.name(), w, "file") },
        })
        .collect();
    loop {
        let n = s.choose("bootc backend", &lines, first)?;
        match &choices[n] {
            (b, None) => return Some(*b),
            (b, Some(why)) => s.tell(&format!("No {} here", b.name()), why),
        }
    }
}

/// Runs the installer with `settings` and shows its log until it ends.
fn run(s: &mut dyn Screens, i: &dyn Installer, settings: &str, head: &str, net: Option<&str>) -> Outcome {
    log!("install: the installer's settings:\n{}", settings.trim_end());
    let child = match i.start(settings, net) {
        Ok(c) => c,
        Err(e) => {
            s.tell("The installer did not start", &e);
            return Outcome::Nothing;
        }
    };
    if !run_child(s, i, child, head, Doing::Install) {
        return Outcome::Failed;
    }
    let lines = [line("Boot it", "From the menu's entries", "disk"), line("Restart", "", "power")];
    match s.choose("Installed", &lines, 0) {
        Some(1) => Outcome::Restart,
        _ => Outcome::Boot,
    }
}

/// What the installer's child does.
#[derive(Clone, Copy)]
pub(crate) enum Doing {
    Install,
    Store,
    Remove,
    Repair,
    /// Looking for an update, and the update.
    Check,
    Update,
}

impl Doing {
    /// What it does before it says ([`Now::step`]).
    fn first(self) -> &'static str {
        match self {
            Doing::Install | Doing::Store => "Getting ready",
            Doing::Remove => "Removing",
            Doing::Repair => "Repairing",
            Doing::Check => "Looking for an update",
            Doing::Update => "Updating",
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Doing::Install => "install",
            Doing::Store => "download",
            Doing::Remove => "removal",
            Doing::Repair => "repair",
            Doing::Check => "check",
            Doing::Update => "update",
        }
    }
}

/// Shows how far `child` is under `head` until it ends, Cancel stopping it once agreed to, its log when asked for;
/// whether it succeeded. A failure shows the log's last lines and where the rest is.
pub(crate) fn run_child(s: &mut dyn Screens, i: &dyn Installer, child: Child, head: &str, doing: Doing) -> bool {
    watched(s, i, child, head, doing).is_some()
}

/// [`run_child`], with the child's whole log once it succeeded.
pub(crate) fn watched(
    s: &mut dyn Screens,
    i: &dyn Installer,
    child: Child,
    head: &str,
    doing: Doing,
) -> Option<Vec<String>> {
    let noun = doing.noun();
    let log = Arc::new(Log::default());
    log.now.lock().unwrap().step = doing.first().into();
    let ok = follow(child, log.clone(), noun);
    let note = match doing {
        Doing::Install | Doing::Remove => "It stops after the step it is in.",
        Doing::Store => "It stops before it reads on; what it saved so far is not offered.",
        Doing::Repair => "It writes at once: it is done before it can be stopped.",
        Doing::Check => "It stops before it reads on.",
        Doing::Update => "It stops before it writes; once it writes, it writes every file.",
    };
    loop {
        match s.watch(head, &format!("Stop the {noun}"), &log) {
            Watch::Ended => break,
            Watch::Cancel if s.confirm(&format!("Stop the {noun}?"), note) => i.cancel(),
            Watch::Cancel => {}
            Watch::Log => s.show(&format!("{head}: the log so far"), &log.lines.lock().unwrap().join("\n")),
        }
    }
    if ok.lock().unwrap().unwrap_or(false) {
        return Some(log.lines.lock().unwrap().clone());
    }
    s.show(&format!("The {noun} failed"), &failed(doing, &log.last(FAILED_LINES)));
    None
}

/// A failure's page: the log's last lines, then where the whole log is.
fn failed(doing: Doing, last: &[String]) -> String {
    let whole = match doing {
        Doing::Install => format!("{INSTALL_LOG} (c, then cat {INSTALL_LOG})"),
        d => format!("the kernel's, its lines that start \"{}: \" (c, then dmesg)", d.noun()),
    };
    format!("{}\n\nThe whole log: {whole}", last.join("\n"))
}

/// How many of the installer's children run now.
static RUNNING: AtomicUsize = AtomicUsize::new(0);

/// Has the installer's running child stop at its next safe point ([`Installer::cancel`]) and waits until it ended,
/// `wait` at most: before the machine is shut down or restarted under it. Whether none runs any more, which is so at
/// once when none ran. A child that is still running after `wait` is left to run.
#[allow(dead_code)]
pub(crate) fn stop_and_wait(wait: Duration) -> bool {
    stop_with(wait, &|| {
        if let Some(i) = installer() {
            i.cancel()
        }
    })
}

fn stop_with(wait: Duration, cancel: &dyn Fn()) -> bool {
    if RUNNING.load(Ordering::SeqCst) == 0 {
        return true;
    }
    cancel();
    let end = Instant::now() + wait;
    while RUNNING.load(Ordering::SeqCst) > 0 {
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

/// The child's output into `log`, a line at a time, and once it ends whether it succeeded.
fn follow(mut child: Child, log: Arc<Log>, noun: &'static str) -> Arc<Mutex<Option<bool>>> {
    let ok = Arc::new(Mutex::new(None));
    let readers: Vec<Box<dyn Read + Send>> = [
        child.stdout.take().map(|o| Box::new(o) as Box<dyn Read + Send>),
        child.stderr.take().map(|e| Box::new(e) as Box<dyn Read + Send>),
    ]
    .into_iter()
    .flatten()
    .collect();
    let threads: Vec<_> = readers
        .into_iter()
        .map(|r| {
            let log = log.clone();
            std::thread::spawn(move || {
                // Read to the pipe's end whatever the bytes: a child that cannot write on never ends.
                for l in BufReader::new(r).split(b'\n').map_while(Result::ok) {
                    let l = String::from_utf8_lossy(&l);
                    let l = l.trim_end_matches('\r');
                    if log.add(l) {
                        log!("{noun}: {l}");
                    }
                }
            })
        })
        .collect();
    let done = ok.clone();
    RUNNING.fetch_add(1, Ordering::SeqCst);
    std::thread::spawn(move || {
        let status = child.wait();
        RUNNING.fetch_sub(1, Ordering::SeqCst);
        // A process the child left behind may keep the pipes open.
        let end = Instant::now() + READERS;
        while threads.iter().any(|t| !t.is_finished()) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        if let Ok(s) = &status
            && !s.success()
        {
            log.lines.lock().unwrap().push(format!("the installer ended: {s}"));
        }
        *done.lock().unwrap() = Some(status.is_ok_and(|s| s.success()));
        *log.ended.lock().unwrap() = true;
    });
    ok
}

/// The drives, their image stores and, with a network and `catalog`, the catalog.
pub(crate) fn found(catalog: bool) -> Found {
    let drives = psboot_blk::drives::list();
    let running = drives.iter().filter(|d| home::started_from(&d.name)).map(|d| d.name.clone()).collect();
    let nodes = |d: &Drive| {
        let parts: Vec<String> = d.parts.iter().map(|p| part_node(&d.name, p.n)).collect();
        std::iter::once(format!("/dev/{}", d.name)).chain(parts)
    };
    let home = drives.iter().flat_map(nodes).filter(|n| home::is(std::path::Path::new(n))).collect();
    let layouts = drives.iter().flat_map(stores_on).collect();
    let esp = update::esp();
    Found { catalog: if catalog { catalog_now() } else { None }, drives, running, home, layouts, esp }
}

#[cfg(feature = "net")]
fn catalog_now() -> Option<Result<Vec<u8>, String>> {
    use std::fs;
    net()?;
    let to = std::path::Path::new(crate::scratch::STORES).with_extension("catalog");
    let got = crate::network::download(catalog::URL, &to, JSON_MAX, &[])
        .and_then(|_| fs::read(&to).map_err(|e| e.to_string()));
    let _ = fs::remove_file(&to);
    Some(got)
}

#[cfg(not(feature = "net"))]
fn catalog_now() -> Option<Result<Vec<u8>, String>> {
    None
}

/// psboot's menu, and what it shows while the next screen is not up yet.
pub(crate) struct Ui(pub Option<ui::Busy>);

fn ui_items(items: &[Line]) -> Vec<ui::Item> {
    let item = |l: &Line| ui::Item {
        title: l.title.clone(),
        root: l.sub.clone(),
        look: ui::Look::system(l.icon, &l.title, ui::accent::DEVICE),
        off: l.off,
        ..Default::default()
    };
    items.iter().map(item).collect()
}

impl Screens for Ui {
    fn choose(&mut self, head: &str, items: &[Line], default: usize) -> Option<usize> {
        self.0 = None;
        log!("{head}");
        let shown = ui_items(items);
        match ui::choose(ui::Menu { title: head, entries: &shown, default, back: true, ..Default::default() }) {
            ui::Choice::Boot(n) => Some(n),
            _ => None,
        }
    }

    fn tell(&mut self, label: &str, note: &str) {
        self.0 = None;
        log!("{label}: {note}");
        ui::tell(title(), label, note);
    }

    fn show(&mut self, head: &str, text: &str) {
        self.0 = None;
        ui::show(title(), head, text);
    }

    fn busy(&mut self, text: &str) {
        match &mut self.0 {
            Some(b) => b.say(title(), text, ""),
            None => self.0 = Some(ui::busy(title(), text, "")),
        }
    }

    /// The step and its bar under the head, Cancel and Log below them in their places, until the child ends.
    fn watch(&mut self, head: &str, stop: &str, log: &Log) -> Watch {
        self.0 = None;
        let entries = ui_items(&[line("Cancel", stop, "warning"), line("Log", "What it said so far", "file")]);
        let bar = || {
            let now = log.now();
            Some(ui::Bar { step: now.step, part: now.percent.map(|p| p / 100.0), detail: now.detail })
        };
        let ended = || log.ended();
        loop {
            if log.ended() {
                return Watch::Ended;
            }
            let menu =
                ui::Menu { title: head, entries: &entries, back: true, bar: &bar, news: &ended, ..Default::default() };
            match ui::choose(menu) {
                ui::Choice::News(..) => return Watch::Ended,
                ui::Choice::Boot(1) => return Watch::Log,
                ui::Choice::Boot(_) | ui::Choice::Back => return Watch::Cancel,
                _ => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    }

    fn confirm(&mut self, label: &str, note: &str) -> bool {
        self.0 = None;
        ui::confirm(title(), label, note)
    }
}

mod free;
mod update;
use free::remove_flow;

#[cfg(test)]
mod tests;
