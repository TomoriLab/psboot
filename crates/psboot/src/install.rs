//! "Install Linux…" in the Advanced menu, when the platform's psboot has an installer ([`Installer`], which a
//! plugin hands over by [`crate::Plugin::installer`]): the image, the drive, the file system and bootc's backend are
//! chosen here, then the installer installs it in the psboot that is running. psboot reads image stores read-only
//! and the catalog into memory; what writes is the installer, started once the drive's erasing is agreed to.
use crate::{Picked, Place, Plugin, log, plugins, policy, scratch, title, ui};
use psboot_core::{disk, home};
use psboot_images::catalog::{self, List};
use psboot_images::settings::{self, Backend, FILESYSTEMS, Filesystem};
use psboot_images::store::{self as layout, CATALOG, DIR, INDEX_JSON, OCI_LAYOUT};
use std::ffi::CString;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::Child;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub use psboot_blk::drives::Drive;

/// A platform's installer, in its psboot.
pub trait Installer: Sync {
    /// The catalog's list of the images it installs: "ps5".
    fn list(&self) -> &'static str;
    /// How to have an image without the network.
    fn store_how(&self) -> &'static str;
    /// Of `drives`, the ones it installs to.
    fn targets(&self, drives: &[Drive]) -> Vec<Target>;
    /// The file systems and bootc backends it offers, its default first.
    fn filesystems(&self) -> Vec<&'static Filesystem> {
        FILESYSTEMS.to_vec()
    }
    fn backends(&self) -> Vec<Backend> {
        Backend::ALL.to_vec()
    }
    /// Starts an install by `settings` (psboot_images::settings' lines), on psboot's network interface `net` when it
    /// has one: its log comes on the child's stdout and stderr, and it exits 0 once installed.
    fn start(&self, settings: &str, net: Option<&str>) -> Result<Child, String>;
    /// The running install stops at its next safe point.
    fn cancel(&self);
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
/// Where image stores are mounted while they are read.
const STORES: &str = scratch::INSTALL_STORES;
/// The most a layout's index.json or catalog.json, or the catalog, may have.
const JSON_MAX: u64 = 4 << 20;
/// The settings handed over, for the log; how many of the log's last lines are shown.
const LAST_LINES: usize = 12;
const FAILED_LINES: usize = 40;

pub struct Install;

pub static INSTALL: Install = Install;

/// The installer of the psboot that is running, if it has one.
pub(crate) fn installer() -> Option<&'static dyn Installer> {
    plugins().iter().find_map(|p| p.installer())
}

impl Plugin for Install {
    fn name(&self) -> &'static str {
        "install"
    }

    /// Not when locked down: what it boots is not signed.
    fn items(&self, place: Place) -> Vec<ui::Item> {
        if place != Place::Advanced || installer().is_none() || !policy().typed_boot {
            return vec![];
        }
        let look = ui::Look::system("disk", ITEM, ui::accent::SYSTEM);
        vec![ui::Item { title: ITEM.into(), root: "On a drive of this machine".into(), look, ..Default::default() }]
    }

    fn picked(&self, _place: Place, _n: usize) -> Picked {
        let Some(i) = installer() else { return Picked::Nothing };
        log!("{ITEM}");
        match flow(&mut Ui(None), i, &found, net().as_deref()) {
            Outcome::Nothing => Picked::Nothing,
            Outcome::Boot => Picked::Rescan,
            Outcome::Restart => {
                let e = crate::power(crate::Power::Restart);
                ui::tell(title(), "Could not restart", &e);
                Picked::Rescan
            }
        }
    }
}

/// psboot's network: the interface it has an address on.
#[cfg(feature = "net")]
fn net() -> Option<String> {
    psboot_net::lease().map(|(i, _)| i)
}

#[cfg(not(feature = "net"))]
fn net() -> Option<String> {
    None
}

/// A layout in an image store: the drive it is on, its index.json and the catalog it was stored by.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Layout {
    pub drive: String,
    pub index: String,
    pub catalog: Option<Vec<u8>>,
}

