//! Where an install goes: a platform's drive, as its settings' `target=` names it.
use crate::config::config;
use crate::root::{Root, write_root};
use crate::{Dev, Res};
use psboot_blk::probe::probe;
use psboot_images::settings::{self, Filesystem};
use std::fs::{self, File};
use std::io::Read;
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
}

pub fn install(t: &mut dyn Target, image: &str, yes: bool, root: &Root) -> Res {
    let (part, p, esp) = t.open_root(root)?;
    write_root(image, &part, p, root, esp.as_deref(), yes, |d| t.boot_files(d, root))?;
    t.done(root);
    Ok(())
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
