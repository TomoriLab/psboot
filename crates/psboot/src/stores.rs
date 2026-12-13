//! Image stores (psboot_images::store) on the drives here, read-only: the layouts in them, each with the catalog it
//! was stored by and its live files' description, if it has whole ones (psboot_images::live). What "Install Linux…"
//! installs from and "Try Linux…" boots.
use crate::{log, scratch};
use psboot_blk::drives::Drive;
use psboot_core::disk;
use psboot_images::live::{self, Description};
use psboot_images::store::{self as layout, CATALOG, DIR, INDEX_JSON, OCI_LAYOUT};
use std::ffi::CString;
use std::fs;
use std::io::Read;
use std::path::Path;

/// The most a layout's index.json or catalog.json may have.
const JSON_MAX: u64 = 4 << 20;

/// A layout in an image store: the drive it is on, the file system's device, its directory's name, its index.json,
/// the catalog it was stored by, and what its live files are.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Layout {
    pub drive: String,
    pub dev: String,
    pub name: String,
    pub index: String,
    pub catalog: Option<Vec<u8>>,
    pub live: Option<Description>,
}

/// The device of partition `n` of the disk `disk`.
pub(crate) fn part_node(disk: &str, n: u32) -> String {
    match disk.ends_with(|c: char| c.is_ascii_digit()) {
        true => format!("/dev/{disk}p{n}"),
        false => format!("/dev/{disk}{n}"),
    }
}

/// `dev`'s file system mounted read-only, without replaying a journal, while `f` reads it at its top.
pub(crate) fn with_store<T>(dev: &str, f: impl FnOnce(&Path) -> T) -> Result<T, String> {
    let at = format!("{}/{}", scratch::STORES, dev.trim_start_matches("/dev/"));
    fs::create_dir_all(&at)
        .and_then(|_| disk::peek_at(Path::new(dev), &at, false))
        .map_err(|e| format!("{dev}: {e}"))?;
    let r = f(Path::new(&at));
    if let Ok(c) = CString::new(at.clone()) {
        disk::umount(&c);
    }
    let _ = fs::remove_dir(&at);
    Ok(r)
}

/// The layouts in the image stores on `d`: a FAT, exFAT or ext4 partition's, or the whole disk's file system's.
pub(crate) fn stores_on(d: &Drive) -> Vec<Layout> {
    let store = |fs: &str| layout::FileSystem::of(fs).is_some();
    let mut devs: Vec<String> = d.parts.iter().filter(|p| store(&p.fs)).map(|p| part_node(&d.name, p.n)).collect();
    if d.parts.is_empty() && store(&d.fs) {
        devs.push(format!("/dev/{}", d.name));
    }
    let mut out = vec![];
    for dev in devs {
        match with_store(&dev, |top| read_store(&top.join(DIR), &d.name, &dev)) {
            Ok(found) => {
                if !found.is_empty() {
                    let live = found.iter().filter(|l| l.live.is_some()).count();
                    log!("an image store on {dev}: {} layouts, {live} with live files", found.len());
                }
                out.extend(found);
            }
            Err(e) => log!("{e}"),
        }
    }
    out
}

fn read(p: &Path, max: u64) -> Option<Vec<u8>> {
    let mut b = vec![];
    fs::File::open(p).ok()?.take(max).read_to_end(&mut b).ok()?;
    Some(b)
}

/// The layouts under `images`, by their directories' names.
pub(crate) fn read_store(images: &Path, drive: &str, dev: &str) -> Vec<Layout> {
    let mut dirs: Vec<_> = fs::read_dir(images).into_iter().flatten().flatten().map(|e| e.path()).collect();
    dirs.sort();
    dirs.iter()
        .filter_map(|d| {
            layout::layout(&String::from_utf8(read(&d.join(OCI_LAYOUT), JSON_MAX)?).ok()?).ok()?;
            let index = String::from_utf8(read(&d.join(INDEX_JSON), JSON_MAX)?).ok()?;
            let name = d.file_name()?.to_str()?.to_string();
            let live = read(&d.join(live::DIR).join(live::DESCRIPTION), live::DESCRIPTION_MAX)
                .and_then(|t| String::from_utf8(t).ok())
                .map(|t| Description::parse(&t))
                .and_then(|r| r.map_err(|e| log!("{}: live files: {e}", d.display())).ok())
                .filter(|l| layout::holds(&index, &l.digest) == Ok(true));
            Some(Layout {
                drive: drive.into(),
                dev: dev.into(),
                name,
                index,
                catalog: read(&d.join(CATALOG), JSON_MAX),
                live,
            })
        })
        .collect()
}
