//! udev properties for a GPT that only a platform's kernel reads, where libblkid does not find it: lsblk and bootc
//! would see no partition types, and bootc no ESP. And for an ordinary GPT, where bootc is to see one ESP alone.
use psboot_blk::gpt::{self, ESP, Entry};
use psboot_blk::probe::probe;
use std::fs;
use std::path::{Path, PathBuf};

const SYS: &str = "/sys/class/block";

/// A disk's GPT that only the platform's kernel reads: its entries, of sectors of the size given; None for a disk
/// with an ordinary one, which udev reads itself.
pub type Table = fn(&Path, u64) -> Option<Vec<Entry>>;

/// How the properties read a disk's table.
type Read<'a> = &'a dyn Fn(&Path, u64) -> Option<Vec<Entry>>;

fn read(p: PathBuf) -> Option<String> {
    fs::read_to_string(p).ok().map(|s| s.trim().to_string())
}

/// udev's `_ENC` form, which lsblk and findmnt read: \xNN for what is not safe.
fn enc(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            _ if c.is_ascii_alphanumeric() || "#+-.:=@_".contains(c) || !c.is_ascii() => c.to_string(),
            _ => format!("\\x{:02x}", c as u8),
        })
        .collect()
}

/// blkid's safe form, which udev gives a label and a UUID in: nothing at its ends and `_` within for white space,
/// `_` for what is not safe.
fn safe(s: &str) -> String {
    let words: Vec<&str> = s.split_ascii_whitespace().collect();
    words
        .join("_")
        .chars()
        .map(|c| match c {
            _ if c.is_ascii_alphanumeric() || "#+-.:=@_/$%?,".contains(c) || !c.is_ascii() => c,
            _ => '_',
        })
        .collect()
}

/// The disk a block device is or is on, and its partition number.
fn disk_of(sys: &Path, name: &str) -> Option<(String, Option<u32>)> {
    let dir = sys.join(name);
    match read(dir.join("partition")) {
        Some(n) => {
            let disk = fs::canonicalize(&dir).ok()?.parent()?.file_name()?.to_string_lossy().into_owned();
            Some((disk, n.parse().ok()))
        }
        None => Some((name.to_string(), None)),
    }
}

/// What udev's blkid builtin would say of name (nvme0n1, nvme0n1p2), had it
/// found its disk's `table`; nothing for disks with an ordinary one.
pub fn props(name: &str, table: Table) -> Vec<(String, String)> {
    props_in(Path::new(SYS), Path::new("/dev"), name, &table)
}

fn props_in(sys: &Path, dev: &Path, name: &str, table: Read) -> Vec<(String, String)> {
    let Some((disk, n)) = disk_of(sys, name) else { return vec![] };
    let sector = read(sys.join(&disk).join("queue/logical_block_size")).and_then(|s| s.parse().ok());
    let Some(table) = table(&dev.join(&disk), sector.unwrap_or(512)) else { return vec![] };
    let mut v = vec![];
    let mut add = |k: &str, val: String| {
        if !val.is_empty() {
            v.push((k.to_string(), val));
        }
    };
    let Some(n) = n else {
        add("ID_PART_TABLE_TYPE", "gpt".into());
        return v;
    };
    let Some(e) = table.iter().find(|e| e.n == n) else { return v };
    add("ID_PART_ENTRY_SCHEME", "gpt".into());
    add("ID_PART_ENTRY_TYPE", e.kind.clone());
    add("ID_PART_ENTRY_UUID", e.uuid.clone());
    add("ID_PART_ENTRY_NAME", enc(&e.name));
    add("ID_PART_ENTRY_NUMBER", n.to_string());
    add("ID_PART_ENTRY_OFFSET", e.first_lba.to_string());
    add("ID_PART_ENTRY_SIZE", (e.last_lba - e.first_lba + 1).to_string());
    add("ID_PART_ENTRY_DISK", read(sys.join(&disk).join("dev")).unwrap_or_default());
    if let Some(f) = probe(&dev.join(name)) {
        add("ID_FS_USAGE", "filesystem".into());
        add("ID_FS_TYPE", f.kind.into());
        add("ID_FS_UUID_ENC", enc(&f.uuid));
        add("ID_FS_UUID", safe(&f.uuid));
        add("ID_FS_LABEL_ENC", enc(&f.label));
        add("ID_FS_LABEL", safe(&f.label));
    }
    v
}

