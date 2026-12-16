//! On disk images whose GPT sfdisk (512-byte sectors) or fdisk -b 4096 made, checked after each change by those
//! tools' verify (and sgdisk's, where it is installed) as well as by psboot_blk::gpt.
use super::*;
use psboot_blk::free::{APFS, APPLE_ISC, APPLE_RECOVERY};
use psboot_blk::gpt::{ESP, LINUX_DATA, crc32, le, put};
use psboot_blk::probe::probe;
use psboot_images::settings::Backend;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const MIB: u64 = 1 << 20;

fn image(name: &str, size: u64) -> (PathBuf, File) {
    let img = std::env::temp_dir().join(format!("psboot-install-free-{name}-{}.img", std::process::id()));
    let f = File::options().read(true).write(true).create(true).truncate(true).open(&img).unwrap();
    f.set_len(size).unwrap();
    (img, f)
}

/// cmd's output, with `input` on its stdin; it has to succeed.
fn tool(cmd: &str, args: &[&str], img: &Path, input: &str) -> String {
    let mut c = Command::new(cmd)
        .args(args)
        .arg(img)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("{cmd}: {e}"));
    c.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let o = c.wait_with_output().unwrap();
    let out = String::from_utf8_lossy(&[o.stdout, o.stderr].concat()).into_owned();
    assert!(o.status.success(), "{cmd} {args:?}: {out}");
    out
}

/// A GPT by fdisk with 4096-byte sectors: (first LBA, last LBA, type, name) each; two or more.
fn fdisk_4k(img: &Path, parts: &[(u64, u64, &str, &str)]) {
    assert!(parts.len() > 1);
    let mut s = String::from("g\n");
    for (i, (first, last, _, _)) in parts.iter().enumerate() {
        s += &format!("n\n{}\n{first}\n{last}\n", i + 1);
    }
    for (i, (_, _, kind, _)) in parts.iter().enumerate() {
        s += &format!("t\n{}\n{kind}\n", i + 1);
    }
    s += "x\n";
    for (i, (_, _, _, name)) in parts.iter().enumerate() {
        s += &format!("n\n{}\n{name}\n", i + 1);
    }
    tool("fdisk", &["-b", "4096"], img, &(s + "r\nw\n"));
}

/// Each tool's verify finds nothing wrong.
fn verified(img: &Path, sector: u64) {
    if sector == 4096 {
        let out = tool("fdisk", &["-b", "4096"], img, "v\nq\n");
        assert!(out.contains("No errors detected."), "{out}");
        return;
    }
    let out = tool("sfdisk", &["-V"], img, "");
    assert!(out.contains("No errors detected."), "{out}");
    match Command::new("sgdisk").arg("-v").arg(img).output() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        o => {
            let out = String::from_utf8_lossy(&o.unwrap().stdout).into_owned();
            assert!(out.contains("No problems found."), "{out}");
        }
    }
}

/// The partitions as the tool lists them: (number, first LBA, last LBA, type, name).
fn listed(img: &Path, sector: u64) -> Vec<(u32, u64, u64, String, String)> {
    let n = |node: &str| node.rsplit(|c: char| !c.is_ascii_digit()).next().unwrap().parse::<u32>().unwrap();
    if sector == 4096 {
        let out = tool("fdisk", &["-b", "4096", "-o", "Device,Start,End,Type-UUID,Name", "-l"], img, "");
        let rows = out.lines().skip_while(|l| !l.starts_with("Device")).skip(1);
        return rows
            .map(|l| {
                let w: Vec<&str> = l.split_whitespace().collect();
                (n(w[0]), w[1].parse().unwrap(), w[2].parse().unwrap(), w[3].to_lowercase(), w[4..].join(" "))
            })
            .collect();
    }
    let j: serde_json::Value = serde_json::from_str(&tool("sfdisk", &["-J"], img, "")).unwrap();
    let parts = j["partitiontable"]["partitions"].as_array().unwrap();
    parts
        .iter()
        .map(|p| {
            let (start, size) = (p["start"].as_u64().unwrap(), p["size"].as_u64().unwrap());
            let name = p["name"].as_str().unwrap_or("").to_string();
            (n(p["node"].as_str().unwrap()), start, start + size - 1, p["type"].as_str().unwrap().to_lowercase(), name)
        })
        .collect()
}

/// The sectors that differ.
fn changed(before: &[u8], after: &[u8], sector: u64) -> Vec<u64> {
    let s = sector as usize;
    (0..before.len() / s).filter(|&i| before[i * s..][..s] != after[i * s..][..s]).map(|i| i as u64).collect()
}

/// The sectors that differ outside those a change may write: both headers, both entry arrays (128 entries) and the
/// first MiB of each partition in `new`.
fn outside(before: &[u8], after: &[u8], sector: u64, new: &[&Entry]) -> Vec<u64> {
    let (last, es) = (before.len() as u64 / sector - 1, 128 * 128 / sector);
    let mib = MIB / sector;
    let allowed = |i: &u64| {
        (1..2 + es).contains(i)
            || (last - es..=last).contains(i)
            || new.iter().any(|e| (e.first_lba..e.first_lba + mib).contains(i))
    };
    changed(before, after, sector).into_iter().filter(|i| !allowed(i)).collect()
}

/// Slot n's 128 bytes in each copy.
fn slot(img: &[u8], sector: u64, n: u32) -> [Vec<u8>; 2] {
    let (last, es) = (img.len() as u64 / sector - 1, 128 * 128 / sector);
    let at = |lba: u64| img[(lba * sector) as usize + (n as usize - 1) * 128..][..128].to_vec();
    [at(2), at(last - es)]
}

/// Slot n's bytes in both copies changed by `f`, their CRC32s made again: a table the tools would not write.
fn patch(img: &File, sector: u64, n: u32, f: impl Fn(&mut [u8])) {
    let last = img.metadata().unwrap().len() / sector - 1;
    for lba in [1, last] {
        let mut h = vec![0; sector as usize];
        img.read_exact_at(&mut h, lba * sector).unwrap();
        let (at, count) = (le(&h, 72, 8), le(&h, 80, 4) as usize);
        let mut e = vec![0; count * 128];
        img.read_exact_at(&mut e, at * sector).unwrap();
        f(&mut e[(n as usize - 1) * 128..][..128]);
        img.write_all_at(&e, at * sector).unwrap();
        put(&mut h, 88, crc32(&e) as u64, 4);
        put(&mut h, 16, 0, 4);
        let own = crc32(&h[..92]);
        put(&mut h, 16, own as u64, 4);
        img.write_all_at(&h, lba * sector).unwrap();
    }
}

