//! A psboot plugin: macOS on an Apple Silicon Mac, and the other systems its boot picker shows, started once by
//! iBoot after a restart (asahi-bless's `--next`: the System NVRAM variable `alt-boot-volume`). Under m1n1 only.
#![cfg_attr(not(test), no_std)]
extern crate alloc;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
pub mod apfs;
pub mod nvram;

use psboot_plugin::{self as host, Item, Picked, Place, Root};
use rustix::fs::{Mode, OFlags};
use rustix::ioctl::{Setter, ioctl, opcode};

/// What m1n1 names the ESP it was installed with: there only on a Mac.
const ESP: &str = "/proc/device-tree/chosen/asahi,efi-system-partition";
/// The volume group iBoot started (the stub's), where m1n1 passes it on (aurora-silicon's).
const STARTED: &str = "/proc/device-tree/chosen/apfs-preboot-uuid";
const ALT_BOOT: &[u8] = b"alt-boot-volume";
/// The driver of the USB-C ports' controllers, CD321x on a Mac. It has no shutdown: a start it is in the middle of
/// at a kexec is cut halfway, and the next kernel may leave the port dead (the keyboard, trackpad or Ethernet adapter
/// behind it). Unbound, the port's role is none, its dwc3 and PHY are reset and the next kernel starts them as at a
/// boot; the power it negotiated stays.
const PORTS: &str = "/sys/bus/i2c/drivers/tps6598x";

#[derive(Clone)]
struct Found {
    part: apfs::Part,
    dev: String,
    group: apfs::Group,
}

/// The `n`th one as the Boot Loader Interface names it: systemd-boot's `auto-osx`, then `auto-osx-2`.
fn id(n: usize) -> String {
    if n == 0 { "auto-osx".into() } else { format!("auto-osx-{}", n + 1) }
}

struct Apple(host::Lock<Option<Vec<Found>>>);

static APPLE: Apple = Apple(host::Lock::new(None));

psboot_plugin::plugin!(APPLE);

impl Apple {
    fn found(&self) -> Vec<Found> {
        if let Some(found) = self.0.with(|f| f.clone()) {
            return found;
        }
        let found = look().unwrap_or_else(|why| {
            host::log(&format!("apple: no macOS in the menu: {why}"));
            Vec::new()
        });
        self.0.with(|f| *f = Some(found.clone()));
        found
    }
}

impl host::Plugin for Apple {
    fn scanned(&self, _roots: &[Root]) {
        self.0.with(|f| *f = None);
    }

    fn items(&self, place: Place) -> Vec<Item> {
        if place != Place::Entries {
            return Vec::new();
        }
        let item = |(n, f): (usize, &Found)| Item {
            id: id(n),
            title: f.group.name.clone(),
            sub: format!("{}, after a restart", f.dev.trim_start_matches("/dev/")),
            icon: "macos".into(),
            off: false,
        };
        self.found().iter().enumerate().map(item).collect()
    }

    fn picked(&self, _place: Place, id: &str) -> Picked {
        let found = self.found();
        let Some(f) = (0..found.len()).find(|&n| self::id(n) == id).map(|n| &found[n]) else { return Picked::Nothing };
        let e = match next(f) {
            Ok(()) => {
                host::log(&format!("booting {} next, after a restart", f.group.name));
                host::restart()
            }
            Err(e) => e,
        };
        host::tell(&format!("Cannot start {}", f.group.name), &e);
        Picked::Nothing
    }

    fn kexec(&self) {
        if let Some(said) = release(PORTS) {
            host::log(&format!("apple: {said}"));
        }
    }
}

