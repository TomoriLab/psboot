//! psboot's own installer, psboot-install, where a platform's build put it in psboot's initramfs with its config
//! (psboot_images::installer): the image in a new partition in a drive's free space, sized here, nothing else on the
//! drive changed; and "Remove Linux…", which deletes such a partition again.
use super::{Doing, Drive, Found, Installer, Line, Outcome, Screens, Target, line, model, run_child, size};
use crate::log;
use psboot_blk::drives::{Partition, Table};
use psboot_blk::free::{self as room, MARK};
use psboot_blk::gpt::Entry;
use psboot_images::installer::{CANCEL, COMMAND, CONF, FREE, LIST};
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
}

fn command() -> PathBuf {
    Path::new("/").join(COMMAND)
}

/// psboot-install with its config's list, where the initramfs has both.
pub(crate) fn installer() -> Option<&'static dyn Installer> {
    static FOUND: OnceLock<Option<Free>> = OnceLock::new();
    let found = FOUND.get_or_init(|| {
        let conf = fs::read_to_string(Path::new("/").join(CONF)).ok().filter(|_| command().exists())?;
        Some(Free { list: Box::leak(get(&conf, LIST)?.into()) })
    });
    found.as_ref().map(|f| f as &dyn Installer)
}

/// The bytes a new partition can take on `d`, as psboot_blk::free finds them; psboot-install checks the table
/// itself when it starts.
pub(crate) fn room_on(d: &Drive) -> Result<u64, String> {
    if d.table != Table::Gpt {
        return Err("no GPT".into());
    }
    let s = d.sector;
    let entries: Vec<Entry> = d
        .parts
        .iter()
        .map(|p| Entry {
            n: p.n,
            kind: p.kind.clone(),
            uuid: String::new(),
            name: p.name.clone(),
            first_lba: p.start / s,
            last_lba: ((p.start + p.size) / s).saturating_sub(1),
            attrs: 0,
        })
        .collect();
    let usable = (d.usable.0 / s, (d.usable.1 / s).saturating_sub(1));
    room::room(s, usable, 128, &entries).map(|r| r.bytes(s))
}

/// The drives with [`MIN`] free or more, where it can be used.
pub(crate) fn targets(drives: &[Drive]) -> Vec<Target> {
    let target = |d: &Drive| {
        let free = room_on(d).ok().filter(|&b| b >= MIN)?;
        let (t, drive, bytes) = (settings::TARGET, settings::DRIVE, settings::DRIVE_SIZE);
        let settings = format!("{t}={FREE}\n{drive}={}\n{bytes}={}\n", d.name, d.size);
        let what = if d.usb { "USB drive" } else { "Drive" };
        Some(Target { drive: d.name.clone(), what: what.into(), settings, running: true, free })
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

/// The root's label for the image `name`: its letters, digits, - and _, 12 at most (as XFS takes), "linux" for none;
/// with -2, -3... while a partition on a drive here has it.
pub(crate) fn label(name: &str, drives: &[Drive]) -> String {
    let ok = |c: &char| c.is_ascii_alphanumeric() || "-_".contains(*c);
    let base: String = name.chars().map(|c| c.to_ascii_lowercase()).filter(ok).take(12).collect();
    let base = if base.is_empty() { "linux".to_string() } else { base };
    let taken = |l: &str| drives.iter().flat_map(|d| &d.parts).any(|p| p.label == l || p.name == format!("{MARK}{l}"));
    let nth = |n: usize| match n {
        1 => base.clone(),
        n => format!("{}-{n}", &base[..base.len().min(12 - 1 - n.to_string().len())]),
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
}

/// A partition "Remove Linux…" offers: its drive, it, and why it may not be removed, if so.
pub(crate) struct Ours<'a> {
    pub drive: &'a Drive,
    pub part: &'a Partition,
    pub out: Option<String>,
}

/// The partitions an installer made in free space ([`MARK`]), each removable only from the end of its table.
pub(crate) fn ours(found: &Found) -> Vec<Ours<'_>> {
    let mut v = vec![];
    for d in found.drives.iter().filter(|d| d.table == Table::Gpt) {
        for p in d.parts.iter().filter(|p| p.name.starts_with(MARK)) {
            let after = d.parts.iter().map(|q| q.n).filter(|&n| n > p.n).max();
            let out = after.map(|n| format!("partition {n} comes after it in the table; remove that first"));
            v.push(Ours { drive: d, part: p, out });
        }
    }
    v
}

/// "fedora on Samsung SSD (nvme0n1)".
pub(crate) fn our_title(o: &Ours) -> String {
    let name = o.part.name.strip_prefix(MARK).unwrap_or(&o.part.name);
    format!("{} on {}", if o.part.label.is_empty() { name } else { &o.part.label }, model(o.drive))
}

/// "Remove Linux…": a partition an installer made in free space picked, deleted once agreed to.
pub(crate) fn remove_flow(s: &mut dyn Screens, i: &dyn Installer, look: &dyn Fn(bool) -> Found) -> Outcome {
    s.busy("Looking for systems");
    let found = look(false);
    let all = ours(&found);
    let usable: Vec<&Ours> = all.iter().filter(|o| o.out.is_none()).collect();
    if usable.is_empty() {
        let why: Vec<String> =
            all.iter().map(|o| format!("{}: {}", our_title(o), o.out.as_deref().unwrap_or(""))).collect();
        let note = match why.is_empty() {
            true => "No partition here was made by Install Linux… in free space.".to_string(),
            false => why.join("\n"),
        };
        s.tell("Nothing to remove", &note);
        return Outcome::Nothing;
    }
    loop {
        let about = |o: &Ours| format!("Partition {}, {}", o.part.n, size(o.part.size));
        let lines: Vec<Line> = usable.iter().map(|o| line(our_title(o), about(o), "disk")).collect();
        let Some(n) = s.choose("Remove", &lines, 0) else { return Outcome::Nothing };
        let o = usable[n];
        let (p, drive) = (o.part, model(o.drive));
        let confirm = [
            line("Back", "", "advanced"),
            line(
                format!("Delete partition {} of {drive}", p.n),
                format!("{}, {}: all on it goes; nothing else on the drive changes.", p.name, size(p.size)),
                "warning",
            ),
        ];
        if s.choose(&format!("Delete {}?", our_title(o)), &confirm, 0) != Some(1) {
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
