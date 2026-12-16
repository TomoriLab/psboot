//! The ESP that a composefs system in free space shares with psboot, which was started from it: bootc puts the
//! system's kernels under `EFI/Linux` there and its entries in `loader/entries`, which the system owns; psboot's files
//! stay as they are. What is on it is read here before an install. What is the system's is deleted here after a
//! failed install and on `remove`: its entries, which name its root by `root=UUID=` (in `loader/entries` and an
//! upgrade's `loader/entries.staged`), the files under `EFI/Linux` they name that no other entry names, then the
//! directories that left empty under `EFI/Linux`, `loader/entries.staged` and `loader/entries`. Nothing else.
use crate::update::{esp_ok, free, mounted};
use crate::{Res, dev_name, log, mounts, sysfs};
use psboot_blk::gpt::{self, Entry};
use psboot_blk::probe::probe;
use psboot_formats::bls;
use psboot_images::settings::{Filesystem, SharedEsp};
use std::fs;
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Component, Path, PathBuf};

pub const ENTRIES: &str = "loader/entries";
pub const STAGED: &str = "loader/entries.staged";
const LOADER_CONF: &str = "loader/loader.conf";
/// Where bootc puts the kernels: only files under it are deleted.
const KERNELS: &str = "EFI/Linux";
/// The most an entry may be.
const ENTRY_MAX: u64 = 64 << 10;

/// The partition number of `esp` on `disk` (`/dev/nvme0n1`), if it is one of its partitions.
pub fn number_on(esp: &str, disk: &str) -> Option<u32> {
    let (name, disk) = (dev_name(esp)?, dev_name(disk)?);
    (psboot_blk::root::disk_of(&name) == disk).then_some(())?;
    sysfs(esp, "partition")?.parse().ok()
}

/// What `esp` is to a composefs system in the free space of `disk`, whose GPT has `table`: read with it mounted
/// read-only, where it is FAT and mounted nowhere. Writes nothing.
pub fn found(esp: &str, disk: &str, table: &[Entry]) -> Res<SharedEsp> {
    let n = number_on(esp, disk);
    let kind = |e: &&Entry| Some(e.n) == n && e.kind.eq_ignore_ascii_case(gpt::ESP);
    let mut s = SharedEsp {
        esp: table.iter().any(|e| kind(&e)),
        fat: probe(Path::new(esp)).is_some_and(|f| f.kind == "vfat"),
        same_drive: n.is_some(),
        mounted: mounts::of(esp).first().map(|m| m.display().to_string()),
        ..SharedEsp::default()
    };
    if s.esp && s.fat && s.mounted.is_none() {
        (s.entries, s.loader_conf, s.free) =
            mounted(esp, true, |top| Ok((has_entries(top), top.join(LOADER_CONF).exists(), free(top)?.0)))?;
    }
    Ok(s)
}

/// `loader/entries` has a `.conf`, or `loader/entries.staged` is there.
fn has_entries(top: &Path) -> bool {
    let conf = |e: fs::DirEntry| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("conf"));
    fs::read_dir(top.join(ENTRIES)).into_iter().flatten().flatten().any(conf) || top.join(STAGED).exists()
}

/// The file system UUID of the root on `part`, which its entries name; none where it has no root's file system.
pub fn root_uuid(part: &str) -> Option<String> {
    let f = probe(Path::new(part))?;
    (Filesystem::named(f.kind).is_ok() && !f.uuid.is_empty()).then_some(f.uuid)
}

/// What of the ESP at `top` is the root's whose file system has `uuid`, by paths from `top`: its entries, and the
/// files under [`KERNELS`] they name that no other entry names.
#[derive(Debug, Default, PartialEq)]
pub struct Owned {
    pub entries: Vec<String>,
    pub files: Vec<String>,
}