/// Unbinds the Apple devices bound to the driver `d`, a /sys/bus/*/drivers/ directory; which, and how long it took.
fn release(d: &str) -> Option<String> {
    let fd = rustix::fs::open(d, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty()).ok()?;
    let mut dir = rustix::fs::Dir::read_from(&fd).ok()?;
    let mut devices = Vec::new();
    while let Some(Ok(e)) = dir.next() {
        let n = e.file_name().to_string_lossy().to_string();
        let apple = |c: Vec<u8>| c.split(|&b| b == 0).any(|c| c == b"apple,cd321x");
        // Its devices are links, `module` too, which has no of_node.
        if e.file_type() == rustix::fs::FileType::Symlink
            && host::read_file(&format!("{d}/{n}/of_node/compatible"), 4096).is_ok_and(apple)
        {
            devices.push(n);
        }
    }
    if devices.is_empty() {
        return None;
    }
    devices.sort();
    let t = seconds();
    let unbind = |n: &String| {
        let fd = rustix::fs::open(format!("{d}/unbind").as_str(), OFlags::WRONLY | OFlags::CLOEXEC, Mode::empty());
        match fd.and_then(|fd| rustix::io::write(&fd, n.as_bytes())) {
            Ok(_) => n.clone(),
            Err(e) => format!("{n} not ({e})"),
        }
    };
    let done: Vec<String> = devices.iter().map(unbind).collect();
    let driver = d.rsplit('/').next().unwrap_or(d);
    Some(format!("{driver}: {} unbound before the kexec, in {:.2} s", done.join(", "), seconds() - t))
}

fn seconds() -> f64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    t.tv_sec as f64 + t.tv_nsec as f64 / 1e9
}

/// The stub of `esp`, for an m1n1 that does not say which it was: an APFS container right next to it on the disk (the Asahi installer puts it before; moved, it
/// can be after), of a stub's size (the installer makes 2.5 GB ones), never a macOS.
fn stub(parts: &[apfs::Part], esp: &apfs::Part, sector: u64) -> Option<usize> {
    const MOST: u64 = 4 << 30;
    const GAP: u64 = 16 << 20;
    // Sectors as the table has them, which may be anything: nothing wraps, and one that ends before it starts is none.
    let gap = |p: &apfs::Part| {
        if p.last < esp.first { esp.first - p.last - 1 } else { p.first.saturating_sub(esp.last.saturating_add(1)) }
    };
    let next = |p: &&apfs::Part| p.kind == apfs::APFS && gap(p).saturating_mul(sector) <= GAP;
    let small = |p: &&apfs::Part| {
        p.last.checked_sub(p.first).is_some_and(|n| n.saturating_add(1).saturating_mul(sector) <= MOST)
    };
    parts.iter().filter(next).filter(small).min_by_key(|p| gap(p)).map(|p| p.n)
}

/// The volume groups with a system in the APFS containers of the Mac's disk, but the stub of the ESP psboot came
/// from; none, and why.
fn look() -> Result<Vec<Found>, String> {
    let esp = host::read_file(ESP, usize::MAX).map_err(|e| format!("{e}: no ESP m1n1 names"))?;
    let esp = String::from_utf8_lossy(&esp).trim_end_matches('\0').trim().to_ascii_uppercase();
    let (disk, sector) = disk_of(&esp).ok_or_else(|| format!("no disk's GPT has {esp}, the ESP m1n1 names"))?;
    let fd =
        rustix::fs::open(&disk, OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty()).map_err(|e| format!("{disk}: {e}"))?;
    let read = |at: u64, b: &mut [u8]| read_at(&fd, at, b);
    let parts = apfs::gpt(&read, sector);
    let started = host::read_file(STARTED, usize::MAX)
        .ok()
        .map(|u| String::from_utf8_lossy(&u).trim_end_matches('\0').trim().to_ascii_uppercase());
    // Without it, the stub of the ESP m1n1 names.
    let own = match &started {
        Some(_) => None,
        None => parts.iter().find(|p| guid(&p.id, true) == esp).and_then(|e| stub(&parts, e, sector)),
    };
    if let Some(n) = own {
        host::log(&format!("apple: {} is the stub psboot came from", part_dev(&disk, n)));
    }
    let mut found = Vec::new();
    for part in parts.into_iter().filter(|p| p.kind == apfs::APFS && Some(p.n) != own) {
        let dev = part_dev(&disk, part.n);
        let fd = match rustix::fs::open(&dev, OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty()) {
            Ok(fd) => fd,
            Err(e) => {
                host::log(&format!("apple: {dev}: {e}"));
                continue;
            }
        };
        for group in apfs::groups(&|at, b| read_at(&fd, at, b)) {
            if started.as_deref() == Some(guid(&group.id, false).as_str()) {
                host::log(&format!("apple: {} on {dev} is the stub psboot came from", group.name));
                continue;
            }
            host::log(&format!("apple: {} on {dev}", group.name));
            found.push(Found { part: part.clone(), dev: dev.clone(), group });
        }
    }
    if found.is_empty() {
        return Err(format!("no volume group with a system in the APFS containers of {disk}"));
    }
    Ok(found)
}

