//! Free space on a GPT disk where one new partition can go with nothing on another partition changed. On an Apple
//! Silicon disk ([`apple`]) the table is kept as Asahi's U-Boot and Apple's tools read it: its used slots 1 to k,
//! none unused among them (U-Boot looks for its ESP slot by slot and stops at the first unused one), in the order of
//! the partitions on the disk ("some of Apple's tools do not like unsorted partitions", Asahi's partitioning
//! cheatsheet; macOS and the Asahi installer keep the system recovery in the last slot). There the new partition
//! takes the slot its place on the disk gives it, and each partition after it moves one slot up, its entry byte for
//! byte as it was ([`crate::gpt::shift`]); removing one moves those after it one slot down again. Nothing goes before
//! its first partition, the iBoot system container, or after its last, the system recovery. On any other disk the
//! new partition takes the first unused slot and no other partition's number changes, also when one is removed
//! ([`crate::gpt::fill`]). A partition made so is named [`MARK`] and the root's label, and only such a one is removed
//! again. Nothing here writes.
use crate::gpt::{ESP, Entry, LINUX_DATA, ROOT_AARCH64, ROOT_X86_64, XBOOTLDR};

/// The start of the GPT name of a partition made here: what "made by psboot" means.
pub const MARK: &str = "psboot:";
/// New partitions start and end on a MiB.
pub const ALIGN: u64 = 1 << 20;
/// Apple's partition types: APFS containers, the iBoot system container (first on an Apple Silicon disk) and the
/// system recovery (last).
pub const APFS: &str = "7c3457ef-0000-11aa-aa11-00306543ecac";
pub const APPLE_ISC: &str = "69646961-6700-11aa-aa11-00306543ecac";
pub const APPLE_RECOVERY: &str = "52637672-7900-11aa-aa11-00306543ecac";

/// Where a new partition can go: its slot, the LBAs from `first` to `last` it may use, whole MiB, and the
/// partitions before and after that free space on the disk, by their numbers now. On an Apple Silicon disk the
/// partition after it and every one after that get a number one higher ([`moved`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Room {
    pub slot: u32,
    pub first: u64,
    pub last: u64,
    pub before: Option<u32>,
    pub after: Option<u32>,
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

/// A partition type in words, for the ones a person may find on a Mac's or a PC's disk.
pub fn kind_name(kind: &str) -> Option<&'static str> {
    let kind = kind.to_ascii_lowercase();
    let known = [
        (ESP, "EFI system"),
        (APFS, "APFS"),
        (APPLE_ISC, "Apple iBoot system"),
        (APPLE_RECOVERY, "Apple recovery"),
        (LINUX_DATA, "Linux"),
        (ROOT_X86_64, "Linux root"),
        (ROOT_AARCH64, "Linux root"),
        (XBOOTLDR, "Linux boot"),
        ("0657fd6d-a4ab-43c4-84e5-0933c84b4f4f", "Linux swap"),
        ("ebd0a0a2-b9e5-4433-87c0-68b6b72699c7", "Microsoft basic data"),
        ("e3c9e316-0b5c-4db8-817d-f92df00215ae", "Microsoft reserved"),
        ("de94bba4-06d1-4d40-a16a-bfd50179d6ac", "Windows recovery"),
        ("21686148-6449-6e6f-744e-656564454649", "BIOS boot"),
    ];
    known.iter().find(|(k, _)| *k == kind).map(|(_, w)| *w)
}

/// "partition 4 (EFI system)": its number, and its type in words, else its GPT name; the name of one made here.
pub fn called(e: &Entry) -> String {
    let name = Some(e.name.as_str()).filter(|n| !n.is_empty());
    match if ours(e) { name } else { kind_name(&e.kind).or(name) } {
        Some(w) => format!("partition {} ({w})", e.n),
        None => format!("partition {}", e.n),
    }
}

/// Where `r` is, in words a person can check against the disk: "between partition 4 (EFI system) and partition 5
/// (Apple recovery)".
pub fn place(r: &Room, entries: &[Entry]) -> String {
    let named = |n: Option<u32>| n.and_then(|n| entries.iter().find(|e| e.n == n)).map(called);
    match (named(r.before), named(r.after)) {
        (Some(b), Some(a)) => format!("between {b} and {a}"),
        (Some(b), None) => format!("after {b}"),
        (None, Some(a)) => format!("before {a}"),
        (None, None) => "on a disk without partitions".into(),
    }
}

