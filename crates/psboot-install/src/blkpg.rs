//! The kernel's partitions of a disk, told with BLKPG where the kernel does not read the disk's table itself, or
//! must not read a table of a disk in use again.
use crate::{Res, dev_name, ok, part_path, wait_for};
use std::fs::{self, File};
use std::io;
use std::os::fd::AsRawFd;
use std::path::Path;

const BLKPG: libc::Ioctl = 0x1269;
const BLKPG_ADD_PARTITION: i32 = 1;
const BLKPG_DEL_PARTITION: i32 = 2;
const BLKPG_RESIZE_PARTITION: i32 = 3;

#[repr(C)]
struct BlkpgPart {
    start: i64,
    length: i64,
    pno: i32,
    devname: [u8; 64],
    volname: [u8; 64],
}

#[repr(C)]
struct BlkpgArg {
    op: i32,
    flags: i32,
    datalen: i32,
    data: *mut BlkpgPart,
}

/// disk's partitions n, first..=last (LBAs of `sector` bytes), as its table says: those the kernel has otherwise
/// are moved, those it lacks added.
pub fn kernel_parts(disk: &str, sector: u64, parts: &[(u32, u64, u64)]) -> Res {
    ok("udevadm", &["settle", "--timeout=10"]);
    let name = dev_name(disk).ok_or_else(|| format!("{disk}: no such device"))?;
    // sysfs counts 512-byte sectors.
    let now = |n: u32| -> Option<(u64, u64)> {
        let p = part_path(&format!("/sys/class/block/{name}"), n);
        let v = |f: &str| fs::read_to_string(format!("{p}/{f}")).ok()?.trim().parse::<u64>().ok();
        Some((v("start")?, v("size")?))
    };
    let f = File::open(disk).map_err(|e| format!("{disk}: {e}"))?;
    for &(n, first, last) in parts {
        let (start, length) = (first * sector, (last - first + 1) * sector);
        let want = (start / 512, length / 512);
        let have = now(n);
        if have == Some(want) {
            continue;
        }
        let mut p =
            BlkpgPart { start: start as i64, length: length as i64, pno: n as i32, devname: [0; 64], volname: [0; 64] };
        let mut call = |op: i32| {
            let a = BlkpgArg { op, flags: 0, datalen: size_of::<BlkpgPart>() as i32, data: &mut p };
            unsafe { libc::ioctl(f.as_raw_fd(), BLKPG, &a) }
        };
        let r = match have {
            Some((s, _)) if s == want.0 => call(BLKPG_RESIZE_PARTITION),
            Some(_) => {
                call(BLKPG_DEL_PARTITION);
                call(BLKPG_ADD_PARTITION)
            }
            None => call(BLKPG_ADD_PARTITION),
        };
        let path = part_path(disk, n);
        if r != 0 || !wait_for(10, || now(n) == Some(want) && Path::new(&path).exists()) {
            return Err(format!(
                "the kernel did not take partition {n} of {disk} as LBA {first}..{last}: {}",
                io::Error::last_os_error()
            ));
        }
    }
    Ok(())
}

/// disk's partitions `parts` (n, first LBA, last LBA, as its table has them now) taken out of the kernel's, the
/// highest number first, those it has: refused when one is in use (mounted, say), the ones taken out by then put
/// back as they were, so that nothing changed. For a table that is about to change their numbers: a partition the
/// kernel has may not take a number or LBAs another has, and BLKRRPART fails while any partition of the disk is in
/// use.
pub fn kernel_take(disk: &str, sector: u64, parts: &[(u32, u64, u64)]) -> Res {
    ok("udevadm", &["settle", "--timeout=10"]);
    let name = dev_name(disk).ok_or_else(|| format!("{disk}: no such device"))?;
    let f = File::open(disk).map_err(|e| format!("{disk}: {e}"))?;
    let mut parts = parts.to_vec();
    parts.sort_by_key(|p| std::cmp::Reverse(p.0));
    let mut taken = vec![];
    for &(n, first, last) in &parts {
        if !Path::new(&part_path(&format!("/sys/class/block/{name}"), n)).exists() {
            continue;
        }
        let mut p = BlkpgPart { start: 0, length: 0, pno: n as i32, devname: [0; 64], volname: [0; 64] };
        let a = BlkpgArg { op: BLKPG_DEL_PARTITION, flags: 0, datalen: size_of::<BlkpgPart>() as i32, data: &mut p };
        if unsafe { libc::ioctl(f.as_raw_fd(), BLKPG, &a) } == 0 {
            taken.push((n, first, last));
            continue;
        }
        let e = io::Error::last_os_error();
        let back = kernel_parts(disk, sector, &taken).err().map_or(String::new(), |b| format!("; {b}"));
        return Err(match e.raw_os_error() {
            Some(libc::EBUSY) => format!("{} is in use (mounted?): not changing {disk}{back}", part_path(disk, n)),
            _ => format!("the kernel did not let go of partition {n} of {disk}: {e}; not changing it{back}"),
        });
    }
    Ok(())
}