/// A PC's disk with an ESP and a partition from 1 MiB to 20 MiB, 43 whole MiB free after them.
fn pc_512(name: &str) -> (PathBuf, File) {
    let (img, f) = image(name, 64 * MIB);
    let script = "label: gpt\nstart=2048, size=16384, type=uefi, name=esp\nsize=22528, type=linux, name=home\n";
    tool("sfdisk", &["--quiet"], &img, script);
    (img, f)
}

#[test]
fn added_and_removed_with_512_byte_sectors() {
    let (img, f) = pc_512("pc");
    let (was, e, place) = plan(&f, 512, Some(10 * MIB + 5), "fedora").unwrap();
    assert_eq!((was.len(), e.n, e.first_lba, e.last_lba), (2, 3, 40960, 40960 + 20480 - 1));
    assert_eq!((e.name.as_str(), e.kind.as_str()), ("psboot:fedora", gpt::ROOT));
    assert_eq!(place, "in the free space after partition 2 (Linux)");
    // Something of an old file system where it goes.
    f.write_all_at(b"old", e.first_lba * 512 + 1024).unwrap();
    let before = fs::read(&img).unwrap();
    add(&f, 512, &was, &e).unwrap();
    verified(&img, 512);
    let got = listed(&img, 512);
    assert_eq!(got.len(), 3);
    assert_eq!(got[2], (3, 40960, 61439, gpt::ROOT.to_string(), "psboot:fedora".to_string()));
    assert_eq!(gpt::both(&f, 512).unwrap().1[2].attrs, gpt::NO_AUTO);
    assert_eq!(got[..2].iter().map(|p| (p.0, p.1, p.2)).collect::<Vec<_>>(), [(1, 2048, 18431), (2, 18432, 40959)]);
    // Nothing else: the headers, the sector of slot 3 in each copy of the entries, and the new partition's start.
    let last = 64 * MIB / 512 - 1;
    let after = fs::read(&img).unwrap();
    assert_eq!(changed(&before, &after, 512), [1, 2, e.first_lba + 2, last - 32, last]);
    assert!(after[(e.first_lba * 512) as usize..][..MIB as usize].iter().all(|&b| b == 0));
    // Removed: as it was, but for the new partition's first MiB.
    let (was, gone) = removal(&f, 512, 3, Some("psboot:fedora")).unwrap();
    assert_eq!(gone, e);
    delete(&f, 512, &was, 3).unwrap();
    verified(&img, 512);
    assert_eq!(changed(&before, &fs::read(&img).unwrap(), 512), [e.first_lba + 2]);
    let _ = fs::remove_file(&img);
}

#[test]
fn added_and_removed_with_4096_byte_sectors() {
    let (img, f) = image("pc4k", 64 * MIB);
    fdisk_4k(&img, &[(256, 2303, ESP, "esp"), (2304, 5119, LINUX_DATA, "home")]);
    verified(&img, 4096);
    let before = fs::read(&img).unwrap();
    let (was, e, _) = plan(&f, 4096, None, "bazzite").unwrap();
    let last = 64 * MIB / 4096 - 1;
    // All of the free space, whole MiB: 256 sectors each.
    assert_eq!((was.len(), e.n, e.first_lba, e.last_lba), (2, 3, 5120, (last - 4) / 256 * 256 - 1));
    add(&f, 4096, &was, &e).unwrap();
    verified(&img, 4096);
    assert_eq!(listed(&img, 4096)[2], (3, 5120, e.last_lba, gpt::ROOT.to_string(), "psboot:bazzite".to_string()));
    let (l, now) = gpt::both(&f, 4096).unwrap();
    assert_eq!((l.backup, now.len()), (last, 3));
    assert_eq!(changed(&before, &fs::read(&img).unwrap(), 4096), [1, 2, last - 4, last]);
    let (was, _) = removal(&f, 4096, 3, None).unwrap();
    delete(&f, 4096, &was, 3).unwrap();
    verified(&img, 4096);
    assert_eq!(fs::read(&img).unwrap(), before);
    let _ = fs::remove_file(&img);
}

/// A Mac's disk as the Asahi installer leaves it with "UEFI environment only", 4096-byte sectors: the iBoot system
/// container, macOS, the stub, psboot's ESP, free space, the system recovery last.
fn mac(name: &str, size: u64) -> (PathBuf, File, (u64, u64)) {
    let (img, f) = image(name, size);
    let recovery = (256 * MIB / 4096 - 6 - 2560, 256 * MIB / 4096 - 6);
    fdisk_4k(
        &img,
        &[
            (256, 1535, APPLE_ISC, "iBootSystemContainer"),
            (1536, 15359, APFS, "Container"),
            (15360, 20479, APFS, "Container"),
            (20480, 25599, ESP, "EFI"),
            (recovery.0, recovery.1, APPLE_RECOVERY, "RecoveryOSContainer"),
        ],
    );
    verified(&img, 4096);
    (img, f, recovery)
}