/// What the screens are made of.
#[derive(Default)]
pub(crate) struct Found {
    pub drives: Vec<Drive>,
    /// The drives psboot was started from.
    pub running: Vec<String>,
    pub layouts: Vec<Layout>,
    /// The catalog: None without a network, else what came.
    pub catalog: Option<Result<Vec<u8>, String>>,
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
    /// A store has its runtime too: it needs no network.
    pub offline: bool,
}

/// The images to offer: those in image stores, each stored as its own catalog says, in the stores' order; then the
/// catalog's that no store has. Ones not pushed yet are left out.
pub(crate) fn images(layouts: &[Layout], catalog: Option<&List>, list: &str) -> Vec<Image> {
    let mut out: Vec<Image> = vec![];
    for l in layouts {
        let Some(own) = l.catalog.as_deref().and_then(|c| catalog::list(c, list).ok()) else { continue };
        let runtime =
            own.runtime_digest().is_some_and(|d| layouts.iter().any(|r| layout::holds(&r.index, d) == Ok(true)));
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
    pub out: Option<&'static str>,
}

/// The installer's targets of `found`'s drives: not the drive psboot was started from unless the installer installs
/// there, nor one with an image store, which erasing it would lose.
pub(crate) fn targets<'a>(found: &'a Found, i: &dyn Installer) -> Vec<Shown<'a>> {
    let stores = |d: &str| found.layouts.iter().any(|l| l.drive == d);
    let mut v = vec![];
    for t in i.targets(&found.drives) {
        let Some(drive) = found.drives.iter().find(|d| d.name == t.drive) else { continue };
        let out = if found.running.contains(&t.drive) && !t.running {
            Some("psboot was started from it")
        } else if stores(&t.drive) {
            Some("it has an image store")
        } else {
            None
        };
        v.push(Shown { target: t, drive, out });
    }
    v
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
    let part = |p: &psboot_blk::drives::Partition| {
        [&p.label, &p.name, &p.fs]
            .into_iter()
            .find(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| format!("partition {}", p.n))
    };
    d.parts.iter().map(part).collect::<Vec<_>>().join(", ")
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
    let line = format!("{what}, {}: {}", size(s.drive.size), contents(s.drive));
    match s.out {
        Some(why) => format!("{line}. Not this one: {why}"),
        None => line,
    }
}

/// The settings the installer is started with.
pub(crate) fn settings_text(image: &Image, t: &Target, fs: &Filesystem, backend: Backend) -> Result<String, String> {
    let mut text = String::new();
    for (k, v) in
        [(settings::IMAGE, image.image.as_str()), (settings::FILESYSTEM, fs.name), (settings::BACKEND, backend.name())]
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
}

fn line(title: impl Into<String>, sub: impl Into<String>, icon: &'static str) -> Line {
    Line { title: title.into(), sub: sub.into(), icon }
}

/// An install's log as it comes, and whether it ended.
#[derive(Default)]
pub(crate) struct Log {
    pub lines: Mutex<Vec<String>>,
    pub ended: Mutex<bool>,
}

impl Log {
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
}

/// The screens the chooser shows.
pub(crate) trait Screens {
    /// The line picked, None for Esc.
    fn choose(&mut self, head: &str, items: &[Line], default: usize) -> Option<usize>;
    fn tell(&mut self, label: &str, note: &str);
    fn show(&mut self, head: &str, text: &str);
    /// Shown until the next screen.
    fn busy(&mut self, text: &str);
    fn watch(&mut self, head: &str, log: &Log) -> Watch;
    /// Whether to stop the install.
    fn confirm(&mut self, label: &str, note: &str) -> bool;
}

#[derive(Debug, PartialEq)]
pub(crate) enum Outcome {
    Nothing,
    /// The installed system is among the entries once the disks are read again.
    Boot,
    Restart,
}

