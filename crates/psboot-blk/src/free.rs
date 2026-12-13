//! Free space on a GPT disk that one new partition can take with nothing else on the disk changed: no entry moved,
//! resized or renumbered, and the table kept as Asahi's U-Boot and Apple's tools read it. U-Boot looks for its ESP
//! slot by slot and stops at the first unused one, so the used slots stay 1 to k with no gap; Apple's tools want the
//! slots in the order of the partitions on the disk. The new entry is then slot k + 1, and its partition comes after
//! every partition there is. On an Apple Silicon disk, whose last partition is the system recovery, nothing comes
//! after it: no room there. A partition made so is named [`MARK`] and the root's label, and only such a one is
//! removed again, when no slot after it is used. Nothing here writes.
use crate::gpt::Entry;

/// The start of the GPT name of a partition made here: what "made by psboot" means.
pub const MARK: &str = "psboot:";
/// New partitions start and end on a MiB.
pub const ALIGN: u64 = 1 << 20;
/// Apple's partition types: APFS containers, the iBoot system container (first on an Apple Silicon disk) and the
/// system recovery (last).
pub const APFS: &str = "7c3457ef-0000-11aa-aa11-00306543ecac";
pub const APPLE_ISC: &str = "69646961-6700-11aa-aa11-00306543ecac";
pub const APPLE_RECOVERY: &str = "52637672-7900-11aa-aa11-00306543ecac";

/// Where a new partition can go: its slot, and the LBAs from `first` to `last` it may use, whole MiB.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Room {
    pub slot: u32,
    pub first: u64,
    pub last: u64,
}

impl Room {
    pub fn bytes(&self, sector: u64) -> u64 {
        (self.last + 1 - self.first) * sector
    }
}

fn apple_type(kind: &str) -> bool {
    [APFS, APPLE_ISC, APPLE_RECOVERY].iter().any(|k| k.eq_ignore_ascii_case(kind))
        || kind.to_ascii_lowercase().ends_with("-11aa-aa11-00306543ecac")
}

/// An Apple Silicon disk: one with an iBoot system container or a system recovery.
pub fn apple(entries: &[Entry]) -> bool {
    entries.iter().any(|e| [APPLE_ISC, APPLE_RECOVERY].iter().any(|k| k.eq_ignore_ascii_case(&e.kind)))
}

/// Made here: its name has the mark.
pub fn ours(e: &Entry) -> bool {
    e.name.starts_with(MARK)
}

/// What keeps a table from being changed here: entries outside the LBAs `usable` or overlapping, an unused slot
/// before a used one.
pub fn checked(usable: (u64, u64), entries: &[Entry]) -> Result<(), String> {
    let mut by_lba: Vec<&Entry> = entries.iter().collect();
    by_lba.sort_by_key(|e| e.first_lba);
    for e in &by_lba {
        if e.first_lba < usable.0 || e.first_lba > e.last_lba || e.last_lba > usable.1 {
            return Err(format!("partition {} is not within the LBAs its table lets partitions use", e.n));
        }
    }
    if let Some(w) = by_lba.windows(2).find(|w| w[1].first_lba <= w[0].last_lba) {
        return Err(format!("partitions {} and {} overlap", w[0].n, w[1].n));
    }
    let k = entries.len() as u32;
    if let Some(gap) = (1..=k).find(|n| !entries.iter().any(|e| e.n == *n)) {
        return Err(format!("slot {gap} of its table is unused, and a partition comes after it"));
    }
    Ok(())
}

