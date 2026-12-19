//! Where an install goes: a platform's drive, as its settings' `target=` names it.
use crate::config::config;
use crate::root::{Root, write_root};
use crate::runtime::Esp;
use crate::{Dev, Res};
use psboot_blk::probe::probe;
use psboot_images::settings::{self, Filesystem};
use std::fs::{self, File};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::path::Path;

pub trait Target {
    /// The root partition's GPT name, and the root's label unless the settings name one.
    fn name(&self) -> &'static str;
    /// For `auto`: finds the disk, refusing what the install must not write to, and writes nothing.
    fn find(&mut self, image: &str, root: &Root) -> Res;
    /// For `auto`, after [`Target::find`] and once the image and the runtime are known to be there: makes the disk
    /// ready, partitioning it when it has to.
    fn prepare(&mut self, image: &str, root: &Root) -> Res;
    /// For `auto`, when the install failed after [`Target::prepare`] succeeded: what prepare made taken back, said
    /// for the log; None when it made nothing to take back. The error says how to take it back by hand.
    fn undo(&mut self, _root: &Root) -> Res<Option<String>> {
        Ok(None)
    }
    /// The root partition opened for writing, and the ESP for a backend that uses one. Writes nothing.
    fn open_root(&self, root: &Root) -> Res<(String, Dev, Option<String>)>;
    /// With the new root mounted at dir: the boot files, where the platform's loader reads them.
    fn boot_files(&mut self, dir: &Path, root: &Root) -> Res;
    fn done(&self, _root: &Root) {}
    /// What the install writes, known from [`Target::find`]: disks whose every partition, and partitions, an image
    /// store is not looked for on.
    fn parts(&self) -> Vec<String>;
    /// An ESP that keeps the platform's loader, for a backend that keeps its boot files on one: given to the method
    /// to put them beside it, never formatted. Known from [`Target::prepare`]; none by default.
    fn shared_esp(&self) -> Option<String> {
        None
    }
    /// Partitions the method must not write, known from [`Target::prepare`]: read-only while it runs, and the
    /// install fails when the kernel counted a write to one. None by default.
    fn keep(&self) -> Vec<String> {
        vec![]
    }
}

pub fn install(t: &mut dyn Target, image: &str, yes: bool, root: &Root) -> Res {
    let (part, p, esp) = t.open_root(root)?;
    let esp = match t.shared_esp() {
        Some(s) => Some(Esp::Shared(s)),
        None => esp.map(Esp::Format),
    };
    let kept = Kept::new(&t.keep())?;
    write_root(image, &part, p, root, esp.as_ref(), yes, |d| {
        t.boot_files(d, root).and_then(|()| crate::kernel::for_install(d))
    })?;
    kept.unwritten()?;
    drop(kept);
    t.done(root);
    Ok(())
}

/// linux/fs.h: a block device's read-only flag.
const BLKROSET: libc::Ioctl = 0x125d;
const BLKROGET: libc::Ioctl = 0x125e;

/// Partitions made read-only (BLKROSET), each as it was again when this goes: the kernel then refuses to mount one
/// writable and to write through a new handle on it. With what the kernel had counted written to each.
pub(crate) struct Kept {
    parts: Vec<(String, File, bool, Option<Written>)>,
}

/// From a block device's sysfs `stat`: writes, sectors written, discards.
type Written = Vec<u64>;

fn written(part: &str) -> Option<Written> {
    let name = Path::new(part).file_name()?.to_str()?;
    let stat = fs::read_to_string(Path::new("/sys/class/block").join(name).join("stat")).ok()?;
    let v: Vec<u64> = stat.split_whitespace().filter_map(|w| w.parse().ok()).collect();
    Some([4, 6, 11, 13].iter().filter_map(|&i| v.get(i).copied()).collect())
}

fn read_only(f: &File) -> std::io::Result<bool> {
    let mut ro: libc::c_int = 0;
    match unsafe { libc::ioctl(f.as_raw_fd(), BLKROGET, &mut ro) } {
        0 => Ok(ro != 0),
        _ => Err(std::io::Error::last_os_error()),
    }
}

fn set_read_only(f: &File, ro: bool) -> std::io::Result<()> {
    let v: libc::c_int = ro.into();
    match unsafe { libc::ioctl(f.as_raw_fd(), BLKROSET, &v) } {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error()),
    }
}

impl Kept {
    /// Each of `parts` read-only; refused, all as they were, when one cannot be.
    pub(crate) fn new(parts: &[String]) -> Res<Kept> {
        let mut kept = Kept { parts: vec![] };
        for p in parts {
            let f = File::open(p).map_err(|e| format!("{p}: {e}; not installing"))?;
            let was = read_only(&f).map_err(|e| format!("{p}: its read-only flag: {e}; not installing"))?;
            set_read_only(&f, true).map_err(|e| format!("{p}: not made read-only: {e}; not installing"))?;
            kept.parts.push((p.clone(), f, was, written(p)));
        }
        if !parts.is_empty() {
            crate::log(&format!("read-only while the image is written: {}", parts.join(", ")));
        }
        Ok(kept)
    }