/// A udev database under root (`run/udev/data`) for the disk name is or is
/// on and its partitions, by `table`, for lsblk where no udev runs; false when that
/// disk's table is an ordinary one.
pub fn write_db(root: &Path, name: &str, table: Table) -> std::io::Result<bool> {
    write_db_in(Path::new(SYS), Path::new("/dev"), root, name, &table)
}

/// A udev database under root, as [`write_db`] writes one, for the disk of the partition `name` with an ordinary
/// GPT, in which only the partition `show` names, given the table and the number of `name`, has an ESP's type:
/// every other ESP of the disk is there without a type, which lsblk then lists for it, so that bootc, which takes
/// the first ESP lsblk lists on a root's disk, does not take it. The partition shown; None, nothing written, when
/// `show` names none or the disk has no GPT that passes its checks.
pub fn write_db_one_esp(
    root: &Path,
    name: &str,
    show: impl Fn(&[Entry], u32) -> Option<u32>,
) -> std::io::Result<Option<u32>> {
    write_db_one_esp_in(Path::new(SYS), Path::new("/dev"), root, name, show)
}

fn write_db_one_esp_in(
    sys: &Path,
    dev: &Path,
    root: &Path,
    name: &str,
    show: impl Fn(&[Entry], u32) -> Option<u32>,
) -> std::io::Result<Option<u32>> {
    let Some((disk, Some(n))) = disk_of(sys, name) else { return Ok(None) };
    let sector = read(sys.join(&disk).join("queue/logical_block_size")).and_then(|s| s.parse().ok()).unwrap_or(512);
    let Some(table) = fs::File::open(dev.join(&disk)).ok().and_then(|f| gpt::read(&f, sector)) else {
        return Ok(None);
    };
    let Some(esp) = show(&table, n) else { return Ok(None) };
    let hidden: Vec<Entry> = table
        .into_iter()
        .map(|e| match e.kind.eq_ignore_ascii_case(ESP) && e.n != esp {
            true => Entry { kind: String::new(), ..e },
            false => e,
        })
        .collect();
    let wrote = write_db_in(sys, dev, root, name, &|_: &Path, _| Some(hidden.clone()))?;
    Ok(wrote.then_some(esp))
}