/// The disk whose GPT has the partition `partuuid` ("/dev/nvme0n1"), and its logical block size. From the tables
/// themselves: the kernel has no PARTUUID= for a partition it was told of by BLKPG, as Install Linux… and Remove
/// Linux… tell it of those they move.
fn disk_of(partuuid: &str) -> Option<(String, u64)> {
    disk_in("/sys/class/block", "/dev", partuuid)
}

/// [`disk_of`] with the block devices in sysfs directory `sys`, their nodes in `dev`.
fn disk_in(sys: &str, dev: &str, partuuid: &str) -> Option<(String, u64)> {
    let whole = |n: &String| rustix::fs::stat(format!("{sys}/{n}/partition").as_str()).is_err();
    psboot_efiboot::list(sys).into_iter().filter(whole).find_map(|n| {
        let size = host::read_file(&format!("{sys}/{n}/queue/logical_block_size"), 64).ok()?;
        let sector = String::from_utf8_lossy(&size).trim().parse::<u64>().ok().filter(|&s| s >= 512).unwrap_or(512);
        let disk = format!("{dev}/{n}");
        let fd = rustix::fs::open(&disk, OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty()).ok()?;
        let parts = apfs::gpt(&|at, b| read_at(&fd, at, b), sector);
        parts.iter().any(|p| guid(&p.id, true) == partuuid).then_some((disk, sector))
    })
}

/// Partition `n` of `disk`, named as Linux does: "p" between where the disk's name ends in a digit.
fn part_dev(disk: &str, n: usize) -> String {
    let p = if disk.ends_with(|c: char| c.is_ascii_digit()) { "p" } else { "" };
    format!("{disk}{p}{n}")
}

/// Has iBoot start `f` once, at the next restart.
fn next(f: &Found) -> Result<(), String> {
    let value = format!("{}:{}:{}", guid(&apfs::APFS, false), guid(&f.part.id, false), guid(&f.group.id, false));
    let mtd = nvram_mtd().ok_or("no NVRAM flash")?;
    let fd =
        rustix::fs::open(&mtd, OFlags::RDWR | OFlags::CLOEXEC, Mode::empty()).map_err(|e| format!("{mtd}: {e}"))?;
    let all = |fd| -> Result<Vec<u8>, String> {
        let mut b = vec![0u8; mtd_size(&mtd).ok_or("NVRAM size unknown")?];
        if read_at(fd, 0, &mut b) { Ok(b) } else { Err(format!("{mtd}: cannot read it")) }
    };
    let mut nv = nvram::Nvram::parse(&all(&fd)?).ok_or("NVRAM in a format psboot does not know")?;
    nv.set(&nvram::SYSTEM, ALT_BOOT, value.as_bytes());
    nv.apply(&mut Mtd(&fd))?;
    let nv = nvram::Nvram::parse(&all(&fd)?).ok_or("NVRAM unreadable after writing it")?;
    if nv.get(&nvram::SYSTEM, ALT_BOOT) != Some(value.as_bytes()) {
        return Err("NVRAM did not keep it".into());
    }
    host::log(&format!("apple: alt-boot-volume={value}"));
    Ok(())
}

/// A GUID as text: as the standard says (its first three fields little-endian), or its bytes in order, as iBoot
/// wants them.
fn guid(b: &[u8; 16], standard: bool) -> String {
    let order: [usize; 16] =
        if standard { [3, 2, 1, 0, 5, 4, 7, 6, 8, 9, 10, 11, 12, 13, 14, 15] } else { core::array::from_fn(|i| i) };
    let mut s = String::new();
    for (i, &o) in order.iter().enumerate() {
        if [4, 6, 8, 10].contains(&i) {
            s.push('-');
        }
        s.push_str(&format!("{:02X}", b[o]));
    }
    s
}

/// The MTD partition the device tree calls nvram.
fn nvram_mtd() -> Option<String> {
    let dir =
        rustix::fs::open("/sys/class/mtd", OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty()).ok()?;
    let mut dir = rustix::fs::Dir::read_from(&dir).ok()?;
    while let Some(Ok(e)) = dir.next() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with("mtd")
            && !name.ends_with("ro")
            && host::read_file(&format!("/sys/class/mtd/{name}/name"), usize::MAX)
                .is_ok_and(|n| n.trim_ascii() == b"nvram")
        {
            return Some(format!("/dev/{name}"));
        }
    }
    None
}

