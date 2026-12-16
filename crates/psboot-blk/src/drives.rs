//! Every whole disk the kernel has, blank ones too: what sysfs says of it, its partition table and partitions,
//! read and nothing mounted.
use crate::gpt;
use crate::probe::probe_at;
use std::fs::{self, File};
use std::os::unix::fs::FileExt;
use std::path::Path;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Table {
    #[default]
    None,
    Gpt,
    Mbr,
}

impl Table {
    /// "gpt", "mbr" or "".
    pub fn name(self) -> &'static str {
        match self {
            Table::None => "",
            Table::Gpt => "gpt",
            Table::Mbr => "mbr",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Partition {
    pub n: u32,
    /// Bytes from the start of the disk, and its size in bytes.
    pub start: u64,
    pub size: u64,
    /// A GPT's name.
    pub name: String,
    /// A GPT's type GUID, an MBR's type as two hex digits ("83").
    pub kind: String,
    /// The file system on it ("vfat"...) and its label, where [`crate::probe`] knows it.
    pub fs: String,
    pub label: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Drive {
    /// The kernel's name: "sda", "nvme0n1".
    pub name: String,
    /// In bytes.
    pub size: u64,
    /// Its logical sector size.
    pub sector: u64,
    pub removable: bool,
    pub usb: bool,
    /// sysfs' model text; empty where it has none.
    pub model: String,
    pub table: Table,
    /// A GPT's room for partitions: bytes from its first usable LBA to after its last; else 0 and 0.
    pub usable: (u64, u64),
    /// A GPT's slots, used or not (128 for one whose header is elsewhere); else 0.
    pub slots: u32,
    /// A file system on the whole disk, and its label.
    pub fs: String,
    pub label: String,
    pub parts: Vec<Partition>,
}

/// Not disks to install on: loop devices, RAM disks, device mapper and MD volumes, optical drives.
const NOT: [&str; 6] = ["loop", "ram", "zram", "dm-", "md", "sr"];

/// Every whole disk in /sys/class/block, by name; none with no medium (a card reader without a card).
pub fn list() -> Vec<Drive> {
    list_in(Path::new("/sys/class/block"), Path::new("/dev"))
}

/// [`list`], from the sysfs class directory `sys`, the nodes in `dev`.
pub fn list_in(sys: &Path, dev: &Path) -> Vec<Drive> {
    let mut names: Vec<String> = fs::read_dir(sys)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| !e.path().join("partition").exists())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| !NOT.iter().any(|p| n.starts_with(p)))
        .collect();
    names.sort();
    names.into_iter().filter_map(|n| drive(&sys.join(&n), &dev.join(&n), n)).collect()
}

fn drive(dir: &Path, node: &Path, name: String) -> Option<Drive> {
    let text = |f: &str| fs::read_to_string(dir.join(f)).map(|s| s.trim().to_string()).unwrap_or_default();
    let size = text("size").parse::<u64>().ok()?.checked_mul(512).filter(|&s| s > 0)?;
    let sector = text("queue/logical_block_size").parse().ok().filter(|s: &u64| s.is_power_of_two()).unwrap_or(512);
    let model = Some(text("device/model")).filter(|m| !m.is_empty()).unwrap_or_else(|| text("device/name"));
    let mut d = Drive {
        name,
        size,
        sector,
        removable: text("removable") == "1",
        usb: crate::root::on_usb(dir),
        model,
        ..Default::default()
    };
    let Ok(f) = File::open(node) else { return Some(d) };
    if let Some(fs) = probe_at(&f, 0) {
        (d.fs, d.label) = (fs.kind.into(), fs.label);
    }
    let found = gpt::usable(&f, sector).or_else(|| gpt::usable_at(&f, gpt::elsewhere_of(node)?, sector));
    if let Some(((first, last), entries)) = found {
        d.table = Table::Gpt;
        // A table whose numbers are past any disk is not one to install beside: the drive is left out.
        d.usable = (first.checked_mul(sector)?, last.checked_add(1)?.checked_mul(sector)?);
        d.slots = gpt::slots(&f, sector).unwrap_or(128);
        d.parts = entries
            .into_iter()
            .map(|e| {
                let size = e.last_lba.checked_add(1)?.checked_sub(e.first_lba)?.checked_mul(sector)?;
                Some(part(&f, e.n, e.first_lba.checked_mul(sector)?, size, e.name, e.kind))
            })
            .collect::<Option<_>>()?;
    } else if let Some(p) = mbr(&f, sector).filter(|_| !matches!(d.fs.as_str(), "vfat" | "ntfs" | "exfat")) {
        d.table = Table::Mbr;
        d.parts = p;
    }
    Some(d)
}

fn part(f: &File, n: u32, start: u64, size: u64, name: String, kind: String) -> Partition {
    let fs = probe_at(f, start);
    let (fs, label) = fs.map_or_else(Default::default, |fs| (fs.kind.into(), fs.label));
    Partition { n, start, size, name, kind, fs, label }
}

/// Extended partitions, whose EBRs chain the logical ones.
const EXTENDED: [u8; 3] = [0x05, 0x0f, 0x85];

/// The MBR's slots at the start of `sector` bytes `b`: status, type, first LBA, sectors; None when it is no MBR.
fn slots(b: &[u8]) -> Option<[(u8, u8, u64, u64); 4]> {
    if b.get(510..512)? != [0x55, 0xaa] {
        return None;
    }
    let le = |at: usize| gpt::le(b, at, 4);
    let s = |i: usize| (b[446 + 16 * i], b[450 + 16 * i], le(454 + 16 * i), le(458 + 16 * i));
    let all = [s(0), s(1), s(2), s(3)];
    all.iter().all(|e| e.0 == 0 || e.0 == 0x80).then_some(all)
}

/// The partitions of an MBR, the primary ones by slot, then the logical ones from 5 as Linux numbers them.
fn mbr(f: &File, sector: u64) -> Option<Vec<Partition>> {
    let read = |lba: u64| {
        let mut b = vec![0; sector as usize];
        f.read_exact_at(&mut b, lba.checked_mul(sector)?).ok().map(|()| b)
    };
    let mut v = vec![];
    let mut ext = None;
    for (i, (_, kind, first, n)) in slots(&read(0)?)?.into_iter().enumerate() {
        if kind == 0 {
            continue;
        }
        let (extended, kind) = (EXTENDED.contains(&kind), format!("{kind:02x}"));
        let (n, start, size) = (i as u32 + 1, first.checked_mul(sector)?, n.checked_mul(sector)?);
        if extended {
            v.push(Partition { n, start, size, kind, ..Default::default() });
            ext = ext.or(Some(first));
        } else {
            v.push(part(f, n, start, size, String::new(), kind));
        }
    }
    let (mut at, mut n, mut seen) = (ext, 5, vec![]);
    // No EBR is read twice and at most 128 are, so a chain that loops ends.
    while let Some(ebr) = at.filter(|e| seen.len() < 128 && !seen.contains(e)) {
        seen.push(ebr);
        let Some(s) = read(ebr).as_deref().and_then(slots) else { break };
        let (_, kind, first, len) = s[0];
        if kind != 0 {
            let (start, size) = ((ebr + first).checked_mul(sector)?, len.checked_mul(sector)?);
            v.push(part(f, n, start, size, String::new(), format!("{kind:02x}")));
            n += 1;
        }
        at = EXTENDED.contains(&s[1].1).then(|| ext.unwrap_or(0) + s[1].2);
    }
    Some(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::process::{Command, Stdio};

    fn sfdisk(img: &Path, args: &[&str], script: &str) {
        let mut c = Command::new("sfdisk").arg("--quiet").args(args).arg(img).stdin(Stdio::piped()).spawn().unwrap();
        c.stdin.take().unwrap().write_all(script.as_bytes()).unwrap();
        assert!(c.wait().unwrap().success());
    }

    /// A vfat of 4 MiB labelled `label` at byte `at` of `img`.
    fn vfat(img: &Path, at: u64, label: &str) {
        let fat = img.with_extension("fat");
        let _ = fs::remove_file(&fat);
        let mut made = Command::new("mkfs.vfat");
        assert!(made.args(["-n", label, "-C"]).arg(&fat).arg("4096").stdout(Stdio::null()).status().unwrap().success());
        File::options().write(true).open(img).unwrap().write_all_at(&fs::read(&fat).unwrap(), at).unwrap();
        fs::remove_file(fat).unwrap();
    }

    /// A GPT with 4 KiB sectors, which sfdisk does not make on a file: one partition of 2048 at 256. Without
    /// gpt::write, none.
    #[cfg(feature = "write")]
    fn gpt4k(img: &Path) -> bool {
        let f = File::options().read(true).write(true).open(img).unwrap();
        let last = f.metadata().unwrap().len() / 4096 - 1;
        let l = gpt::Layout::new(4096, 0, last, 128, "5f1c1c56-8d3a-4b2e-9f0a-1d2e3f405060");
        let uuid = "01234567-89ab-cdef-0123-456789abcdef".into();
        let e = gpt::Entry {
            n: 1,
            kind: gpt::LINUX_DATA.into(),
            uuid,
            name: String::new(),
            first_lba: 256,
            last_lba: 2303,
            attrs: 0,
        };
        gpt::write(&f, &l, &[e]).unwrap();
        true
    }

    #[cfg(not(feature = "write"))]
    fn gpt4k(_: &Path) -> bool {
        false
    }

    /// sysfs as Linux has it, the nodes disk images: a GPT disk, one with 4 KiB sectors, an MBR one with a
    /// logical partition, a blank USB drive, a whole-disk FAT; what is no disk to install on.
    #[test]
    fn whole_disks() {
        let t = std::env::temp_dir().join(format!("psboot-drives-{}", std::process::id()));
        let (sys, dev, devices) = (t.join("class/block"), t.join("dev"), t.join("devices/pci0000:00"));
        fs::create_dir_all(&sys).unwrap();
        fs::create_dir_all(&dev).unwrap();
        let block = |at: &str, name: &str, mib: u64, sector: u64, files: &[(&str, &str)], parts: &[&str]| {
            let d = devices.join(at).join("block").join(name);
            fs::create_dir_all(d.join("queue")).unwrap();
            fs::create_dir_all(d.join("device")).unwrap();
            fs::write(d.join("size"), format!("{}\n", (mib << 20) / 512)).unwrap();
            fs::write(d.join("queue/logical_block_size"), format!("{sector}\n")).unwrap();
            fs::write(d.join("removable"), "0\n").unwrap();
            for (f, v) in files {
                fs::write(d.join(f), v).unwrap();
            }
            std::os::unix::fs::symlink(&d, sys.join(name)).unwrap();
            for p in parts {
                fs::create_dir_all(d.join(p)).unwrap();
                fs::write(d.join(p).join("partition"), "1\n").unwrap();
                std::os::unix::fs::symlink(d.join(p), sys.join(p)).unwrap();
            }
            File::create(dev.join(name)).unwrap().set_len(mib << 20).unwrap();
            dev.join(name)
        };
        let sda = block(
            "0000:00:17.0/ata1/host0/target0:0:0/0:0:0:0",
            "sda",
            32,
            512,
            &[("device/model", "QEMU HARDDISK   \n")],
            &["sda1", "sda2"],
        );
        sfdisk(
            &sda,
            &[],
            "label: gpt\nfirst-lba: 2048\nsize=8MiB, type=uefi, name=esp\nsize=4MiB, type=linux, name=\"root\"\n",
        );
        vfat(&sda, 1 << 20, "BOOT");
        let sde = block("0000:00:1c.0/0000:01:00.0/nvme/nvme0/nvme0n1", "nvme0n1", 64, 4096, &[], &[]);
        let big_sectors = gpt4k(&sde);
        let sdb =
            block("0000:00:17.0/ata2/host1/target1:0:0/1:0:0:0", "sdb", 32, 512, &[("device/name", "card\n")], &[]);
        sfdisk(
            &sdb,
            &[],
            "label: dos\nstart=2048, size=4MiB, type=83\nstart=10240, size=8MiB, type=5\nstart=12288, size=2MiB, type=7\nstart=18432, size=3MiB, type=c\n",
        );
        vfat(&sdb, 9 << 20, "LOGICAL");
        block(
            "0000:00:14.0/usb2/2-1/2-1:1.0/host6/target6:0:0/6:0:0:0",
            "sdc",
            8,
            512,
            &[("device/model", "Flash Disk\n")],
            &[],
        );
        let sdd = block(
            "0000:00:14.0/usb2/2-2/2-2:1.0/host7/target7:0:0/7:0:0:0",
            "sdd",
            8,
            512,
            &[("removable", "1\n")],
            &[],
        );
        vfat(&sdd, 0, "FLOPPY");
        for no in ["loop0", "dm-0", "md127", "sr0", "zram0", "ram0"] {
            block("virtual", no, 8, 512, &[], &[]);
        }
        block("0000:00:1d.0/mmc_host/mmc0/mmc0:aaaa", "mmcblk0", 0, 512, &[], &[]);

        let got = list_in(&sys, &dev);
        let names: Vec<&str> = got.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["nvme0n1", "sda", "sdb", "sdc", "sdd"]);
        let (nvme, a, b, c, d) = (&got[0], &got[1], &got[2], &got[3], &got[4]);
        if big_sectors {
            assert_eq!((nvme.sector, nvme.table, nvme.model.as_str()), (4096, Table::Gpt, ""));
            assert_eq!((nvme.parts[0].start, nvme.parts[0].size), (256 * 4096, 2048 * 4096));
            assert_eq!(nvme.usable, (6 * 4096, (64 << 20) - 5 * 4096));
        }

        assert_eq!(
            (a.size, a.sector, a.table, a.model.as_str(), a.removable, a.usb),
            (32 << 20, 512, Table::Gpt, "QEMU HARDDISK", false, false)
        );
        assert_eq!((a.usable, a.slots), ((1 << 20, (32 << 20) - 33 * 512), 128));
        let esp = Partition {
            n: 1,
            start: 1 << 20,
            size: 8 << 20,
            name: "esp".into(),
            kind: gpt::ESP.into(),
            fs: "vfat".into(),
            label: "BOOT".into(),
        };
        let root = Partition {
            n: 2,
            start: 9 << 20,
            size: 4 << 20,
            name: "root".into(),
            kind: gpt::LINUX_DATA.into(),
            ..Default::default()
        };
        assert_eq!(a.parts, [esp, root]);

        assert_eq!((b.table, b.model.as_str(), b.usable), (Table::Mbr, "card", (0, 0)));
        let parts: Vec<_> =
            b.parts.iter().map(|p| (p.n, p.start >> 20, p.size >> 20, p.kind.as_str(), p.label.as_str())).collect();
        assert_eq!(parts, [(1, 1, 4, "83", ""), (2, 5, 8, "05", ""), (5, 6, 2, "07", ""), (6, 9, 3, "0c", "LOGICAL")]);
        assert_eq!(b.parts[3].fs, "vfat");

        assert_eq!(
            (c.table, c.usb, c.removable, c.model.as_str(), c.parts.len(), c.fs.as_str()),
            (Table::None, true, false, "Flash Disk", 0, "")
        );
        assert_eq!(
            (d.table, d.usb, d.removable, d.fs.as_str(), d.label.as_str()),
            (Table::None, true, true, "vfat", "FLOPPY")
        );
        fs::remove_dir_all(t).unwrap();
    }

    /// Slots that are no MBR's: a FAT's boot code, a sector without 55 aa; an EBR that names itself is read once.
    #[test]
    fn not_an_mbr() {
        let mut b = vec![0u8; 512];
        assert!(slots(&b).is_none());
        b[510..512].copy_from_slice(&[0x55, 0xaa]);
        assert!(slots(&b).is_some());
        b[446] = 0x31;
        assert!(slots(&b).is_none());
        let img = std::env::temp_dir().join(format!("psboot-ebr-{}", std::process::id()));
        let mut d = vec![0u8; 8 << 10];
        // An extended partition at LBA 4 whose EBR names itself as the next.
        d[510..512].copy_from_slice(&[0x55, 0xaa]);
        d[450] = 0x05;
        d[454] = 4;
        d[458] = 8;
        let ebr = &mut d[4 * 512..5 * 512];
        ebr[510..512].copy_from_slice(&[0x55, 0xaa]);
        (ebr[450], ebr[454], ebr[458]) = (0x83, 1, 2);
        (ebr[466], ebr[470], ebr[474]) = (0x05, 0, 8);
        fs::write(&img, &d).unwrap();
        let p = mbr(&File::open(&img).unwrap(), 512).unwrap();
        assert_eq!(p.len(), 2);
        assert_eq!((p[1].n, p[1].start), (5, 5 * 512));
        fs::remove_file(img).unwrap();
    }

    /// A GPT right by its CRCs whose last usable LBA is past any disk: the drive is left out.
    #[test]
    fn gpt_past_any_disk() {
        let t = std::env::temp_dir().join(format!("psboot-drives-past-{}", std::process::id()));
        fs::create_dir_all(&t).unwrap();
        fs::write(t.join("size"), "16384\n").unwrap();
        let img = t.join("disk");
        File::create(&img).unwrap().set_len(8 << 20).unwrap();
        sfdisk(&img, &[], "label: gpt\nsize=1MiB, type=linux\n");
        assert_eq!(drive(&t, &img, "sda".into()).unwrap().parts.len(), 1);
        let f = File::options().read(true).write(true).open(&img).unwrap();
        let mut h = [0u8; 92];
        f.read_exact_at(&mut h, 512).unwrap();
        h[48..56].fill(0xff);
        h[16..20].fill(0);
        let crc = gpt::crc32(&h);
        gpt::put(&mut h, 16, crc as u64, 4);
        f.write_all_at(&h, 512).unwrap();
        assert!(drive(&t, &img, "sda".into()).is_none());
        fs::remove_dir_all(t).unwrap();
    }

    /// A disk image whose extended partition is at LBA 4, its EBRs `(lba, data type, next type, next)` with
    /// `next` counted from LBA 4.
    fn chained(name: &str, ebrs: &[(usize, u8, u8, u8)]) -> Vec<Partition> {
        let img = std::env::temp_dir().join(format!("psboot-{name}-{}", std::process::id()));
        let mut d = vec![0u8; 16 << 10];
        d[510..512].copy_from_slice(&[0x55, 0xaa]);
        (d[450], d[454], d[458]) = (0x05, 4, 24);
        for &(lba, kind, link, next) in ebrs {
            let ebr = &mut d[lba * 512..(lba + 1) * 512];
            ebr[510..512].copy_from_slice(&[0x55, 0xaa]);
            (ebr[450], ebr[454], ebr[458]) = (kind, 1, 1);
            (ebr[466], ebr[470], ebr[474]) = (link, next, 2);
        }
        fs::write(&img, &d).unwrap();
        let p = mbr(&File::open(&img).unwrap(), 512).unwrap();
        fs::remove_file(img).unwrap();
        p
    }

    /// EBRs with no partition of their own that name each other end; a chain that goes back to an EBR before
    /// the last, as fdisk makes one in a gap, is read whole.
    #[test]
    fn ebr_chains() {
        assert_eq!(chained("ebr-self", &[(4, 0, 0x05, 0)]).len(), 1);
        assert_eq!(chained("ebr-two", &[(4, 0, 0x05, 2), (6, 0, 0x05, 0)]).len(), 1);
        let p = chained("ebr-back", &[(4, 0x83, 0x05, 8), (12, 0x83, 0x05, 4), (8, 0x83, 0, 0)]);
        let got: Vec<_> = p.iter().map(|p| (p.n, p.start / 512)).collect();
        assert_eq!(got, [(1, 4), (5, 5), (6, 13), (7, 9)]);
    }
}