/// The screens, from the image to the install's end; `found` reads the drives, the stores and the catalog.
pub(crate) fn flow(
    s: &mut dyn Screens,
    i: &dyn Installer,
    found: &dyn Fn(&str) -> Found,
    net: Option<&str>,
) -> Outcome {
    s.busy("Looking for images");
    let found = found(i.list());
    let list = match &found.catalog {
        Some(Ok(b)) => match catalog::list(b, i.list()) {
            Ok(l) => Some(l),
            Err(e) => {
                log!("install: the catalog: {e}");
                None
            }
        },
        Some(Err(e)) => {
            log!("install: no catalog: {e}");
            None
        }
        None => None,
    };
    let images = images(&found.layouts, list.as_ref(), i.list());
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
        match after_image(s, i, &found, &images[n], net) {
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
    net: Option<&str>,
) -> Option<Outcome> {
    // Its only store is no target.
    let shown: Vec<Shown> = targets(found, i)
        .into_iter()
        .filter(|t| !(image.stored.len() == 1 && image.stored[0] == t.target.drive))
        .collect();
    let usable: Vec<&Shown> = shown.iter().filter(|t| t.out.is_none()).collect();
    if usable.is_empty() {
        let why: Vec<String> = shown.iter().map(|t| format!("{}: {}", model(t.drive), t.out.unwrap_or(""))).collect();
        let note =
            if why.is_empty() { "None of the drives here is one the installer takes.".into() } else { why.join("\n") };
        s.tell("No drive to install to", &note);
        return None;
    }
    loop {
        let lines: Vec<Line> = usable.iter().map(|t| line(model(t.drive), about(t), "disk")).collect();
        let n = s.choose(&format!("Install {} on", image.name), &lines, 0)?;
        let t = usable[n];
        let Some(fs) = pick(s, "File system", &i.filesystems(), |f| f.name) else { continue };
        let Some(backend) = pick(s, "bootc backend", &i.backends(), |b| b.name()) else { continue };
        let what = if t.target.what.is_empty() { "drive" } else { t.target.what.as_str() };
        let erase = format!("Erase the {what} {}, {}", model(t.drive), size(t.drive.size));
        let gone = match contents(t.drive).as_str() {
            "blank" => "It is blank.".to_string(),
            c => format!("All of it goes: {c}."),
        };
        let confirm = [
            line("Back", "", "advanced"),
            line(&erase, format!("{gone} Then {} is installed.", image.name), "warning"),
        ];
        if s.choose(&format!("Erase {}?", model(t.drive)), &confirm, 0) != Some(1) {
            continue;
        }
        let text = match settings_text(image, &t.target, fs, backend) {
            Ok(t) => t,
            Err(e) => {
                s.tell("Cannot install", &e);
                continue;
            }
        };
        return Some(run(s, i, &text, &format!("Installing {} on {}", image.name, model(t.drive)), net));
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
    let log = Arc::new(Log::default());
    let ok = follow(child, log.clone());
    loop {
        match s.watch(head, &log) {
            Watch::Ended => break,
            Watch::Cancel if s.confirm("Stop the install?", "It stops after the step it is in.") => i.cancel(),
            Watch::Cancel => {}
        }
    }
    if ok.lock().unwrap().unwrap_or(false) {
        let lines = [line("Boot it", "From the menu's entries", "disk"), line("Restart", "", "power")];
        return match s.choose("Installed", &lines, 0) {
            Some(1) => Outcome::Restart,
            _ => Outcome::Boot,
        };
    }
    s.show("The install failed", &log.last(FAILED_LINES).join("\n"));
    Outcome::Nothing
}

/// The child's output into `log`, a line at a time, and once it ends whether it succeeded.
fn follow(mut child: Child, log: Arc<Log>) -> Arc<Mutex<Option<bool>>> {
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
                for l in BufReader::new(r).lines().map_while(Result::ok) {
                    log!("install: {l}");
                    log.lines.lock().unwrap().push(l);
                }
            })
        })
        .collect();
    let done = ok.clone();
    std::thread::spawn(move || {
        threads.into_iter().for_each(|t| drop(t.join()));
        let status = child.wait();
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

/// The drives, their image stores and, with a network, the catalog.
fn found(list: &str) -> Found {
    let drives = psboot_blk::drives::list();
    let running = drives.iter().filter(|d| home::started_from(&d.name)).map(|d| d.name.clone()).collect();
    let layouts = drives.iter().flat_map(|d| stores_on(d, list)).collect();
    Found { catalog: catalog_now(), drives, running, layouts }
}

#[cfg(feature = "net")]
fn catalog_now() -> Option<Result<Vec<u8>, String>> {
    net()?;
    let to = Path::new(STORES).with_extension("catalog");
    let got = crate::network::download(catalog::URL, &to, JSON_MAX, &[])
        .and_then(|_| fs::read(&to).map_err(|e| e.to_string()));
    let _ = fs::remove_file(&to);
    Some(got)
}

#[cfg(not(feature = "net"))]
fn catalog_now() -> Option<Result<Vec<u8>, String>> {
    None
}

/// The device of partition `n` of the disk `disk`.
fn part_node(disk: &str, n: u32) -> String {
    match disk.ends_with(|c: char| c.is_ascii_digit()) {
        true => format!("/dev/{disk}p{n}"),
        false => format!("/dev/{disk}{n}"),
    }
}

/// The layouts in the image stores on `d`: a FAT, exFAT or ext4 partition's, or the whole disk's file system's,
/// mounted read-only while they are read.
fn stores_on(d: &Drive, list: &str) -> Vec<Layout> {
    let store = |fs: &str| layout::FileSystem::of(fs).is_some();
    let mut devs: Vec<String> = d.parts.iter().filter(|p| store(&p.fs)).map(|p| part_node(&d.name, p.n)).collect();
    if d.parts.is_empty() && store(&d.fs) {
        devs.push(format!("/dev/{}", d.name));
    }
    let mut out = vec![];
    for dev in devs {
        let at = format!("{STORES}/{}", dev.trim_start_matches("/dev/"));
        if let Err(e) = fs::create_dir_all(&at).and_then(|_| disk::peek_at(Path::new(&dev), &at, false)) {
            log!("install: {dev}: {e}");
            continue;
        }
        let found = read_store(&Path::new(&at).join(DIR), &d.name);
        if !found.is_empty() {
            log!("install: an image store on {dev}: {} layouts for {list} and others", found.len());
        }
        out.extend(found);
        if let Ok(c) = CString::new(at.clone()) {
            disk::umount(&c);
        }
        let _ = fs::remove_dir(&at);
    }
    out
}

/// The layouts under `images`, by their directories' names.
fn read_store(images: &Path, drive: &str) -> Vec<Layout> {
    let read = |p: &Path| -> Option<Vec<u8>> {
        let mut b = vec![];
        fs::File::open(p).ok()?.take(JSON_MAX).read_to_end(&mut b).ok()?;
        Some(b)
    };
    let mut dirs: Vec<_> = fs::read_dir(images).into_iter().flatten().flatten().map(|e| e.path()).collect();
    dirs.sort();
    dirs.iter()
        .filter_map(|d| {
            layout::layout(&String::from_utf8(read(&d.join(OCI_LAYOUT))?).ok()?).ok()?;
            let index = String::from_utf8(read(&d.join(INDEX_JSON))?).ok()?;
            Some(Layout { drive: drive.into(), index, catalog: read(&d.join(CATALOG)) })
        })
        .collect()
}

/// psboot's menu, and what it shows while the next screen is not up yet.
struct Ui(Option<ui::Busy>);

fn ui_items(items: &[Line]) -> Vec<ui::Item> {
    let item = |l: &Line| ui::Item {
        title: l.title.clone(),
        root: l.sub.clone(),
        look: ui::Look::system(l.icon, &l.title, ui::accent::DEVICE),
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

    /// The log's last lines under the menu's corner, Cancel to pick, until the install ends.
    fn watch(&mut self, head: &str, log: &Log) -> Watch {
        self.0 = None;
        let cancel = ui_items(&[line("Cancel", "Stop the install", "warning")]);
        let notes = || log.last(LAST_LINES);
        let ended = || log.ended();
        loop {
            if log.ended() {
                return Watch::Ended;
            }
            let menu = ui::Menu {
                title: head,
                entries: &cancel,
                back: true,
                notes: &notes,
                news: &ended,
                ..Default::default()
            };
            match ui::choose(menu) {
                ui::Choice::News(..) => return Watch::Ended,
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

#[cfg(test)]
mod tests;