fn mtd_size(mtd: &str) -> Option<usize> {
    let s = host::read_file(&format!("/sys/class/mtd/{}/size", mtd.trim_start_matches("/dev/")), usize::MAX).ok()?;
    String::from_utf8_lossy(&s).trim().parse().ok()
}

/// `struct erase_info_user`.
#[repr(C)]
struct EraseInfo {
    start: u32,
    length: u32,
}

const MEMERASE: rustix::ioctl::Opcode = opcode::write::<EraseInfo>(b'M', 2);

struct Mtd<'a>(&'a rustix::fd::OwnedFd);

impl nvram::Flash for Mtd<'_> {
    fn erase(&mut self, at: usize, len: usize) -> Result<(), &'static str> {
        let e = EraseInfo { start: at as u32, length: len as u32 };
        unsafe { ioctl(self.0, Setter::<MEMERASE, EraseInfo>::new(e)) }.map_err(|_| "cannot erase the NVRAM flash")
    }

    fn write(&mut self, mut at: usize, mut b: &[u8]) -> Result<(), &'static str> {
        while !b.is_empty() {
            let n = rustix::io::pwrite(self.0, b, at as u64).map_err(|_| "cannot write the NVRAM flash")?;
            if n == 0 {
                return Err("cannot write the NVRAM flash");
            }
            (at, b) = (at + n, &b[n..]);
        }
        Ok(())
    }
}