/// Two roots between the ESP and the recovery, the recovery's entry moved up each time, byte for byte; the first
/// removed, the second and the recovery moved down; then the second. Each table clean to fdisk and to
/// psboot_blk::gpt, and nothing written outside the headers, the entries and the new partitions' first MiB.
#[test]
fn a_macs_disk_gains_roots_before_its_recovery() {
    for size in [256 * MIB, 300 * MIB] {
        let (img, f, recovery) = mac("mac", size);
        let original = fs::read(&img).unwrap();
        let rec = slot(&original, 4096, 5);
        // The first: 64 MiB.
        let (was, a, place) = plan(&f, 4096, Some(64 * MIB), "fedora").unwrap();
        assert_eq!((a.n, a.first_lba, a.last_lba), (5, 25600, 25600 + 64 * 256 - 1));
        assert_eq!(
            place,
            "in the free space between partition 4 (EFI system) and partition 5 (Apple recovery); partition 5 \
             (Apple recovery) becomes partition 6"
        );
        add(&f, 4096, &was, &a).unwrap();
        verified(&img, 4096);
        let one = fs::read(&img).unwrap();
        assert_eq!(slot(&one, 4096, 6), rec, "the recovery's entry, byte for byte, one slot up");
        for n in 1..=4 {
            assert_eq!(slot(&one, 4096, n), slot(&original, 4096, n));
        }
        assert_eq!(outside(&original, &one, 4096, &[&a]), Vec::<u64>::new());
        let names: Vec<String> = listed(&img, 4096).into_iter().map(|p| p.4).collect();
        assert_eq!(
            names,
            ["iBootSystemContainer", "Container", "Container", "EFI", "psboot:fedora", "RecoveryOSContainer"]
        );
        assert_eq!(listed(&img, 4096)[5].1..=listed(&img, 4096)[5].2, recovery.0..=recovery.1);
        // The second, all of what is left: after the first.
        let (was, b, place) = plan(&f, 4096, None, "bazzite").unwrap();
        assert_eq!((b.n, b.first_lba, b.last_lba), (6, a.last_lba + 1, recovery.0 / 256 * 256 - 1));
        let want = "in the free space between partition 5 (psboot:fedora) and partition 6 (Apple recovery); \
                    partition 6 (Apple recovery) becomes partition 7";
        assert_eq!(place, want);
        add(&f, 4096, &was, &b).unwrap();
        verified(&img, 4096);
        let two = fs::read(&img).unwrap();
        assert_eq!(slot(&two, 4096, 7), rec);
        assert_eq!(slot(&two, 4096, 5), slot(&one, 4096, 5));
        assert_eq!(outside(&one, &two, 4096, &[&b]), Vec::<u64>::new());
        // No more room: refused, nothing written.
        assert!(plan(&f, 4096, None, "x").unwrap_err().starts_with("an Apple Silicon disk with no free MiB"));
        // The first removed: the second and the recovery one slot down, byte for byte.
        let (was, _) = removal(&f, 4096, 5, Some("psboot:fedora")).unwrap();
        delete(&f, 4096, &was, 5).unwrap();
        verified(&img, 4096);
        let three = fs::read(&img).unwrap();
        assert_eq!(slot(&three, 4096, 5), slot(&two, 4096, 6));
        assert_eq!(slot(&three, 4096, 6), rec);
        assert_eq!(slot(&three, 4096, 7), [vec![0; 128], vec![0; 128]]);
        assert_eq!(outside(&two, &three, 4096, &[]), Vec::<u64>::new());
        // Then the second: the disk as it was, but for the two partitions' first MiB.
        let (was, _) = removal(&f, 4096, 5, Some("psboot:bazzite")).unwrap();
        delete(&f, 4096, &was, 5).unwrap();
        verified(&img, 4096);
        let four = fs::read(&img).unwrap();
        assert_eq!(outside(&original, &four, 4096, &[&a, &b]), Vec::<u64>::new());
        assert_eq!(
            changed(&original, &four, 4096).into_iter().filter(|&i| i < 25600).collect::<Vec<_>>(),
            Vec::<u64>::new()
        );
        // Neither Apple's nor the ESP are ours to remove.
        for n in 1..=5 {
            assert!(removal(&f, 4096, n, None).unwrap_err().contains("not made by psboot's installer"));
        }
        let _ = fs::remove_file(&img);
    }
}

/// A Mac's disk with no free space between its ESP and its recovery, and free space after the recovery and before
/// the iBoot system container: refused, the image as it was.
#[test]
fn a_full_macs_disk_is_left_as_it_is() {
    let (img, f) = image("macfull", 300 * MIB);
    let recovery = (256 * MIB / 4096 - 6 - 2560, 256 * MIB / 4096 - 6);
    fdisk_4k(
        &img,
        &[
            (1024, 1535, APPLE_ISC, "iBootSystemContainer"),
            (1536, 15359, APFS, "Container"),
            (15360, recovery.0 - 1, ESP, "EFI"),
            (recovery.0, recovery.1, APPLE_RECOVERY, "RecoveryOSContainer"),
        ],
    );
    let before = fs::read(&img).unwrap();
    let e = plan(&f, 4096, None, "fedora").unwrap_err();
    assert!(
        e.starts_with("an Apple Silicon disk with no free MiB between its first partition (1) and its last (4)"),
        "{e}"
    );
    assert_eq!(fs::read(&img).unwrap(), before);
    let _ = fs::remove_file(&img);
}

#[test]
fn refused_tables() {
    let refused = |f: &File, want: &str| {
        let e = plan(f, 512, None, "x").unwrap_err();
        assert!(e.contains(want), "{e} does not say {want}");
    };
    let (img, f) = image("none", 64 * MIB);
    refused(&f, "no GPT at LBA 1 that passes its checks");
    tool("sfdisk", &["--quiet"], &img, "label: dos\nstart=2048, size=4096, type=83\n");
    refused(&f, "no GPT at LBA 1");
    let _ = fs::remove_file(&img);

    let (img, f) = pc_512("bad");
    let good = fs::read(&img).unwrap();
    let last = 64 * MIB / 512 - 1;
    let again = || f.write_all_at(&good, 0).unwrap();
    // A copy that fails its CRC32: the primary's entries, the backup's header.
    f.write_all_at(b"X", 2 * 512 + 60).unwrap();
    refused(&f, "no GPT at LBA 1 that passes its checks");
    again();
    f.write_all_at(b"X", last * 512 + 60).unwrap();
    refused(&f, "its backup at the last LBA does not pass its checks");
    again();
    // Copies that pass but disagree: the backup's last usable LBA changed, its CRC32 made again.
    let mut h = good[(last * 512) as usize..][..512].to_vec();
    let usable = le(&h, 48, 8);
    put(&mut h, 48, usable - 1, 8);
    put(&mut h, 16, 0, 4);
    let own = crc32(&h[..92]);
    put(&mut h, 16, own as u64, 4);
    f.write_all_at(&h, last * 512).unwrap();
    refused(&f, "its two copies disagree");
    again();
    // The disk grew: its backup is not at the end.
    f.set_len(65 * MIB).unwrap();
    refused(&f, &format!("its backup is at LBA {last}, not at the disk's last"));
    f.set_len(64 * MIB).unwrap();
    again();
    // A hybrid MBR.
    f.write_all_at(&[0, 0, 0, 0, 0x0c], 446 + 16).unwrap();
    refused(&f, "its MBR is not a protective MBR alone");
    again();
    // Partitions that overlap.
    patch(&f, 512, 2, |e| put(e, 32, 18000, 8));
    verified_not(&img);
    refused(&f, "partitions 1 and 2 overlap");
    again();
    // More than there is.
    let e = plan(&f, 512, Some(45 * MIB), "x").unwrap_err();
    assert_eq!(e, "45 MiB asked for, 43 MiB free");
    assert_eq!(fs::read(&img).unwrap(), good);
    let _ = fs::remove_file(&img);

    // On an Apple Silicon disk an unused slot before a used one, and slots out of the disk's order; on a PC's disk
    // the first unused slot.
    let (img, f) = image("gap", 64 * MIB);
    let p = img.display();
    for (isc, slot_then) in [(format!(", type={APPLE_ISC}"), None), (String::new(), Some(2))] {
        let script = format!("label: gpt\n{p}1 : start=2048, size=2048{isc}\n{p}3 : start=4096, size=2048\n");
        tool("sfdisk", &["--quiet"], &img, &script);
        match slot_then {
            None => refused(&f, "slot 2 of its table is unused, and a partition comes after it"),
            Some(n) => assert_eq!(plan(&f, 512, None, "x").unwrap().1.n, n),
        }
    }
    for (isc, slot_then) in [(format!(", type={APPLE_ISC}"), None), (String::new(), Some(3))] {
        let script = format!("label: gpt\n{p}1 : start=8192, size=2048\n{p}2 : start=2048, size=2048{isc}\n");
        tool("sfdisk", &["--quiet"], &img, &script);
        match slot_then {
            None => {
                refused(&f, "its table is not in the disk's order: partition 2 comes before partition 1 on the disk")
            }
            Some(n) => assert_eq!(plan(&f, 512, None, "x").unwrap().1.n, n),
        }
    }
    let _ = fs::remove_file(&img);
}