    /// Nothing was written to any of them, as the kernel counts.
    pub(crate) fn unwritten(&self) -> Res {
        for (p, _, _, before) in &self.parts {
            if written(p) != *before {
                return Err(format!(
                    "{p}, which this install was not to change, was written to while the image was written: check \
                     it before you start from it"
                ));
            }
        }
        Ok(())
    }
}

/// A partition's read-only flag, for the tests.
#[cfg(test)]
pub(crate) fn tests_read_only(p: &str) -> bool {
    read_only(&File::open(p).unwrap()).unwrap()
}

#[cfg(test)]
pub(crate) fn tests_set_read_only(p: &str, ro: bool) {
    set_read_only(&File::open(p).unwrap(), ro).unwrap()
}

impl Drop for Kept {
    fn drop(&mut self) {
        for (p, f, was, _) in &self.parts {
            if let Err(e) = set_read_only(f, *was) {
                crate::log(&format!("{p}: its read-only flag not set back: {e}; a restart clears it"));
            }
        }
    }
}

/// The disk the settings name by `drive=` and `drive_size=`, as /dev/<name>: None without them, refused when the
/// two do not name one whole disk. Writes nothing.
pub fn named(conf: &str) -> Res<Option<String>> {
    let Some((name, size)) = settings::drive(conf)? else { return Ok(None) };
    named_in(&config().sys_block, name, size).map(Some)
}

/// The whole disk `name` of `size` bytes, as /dev/<name>; refused as [`named`] refuses it.
pub fn named_disk(name: &str, size: u64) -> Res<String> {
    named_in(&config().sys_block, name, size)
}

fn named_in(sys: &Path, name: &str, size: u64) -> Res<String> {
    let dir = sys.join(name);
    if !dir.exists() {
        return Err(format!("no disk {name}: was the drive unplugged?"));
    }
    if dir.join("partition").exists() {
        return Err(format!("{name} is a partition, not a whole disk"));
    }
    let sectors = fs::read_to_string(dir.join("size")).ok().and_then(|s| s.trim().parse::<u64>().ok());
    match sectors.map(|s| s * 512) {
        Some(n) if n == size => Ok(format!("/dev/{name}")),
        Some(n) => Err(format!("{name} has {n} bytes, not {size}: another drive than the one chosen; not changing it")),
        None => Err(format!("{name}: no size")),
    }
}

/// Nothing there, or a root without its label yet.
pub fn unfinished(t: &str, l: &str) -> bool {
    l.is_empty() && (t == "?" || Filesystem::named(t).is_ok())
}

/// The file system's type and label, "?" for none it knows.
pub fn fs_on(part: &str) -> (&'static str, String) {
    match probe(Path::new(part)) {
        Some(f) => (f.kind, f.label),
        None => (other_signature(part).unwrap_or("?"), String::new()),
    }
}

/// Data the probe does not know as a file system but that is someone's: (offset, magic, blkid's name).
const OTHER_SIGNATURES: [(usize, &[u8], &str); 6] = [
    (0, b"LUKS\xba\xbe", "crypto_LUKS"),
    (0, b"SKUL\xba\xbe", "crypto_LUKS"),
    (0, b"LABELONE", "LVM2_member"),
    (512, b"LABELONE", "LVM2_member"),
    (4086, b"SWAPSPACE2", "swap"),
    (4086, b"SWAP-SPACE", "swap"),
];

fn other_signature(part: &str) -> Option<&'static str> {
    let mut b = vec![0; 4096];
    File::open(part).ok()?.read_exact(&mut b).ok()?;
    OTHER_SIGNATURES.iter().find(|(at, magic, _)| b[*at..].starts_with(magic)).map(|s| s.2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drive_by_name_and_size() {
        let sys = std::env::temp_dir().join(format!("psboot-install-named-{}", std::process::id()));
        for (name, sectors, part) in [("sda", 1000u64, false), ("sda1", 10, true)] {
            fs::create_dir_all(sys.join(name)).unwrap();
            fs::write(sys.join(name).join("size"), format!("{sectors}\n")).unwrap();
            if part {
                fs::write(sys.join(name).join("partition"), "1\n").unwrap();
            }
        }
        assert_eq!(named_in(&sys, "sda", 512_000), Ok("/dev/sda".into()));
        let other = named_in(&sys, "sda", 512_512).unwrap_err();
        assert_eq!(other, "sda has 512000 bytes, not 512512: another drive than the one chosen; not changing it");
        assert_eq!(named_in(&sys, "sda1", 5120), Err("sda1 is a partition, not a whole disk".into()));
        assert_eq!(named_in(&sys, "sdb", 1), Err("no disk sdb: was the drive unplugged?".into()));
        fs::remove_dir_all(&sys).unwrap();
    }
}