fn read_at(fd: &rustix::fd::OwnedFd, mut at: u64, mut b: &mut [u8]) -> bool {
    while !b.is_empty() {
        match rustix::io::pread(fd, &mut *b, at) {
            Ok(0) | Err(_) => return false,
            Ok(n) => (at, b) = (at + n as u64, &mut b[n..]),
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guids() {
        assert_eq!(guid(&apfs::APFS, false), "EF57347C-0000-AA11-AA11-00306543ECAC");
        assert_eq!(guid(&apfs::APFS, true), "7C3457EF-0000-11AA-AA11-00306543ECAC");
    }

    #[test]
    fn part_devs() {
        assert_eq!(part_dev("/dev/nvme0n1", 2), "/dev/nvme0n1p2");
        assert_eq!(part_dev("/dev/sda", 2), "/dev/sda2");
    }

    #[test]
    fn stubs() {
        const GB: u64 = (1 << 30) / 4096;
        let part = |n, kind, first, size| apfs::Part { n, kind, id: [n as u8; 16], first, last: first + size - 1 };
        let esp = [0x28; 16];
        // macOS, Fedora's stub, ESP and root, psboot's stub and ESP.
        let disk = [
            part(2, apfs::APFS, 100, 200 * GB),
            part(3, apfs::APFS, 601 * GB / 2, 5 * GB / 2),
            part(4, esp, 303 * GB, GB / 2),
            part(5, [9; 16], 607 * GB / 2, GB),
            part(6, apfs::APFS, 609 * GB / 2, 5 * GB / 2),
            part(7, esp, 307 * GB, GB / 2),
        ];
        assert_eq!(stub(&disk, &disk[2], 4096), Some(3));
        assert_eq!(stub(&disk, &disk[5], 4096), Some(6));
        // This Mac's after a change: macOS, then psboot's ESP with its stub after it.
        let mac = [
            part(2, apfs::APFS, 100, 400 * GB),
            part(3, esp, 491 * GB, GB / 2),
            part(4, apfs::APFS, 491 * GB + GB / 2, 5 * GB / 2),
        ];
        assert_eq!(stub(&mac, &mac[1], 4096), Some(4));
        let far = [
            part(2, apfs::APFS, 100, 200 * GB),
            part(3, esp, 200 * GB + 100, GB / 2),
            part(4, apfs::APFS, 300 * GB, 5 * GB / 2),
        ];
        assert_eq!(stub(&far, &far[1], 4096), None);
        let first = [part(1, esp, 100, GB / 2), part(2, apfs::APFS, 100 + GB / 2, 200 * GB)];
        assert_eq!(stub(&first, &first[0], 4096), None);
        // Sectors no disk has: none is a stub, and nothing wraps.
        let odd = |n, first, last| apfs::Part { n, kind: apfs::APFS, id: [n as u8; 16], first, last };
        let odd = [part(1, esp, 100, GB / 2), odd(2, u64::MAX, 5), odd(3, 0, u64::MAX), odd(4, u64::MAX, u64::MAX)];
        assert_eq!(stub(&odd, &odd[0], 4096), None);
        assert_eq!(stub(&odd, &apfs::Part { last: u64::MAX, ..odd[0].clone() }, u64::MAX), None);
    }

    /// A disk of 4096-byte sectors whose GPT has `ids` for partitions 1, 2...
    fn gpt_disk(ids: &[[u8; 16]]) -> Vec<u8> {
        let mut d = vec![0u8; 4096 * 4];
        d[4096..4104].copy_from_slice(b"EFI PART");
        d[4096 + 72..4096 + 80].copy_from_slice(&2u64.to_le_bytes());
        d[4096 + 80..4096 + 84].copy_from_slice(&(ids.len() as u32).to_le_bytes());
        d[4096 + 84..4096 + 88].copy_from_slice(&128u32.to_le_bytes());
        for (i, id) in ids.iter().enumerate() {
            let e = 2 * 4096 + i * 128;
            d[e..e + 16].copy_from_slice(&apfs::APFS);
            d[e + 16..e + 32].copy_from_slice(id);
        }
        d
    }

    #[test]
    fn released() {
        extern crate std;
        use std::fs;
        use std::os::unix::fs::symlink;
        let at = std::env::temp_dir().join(format!("psboot-apple-released-{}", std::process::id()));
        let (driver, devices) = (at.join("tps6598x"), at.join("devices"));
        for (n, compatible) in [("0-0038", "apple,cd321x\0"), ("1-0038", "ti,tps6598x\0")] {
            fs::create_dir_all(devices.join(n).join("of_node")).unwrap();
            fs::write(devices.join(n).join("of_node/compatible"), compatible).unwrap();
            fs::create_dir_all(&driver).unwrap();
            symlink(devices.join(n), driver.join(n)).unwrap();
        }
        symlink(&devices, driver.join("module")).unwrap();
        fs::write(driver.join("unbind"), "").unwrap();
        let said = release(driver.to_str().unwrap()).unwrap();
        assert!(said.starts_with("tps6598x: 0-0038 unbound before the kexec, in "), "{said}");
        assert_eq!(fs::read_to_string(driver.join("unbind")).unwrap(), "0-0038", "the Mac's alone");
        fs::remove_dir_all(&at).unwrap();
        assert_eq!(release(driver.to_str().unwrap()), None, "no driver");
    }

    #[test]
    fn the_disk_of_an_esp_the_kernel_was_told_of() {
        extern crate std;
        use std::fs;
        let at = std::env::temp_dir().join(format!("psboot-apple-{}", std::process::id()));
        let (sys, dev) = (at.join("sys"), at.join("dev"));
        let esp = [0x28; 16];
        for (disk, ids) in [("nvme0n1", &[[2; 16], [3; 16], esp][..]), ("sda", &[[9; 16]][..])] {
            fs::create_dir_all(sys.join(disk).join("queue")).unwrap();
            fs::write(sys.join(disk).join("queue/logical_block_size"), "4096\n").unwrap();
            fs::create_dir_all(&dev).unwrap();
            fs::write(dev.join(disk), gpt_disk(ids)).unwrap();
        }
        // Partition 3 as BLKPG adds one, after Install Linux… or Remove Linux… moved it: no PARTUUID.
        fs::create_dir_all(sys.join("nvme0n1p3")).unwrap();
        fs::write(sys.join("nvme0n1p3/partition"), "1\n").unwrap();
        fs::write(sys.join("nvme0n1p3/uevent"), "MAJOR=259\nMINOR=3\nDEVNAME=nvme0n1p3\nDEVTYPE=partition\nPARTN=3\n")
            .unwrap();
        let (sys, dev) = (sys.to_str().unwrap(), dev.to_str().unwrap());
        let disk = std::format!("{dev}/nvme0n1");
        assert_eq!(disk_in(sys, dev, &guid(&esp, true)), Some((disk, 4096)));
        assert_eq!(disk_in(sys, dev, &guid(&[7; 16], true)), None);
        fs::remove_dir_all(&at).unwrap();
    }
}