/// sfdisk's verify finds overlapping partitions.
fn verified_not(img: &Path) {
    let o = Command::new("sfdisk").arg("-V").arg(img).output().unwrap();
    assert!(!String::from_utf8_lossy(&o.stdout).contains("No errors detected."));
}

/// Free space between partitions is used on a PC's disk, in the first unused slot, no other partition's number
/// changed; ours are removed in any order, only ours, and their slots are left unused.
#[test]
fn between_partitions_and_removed_in_any_order() {
    let (img, f) = image("between", 64 * MIB);
    let script = "label: gpt\nstart=2048, size=2048, type=uefi, name=esp\nstart=100000, size=20000, name=home\n";
    tool("sfdisk", &["--quiet"], &img, script);
    let before = fs::read(&img).unwrap();
    let home = slot(&before, 512, 2);
    let mut added = vec![];
    for (label, size) in [("a", 10 * MIB), ("b", 5 * MIB)] {
        let (was, e, place) = plan(&f, 512, Some(size), label).unwrap();
        assert!(!place.contains("becomes"), "{place}");
        add(&f, 512, &was, &e).unwrap();
        verified(&img, 512);
        added.push(e);
    }
    let names: Vec<String> = listed(&img, 512).into_iter().map(|p| p.4).collect();
    assert_eq!(names, ["esp", "home", "psboot:a", "psboot:b"]);
    assert_eq!(slot(&fs::read(&img).unwrap(), 512, 2), home);
    assert!(removal(&f, 512, 2, None).unwrap_err().contains("its name does not start with psboot:"));
    assert_eq!(removal(&f, 512, 3, Some("psboot:b")).unwrap_err(), "partition 3 is named psboot:a, not psboot:b");
    for n in [3, 4] {
        let (was, _) = removal(&f, 512, n, None).unwrap();
        delete(&f, 512, &was, n).unwrap();
        verified(&img, 512);
        assert_eq!(slot(&fs::read(&img).unwrap(), 512, 2), home);
    }
    let after = fs::read(&img).unwrap();
    assert_eq!(outside(&before, &after, 512, &added.iter().collect::<Vec<_>>()), Vec::<u64>::new());
    let _ = fs::remove_file(&img);
}

/// The table changed between reading it and adding to it: nothing written.
#[test]
fn not_added_to_a_table_that_changed() {
    let (img, f) = pc_512("changed");
    let (was, e, _) = plan(&f, 512, Some(10 * MIB), "a").unwrap();
    tool("sfdisk", &["--quiet", "--append"], &img, "start=40960, size=2048, name=theirs\n");
    f.write_all_at(b"theirs", 40960 * 512 + 1024).unwrap();
    let before = fs::read(&img).unwrap();
    assert_eq!(add(&f, 512, &was, &e).unwrap_err(), "its partitions changed since they were read");
    assert_eq!(fs::read(&img).unwrap(), before);
    let _ = fs::remove_file(&img);
}
/// The platform set, with psboot-install's names, for the messages.
fn generic() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let conf = std::env::temp_dir().join(format!("psboot-install-free-conf-{}", std::process::id()));
        fs::write(&conf, "list=x\n").unwrap();
        crate::generic::load(&conf).unwrap();
        let _ = fs::remove_file(&conf);
        crate::platform::set(&crate::generic::GENERIC);
    });
}

/// target=free on `disk` as find has it, for a root labelled `label` of `bytes` (all of the room without).
fn found(disk: &str, sector: u64, bytes: Option<u64>, label: &str) -> Free {
    let mut f = File::open(disk).unwrap();
    let (was, entry, _) = plan(&f, sector, bytes, label).unwrap();
    let size = f.seek(SeekFrom::End(0)).unwrap();
    Free { at: Some(At { disk: disk.into(), sector, was, entry, esp: None }), ..Free::new("x", size, bytes, None) }
}

fn root(label: &str) -> Root {
    Root::new(&psboot_images::settings::EXT4, label, Backend::Ostree, Some("runtime".into())).unwrap()
}

