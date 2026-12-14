//! psboot's own installer, psboot-install, where a platform's build put it in psboot's initramfs with its config
//! (psboot_images::installer): the image in a new partition in a drive's free space, sized here, nothing on another
//! partition changed but the number of those after it; and "Remove Linux…", which deletes such a partition again.
use super::{Doing, Drive, Found, Installer, Line, Outcome, Room, Screens, Target, line, model, run_child, size};
use crate::log;
use crate::stores::{part_node, with_store};
use psboot_blk::drives::{Partition, Table};
use psboot_blk::free::{self as room, MARK};
use psboot_blk::gpt::Entry;
use psboot_core::bls;
use psboot_images::installer::{self, CANCEL, COMMAND, CONF, FREE, LIST};
use psboot_images::settings::{self, Backend, get};
use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;

/// The least free space offered: room for an image's deployment and an update's beside it.
pub(crate) const MIN: u64 = 16 << 30;
/// GiB offered besides all and half of the free space, where they fit.
const SIZES: [u64; 6] = [32, 64, 128, 256, 512, 1024];
/// The settings an install follows.
const SETTINGS: &str = "/run/psboot-install.conf";

pub(crate) struct Free {
    pub list: &'static str,
    /// Its config's update= ([`psboot_images::installer::update`]): where psboot-install update reads psboot's files.
    pub update: Option<&'static str>,
}

fn command() -> PathBuf {
    Path::new("/").join(COMMAND)
}

/// psboot-install with its config's list, where the initramfs has both.
pub(crate) fn installer() -> Option<&'static dyn Installer> {
    static FOUND: OnceLock<Option<Free>> = OnceLock::new();
    let found = FOUND.get_or_init(|| {
        let conf = fs::read_to_string(Path::new("/").join(CONF)).ok().filter(|_| command().exists())?;
        let update = installer::update(&conf).map_err(|e| log!("install: {CONF}: {e}")).ok().flatten();
        let leak = |s: &str| -> &'static str { Box::leak(s.into()) };
        Some(Free { list: leak(get(&conf, LIST)?), update: update.map(leak) })
    });
    found.as_ref().map(|f| f as &dyn Installer)
}

/// The partitions of `d` as its GPT has them.
fn entries(d: &Drive) -> Vec<Entry> {
    let s = d.sector.max(1);
    let entry = |p: &Partition| Entry {
        n: p.n,
        kind: p.kind.clone(),
        uuid: String::new(),
        name: p.name.clone(),
        first_lba: p.start / s,
        last_lba: ((p.start + p.size) / s).saturating_sub(1),
        attrs: 0,
    };
    d.parts.iter().map(entry).collect()
}

/// Where a new partition goes on `d`, as psboot_blk::free finds it in the table psboot read (the primary copy, else
/// the backup), with as many slots as it has; psboot-install checks both copies itself when it starts.
pub(crate) fn room_on(d: &Drive) -> Result<Room, String> {
    if d.table != Table::Gpt {
        return Err("no GPT".into());
    }
    let s = d.sector.max(1);
    let usable = (d.usable.0 / s, (d.usable.1 / s).saturating_sub(1));
    room::room(s, usable, d.slots, &entries(d))
}

/// Where `r` is on `d`, in words: "between partition 4 (EFI system) and partition 5 (Apple recovery)".
pub(crate) fn place(d: &Drive, r: &Room) -> String {
    room::place(r, &entries(d))
}

/// What a partition put in slot `n` of `d` (`up`), or taking partition `n` out, does to the numbers of the others,
/// as a sentence: "Partition 5 (Apple recovery) becomes partition 6. "; empty when nothing.
pub(crate) fn renumbered(d: &Drive, n: u32, up: bool) -> String {
    let all = entries(d);
    let Some(r) = room::renumbered(&room::moved(&all, n, up), up) else { return String::new() };
    let mut c = r.chars();
    c.next().map_or(String::new(), |f| format!("{}{}. ", f.to_uppercase(), c.as_str()))
}

/// The drives with [`MIN`] free or more, where it can be used.
pub(crate) fn targets(drives: &[Drive]) -> Vec<Target> {
    let target = |d: &Drive| {
        room_on(d).ok().filter(|r| r.bytes(d.sector) >= MIN)?;
        let (t, drive, bytes) = (settings::TARGET, settings::DRIVE, settings::DRIVE_SIZE);
        let settings = format!("{t}={FREE}\n{drive}={}\n{bytes}={}\n", d.name, d.size);
        let what = if d.usb { "USB drive" } else { "Drive" };
        Some(Target { drive: d.name.clone(), what: what.into(), settings, running: true })
    };
    drives.iter().filter_map(target).collect()
}