/// A path an entry names, from the top: none with `..` or out of it. FAT does not tell case apart.
fn named(p: &str) -> Option<String> {
    let p = p.trim_start_matches('/');
    let ok = !p.is_empty() && Path::new(p).components().all(|c| matches!(c, Component::Normal(_)));
    ok.then(|| p.to_string())
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// The entry files in `dir` under `top`: their paths and, where they read as one, the entries.
fn entries_in(top: &Path, dir: &str) -> Vec<(String, Option<bls::Entry>)> {
    let mut v: Vec<(String, Option<bls::Entry>)> = fs::read_dir(top.join(dir))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("conf")))
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| {
            let text = psboot_core::read_text(e.path(), ENTRY_MAX).ok();
            let entry = text.and_then(|t| bls::parse(&t).ok().flatten());
            (format!("{dir}/{}", e.file_name().to_string_lossy()), entry)
        })
        .collect();
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

/// An entry's `root=UUID=` names `uuid`.
fn names_root(e: &bls::Entry, uuid: &str) -> bool {
    bls::words(e).any(|w| w.strip_prefix("root=UUID=").is_some_and(|u| u.eq_ignore_ascii_case(uuid)))
}

pub fn owned(top: &Path, uuid: &str) -> Owned {
    let all: Vec<(String, Option<bls::Entry>)> = [ENTRIES, STAGED].iter().flat_map(|d| entries_in(top, d)).collect();
    let (mine, others): (Vec<_>, Vec<_>) =
        all.into_iter().partition(|(_, e)| e.as_ref().is_some_and(|e| names_root(e, uuid)));
    let theirs: Vec<String> =
        others.iter().flat_map(|(_, e)| e.iter().flat_map(bls::entry_files)).filter_map(|p| named(&p)).collect();
    let kernels = format!("{KERNELS}/");
    let mut files: Vec<String> = vec![];
    for p in mine.iter().flat_map(|(_, e)| e.iter().flat_map(bls::entry_files)).filter_map(|p| named(&p)) {
        let under = p.len() > kernels.len() && p.get(..kernels.len()).is_some_and(|start| same(start, &kernels));
        if under && !theirs.iter().any(|t| same(t, &p)) && !files.iter().any(|f| same(f, &p)) {
            files.push(p);
        }
    }
    files.retain(|f| fs::symlink_metadata(top.join(f)).is_ok_and(|m| m.is_file()));
    Owned { entries: mine.into_iter().map(|(p, _)| p).collect(), files }
}

/// [`owned`] deleted from the ESP at `top`, then the directories that left empty: those of the files under
/// [`KERNELS`], `loader/entries.staged` and `loader/entries`. What was deleted, by paths from `top`.
pub fn clean(top: &Path, uuid: &str) -> Res<Vec<String>> {
    let o = owned(top, uuid);
    let mut gone = vec![];
    for p in o.entries.iter().chain(&o.files) {
        fs::remove_file(top.join(p)).map_err(|e| format!("{p}: {e}; deleted: {}", list(&gone)))?;
        gone.push(p.clone());
    }
    let mut dirs: Vec<PathBuf> = vec![];
    for f in &o.files {
        let mut d = Path::new(f).parent();
        while let Some(p) = d.filter(|p| p.components().count() > Path::new(KERNELS).components().count()) {
            if !dirs.contains(&p.to_path_buf()) {
                dirs.push(p.to_path_buf());
            }
            d = p.parent();
        }
    }
    dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    let from = |d: &str| o.entries.iter().any(|e| Path::new(e).parent() == Some(Path::new(d)));
    dirs.extend([STAGED, ENTRIES].into_iter().filter(|d| from(d)).map(PathBuf::from));
    for d in dirs {
        match fs::remove_dir(top.join(&d)) {
            Ok(()) => gone.push(format!("{}/", d.display())),
            Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty || e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}; deleted: {}", d.display(), list(&gone))),
        }
    }
    let t = fs::File::open(top).map_err(|e| format!("{}: {e}", top.display()))?;
    if unsafe { libc::syncfs(t.as_raw_fd()) } != 0 {
        return Err(format!("syncing: {}; deleted: {}", io::Error::last_os_error(), list(&gone)));
    }
    Ok(gone)
}

