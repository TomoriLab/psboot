//! Where an install goes: a platform's drive, as its settings' `target=` names it.
use crate::root::{Root, write_root};
use crate::{Dev, Res};
use psboot_blk::probe::probe;
use psboot_images::settings::Filesystem;
use std::fs::File;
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