/// The partitions of `entries` from slot `n` on, which a partition put in slot `n` moves one slot up, or, from
/// `n + 1` on, which taking partition `n` out moves one down. On a disk that is not an Apple Silicon disk none move.
pub fn moved(entries: &[Entry], n: u32, added: bool) -> Vec<&Entry> {
    if !apple(entries) {
        return vec![];
    }
    entries.iter().filter(|e| e.n > n || added && e.n == n).collect()
}

/// What `moved` changes, in words: "partition 5 (Apple recovery) becomes partition 6"; None when it is nothing.
pub fn renumbered(moved: &[&Entry], up: bool) -> Option<String> {
    let to = |n: u32| if up { n + 1 } else { n - 1 };
    match moved {
        [] => None,
        [e] => Some(format!("{} becomes partition {}", called(e), to(e.n))),
        [first, .., last] => {
            Some(format!("partitions {} to {} become partitions {} to {}", first.n, last.n, to(first.n), to(last.n)))
        }
    }
}

/// What keeps a table from being changed here: entries outside the LBAs `usable` or overlapping; on an Apple Silicon
/// disk also an unused slot before a used one, or slots not in the order of their partitions on the disk.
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
    if !apple(entries) {
        return Ok(());
    }
    let k = entries.len() as u32;
    if let Some(gap) = (1..=k).find(|n| !entries.iter().any(|e| e.n == *n)) {
        return Err(format!("slot {gap} of its table is unused, and a partition comes after it"));
    }
    if let Some(w) = by_lba.windows(2).find(|w| w[0].n > w[1].n) {
        return Err(format!(
            "its table is not in the disk's order: partition {} comes before partition {} on the disk",
            w[0].n, w[1].n
        ));
    }
    Ok(())
}