/// The room for one new partition on a disk with sectors of `sector` bytes whose GPT has `slots` slots, lets
/// partitions use LBAs `usable` and has the used `entries`. Refused: entries outside `usable` or overlapping, an
/// unused slot before a used one, no slot left, and no free MiB after the last partition, or any after an Apple
/// Silicon disk's.
pub fn room(sector: u64, usable: (u64, u64), slots: u32, entries: &[Entry]) -> Result<Room, String> {
    checked(usable, entries)?;
    let mut by_lba: Vec<&Entry> = entries.iter().collect();
    by_lba.sort_by_key(|e| e.first_lba);
    let k = entries.len() as u32;
    if k >= slots {
        return Err(format!("all {slots} slots of its table are used"));
    }
    let mib = (ALIGN / sector).max(1);
    let end = by_lba.iter().map(|e| e.last_lba + 1).max().unwrap_or(usable.0).max(usable.0);
    let (first, stop) = (end.next_multiple_of(mib), (usable.1 + 1) / mib * mib);
    let tail = stop.saturating_sub(first);
    if apple(entries) {
        let last = by_lba.last().map_or(0, |e| e.n);
        return Err(match tail {
            0 => format!(
                "an Apple Silicon disk: its free space is before its last partition ({last}), and a new one there \
                 would come after it in the table, out of the disk's order; no partition is renumbered"
            ),
            _ => format!("an Apple Silicon disk: nothing goes after its last partition ({last})"),
        });
    }
    if tail == 0 {
        let between =
            by_lba.windows(2).any(|w| (w[1].first_lba / mib).saturating_sub((w[0].last_lba + 1).div_ceil(mib)) > 0)
                || by_lba.first().is_some_and(|e| e.first_lba / mib > usable.0.div_ceil(mib));
        return Err(match between {
            true => "its free space is between partitions: a new one there would be out of the disk's order in the \
                     table, and no partition is renumbered"
                .into(),
            false => "no free space after its last partition".into(),
        });
    }
    Ok(Room { slot: k + 1, first, last: first + tail - 1 })
}

/// The LBAs of a new partition of `bytes`, whole MiB down, from the start of `room`; all of it for None.
pub fn sized(room: &Room, sector: u64, bytes: Option<u64>) -> Result<(u64, u64), String> {
    let Some(bytes) = bytes else { return Ok((room.first, room.last)) };
    let n = bytes / ALIGN * ALIGN / sector;
    if n == 0 {
        return Err(format!("{bytes} bytes: less than a MiB"));
    }
    if n > room.last + 1 - room.first {
        return Err(format!("{} MiB asked for, {} MiB free", bytes >> 20, room.bytes(sector) >> 20));
    }
    Ok((room.first, room.first + n - 1))
}