fn list(v: &[String]) -> String {
    if v.is_empty() { "nothing".into() } else { v.join(", ") }
}

/// What on `esp` is the root's on `part` ([`owned`]), read with it mounted read-only; none when `part` has no root's
/// file system. Refused while `esp` is mounted elsewhere.
pub fn owned_on(esp: &str, part: &str) -> Res<Option<(String, Owned)>> {
    let Some(uuid) = root_uuid(part) else { return Ok(None) };
    esp_ok(esp, "reading")?;
    let o = mounted(esp, true, |top| Ok(owned(top, &uuid)))?;
    Ok(Some((uuid, o)))
}

/// [`clean`] on `esp` for the root of file system `uuid`, mounted on a directory of psboot-install's own; logged.
pub fn clean_on(esp: &str, uuid: &str) -> Res {
    esp_ok(esp, "cleaning")?;
    let gone = mounted(esp, false, |top| clean(top, uuid)).map_err(|e| format!("{esp}: {e}"))?;
    match gone.is_empty() {
        true => log(&format!("{esp}: nothing of the root's (root=UUID={uuid})")),
        false => log(&format!("{esp}: deleted the root's {}", gone.join(", "))),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(top: &Path, files: &[(&str, &str)]) {
        for (p, text) in files {
            fs::create_dir_all(top.join(p).parent().unwrap()).unwrap();
            fs::write(top.join(p), text).unwrap();
        }
    }

    /// Every file and directory under top, by its path from there.
    fn all(top: &Path) -> Vec<String> {
        let mut v = vec![];
        let mut dirs = vec![PathBuf::new()];
        while let Some(d) = dirs.pop() {
            for e in fs::read_dir(top.join(&d)).unwrap().flatten() {
                let rel = d.join(e.file_name());
                if e.file_type().unwrap().is_dir() {
                    v.push(format!("{}/", rel.display()));
                    dirs.push(rel);
                } else {
                    v.push(rel.display().to_string());
                }
            }
        }
        v.sort();
        v
    }

    const A: &str = "2a527c94-8e2c-4bb8-b908-4523641de005";
    const B: &str = "0f0e0d0c-0b0a-0908-0706-050403020100";

    fn entry(dir: &str, uuid: &str) -> String {
        format!(
            "title A\nlinux /EFI/Linux/{dir}/vmlinuz\ninitrd /EFI/Linux/{dir}/initrd\noptions root=UUID={uuid} rw \
             composefs=ab\n"
        )
    }

    /// psboot's files, a system's two deployments sharing a kernel, an upgrade staged, a foreign entry, and files
    /// that look like bootc's but no entry of the system names: only the system's entries and kernels go.
    #[test]
    fn the_roots_own() {
        let t = std::env::temp_dir().join(format!("psboot-install-esp-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        let psboot = [
            ("EFI/BOOT/BOOTAA64.EFI", "psboot"),
            ("m1n1/boot.bin", "m1n1"),
            ("psboot/config", "x"),
            ("EFI/Linux/other.efi", "a UKI"),
            ("EFI/Linux/bootc_composefs-zz/vmlinuz", "named by nothing"),
        ];
        tree(&t, &psboot);
        let mut before = all(&t);
        // The directory bootc made entries in stays.
        before.push("loader/".into());
        before.sort();
        let a1 = entry("bootc_composefs-a1", A);
        // The second deployment boots the first one's kernel.
        let a2 = a1.replace("title A", "title A 2");
        let staged = entry("bootc_composefs-a3", &A.to_uppercase());
        tree(
            &t,
            &[
                ("loader/entries/bootc_composefs-a1.conf", &a1),
                ("loader/entries/bootc_composefs-a2+3-0.conf", &a2),
                ("loader/entries.staged/bootc_composefs-a3.conf", &staged),
                ("EFI/Linux/bootc_composefs-a1/vmlinuz", "k1"),
                ("EFI/Linux/bootc_composefs-a1/initrd", "i1"),
                ("EFI/Linux/bootc_composefs-a3/vmlinuz", "k3"),
                ("EFI/Linux/bootc_composefs-a3/initrd", "i3"),
            ],
        );
        let o = owned(&t, A);
        assert_eq!(
            o.entries,
            [
                "loader/entries/bootc_composefs-a1.conf",
                "loader/entries/bootc_composefs-a2+3-0.conf",
                "loader/entries.staged/bootc_composefs-a3.conf"
            ]
        );
        assert_eq!(
            o.files,
            [
                "EFI/Linux/bootc_composefs-a1/vmlinuz",
                "EFI/Linux/bootc_composefs-a1/initrd",
                "EFI/Linux/bootc_composefs-a3/vmlinuz",
                "EFI/Linux/bootc_composefs-a3/initrd"
            ]
        );
        assert_eq!(owned(&t, B), Owned::default());
        clean(&t, A).unwrap();
        assert_eq!(all(&t), before);
        fs::remove_dir_all(&t).unwrap();
    }

    /// Another root's entry that names the same kernel keeps it, and the directories; an entry naming a file out of
    /// EFI/Linux, or out of the ESP, does not have it deleted; unreadable entries stay.
    #[test]
    fn shared_and_foreign() {
        let t = std::env::temp_dir().join(format!("psboot-install-esp-shared-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        let odd = format!("linux /EFI/BOOT/BOOTAA64.EFI\ninitrd /../x\noptions root=UUID={A}\n");
        tree(
            &t,
            &[
                ("EFI/BOOT/BOOTAA64.EFI", "psboot"),
                ("loader/entries/a.conf", &entry("k", A)),
                ("loader/entries/b.conf", &entry("k", B)),
                ("loader/entries/odd.conf", &odd),
                ("loader/entries/junk.conf", "not an entry\n"),
                ("EFI/Linux/k/vmlinuz", "k"),
                ("EFI/Linux/k/initrd", "i"),
            ],
        );
        let o = owned(&t, A);
        assert_eq!(o.entries, ["loader/entries/a.conf", "loader/entries/odd.conf"]);
        assert!(o.files.is_empty());
        let gone = clean(&t, A).unwrap();
        assert_eq!(gone, ["loader/entries/a.conf", "loader/entries/odd.conf"]);
        let left = all(&t);
        for f in ["EFI/BOOT/BOOTAA64.EFI", "EFI/Linux/k/vmlinuz", "loader/entries/b.conf", "loader/entries/junk.conf"] {
            assert!(left.contains(&f.to_string()), "{f}: {left:?}");
        }
        // Then b's: its kernel goes, and the directories it leaves empty; junk.conf keeps loader/entries.
        clean(&t, B).unwrap();
        assert_eq!(
            all(&t),
            [
                "EFI/",
                "EFI/BOOT/",
                "EFI/BOOT/BOOTAA64.EFI",
                "EFI/Linux/",
                "loader/",
                "loader/entries/",
                "loader/entries/junk.conf"
            ]
        );
        fs::remove_dir_all(&t).unwrap();
    }

    /// A path whose tenth byte is inside a character is not under EFI/Linux/: only the entry goes.
    #[test]
    fn a_name_that_is_not_ascii() {
        let t = std::env::temp_dir().join(format!("psboot-install-esp-utf8-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        let entry = format!("linux /EFI/Linuxé/vmlinuz\ninitrd /EFI/Linux/ü/initrd\noptions root=UUID={A}\n");
        tree(&t, &[("loader/entries/a.conf", &entry), ("EFI/Linuxé/vmlinuz", "k"), ("EFI/Linux/ü/initrd", "i")]);
        let o = owned(&t, A);
        assert_eq!(
            (o.entries, o.files),
            (vec!["loader/entries/a.conf".to_string()], vec!["EFI/Linux/ü/initrd".into()])
        );
        fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn names() {
        assert_eq!(named("/EFI/Linux/a/vmlinuz").as_deref(), Some("EFI/Linux/a/vmlinuz"));
        for bad in ["/", "/EFI/../x", "//"] {
            assert_eq!(named(bad), None, "{bad}");
        }
    }
}