/// (title, line under it, GiB: None for all) of the sizes offered for `free` bytes: all of it, half of it, and
/// [`SIZES`] from [`MIN`] up to less than it.
pub(crate) fn sizes(free: u64) -> Vec<(String, String, Option<u64>)> {
    let mut v = vec![("All of it".to_string(), size(free), None)];
    let half = (free / 2) >> 30;
    if half << 30 >= MIN {
        v.push(("Half of it".into(), size(half << 30), Some(half)));
    }
    for g in SIZES.into_iter().filter(|&g| g << 30 >= MIN && g << 30 < free && g != half) {
        v.push((size(g << 30), String::new(), Some(g)));
    }
    v
}

/// The new partition's size of `free` bytes, in GiB, None for all of it; None: Esc.
pub(crate) fn how_much(s: &mut dyn Screens, free: u64) -> Option<Option<u64>> {
    let choices = sizes(free);
    let lines: Vec<Line> = choices.iter().map(|(t, sub, _)| line(t, sub, "disk")).collect();
    s.choose("Size of the new partition", &lines, 0).map(|n| choices[n].2)
}

/// `s` in `max` bytes: whole, else up to the last - or _ that leaves it so ("almalinux-base" in 12 is "almalinux"),
/// else cut.
fn fit(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let words = s[..=max].rfind(['-', '_']).map(|at| s[..at].trim_end_matches(['-', '_']));
    words.filter(|w| !w.is_empty()).unwrap_or(&s[..max])
}

/// The root's label for the image `name`: its letters, digits, - and _, 12 at most (as XFS takes) in whole words
/// where it has them, "linux" for none;
/// with -2, -3... while a partition on a drive here has it.
pub(crate) fn label(name: &str, drives: &[Drive]) -> String {
    let ok = |c: &char| c.is_ascii_alphanumeric() || "-_".contains(*c);
    let all: String = name.chars().map(|c| c.to_ascii_lowercase()).filter(ok).collect();
    let base = fit(&all, 12).to_string();
    let base = if base.is_empty() { "linux".to_string() } else { base };
    let taken = |l: &str| drives.iter().flat_map(|d| &d.parts).any(|p| p.label == l || p.name == format!("{MARK}{l}"));
    let nth = |n: usize| match n {
        1 => base.clone(),
        n => format!("{}-{n}", fit(&base, 12 - 1 - n.to_string().len())),
    };
    (1..).map(nth).find(|l| !taken(l)).unwrap_or(base.clone())
}

/// `text`, the settings, with the root's `label` and the partition's GiB (None: all of the free space).
pub(crate) fn settings(text: String, label: &str, gib: Option<u64>) -> Result<String, String> {
    settings::check(settings::LABEL, label)?;
    let mut text = text + &format!("{}={label}\n", settings::LABEL);
    if let Some(g) = gib {
        text += &format!("{}={g}\n", settings::SIZE_GIB);
    }
    Ok(text)
}

/// Readable by root only.
fn write_private(path: &str, text: &str) -> Result<(), String> {
    let _ = fs::remove_file(path);
    let f = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path);
    f.and_then(|mut f| f.write_all(text.as_bytes())).map_err(|e| format!("{path}: {e}"))
}

fn spawn(args: &[&str]) -> Result<Child, String> {
    let mut c = Command::new(command());
    c.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    c.spawn().map_err(|e| format!("{}: {e}", command().display()))
}

impl Installer for Free {
    fn list(&self) -> &'static str {
        self.list
    }

    fn store_how(&self) -> &'static str {
        "store one on a USB drive (psboot-install store IMAGE --to DRIVE in Linux)"
    }

    fn targets(&self, drives: &[Drive]) -> Vec<Target> {
        targets(drives)
    }

    fn room(&self, drive: &Drive) -> Option<Room> {
        room_on(drive).ok()
    }

    /// ostree's: composefs keeps its boot files on an ESP, and this installer writes none.
    fn backends(&self) -> Vec<Backend> {
        vec![Backend::Ostree]
    }

    fn start(&self, conf: &str, net: Option<&str>) -> Result<Child, String> {
        let label = get(conf, settings::LABEL).ok_or("no label= in the settings")?;
        write_private(SETTINGS, conf)?;
        let root = format!("LABEL={label}");
        let mut args = vec!["auto", &root, "--settings", SETTINGS];
        if let Some(n) = net {
            args.extend(["--net", n]);
        }
        spawn(&args)
    }

    /// `auto`, `store` and `remove` stop at their next safe point.
    fn cancel(&self) {
        let _ = fs::write(CANCEL, "");
    }

    fn stores(&self) -> bool {
        true
    }

    fn store(&self, image: &str, dev: &str, live: bool) -> Result<Child, String> {
        let mut args = vec!["store", "--to", dev];
        if live {
            args.push("--live");
        }
        spawn(&[&args[..], &["--", image]].concat())
    }

    fn removes(&self) -> bool {
        true
    }

    fn remove(&self, drive: &str, n: u32, name: &str) -> Result<Child, String> {
        spawn(&["remove", drive, &n.to_string(), "--name", name, "-y"])
    }

    /// update='s host.
    fn updates_from(&self) -> Option<&str> {
        let rest = self.update?.strip_prefix("https://")?;
        rest.split('/').next()
    }

    fn update(&self, esp: &str, check: bool, net: Option<&str>) -> Result<Child, String> {
        let mut args = vec!["update", "--esp", esp];
        if check {
            args.push("--check");
        }
        if let Some(n) = net {
            args.extend(["--net", n]);
        }
        spawn(&args)
    }
}