/// Partition `n` of `entries`, when it is one to remove: made here, not Apple's, and in the last used slot, whose
/// removal leaves no gap.
pub fn removable(entries: &[Entry], n: u32) -> Result<&Entry, String> {
    let e = entries.iter().find(|e| e.n == n).ok_or_else(|| format!("no partition {n}"))?;
    if !ours(e) || apple_type(&e.kind) {
        return Err(format!(
            "partition {n} ({}) was not made by psboot's installer: its name does not start with {MARK}",
            e.name
        ));
    }
    if let Some(after) = entries.iter().filter(|x| x.n > n).map(|x| x.n).max() {
        return Err(format!(
            "partition {n} is not the table's last: removing it would leave its slot unused before partition {after}, \
             and no partition is renumbered; remove partition {after} first"
        ));
    }
    Ok(e)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpt::{ESP, LINUX_DATA};

    fn e(n: u32, kind: &str, first: u64, last: u64, name: &str) -> Entry {
        let uuid = format!("01234567-89ab-cdef-0123-4567890000{n:02x}");
        Entry { n, kind: kind.into(), uuid, name: name.into(), first_lba: first, last_lba: last, attrs: 0 }
    }

    /// A Mac's disk as the Asahi installer leaves it with "UEFI environment only", in 4096-byte sectors: the iBoot
    /// system container, macOS, the stub, the ESP, free space, the system recovery.
    fn mac() -> Vec<Entry> {
        vec![
            e(1, APPLE_ISC, 6, 128_005, "iBootSystemContainer"),
            e(2, APFS, 128_006, 20_000_005, "Container"),
            e(3, APFS, 20_000_006, 20_610_365, ""),
            e(4, ESP, 20_610_366, 20_732_485, "EFI - PSBOOT"),
            e(5, APPLE_RECOVERY, 60_000_000, 61_310_714, "RecoveryOSContainer"),
        ]
    }

    #[test]
    fn after_the_last_partition_only() {
        let mib = ALIGN / 512;
        let disk = [e(1, ESP, 2048, 4095, "esp"), e(2, LINUX_DATA, 4096, 10 * mib - 1, "a")];
        let r = room(512, (34, 100 * mib - 34), 128, &disk).unwrap();
        assert_eq!(r, Room { slot: 3, first: 10 * mib, last: 99 * mib - 1 });
        assert_eq!(r.bytes(512), 89 << 20);
        assert_eq!(sized(&r, 512, None), Ok((r.first, r.last)));
        assert_eq!(sized(&r, 512, Some((4 << 20) + 5)), Ok((10 * mib, 14 * mib - 1)));
        assert_eq!(sized(&r, 512, Some(90 << 20)), Err("90 MiB asked for, 89 MiB free".into()));
        assert!(sized(&r, 512, Some(1000)).is_err());
        // An unaligned end: the next MiB.
        let odd = [e(1, LINUX_DATA, 2048, 5000, "a")];
        assert_eq!(room(512, (34, 100 * mib - 34), 128, &odd).unwrap().first, 3 * mib);
        // 4096-byte sectors: a MiB is 256.
        let four = [e(1, ESP, 256, 1000, "esp")];
        assert_eq!(room(4096, (6, 25_000), 128, &four).unwrap(), Room { slot: 2, first: 1024, last: 24_831 });
        // A blank table.
        assert_eq!(
            room(512, (34, 100 * mib - 34), 128, &[]).unwrap(),
            Room { slot: 1, first: mib, last: 99 * mib - 1 }
        );
    }

    #[test]
    fn refused() {
        let mib = ALIGN / 512;
        let usable = (34, 100 * mib - 34);
        let r = |d: &[Entry]| room(512, usable, 128, d).unwrap_err();
        // Free space between partitions only.
        let between = [e(1, LINUX_DATA, 2048, 4095, "a"), e(2, LINUX_DATA, 50 * mib, usable.1, "b")];
        assert!(r(&between).starts_with("its free space is between partitions"), "{}", r(&between));
        assert_eq!(r(&[e(1, LINUX_DATA, 2048, usable.1, "a")]), "no free space after its last partition");
        // A gap in the slots, entries overlapping or outside, the table full.
        let gap = [e(1, LINUX_DATA, 2048, 4095, "a"), e(3, LINUX_DATA, 4096, 8191, "b")];
        assert_eq!(r(&gap), "slot 2 of its table is unused, and a partition comes after it");
        let over = [e(1, LINUX_DATA, 2048, 4095, "a"), e(2, LINUX_DATA, 4095, 8191, "b")];
        assert_eq!(r(&over), "partitions 1 and 2 overlap");
        assert!(r(&[e(1, LINUX_DATA, 33, 4095, "a")]).contains("not within"));
        assert_eq!(
            room(512, usable, 1, &[e(1, LINUX_DATA, 2048, 4095, "a")]).unwrap_err(),
            "all 1 slots of its table are used"
        );
        // A Mac's: free space before the recovery, or after it.
        let m = room(4096, (6, 61_310_714), 128, &mac()).unwrap_err();
        assert!(m.starts_with("an Apple Silicon disk: its free space is before its last partition (5)"), "{m}");
        let m = room(4096, (6, 70_000_000), 128, &mac()).unwrap_err();
        assert_eq!(m, "an Apple Silicon disk: nothing goes after its last partition (5)");
    }

    #[test]
    fn only_ours_and_last() {
        let mut d = mac();
        d[4] = e(5, LINUX_DATA, 30_000_000, 31_000_000, "psboot:bazzite");
        d.push(e(6, LINUX_DATA, 31_000_001, 32_000_000, "psboot:fedora"));
        assert_eq!(removable(&d, 6).map(|e| e.name.as_str()), Ok("psboot:fedora"));
        assert!(removable(&d, 5).unwrap_err().ends_with("remove partition 6 first"));
        assert!(removable(&d, 4).unwrap_err().contains("was not made by psboot's installer"));
        assert!(removable(&d, 7).is_err());
        // Apple's types are never ours, whatever their name.
        d[5].kind = APFS.into();
        assert!(removable(&d, 6).is_err());
    }
}
