//! On disk images whose GPT sfdisk (512-byte sectors) or fdisk -b 4096 made, checked after each change by those
//! tools' verify (and sgdisk's, where it is installed) as well as by psboot_blk::gpt.
use super::*;
use psboot_blk::free::{APFS, APPLE_ISC, APPLE_RECOVERY};
use psboot_blk::gpt::{ESP, LINUX_DATA, crc32, le, put};
use std::io::Write;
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
    let (was, e) = plan(&f, 512, Some(10 * MIB + 5), "fedora").unwrap();
    assert_eq!((was.len(), e.n, e.first_lba, e.last_lba), (2, 3, 40960, 40960 + 20480 - 1));
    assert_eq!((e.name.as_str(), e.kind.as_str()), ("psboot:fedora", gpt::ROOT));
    // Something of an old file system where it goes.
    f.write_all_at(b"old", e.first_lba * 512 + 1024).unwrap();
    let before = fs::read(&img).unwrap();
    add(&f, 512, &was, &e).unwrap();
    verified(&img, 512);
    let got = listed(&img, 512);
    assert_eq!(got.len(), 3);
    assert_eq!(got[2], (3, 40960, 61439, gpt::ROOT.to_string(), "psboot:fedora".to_string()));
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
    let (was, e) = plan(&f, 4096, None, "bazzite").unwrap();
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

/// A Mac's disk as the Asahi installer leaves it with "UEFI environment only": the iBoot system container,
/// macOS, the stub, psboot's ESP, free space, the system recovery last; or with free space after that too.
#[test]
fn a_macs_disk_is_left_as_it_is() {
    for (size, after) in [(256 * MIB, false), (300 * MIB, true)] {
        let (img, f) = image("mac", size);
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
        let before = fs::read(&img).unwrap();
        let e = plan(&f, 4096, Some(64 * MIB), "fedora").unwrap_err();
        let want = match after {
            false => "an Apple Silicon disk: its free space is before its last partition (5)",
            true => "an Apple Silicon disk: nothing goes after its last partition (5)",
        };
        assert!(e.starts_with(want), "{e}");
        // Neither Apple's nor the ESP are ours to remove.
        for n in 1..=5 {
            assert!(removal(&f, 4096, n, None).unwrap_err().contains("not made by psboot's installer"));
        }
        assert_eq!(fs::read(&img).unwrap(), before);
        let _ = fs::remove_file(&img);
    }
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

    // An unused slot before a used one.
    let (img, f) = image("gap", 64 * MIB);
    let p = img.display();
    tool(
        "sfdisk",
        &["--quiet"],
        &img,
        &format!("label: gpt\n{p}1 : start=2048, size=2048\n{p}3 : start=4096, size=2048\n"),
    );
    refused(&f, "slot 2 of its table is unused, and a partition comes after it");
    // Free space between partitions only.
    let script = "label: gpt\nstart=2048, size=2048\nstart=100000, size=30000\n";
    tool("sfdisk", &["--quiet"], &img, script);
    refused(&f, "its free space is between partitions");
    let _ = fs::remove_file(&img);
}

/// sfdisk's verify finds overlapping partitions.
fn verified_not(img: &Path) {
    let o = Command::new("sfdisk").arg("-V").arg(img).output().unwrap();
    assert!(!String::from_utf8_lossy(&o.stdout).contains("No errors detected."));
}

#[test]
fn removed_only_ours_from_the_end() {
    let (img, f) = pc_512("ours");
    let before = fs::read(&img).unwrap();
    for (label, size) in [("a", 10 * MIB), ("b", 5 * MIB)] {
        let (was, e) = plan(&f, 512, Some(size), label).unwrap();
        add(&f, 512, &was, &e).unwrap();
    }
    verified(&img, 512);
    let names: Vec<String> = listed(&img, 512).into_iter().map(|p| p.4).collect();
    assert_eq!(names, ["esp", "home", "psboot:a", "psboot:b"]);
    let e = removal(&f, 512, 3, None).unwrap_err();
    assert!(e.ends_with("remove partition 4 first"), "{e}");
    assert!(removal(&f, 512, 2, None).unwrap_err().contains("its name does not start with psboot:"));
    assert_eq!(removal(&f, 512, 4, Some("psboot:a")).unwrap_err(), "partition 4 is named psboot:b, not psboot:a");
    for n in [4, 3] {
        let (was, _) = removal(&f, 512, n, None).unwrap();
        delete(&f, 512, &was, n).unwrap();
        verified(&img, 512);
    }
    assert_eq!(fs::read(&img).unwrap(), before);
    let _ = fs::remove_file(&img);
}

/// The table changed between reading it and adding to it: nothing written.
#[test]
fn not_added_to_a_table_that_changed() {
    let (img, f) = pc_512("changed");
    let (was, e) = plan(&f, 512, Some(10 * MIB), "a").unwrap();
    tool("sfdisk", &["--quiet", "--append"], &img, "start=40960, size=2048, name=theirs\n");
    f.write_all_at(b"theirs", 40960 * 512 + 1024).unwrap();
    let before = fs::read(&img).unwrap();
    assert_eq!(add(&f, 512, &was, &e).unwrap_err(), "its partitions changed since they were read");
    assert_eq!(fs::read(&img).unwrap(), before);
    let _ = fs::remove_file(&img);
}