/// A partition "Remove Linux…" offers: its drive, it, and the system on it, where its root can be read.
pub(crate) struct Ours<'a> {
    pub drive: &'a Drive,
    pub part: &'a Partition,
    pub system: Option<String>,
}

/// The partitions an installer made in free space ([`MARK`]).
pub(crate) fn ours<'a>(found: &'a Found, system: &dyn Fn(&Drive, &Partition) -> Option<String>) -> Vec<Ours<'a>> {
    let mut v = vec![];
    for d in found.drives.iter().filter(|d| d.table == Table::Gpt) {
        for p in d.parts.iter().filter(|p| p.name.starts_with(MARK)) {
            v.push(Ours { drive: d, part: p, system: system(d, p) });
        }
    }
    v
}

/// The system on partition `p` of `d`: the title of the first of its boot entries, read with the partition mounted
/// read-only; None where there is none.
pub(crate) fn system(d: &Drive, p: &Partition) -> Option<String> {
    let entries = with_store(&part_node(&d.name, p.n), |top| bls::Root(top).entries()).ok()?;
    entries.first().map(|(conf, e)| bls::title(conf, e)).filter(|t| !t.is_empty())
}

/// "fedora on Samsung SSD (nvme0n1)": its label, else its GPT name without the mark.
pub(crate) fn our_title(o: &Ours) -> String {
    let name = o.part.name.strip_prefix(MARK).unwrap_or(&o.part.name);
    format!("{} on {}", if o.part.label.is_empty() { name } else { &o.part.label }, model(o.drive))
}

/// "Partition 5 of nvme0n1, 64 GB, Fedora Linux 42".
fn our_about(o: &Ours) -> String {
    let system = o.system.as_ref().map_or(String::new(), |s| format!(", {s}"));
    format!("Partition {} of {}, {}{system}", o.part.n, o.drive.name, size(o.part.size))
}

/// "Remove Linux…": a partition an installer made in free space picked, deleted once agreed to twice.
pub(crate) fn remove_flow(
    s: &mut dyn Screens,
    i: &dyn Installer,
    look: &dyn Fn(bool) -> Found,
    system: &dyn Fn(&Drive, &Partition) -> Option<String>,
) -> Outcome {
    s.busy("Looking for systems");
    let found = look(false);
    let all = ours(&found, system);
    if all.is_empty() {
        s.tell("Nothing to remove", "No partition here was made by Install Linux… in free space.");
        return Outcome::Nothing;
    }
    loop {
        let lines: Vec<Line> = all.iter().map(|o| line(our_title(o), our_about(o), "disk")).collect();
        let Some(n) = s.choose("Remove", &lines, 0) else { return Outcome::Nothing };
        let o = &all[n];
        let (p, drive) = (o.part, model(o.drive));
        let then = renumbered(o.drive, p.n, false);
        let confirm = [
            line("Back", "", "advanced"),
            line(
                format!("Delete partition {} of {drive}", p.n),
                format!("{}. All on it is deleted. {then}Nothing else on the drive changes.", our_about(o)),
                "warning",
            ),
        ];
        if s.choose(&format!("Remove {}?", our_title(o)), &confirm, 0) != Some(1) {
            continue;
        }
        let again = [line("Back", "", "advanced"), line("Delete it", "This cannot be undone.", "warning")];
        if s.choose(&format!("Delete partition {} of {drive} for good?", p.n), &again, 0) != Some(1) {
            continue;
        }
        log!("remove: partition {} ({}) of {}", p.n, p.name, o.drive.name);
        let child = match i.remove(&o.drive.name, p.n, &p.name) {
            Ok(c) => c,
            Err(e) => {
                s.tell("The installer did not start", &e);
                return Outcome::Nothing;
            }
        };
        return match run_child(s, i, child, &format!("Removing {}", our_title(o)), Doing::Remove) {
            true => Outcome::Boot,
            false => Outcome::Nothing,
        };
    }
}
