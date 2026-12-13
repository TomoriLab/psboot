//! `target=free`: the root in one new partition in the free space of the drive the settings name, nothing else on
//! that drive changed (psboot_blk::free says where it may go), and no boot files: psboot finds the root's own, in
//! ostree's /boot, when it scans the partitions. `remove` deletes such a partition again.
use crate::auto::Step;
use crate::root::Root;
use crate::target::{Target, named_disk};
use crate::{Dev, Res, ask, blkpg, log, open, part_path, sysfs};
use psboot_blk::free::{self, ALIGN, MARK};
use psboot_blk::gpt::{self, Entry};
use psboot_images::settings::Backend;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::{FileExt, FileTypeExt};
use std::path::Path;

/// The root's label when the settings name none.
pub const LABEL: &str = "linux";

/// A disk's logical sector size.
pub fn sector_of(disk: &str) -> u64 {
    sysfs(disk, "queue/logical_block_size").and_then(|s| s.parse().ok()).unwrap_or(512)
}

fn is_block(path: &str) -> bool {
    fs::metadata(path).is_ok_and(|m| m.file_type().is_block_device())
}

/// A new random GUID (version 4).
fn guid() -> Res<String> {
    let mut g = [0; 16];
    File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut g)).map_err(|e| format!("/dev/urandom: {e}"))?;
    g[7] = g[7] & 0x0f | 0x40;
    g[8] = g[8] & 0x3f | 0x80;
    Ok(gpt::guid(&g))
}

/// The used entries of the GPT on `f` and the one to add for a root labelled `label`: in the room psboot_blk::free
/// finds, `bytes` of it or all of it. Writes nothing.
pub fn plan(f: &File, sector: u64, bytes: Option<u64>, label: &str) -> Res<(Vec<Entry>, Entry)> {
    let (l, was) = gpt::both(f, sector)?;
    let room = free::room(sector, (l.first_usable, l.last_usable), l.entries, &was)?;
    let (first_lba, last_lba) = free::sized(&room, sector, bytes)?;
    let name = format!("{MARK}{label}");
    if name.encode_utf16().count() > 36 {
        return Err(format!("{name}: longer than a GPT name's 36 characters"));
    }
    let kind = if gpt::ROOT.is_empty() { gpt::LINUX_DATA } else { gpt::ROOT };
    let e = Entry { n: room.slot, kind: kind.into(), uuid: guid()?, name, first_lba, last_lba, attrs: 0 };
    Ok((was, e))
}

/// `e` added to the GPT on `f`, which still has `was`: the first MiB of its partition emptied, then the entry, read
/// back.
pub fn add(f: &File, sector: u64, was: &[Entry], e: &Entry) -> Res {
    if gpt::both(f, sector)?.1 != was {
        return Err("its partitions changed since they were read".into());
    }
    let mib = vec![0; ALIGN.min((e.last_lba + 1 - e.first_lba) * sector) as usize];
    f.write_all_at(&mib, e.first_lba * sector).and_then(|_| f.sync_data()).map_err(|e| e.to_string())?;
    gpt::set_entry(f, sector, was, e.n, Some(e)).map_err(|e| e.to_string())?;
    let mut want = was.to_vec();
    want.push(e.clone());
    want.sort_by_key(|x| x.n);
    read_back(f, sector, &want)
}

fn read_back(f: &File, sector: u64, want: &[Entry]) -> Res {
    match gpt::both(f, sector) {
        Ok((_, now)) if now == want => Ok(()),
        Ok(_) => Err("its table read back is not the one written".into()),
        Err(e) => Err(format!("its table read back: {e}")),
    }
}

/// The used entries of the GPT on `f` and its partition `n`, when that is one to remove (psboot_blk::free) and, with
/// `name`, still named so. Writes nothing.
pub fn removal(f: &File, sector: u64, n: u32, name: Option<&str>) -> Res<(Vec<Entry>, Entry)> {
    let (l, was) = gpt::both(f, sector)?;
    free::checked((l.first_usable, l.last_usable), &was)?;
    let e = free::removable(&was, n)?.clone();
    if let Some(name) = name.filter(|&w| w != e.name) {
        return Err(format!("partition {n} is named {}, not {name}", e.name));
    }
    Ok((was, e))
}

/// Partition `n` taken out of the GPT on `f`, which still has `was`; read back.
pub fn delete(f: &File, sector: u64, was: &[Entry], n: u32) -> Res {
    gpt::set_entry(f, sector, was, n, None).map_err(|e| e.to_string())?;
    let want: Vec<Entry> = was.iter().filter(|e| e.n != n).cloned().collect();
    read_back(f, sector, &want)
}

fn whole_disk(drive: &str) -> Res<String> {
    let disk = if drive.starts_with('/') { drive.to_string() } else { format!("/dev/{drive}") };
    if sysfs(&disk, "partition").is_some() {
        return Err(format!("{disk} is a partition, not a whole disk"));
    }
    Ok(disk)
}