/// A failed install's partition taken back: the table as before prepare, nothing written outside the partition but
/// the tables; once only. Refused, nothing written, when its slot holds another partition or another partition
/// changed; and nothing to take back when prepare failed.
#[test]
fn a_failed_install_takes_its_partition_back() {
    generic();
    let (img, f) = pc_512("undo");
    let disk = img.to_str().unwrap();
    let r = root("fedora");
    let before = fs::read(&img).unwrap();
    let mut t = found(disk, 512, Some(10 * MIB), "fedora");
    let e = t.at().unwrap().entry.clone();
    assert_eq!(t.undo(&r), Ok(None), "nothing made yet");
    t.prepare("img", &r).unwrap();
    assert_eq!(listed(&img, 512)[2].4, "psboot:fedora");
    // What the install wrote before it failed.
    f.write_all_at(b"half an install", e.first_lba * 512 + 4096).unwrap();
    let undone = t.undo(&r).unwrap().unwrap();
    assert_eq!(
        undone,
        format!("{disk}3 (psboot:fedora), made for it, removed again: {disk}'s partitions are as before")
    );
    verified(&img, 512);
    let after = fs::read(&img).unwrap();
    assert_eq!(gpt::both(&f, 512).unwrap().1, t.at().unwrap().was);
    let inside = |i: &u64| (e.first_lba..=e.last_lba).contains(i);
    assert_eq!(changed(&before, &after, 512).into_iter().filter(|i| !inside(i)).collect::<Vec<_>>(), Vec::<u64>::new());
    assert_eq!(t.undo(&r), Ok(None), "once");

    // Its slot holds a partition with another GUID: refused, the command that removes it said.
    t.prepare("img", &r).unwrap();
    patch(&f, 512, 3, |b| b[16] ^= 1);
    let held = fs::read(&img).unwrap();
    let no = t.undo(&r).unwrap_err();
    assert!(no.contains("not the one made for this install; not changing it"), "{no}");
    assert!(no.ends_with(&format!("; remove it with psboot-install remove {disk} 3 --name psboot:fedora")), "{no}");
    assert_eq!(fs::read(&img).unwrap(), held);
    f.write_all_at(&before, 0).unwrap();

    // Another partition renamed since: refused.
    t.prepare("img", &r).unwrap();
    let st = Command::new("sfdisk").args(["--quiet", "--part-label"]).arg(&img).args(["2", "theirs"]).status();
    assert!(st.unwrap().success());
    let held = fs::read(&img).unwrap();
    let no = t.undo(&r).unwrap_err();
    assert!(no.contains("its other partitions changed since one was added; not changing it"), "{no}");
    assert_eq!(fs::read(&img).unwrap(), held);
    f.write_all_at(&before, 0).unwrap();

    // prepare refused, the table changed since find: nothing to take back.
    tool("sfdisk", &["--quiet", "--append"], &img, "start=40960, size=2048, name=theirs\n");
    let held = fs::read(&img).unwrap();
    assert!(t.prepare("img", &r).unwrap_err().contains("its partitions changed since they were read"));
    assert_eq!(t.undo(&r), Ok(None));
    assert_eq!(fs::read(&img).unwrap(), held);
    let _ = fs::remove_file(&img);
}

/// A loop device with partitions (losetup -P) on a disk image, detached again; anything mounted from it unmounted.
struct Loop {
    dev: String,
    mounted: Vec<PathBuf>,
}

impl Loop {
    /// None, said why, when this is not root or there are no loop devices.
    fn new(img: &Path, sector: u64) -> Option<Loop> {
        if unsafe { libc::geteuid() } != 0 || !Path::new("/dev/loop-control").exists() {
            eprintln!("skipped: it needs root and loop devices (/dev/loop-control)");
            return None;
        }
        let b = sector.to_string();
        let o = Command::new("losetup").args(["-f", "--show", "-P", "-b", &b]).arg(img).output().unwrap();
        assert!(o.status.success(), "losetup: {}", String::from_utf8_lossy(&o.stderr));
        let dev = String::from_utf8(o.stdout).unwrap().trim().to_string();
        // Some kernels attach it without its partitions: partx adds those the kernel lacks (BLKPG).
        assert!(Command::new("partx").args(["-u", &dev]).status().unwrap().success());
        Some(Loop { dev, mounted: vec![] })
    }

    fn part(&self, n: u32) -> String {
        format!("{}p{n}", self.dev)
    }