/// The room for one new partition on a disk with sectors of `sector` bytes whose GPT has `slots` slots, lets
/// partitions use LBAs `usable` and has the used `entries`: the largest free space, whole MiB, before, between or
/// after the partitions; on an Apple Silicon disk only between its first and its last. Its slot is the one its place
/// gives it on an Apple Silicon disk, else the first unused one. Refused: a table [`checked`] refuses, no slot left,
/// no free MiB.
pub fn room(sector: u64, usable: (u64, u64), slots: u32, entries: &[Entry]) -> Result<Room, String> {
    checked(usable, entries)?;
    let k = entries.len() as u32;
    if k >= slots {
        return Err(format!("all {slots} slots of its table are used"));
    }
    let mut by_lba: Vec<&Entry> = entries.iter().collect();
    by_lba.sort_by_key(|e| e.first_lba);
    let mib = (ALIGN / sector).max(1);
    let mac = apple(entries);
    let unused = (1..=slots).find(|n| !entries.iter().any(|e| e.n == *n)).unwrap_or(k + 1);
    let slot = |placed: u32| if mac { placed } else { unused };
    let aligned = |from: u64, to: u64| (from.next_multiple_of(mib), to / mib * mib);
    let mut best: Option<Room> = None;
    let mut offer = |slot: u32, before: Option<&&Entry>, after: Option<&&Entry>, from: u64, to: u64| {
        let (first, stop) = aligned(from, to);
        let bigger = best.is_none_or(|b| stop.saturating_sub(first) > b.last + 1 - b.first);
        if stop > first && bigger {
            let (before, after) = (before.map(|e| e.n), after.map(|e| e.n));
            best = Some(Room { slot, first, last: stop - 1, before, after });
        }
    };
    let mut from = usable.0;
    for (i, e) in by_lba.iter().enumerate() {
        if !(mac && i == 0) {
            offer(slot(i as u32 + 1), i.checked_sub(1).and_then(|j| by_lba.get(j)), Some(e), from, e.first_lba);
        }
        from = e.last_lba + 1;
    }
    if !mac {
        offer(unused, by_lba.last(), None, from, usable.1 + 1);
    }
    best.ok_or_else(|| match (mac, by_lba.first(), by_lba.last()) {
        (true, Some(f), Some(l)) => format!(
            "an Apple Silicon disk with no free MiB between its first partition ({}) and its last ({}): nothing \
             goes before or after those",
            f.n, l.n
        ),
        _ => "no free MiB on it".into(),
    })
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

/// Partition `n` of `entries`, when it is one to remove: made here, and not of Apple's types.
pub fn removable(entries: &[Entry], n: u32) -> Result<&Entry, String> {
    let e = entries.iter().find(|e| e.n == n).ok_or_else(|| format!("no partition {n}"))?;
    if !ours(e) || apple_type(&e.kind) {
        return Err(format!(
            "partition {n} ({}) was not made by psboot's installer: its name does not start with {MARK}",
            e.name
        ));
    }
    Ok(e)
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn the_largest_free_space() {
        let mib = ALIGN / 512;
        let disk = [e(1, ESP, 2048, 4095, "esp"), e(2, LINUX_DATA, 4096, 10 * mib - 1, "a")];
        let r = room(512, (34, 100 * mib - 34), 128, &disk).unwrap();
        assert_eq!(r, Room { slot: 3, first: 10 * mib, last: 99 * mib - 1, before: Some(2), after: None });
        assert_eq!(r.bytes(512), 89 << 20);
        assert_eq!(place(&r, &disk), "after partition 2 (Linux)");
        assert_eq!(sized(&r, 512, None), Ok((r.first, r.last)));
        assert_eq!(sized(&r, 512, Some((4 << 20) + 5)), Ok((10 * mib, 14 * mib - 1)));
        assert_eq!(sized(&r, 512, Some(90 << 20)), Err("90 MiB asked for, 89 MiB free".into()));
        assert!(sized(&r, 512, Some(1000)).is_err());
        // Between partitions, where there is more than after them: the first unused slot, no number changed.
        let between = [e(1, ESP, 2048, 4095, "esp"), e(2, LINUX_DATA, 60 * mib, 70 * mib, "b")];
        let r = room(512, (34, 100 * mib - 34), 128, &between).unwrap();
        assert_eq!(r, Room { slot: 3, first: 2 * mib, last: 60 * mib - 1, before: Some(1), after: Some(2) });
        assert_eq!(place(&r, &between), "between partition 1 (EFI system) and partition 2 (Linux)");
        assert!(moved(&between, r.slot, true).is_empty() && moved(&between, 1, false).is_empty());
        // Before the first, on a PC's disk.
        let late = [e(1, LINUX_DATA, 80 * mib, 90 * mib, "")];
        let r = room(512, (34, 100 * mib - 34), 128, &late).unwrap();
        assert_eq!((r.slot, r.first, r.before, r.after), (2, mib, None, Some(1)));
        assert_eq!(place(&r, &late), "before partition 1 (Linux)");
        // An unaligned end: the next MiB.
        let odd = [e(1, LINUX_DATA, 2048, 5000, "a")];
        assert_eq!(room(512, (34, 100 * mib - 34), 128, &odd).unwrap().first, 3 * mib);
        // 4096-byte sectors: a MiB is 256.
        let four = [e(1, ESP, 256, 1000, "esp")];
        let r = room(4096, (6, 25_000), 128, &four).unwrap();
        assert_eq!(r, Room { slot: 2, first: 1024, last: 24_831, before: Some(1), after: None });
        // A blank table.
        let r = room(512, (34, 100 * mib - 34), 128, &[]).unwrap();
        assert_eq!(r, Room { slot: 1, first: mib, last: 99 * mib - 1, before: None, after: None });
        assert_eq!(place(&r, &[]), "on a disk without partitions");
    }

    #[test]
    fn a_mac_between_its_esp_and_its_recovery() {
        let d = mac();
        let r = room(4096, (6, 70_000_000), 128, &d).unwrap();
        assert_eq!(r, Room { slot: 5, first: 20_732_672, last: 59_999_999, before: Some(4), after: Some(5) });
        assert_eq!(place(&r, &d), "between partition 4 (EFI system) and partition 5 (Apple recovery)");
        let m = moved(&d, 5, true);
        assert_eq!(renumbered(&m, true).as_deref(), Some("partition 5 (Apple recovery) becomes partition 6"));
        // A second one: after the first, the recovery moved again.
        let mut d2 = d.clone();
        d2.insert(4, e(5, LINUX_DATA, r.first, r.first + 4_000_000 - 1, "psboot:fedora"));
        d2[5].n = 6;
        let r2 = room(4096, (6, 70_000_000), 128, &d2).unwrap();
        assert_eq!((r2.slot, r2.first, r2.before, r2.after), (6, r.first + 4_000_000, Some(5), Some(6)));
        assert_eq!(place(&r2, &d2), "between partition 5 (psboot:fedora) and partition 6 (Apple recovery)");
        // Removing the first: what comes after it moves down.
        let m = moved(&d2, 5, false);
        assert_eq!(renumbered(&m, false).as_deref(), Some("partition 6 (Apple recovery) becomes partition 5"));
        assert_eq!(moved(&d2, 6, false).len(), 0);
        // Free space before its first and after its last is not used; none between: refused.
        let mut full = d.clone();
        full[3].last_lba = 59_999_999;
        let m = room(4096, (6, 70_000_000), 128, &full).unwrap_err();
        assert!(m.starts_with("an Apple Silicon disk with no free MiB between its first partition (1)"), "{m}");
        full[0].first_lba = 100_000;
        assert!(room(4096, (6, 70_000_000), 128, &full).is_err());
    }

    #[test]
    fn refused() {
        let mib = ALIGN / 512;
        let usable = (34, 100 * mib - 34);
        let r = |d: &[Entry]| room(512, usable, 128, d).unwrap_err();
        assert_eq!(r(&[e(1, LINUX_DATA, 2048, usable.1, "a")]), "no free MiB on it");
        // On an Apple Silicon disk a gap in the slots, slots out of the disk's order; on any disk entries
        // overlapping or outside, the table full.
        let gap = [e(1, APPLE_ISC, 2048, 4095, "a"), e(3, LINUX_DATA, 4096, 8191, "b")];
        assert_eq!(r(&gap), "slot 2 of its table is unused, and a partition comes after it");
        let unsorted = [e(2, APPLE_ISC, 2048, 4095, "a"), e(1, LINUX_DATA, 4096, 8191, "b")];
        assert_eq!(
            r(&unsorted),
            "its table is not in the disk's order: partition 2 comes before partition 1 on the disk"
        );
        // On a PC's disk both are fine: the first unused slot.
        let gap = [e(1, LINUX_DATA, 2048, 4095, "a"), e(3, LINUX_DATA, 4096, 8191, "b")];
        assert_eq!(room(512, usable, 128, &gap).map(|r| r.slot), Ok(2));
        let unsorted = [e(2, LINUX_DATA, 2048, 4095, "a"), e(1, LINUX_DATA, 4096, 8191, "b")];
        assert_eq!(room(512, usable, 128, &unsorted).map(|r| r.slot), Ok(3));
        let over = [e(1, LINUX_DATA, 2048, 4095, "a"), e(2, LINUX_DATA, 4095, 8191, "b")];
        assert_eq!(r(&over), "partitions 1 and 2 overlap");
        assert!(r(&[e(1, LINUX_DATA, 33, 4095, "a")]).contains("not within"));
        assert_eq!(
            room(512, usable, 1, &[e(1, LINUX_DATA, 2048, 4095, "a")]).unwrap_err(),
            "all 1 slots of its table are used"
        );
    }

    #[test]
    fn only_ours() {
        let mut d = mac();
        d[4] = e(5, LINUX_DATA, 30_000_000, 31_000_000, "psboot:bazzite");
        d.push(e(6, LINUX_DATA, 31_000_001, 32_000_000, "psboot:fedora"));
        d.push(e(7, APPLE_RECOVERY, 60_000_000, 61_310_714, "RecoveryOSContainer"));
        assert_eq!(removable(&d, 6).map(|e| e.name.as_str()), Ok("psboot:fedora"));
        assert_eq!(removable(&d, 5).map(|e| e.name.as_str()), Ok("psboot:bazzite"));
        assert_eq!(
            renumbered(&moved(&d, 5, false), false).as_deref(),
            Some("partitions 6 to 7 become partitions 5 to 6")
        );
        assert!(removable(&d, 4).unwrap_err().contains("was not made by psboot's installer"));
        assert!(removable(&d, 7).is_err());
        assert!(removable(&d, 8).is_err());
        // Apple's types are never ours, whatever their name.
        d[5].kind = APFS.into();
        assert!(removable(&d, 6).is_err());
        assert_eq!(called(&e(3, "00000000-1111-2222-3333-444444444444", 1, 2, "")), "partition 3");
        assert_eq!(called(&e(3, "00000000-1111-2222-3333-444444444444", 1, 2, "x")), "partition 3 (x)");
    }
}