fn open_rw(disk: &str) -> Res<File> {
    OpenOptions::new().read(true).write(true).open(disk).map_err(|e| format!("{disk}: {e}"))
}

/// `remove DRIVE N`: partition N of the whole disk DRIVE deleted from its table once agreed to, when psboot's
/// installer made it and it is the table's last; with `name`, only while it is named so. The kernel lets go of it
/// first, which it does not while it is in use.
pub fn remove(drive: &str, n: u32, name: Option<&str>, yes: bool) -> Res {
    let disk = whole_disk(drive)?;
    let sector = sector_of(&disk);
    let f = File::open(&disk).map_err(|e| format!("{disk}: {e}"))?;
    let (was, e) = removal(&f, sector, n, name).map_err(|e| format!("{disk}: {e}; not changing it"))?;
    drop(f);
    let part = part_path(&disk, n);
    let mib = ((e.last_lba + 1 - e.first_lba) * sector) >> 20;
    log(&format!("{part}: {}, {mib} MiB", e.name));
    ask(yes, &format!("This deletes {part} and all on it; nothing else on {disk} changes."), "DELETE")?;
    if is_block(&disk) {
        blkpg::kernel_del(&disk, n)?;
    }
    delete(&open_rw(&disk)?, sector, &was, n).map_err(|e| format!("{disk}: {e}"))?;
    log(&format!("{part} ({}) deleted; the rest of {disk} is as it was", e.name));
    Ok(())
}

/// Where [`Free::find`] puts the root.
struct At {
    disk: String,
    sector: u64,
    was: Vec<Entry>,
    entry: Entry,
}

/// The drive a menu named by its kernel name and size, a new partition of `size` bytes (all of the room without)
/// added to it once the image and the runtime are found.
pub struct Free {
    name: String,
    bytes: u64,
    size: Option<u64>,
    at: Option<At>,
}

impl Free {
    pub fn new(name: &str, bytes: u64, size: Option<u64>) -> Free {
        Free { name: name.into(), bytes, size, at: None }
    }

    fn at(&self) -> Res<&At> {
        self.at.as_ref().ok_or_else(|| "no drive found yet".into())
    }
}

impl Target for Free {
    fn name(&self) -> &'static str {
        LABEL
    }

    fn find(&mut self, _image: &str, root: &Root) -> Res {
        if root.backend != Backend::Ostree {
            return Err(format!(
                "a root in free space is installed with ostree only: {} keeps its boot files on an ESP",
                root.backend.name()
            ));
        }
        let disk = named_disk(&self.name, self.bytes)?;
        let sector = sector_of(&disk);
        let f = File::open(&disk).map_err(|e| format!("{disk}: {e}"))?;
        let (was, entry) =
            plan(&f, sector, self.size, &root.label).map_err(|e| format!("{disk}: {e}; not changing it"))?;
        log(&format!(
            "{disk}: partition {} ({}), {} MiB of its free space, once the image and the runtime are found; \
             nothing else on it changes",
            entry.n,
            entry.name,
            ((entry.last_lba + 1 - entry.first_lba) * sector) >> 20
        ));
        self.at = Some(At { disk, sector, was, entry });
        Ok(())
    }

    fn prepare(&mut self, _image: &str, _root: &Root) -> Res {
        let a = self.at()?;
        let (disk, e) = (&a.disk, &a.entry);
        let step = Step::start("adding the partition")?;
        let mut f = open_rw(disk)?;
        let size = f.seek(SeekFrom::End(0)).map_err(|e| format!("{disk}: {e}"))?;
        if size != self.bytes {
            return Err(format!("{disk} has {size} bytes now, not {}; not changing it", self.bytes));
        }
        log(&format!("{disk}: adding partition {} ({})", e.n, e.name));
        add(&f, a.sector, &a.was, e).map_err(|e| format!("{disk}: {e}"))?;
        drop((f, step));
        if is_block(disk) {
            blkpg::kernel_parts(disk, a.sector, &[(e.n, e.first_lba, e.last_lba)])?;
        }
        log(&format!("installing to {}", part_path(disk, e.n)));
        Ok(())
    }

    fn open_root(&self, _root: &Root) -> Res<(String, Dev, Option<String>)> {
        let a = self.at()?;
        let part = part_path(&a.disk, a.entry.n);
        Ok((part.clone(), open(&part, "was the drive unplugged?", true)?, None))
    }

    fn boot_files(&mut self, _dir: &Path, _root: &Root) -> Res {
        log("no boot files: psboot finds the root's own in its /boot");
        Ok(())
    }

    /// Nothing an image store may be on: the partition does not exist yet.
    fn parts(&self) -> Vec<String> {
        vec![]
    }
}

#[cfg(test)]
mod tests;