    fn mount(&mut self, n: u32) {
        let dir = std::env::temp_dir().join(format!("psboot-install-loop-{}-{n}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let st = Command::new("mount").arg(self.part(n)).arg(&dir).status().unwrap();
        assert!(st.success(), "mount {}", self.part(n));
        self.mounted.push(dir);
    }

    fn umount(&mut self) {
        for dir in self.mounted.drain(..) {
            let _ = Command::new("umount").arg(&dir).status();
            let _ = fs::remove_dir(&dir);
        }
    }

    fn bytes(&self) -> Vec<u8> {
        fs::read(&self.dev).unwrap()
    }

    /// The kernel's partitions of it are its table's, each with its node: no reboot, no BLKRRPART.
    fn kernel_has_the_table(&self, sector: u64) {
        let (_, table) = gpt::both(&File::open(&self.dev).unwrap(), sector).unwrap();
        let name = self.dev.trim_start_matches("/dev/");
        let sys = Path::new("/sys/block").join(name);
        let read = |p: &Path| fs::read_to_string(p).unwrap().trim().parse::<u64>().unwrap();
        for e in &table {
            let part = sys.join(format!("{name}p{}", e.n));
            let (start, size) = (read(&part.join("start")), read(&part.join("size")));
            let want = (e.first_lba * sector / 512, (e.last_lba + 1 - e.first_lba) * sector / 512);
            assert_eq!((start, size), want, "{} in the kernel", self.part(e.n));
            assert!(Path::new(&self.part(e.n)).exists(), "no {}", self.part(e.n));
        }
        let kernel = fs::read_dir(&sys)
            .unwrap()
            .flatten()
            .filter(|d| d.file_name().to_string_lossy().starts_with(&format!("{name}p")))
            .count();
        assert_eq!(kernel, table.len(), "the kernel has partitions the table does not");
    }

    /// sfdisk, sgdisk and fdisk, which read its sector size from it, find nothing wrong.
    fn verified(&self) {
        let dev = Path::new(&self.dev);
        let out = tool("sfdisk", &["-V"], dev, "");
        assert!(out.contains("No errors detected."), "{out}");
        let out = tool("fdisk", &[], dev, "v\nq\n");
        assert!(out.contains("No errors detected."), "{out}");
        if let Ok(o) = Command::new("sgdisk").arg("-v").arg(dev).output() {
            let out = String::from_utf8_lossy(&o.stdout).into_owned();
            assert!(out.contains("No problems found."), "{out}");
        }
    }
}

impl Drop for Loop {
    fn drop(&mut self) {
        self.umount();
        let _ = Command::new("losetup").args(["-d", &self.dev]).status();
    }
}

/// On a loop device with a Mac's table, 4096-byte sectors: a root added before the recovery, then one after it, the
/// kernel's partitions renumbered with them; refused, the disk byte for byte as it was and the kernel's partitions
/// too, while a partition that would move is mounted; the first removed, the others moved down in the kernel too.
#[test]
#[ignore = "needs root and losetup"]
fn the_kernel_keeps_the_table_on_a_loop_device() {
    let (img, _f, _) = mac("loop", 256 * MIB);
    let Some(mut l) = Loop::new(&img, 4096) else { return };
    let size = fs::metadata(&img).unwrap().len();
    l.kernel_has_the_table(4096);
    // A file system on the recovery, to mount.
    tool("mkfs.ext4", &["-q", "-F"], Path::new(&l.part(5)), "");
    let add_one = |l: &Loop, label: &str, bytes: Option<u64>| {
        let f = File::open(&l.dev).unwrap();
        let (was, e, _) = plan(&f, 4096, bytes, label).unwrap();
        (super::put(&l.dev, 4096, size, &was, &e), e)
    };
    // The recovery, which would move, mounted: refused.
    l.mount(5);
    let before = l.bytes();
    let (r, _) = add_one(&l, "fedora", Some(64 * MIB));
    let e = r.unwrap_err();
    assert!(e.contains(&format!("{} is in use", l.part(5))), "{e}");
    assert_eq!(l.bytes(), before);
    l.kernel_has_the_table(4096);
    l.umount();
    // Added: the recovery is partition 6, in the table and in the kernel.
    let (r, a) = add_one(&l, "fedora", Some(64 * MIB));
    r.unwrap();
    assert_eq!(a.n, 5);
    l.kernel_has_the_table(4096);
    l.verified();
    // And a second, after it.
    let (r, b) = add_one(&l, "bazzite", Some(32 * MIB));
    r.unwrap();
    assert_eq!((b.n, b.first_lba), (6, a.last_lba + 1));
    l.kernel_has_the_table(4096);
    l.verified();
    // Removing the first while the recovery, which would move down, is mounted, or the first itself: refused.
    tool("mkfs.ext4", &["-q", "-F"], Path::new(&l.part(5)), "");
    for n in [7, 5] {
        l.mount(n);
        let before = l.bytes();
        let e = remove(&l.dev, 5, None, None, true).unwrap_err();
        assert!(e.contains(&format!("{} is in use", l.part(n))), "{e}");
        assert_eq!(l.bytes(), before);
        l.kernel_has_the_table(4096);
        l.umount();
    }
    remove(&l.dev, 5, Some("psboot:fedora"), None, true).unwrap();
    l.kernel_has_the_table(4096);
    l.verified();
    let names: Vec<String> =
        gpt::both(&File::open(&l.dev).unwrap(), 4096).unwrap().1.into_iter().map(|e| e.name).collect();
    assert_eq!(names[4..], ["psboot:bazzite", "RecoveryOSContainer"]);
    drop(l);
    let _ = fs::remove_file(&img);
}

/// On a loop device with a PC's table, free space before a partition that is mounted: a root added in the first
/// unused slot and removed again while it stays mounted, its number the same, in the table and in the kernel.
#[test]
#[ignore = "needs root and losetup"]
fn a_pcs_partitions_keep_their_numbers_on_a_loop_device() {
    let (img, _f) = image("pcloop", 64 * MIB);
    let script = "label: gpt\nstart=2048, size=2048, type=uefi, name=esp\nstart=100000, size=20000, name=home\n";
    tool("sfdisk", &["--quiet"], &img, script);
    let Some(mut l) = Loop::new(&img, 512) else { return };
    let size = fs::metadata(&img).unwrap().len();
    l.kernel_has_the_table(512);
    tool("mkfs.ext4", &["-q", "-F"], Path::new(&l.part(2)), "");
    l.mount(2);
    let (was, e, _) = plan(&File::open(&l.dev).unwrap(), 512, Some(16 * MIB), "fedora").unwrap();
    assert!(e.first_lba < was[1].first_lba);
    assert_eq!(e.n, 3);
    super::put(&l.dev, 512, size, &was, &e).unwrap();
    l.kernel_has_the_table(512);
    remove(&l.dev, 3, Some("psboot:fedora"), None, true).unwrap();
    l.kernel_has_the_table(512);
    l.umount();
    assert_eq!(gpt::both(&File::open(&l.dev).unwrap(), 512).unwrap().1, was);
    drop(l);
    let _ = fs::remove_file(&img);
}

/// On a loop device with a Mac's table, 4096-byte sectors: a failed install's partition taken back, refused while it
/// is mounted outside the runtime, unmounted first where the method mounts it in the runtime; the recovery back in
/// its slot in the kernel too, the disk as before but inside the partition.
#[test]
#[ignore = "needs root and losetup"]
fn a_failed_install_takes_its_partition_back_on_a_loop_device() {
    generic();
    let (img, _f, _) = mac("loopundo", 256 * MIB);
    let Some(mut l) = Loop::new(&img, 4096) else { return };
    let r = root("fedora");
    let before = l.bytes();
    let mut t = found(&l.dev, 4096, Some(64 * MIB), "fedora");
    let (e, was) = (t.at().unwrap().entry.clone(), t.at().unwrap().was.clone());
    t.prepare("img", &r).unwrap();
    assert_eq!(e.n, 5);
    l.kernel_has_the_table(4096);
    tool("mkfs.ext4", &["-q", "-F"], Path::new(&l.part(5)), "");
    // Mounted elsewhere: refused, nothing changed.
    l.mount(5);
    let held = l.bytes();
    let no = t.undo(&r).unwrap_err();
    assert!(no.contains(&format!("{} is mounted on ", l.part(5))), "{no}");
    assert_eq!(l.bytes(), held);
    l.kernel_has_the_table(4096);
    l.umount();
    // Mounted in the runtime, with a mount on it: both unmounted, then taken back.
    t.made = true;
    let dir = Path::new(runtime::DIR);
    let ours = !dir.exists();
    let target = dir.join("target");
    fs::create_dir_all(&target).unwrap();
    assert!(Command::new("mount").arg(l.part(5)).arg(&target).status().unwrap().success());
    fs::create_dir_all(target.join("run")).unwrap();
    assert!(Command::new("mount").args(["-t", "tmpfs", "tmpfs"]).arg(target.join("run")).status().unwrap().success());
    let undone = t.undo(&r);
    let left = mounts::of(&l.part(5));
    let _ = runtime::unmount(dir);
    let _ = fs::remove_dir(&target);
    if ours {
        let _ = fs::remove_dir(dir);
    }
    assert!(
        undone.as_ref().is_ok_and(|u| u.as_ref().is_some_and(|u| u.ends_with("partitions are as before"))),
        "{undone:?}"
    );
    assert_eq!(left, Vec::<PathBuf>::new());
    l.kernel_has_the_table(4096);
    l.verified();
    assert_eq!(gpt::both(&File::open(&l.dev).unwrap(), 4096).unwrap().1, was);
    let inside = |i: &u64| (e.first_lba..=e.last_lba).contains(i);
    let outside: Vec<u64> = changed(&before, &l.bytes(), 4096).into_iter().filter(|i| !inside(i)).collect();
    assert_eq!(outside, Vec::<u64>::new());
    drop(l);
    let _ = fs::remove_file(&img);
}

/// A composefs root's shared ESP is named as it is once the root is in: renumbered when it comes after the root's
/// slot. Every other partition of the drive is kept from the method; with no shared ESP, none is.
#[test]
fn the_shared_esp_once_the_root_is_in() {
    let e = |n: u32, first: u64, last: u64, kind: &str| Entry {
        n,
        kind: kind.into(),
        uuid: String::new(),
        name: String::new(),
        first_lba: first,
        last_lba: last,
        attrs: 0,
    };
    let was = vec![e(1, 10, 19, APFS), e(2, 20, 29, ESP), e(3, 40, 49, ESP), e(4, 50, 59, APPLE_RECOVERY)];
    let at = |n: u32, esp: Option<u32>| At {
        disk: "/dev/nvme0n1".into(),
        sector: 4096,
        was: was.clone(),
        entry: e(n, 30, 39, gpt::ROOT),
        esp,
    };
    let free = |a: At| Free { at: Some(a), ..Free::new("nvme0n1", 1, None, None) };
    let t = free(at(3, Some(2)));
    assert_eq!(t.shared_esp().as_deref(), Some("/dev/nvme0n1p2"));
    assert_eq!(t.keep(), ["/dev/nvme0n1p1", "/dev/nvme0n1p4", "/dev/nvme0n1p5"]);
    let t = free(at(3, Some(3)));
    assert_eq!(t.shared_esp().as_deref(), Some("/dev/nvme0n1p4"));
    assert_eq!(t.keep(), ["/dev/nvme0n1p1", "/dev/nvme0n1p2", "/dev/nvme0n1p5"]);
    let t = free(at(3, None));
    assert_eq!((t.shared_esp(), t.keep()), (None, Vec::<String>::new()));
}

fn composefs(label: &str) -> Root {
    Root::new(&psboot_images::settings::EXT4, label, Backend::Composefs, Some("runtime".into())).unwrap()
}

/// A Mac's disk, 4096-byte sectors, 1 GiB: psboot's ESP of 300 MiB, the free space after it.
fn mac_big(name: &str) -> (PathBuf, File) {
    let (img, f) = image(name, 1024 * MIB);
    let end = 1024 * MIB / 4096;
    fdisk_4k(
        &img,
        &[
            (256, 1535, APPLE_ISC, "iBootSystemContainer"),
            (1536, 15359, APFS, "Container"),
            (15360, 20479, APFS, "Container"),
            (20480, 20480 + 300 * MIB / 4096 - 1, ESP, "EFI - PSBOOT"),
            (end - 6 - 2560, end - 6, APPLE_RECOVERY, "RecoveryOSContainer"),
        ],
    );
    (img, f)
}

fn loop_name(l: &Loop) -> String {
    l.dev.trim_start_matches("/dev/").to_string()
}

/// composefs in free space, refused with nothing written: with no ESP named, with one that is not an ESP, one that
/// is not FAT and one on another drive. ostree needs none.
#[test]
#[ignore = "needs root and losetup"]
fn composefs_refused_on_a_loop_device() {
    generic();
    let (img, _f) = mac_big("cfsno");
    let (img2, _f2) = mac_big("cfsno2");
    let Some(l) = Loop::new(&img, 4096) else { return };
    let Some(other) = Loop::new(&img2, 4096) else { return };
    let size = fs::metadata(&img).unwrap().len();
    tool("mkfs.ext4", &["-q", "-F"], Path::new(&l.part(5)), "");
    let before = l.bytes();
    let find = |esp: Option<&str>, r: &Root| {
        let mut t = Free::new(&loop_name(&l), size, Some(64 * MIB), esp);
        t.find("img", r).map(|_| t)
    };
    let refused = |esp: Option<&str>| find(esp, &composefs("fedora")).err().unwrap_or_default();
    assert!(refused(None).contains("composefs in free space keeps its boot files on the ESP psboot was started from"));
    assert!(refused(Some(&l.part(5))).contains("psboot's partition is not an ESP; not changing"));
    assert!(refused(Some(&l.part(4))).contains("psboot's ESP is not FAT; not changing"));
    assert!(refused(Some(&other.part(4))).contains("psboot's ESP is on another drive; not changing"));
    let t = find(None, &root("fedora")).unwrap();
    assert_eq!((t.shared_esp(), t.keep()), (None, Vec::<String>::new()));
    assert_eq!(l.bytes(), before);
    drop((l, other));
    let _ = fs::remove_file(&img);
    let _ = fs::remove_file(&img2);
}

/// Whether FAT can be mounted here: not in a kernel without vfat.
fn fat() -> bool {
    let has = || fs::read_to_string("/proc/filesystems").unwrap_or_default().contains("vfat");
    has() || (Command::new("modprobe").arg("vfat").status().is_ok_and(|s| s.success()) && has())
}

/// Files under `dir`, by their paths from there, with their contents.
fn files_under(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut v = vec![];
    let mut dirs = vec![PathBuf::new()];
    while let Some(d) = dirs.pop() {
        for e in fs::read_dir(dir.join(&d)).unwrap().flatten() {
            let rel = d.join(e.file_name());
            match e.file_type().unwrap().is_dir() {
                true => dirs.push(rel),
                false => v.push((rel.display().to_string(), fs::read(e.path()).unwrap())),
            }
        }
    }
    v.sort();
    v
}

/// On a loop device with a Mac's table and psboot's ESP of FAT: composefs refused while the ESP is mounted, holds
/// another system's entries or a loader.conf; then taken, every other partition kept from the method. A failed
/// install's entries and kernels on the ESP deleted with its partition, psboot's files as they were and another's
/// kernel kept; `remove --esp` does the same for an installed one.
#[test]
#[ignore = "needs root, losetup and vfat"]
fn composefs_beside_psboot_on_a_loop_device() {
    generic();
    if !fat() {
        eprintln!("skipped: no vfat in this kernel");
        return;
    }
    let (img, _f) = mac_big("cfs");
    let Some(mut l) = Loop::new(&img, 4096) else { return };
    let size = fs::metadata(&img).unwrap().len();
    let esp = l.part(4);
    tool("mkfs.vfat", &["-n", "PSBOOT"], Path::new(&esp), "");
    let top = std::env::temp_dir().join(format!("psboot-install-loop-{}-4", std::process::id()));
    let on_esp = |l: &mut Loop, files: &[(&str, &str)], gone: &[&str]| {
        l.mount(4);
        for (p, text) in files {
            fs::create_dir_all(top.join(p).parent().unwrap()).unwrap();
            fs::write(top.join(p), text).unwrap();
        }
        for p in gone {
            fs::remove_file(top.join(p)).unwrap();
        }
        let now = files_under(&top);
        l.umount();
        now
    };
    let psboot = on_esp(
        &mut l,
        &[
            ("EFI/BOOT/BOOTAA64.EFI", "psboot"),
            ("m1n1/boot.bin", "m1n1"),
            ("psboot/config", "x"),
            ("EFI/Linux/theirs/vmlinuz", "named by nothing"),
        ],
        &[],
    );
    let before = l.bytes();
    let name = loop_name(&l);
    let find = |r: &Root| {
        let mut t = Free::new(&name, size, Some(64 * MIB), Some(&esp));
        t.find("img", r).map(|_| t)
    };
    let r = composefs("fedora");
    l.mount(4);
    assert!(find(&r).err().unwrap_or_default().contains("psboot's ESP is mounted on"));
    l.umount();
    on_esp(&mut l, &[("loader/entries/other.conf", "linux /k\n")], &[]);
    assert!(find(&r).err().unwrap_or_default().contains("one composefs system per ESP"));
    on_esp(&mut l, &[("loader/loader.conf", "timeout 3\n")], &["loader/entries/other.conf"]);
    assert!(find(&r).err().unwrap_or_default().contains("loader/loader.conf"));
    on_esp(&mut l, &[], &["loader/loader.conf"]);
    let mut t = find(&r).unwrap();
    assert_eq!(t.shared_esp(), Some(esp.clone()));
    assert_eq!(t.keep(), [l.part(1), l.part(2), l.part(3), l.part(6)]);

    // What the method wrote before the install failed: a root, its entries and kernels beside psboot's.
    let method = |l: &mut Loop| {
        tool("mkfs.ext4", &["-q", "-F"], Path::new(&l.part(5)), "");
        let uuid = probe(Path::new(&l.part(5))).unwrap().uuid;
        let entry = format!(
            "linux /EFI/Linux/bootc_composefs-ab/vmlinuz\ninitrd /EFI/Linux/bootc_composefs-ab/initrd\noptions \
             root=UUID={uuid} rw composefs=ab\n"
        );
        on_esp(
            l,
            &[
                ("loader/entries/bootc_composefs-ab.conf", &entry),
                ("EFI/Linux/bootc_composefs-ab/vmlinuz", "k"),
                ("EFI/Linux/bootc_composefs-ab/initrd", "i"),
            ],
            &[],
        )
    };
    t.prepare("img", &r).unwrap();
    assert!(method(&mut l).len() > psboot.len());
    let undone = t.undo(&r).unwrap().unwrap();
    assert!(undone.ends_with("partitions are as before"), "{undone}");
    l.kernel_has_the_table(4096);
    assert_eq!(on_esp(&mut l, &[], &[]), psboot);
    let table = |l: &Loop| gpt::both(&File::open(&l.dev).unwrap(), 4096).unwrap().1;
    assert_eq!(table(&l), t.at().unwrap().was);

    // Installed, then removed with its entries.
    t.prepare("img", &r).unwrap();
    method(&mut l);
    remove(&l.dev, 5, Some("psboot:fedora"), Some(&esp), true).unwrap();
    l.kernel_has_the_table(4096);
    l.verified();
    assert_eq!(on_esp(&mut l, &[], &[]), psboot);
    assert_eq!(table(&l), t.at().unwrap().was);
    let inside = |i: &u64| {
        let e = &t.at().unwrap().entry;
        let esp = &t.at().unwrap().was[3];
        (e.first_lba..=e.last_lba).contains(i) || (esp.first_lba..=esp.last_lba).contains(i)
    };
    let outside: Vec<u64> = changed(&before, &l.bytes(), 4096).into_iter().filter(|i| !inside(i)).collect();
    assert_eq!(outside, Vec::<u64>::new());
    drop(l);
    let _ = fs::remove_file(&img);
}

/// Partitions kept from the method: read-only while kept, a new handle refused writing; as they were after; a write
/// the kernel counted is found.
#[test]
#[ignore = "needs root and losetup"]
fn partitions_kept_read_only_on_a_loop_device() {
    let (img, _f, _) = mac("kept", 256 * MIB);
    let Some(l) = Loop::new(&img, 4096) else { return };
    let parts = [l.part(1), l.part(5)];
    let ro = |p: &str| crate::target::tests_read_only(p);
    let kept = crate::target::Kept::new(&parts).unwrap();
    assert!(parts.iter().all(|p| ro(p)));
    assert!(OpenOptions::new().write(true).open(&parts[0]).and_then(|f| f.write_all_at(b"x", 0)).is_err());
    assert_eq!(kept.unwritten(), Ok(()));
    drop(kept);
    assert!(parts.iter().all(|p| !ro(p)));
    let kept = crate::target::Kept::new(&parts).unwrap();
    crate::target::tests_set_read_only(&parts[1], false);
    let f = OpenOptions::new().write(true).custom_flags(libc::O_DIRECT).open(&parts[1]).unwrap();
    let mut b = vec![0u8; 8192];
    let at = (b.as_ptr() as usize).next_multiple_of(4096) - b.as_ptr() as usize;
    b[at] = 1;
    f.write_all_at(&b[at..at + 4096], 0).unwrap();
    f.sync_all().unwrap();
    drop(f);
    let e = kept.unwritten().unwrap_err();
    assert!(e.starts_with(&format!("{}, which this install was not to change, was written to", parts[1])), "{e}");
    drop(kept);
    assert!(parts.iter().all(|p| !ro(p)));
    drop(l);
    let _ = fs::remove_file(&img);
}

/// A table one of whose copies a cut write left damaged is refused with how to repair it; repaired, it is as the
/// tools made it, and takes a partition.
#[test]
fn a_damaged_copy_is_repaired() {
    generic();
    let (img, f) = pc_512("repair");
    let disk = img.to_str().unwrap();
    let before = fs::read(&img).unwrap();
    let last = 64 * MIB / 512 - 1;
    for (lba, hint) in [
        (last, "the copy of its partition table at its end is damaged; psboot-install repair"),
        (1, "the copy of its partition table at its start is damaged; psboot-install repair"),
    ] {
        f.write_all_at(b"X", lba * 512 + 40).unwrap();
        assert!(plan(&f, 512, None, "fedora").is_err());
        let e = remove(disk, 2, None, None, true).unwrap_err();
        assert!(e.contains("; not changing it: ") && e.contains(hint), "{e}");
        repair(disk, true).unwrap();
        verified(&img, 512);
        assert_eq!(fs::read(&img).unwrap(), before);
    }
    assert!(repair(disk, true).unwrap_err().ends_with("nothing to repair"));
    plan(&f, 512, None, "fedora").unwrap();
    let _ = fs::remove_file(&img);
}