fn write_db_in(sys: &Path, dev: &Path, root: &Path, name: &str, table: Read) -> std::io::Result<bool> {
    let Some((disk, _)) = disk_of(sys, name) else { return Ok(false) };
    if props_in(sys, dev, &disk, table).is_empty() {
        return Ok(false);
    }
    let dir = root.join("run/udev/data");
    fs::create_dir_all(&dir)?;
    let mut names = vec![disk.clone()];
    for e in fs::read_dir(sys.join(&disk))?.flatten() {
        if e.path().join("partition").exists() {
            names.push(e.file_name().to_string_lossy().into_owned());
        }
    }
    for name in names {
        let Some(devno) = read(sys.join(&name).join("dev")) else { continue };
        let text: String = props_in(sys, dev, &name, table).iter().map(|(k, v)| format!("E:{k}={v}\n")).collect();
        fs::write(dir.join(format!("b{devno}")), format!("I:1\n{text}"))?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use psboot_blk::gpt;
    use std::fs::File;
    use std::os::unix::fs::FileExt;

    /// A table at LBA 65537, none for a disk with one at LBA 1.
    fn at_65537(disk: &Path, sector: u64) -> Option<Vec<Entry>> {
        let f = File::open(disk).ok()?;
        match gpt::table_at(&f, 1, sector) {
            Some(_) => None,
            None => gpt::table_at(&f, 65537, sector),
        }
    }

    /// A disk with its GPT at LBA 65537, nothing at LBA 1.
    fn disk_at_65537(path: &Path) {
        let f = File::create(path).unwrap();
        f.set_len(70000 * 512).unwrap();
        let mut entries = vec![0u8; 32 * 128];
        // Entry 2: the ESP.
        let e = &mut entries[128..256];
        e[..16].copy_from_slice(&gpt::guid_bytes(gpt::ESP));
        e[16..32].copy_from_slice(&gpt::guid_bytes("01234567-89ab-cdef-0123-456789abcdef"));
        gpt::put(e, 32, 67584, 8);
        gpt::put(e, 40, 69631, 8);
        for (i, c) in "linux-esp".encode_utf16().enumerate() {
            gpt::put(e, 56 + 2 * i, c as u64, 2);
        }
        let mut h = vec![0u8; 512];
        h[..8].copy_from_slice(gpt::SIGNATURE);
        gpt::put(&mut h, 72, 65538, 8);
        gpt::put(&mut h, 80, 32, 4);
        gpt::put(&mut h, 84, 128, 4);
        f.write_all_at(&h, 65537 * 512).unwrap();
        f.write_all_at(&entries, 65538 * 512).unwrap();
    }

    #[test]
    fn a_platforms_gpt() {
        let w = std::env::temp_dir().join(format!("psboot-install-udev-{}", std::process::id()));
        let (sys, dev, root) = (w.join("sys"), w.join("dev"), w.join("root"));
        let devices = w.join("devices/nvme0n1");
        for d in [&devices.join("nvme0n1p2"), &sys, &dev] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(devices.join("dev"), "259:0\n").unwrap();
        fs::write(devices.join("nvme0n1p2/dev"), "259:2\n").unwrap();
        fs::write(devices.join("nvme0n1p2/partition"), "2\n").unwrap();
        std::os::unix::fs::symlink(&devices, sys.join("nvme0n1")).unwrap();
        std::os::unix::fs::symlink(devices.join("nvme0n1p2"), sys.join("nvme0n1p2")).unwrap();
        disk_at_65537(&dev.join("nvme0n1"));

        let p = props_in(&sys, &dev, "nvme0n1p2", &at_65537);
        let get = |k: &str| p.iter().find(|(x, _)| x == k).map(|(_, v)| v.as_str());
        assert_eq!(get("ID_PART_ENTRY_TYPE"), Some(gpt::ESP));
        assert_eq!(get("ID_PART_ENTRY_UUID"), Some("01234567-89ab-cdef-0123-456789abcdef"));
        assert_eq!(get("ID_PART_ENTRY_NAME"), Some("linux-esp"));
        assert_eq!(get("ID_PART_ENTRY_NUMBER"), Some("2"));
        assert_eq!(get("ID_PART_ENTRY_SIZE"), Some("2048"));
        assert_eq!(get("ID_PART_ENTRY_DISK"), Some("259:0"));
        assert_eq!(props_in(&sys, &dev, "nvme0n1", &at_65537), [("ID_PART_TABLE_TYPE".into(), "gpt".into())]);
        assert_eq!(enc("a root/é"), "a\\x20root\\x2fé");
        assert_eq!(enc("a\nSYSTEMD_WANTS=b\\"), "a\\x0aSYSTEMD_WANTS=b\\x5c");
        assert_eq!(safe(" a  root/é\nSYSTEMD_WANTS=b\\\r\n"), "a_root/é_SYSTEMD_WANTS=b_");

        assert!(write_db_in(&sys, &dev, &root, "nvme0n1p2", &at_65537).unwrap());
        let db = fs::read_to_string(root.join("run/udev/data/b259:2")).unwrap();
        assert!(db.starts_with("I:1\n") && db.contains(&format!("E:ID_PART_ENTRY_TYPE={}\n", gpt::ESP)));
        assert!(root.join("run/udev/data/b259:0").exists());

        // An ordinary GPT: blkid's job.
        let f = File::options().read(true).write(true).open(dev.join("nvme0n1")).unwrap();
        let mut h = vec![0; 512];
        f.read_exact_at(&mut h, 65537 * 512).unwrap();
        f.write_all_at(&h, 512).unwrap();
        assert!(props_in(&sys, &dev, "nvme0n1p2", &at_65537).is_empty());
        let _ = fs::remove_dir_all(&w);
    }

    /// An ordinary GPT with an ESP of another system first, then psboot's ESP and a root: only psboot's ESP has its
    /// type in the database; nothing written when no ESP is shown.
    #[test]
    fn one_esp_shown() {
        let w = std::env::temp_dir().join(format!("psboot-install-udev-esp-{}", std::process::id()));
        let (sys, dev, root) = (w.join("sys"), w.join("dev"), w.join("root"));
        let devices = w.join("devices/sda");
        for (n, d) in ["sda1", "sda2", "sda3"].iter().enumerate() {
            fs::create_dir_all(devices.join(d)).unwrap();
            fs::write(devices.join(d).join("dev"), format!("8:{}\n", n + 1)).unwrap();
            fs::write(devices.join(d).join("partition"), format!("{}\n", n + 1)).unwrap();
        }
        fs::write(devices.join("dev"), "8:0\n").unwrap();
        fs::create_dir_all(&sys).unwrap();
        fs::create_dir_all(&dev).unwrap();
        std::os::unix::fs::symlink(&devices, sys.join("sda")).unwrap();
        for d in ["sda1", "sda2", "sda3"] {
            std::os::unix::fs::symlink(devices.join(d), sys.join(d)).unwrap();
        }
        let f = File::options().read(true).write(true).create(true).truncate(true).open(dev.join("sda")).unwrap();
        f.set_len(16 << 20).unwrap();
        let part = |n: u32, kind: &str, first: u64, last: u64, name: &str| Entry {
            n,
            kind: kind.into(),
            uuid: format!("01234567-89ab-cdef-0123-45678900000{n}"),
            name: name.into(),
            first_lba: first,
            last_lba: last,
            attrs: 0,
        };
        let parts = [
            part(1, gpt::ESP, 2048, 4095, "EFI - FEDOR"),
            part(2, gpt::ESP, 4096, 6143, "EFI - PSBOOT"),
            part(3, gpt::ROOT, 6144, 8191, "psboot:a\nSYSTEMD_WANTS=b"),
        ];
        let l = gpt::Layout::new(512, 0, (16 << 20) / 512 - 1, 128, "5f1c1c56-8d3a-4b2e-9f0a-1d2e3f405060");
        gpt::write(&f, &l, &parts).unwrap();
        let show = |t: &[Entry], _| t.iter().any(|e| e.n == 2 && e.kind == gpt::ESP).then_some(2);
        assert_eq!(write_db_one_esp_in(&sys, &dev, &root, "sda3", |_, _| None).unwrap(), None);
        assert!(!root.exists());
        assert_eq!(write_db_one_esp_in(&sys, &dev, &root, "sda3", show).unwrap(), Some(2));
        let db = |d: &str| fs::read_to_string(root.join(format!("run/udev/data/b{d}"))).unwrap();
        let esp = format!("E:ID_PART_ENTRY_TYPE={}\n", gpt::ESP);
        assert!(db("8:2").starts_with("I:1\n") && db("8:2").contains(&esp), "{}", db("8:2"));
        assert!(db("8:1").starts_with("I:1\n") && !db("8:1").contains("ID_PART_ENTRY_TYPE"), "{}", db("8:1"));
        assert!(db("8:1").contains("E:ID_PART_ENTRY_NAME=EFI\\x20-\\x20FEDOR\n"), "{}", db("8:1"));
        assert!(db("8:3").contains("E:ID_PART_ENTRY_NAME=psboot:a\\x0aSYSTEMD_WANTS=b\n"), "{}", db("8:3"));
        assert!(db("8:3").lines().all(|l| l == "I:1" || l.starts_with("E:ID_")), "{}", db("8:3"));
        assert!(db("8:3").contains(&format!("E:ID_PART_ENTRY_TYPE={}\n", gpt::ROOT)));
        assert_eq!(db("8:0"), "I:1\nE:ID_PART_TABLE_TYPE=gpt\n");
        let _ = fs::remove_dir_all(&w);
    }
}
