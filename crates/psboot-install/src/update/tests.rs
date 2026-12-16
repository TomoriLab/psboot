use super::*;
use std::collections::HashMap;
use std::process::Command;
use std::sync::Mutex;

fn hex(b: &[u8]) -> String {
    oci::digest(b)["sha256:".len()..].to_string()
}

fn listed(path: &str, b: &[u8]) -> Listed {
    Listed { path: path.into(), sha256: hex(b) }
}

/// A new directory under the system's temporary one, left behind.
fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("psboot-update-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

/// Every file under `top`, by its path, with what is in it.
fn tree(top: &Path) -> Vec<(String, Vec<u8>)> {
    let mut v = vec![];
    let mut dirs = vec![top.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for e in fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                dirs.push(p);
            } else {
                v.push((p.strip_prefix(top).unwrap().to_string_lossy().into_owned(), fs::read(&p).unwrap()));
            }
        }
    }
    v.sort();
    v
}

fn put_file(top: &Path, path: &str, b: &[u8]) {
    let p = top.join(path);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, b).unwrap();
}

#[test]
fn a_list_as_sha256sum_writes_it() {
    let a = "a".repeat(64);
    let text = format!(
        "{a}  EFI/BOOT/BOOTAA64.EFI\r\n{}  ./m1n1/boot.bin\n\n{} *psboot/plugins/wifi.psb\n",
        "B".repeat(64),
        "c".repeat(64)
    );
    let l = parse(&text).unwrap();
    let got: Vec<(&str, &str)> = l.iter().map(|l| (l.path.as_str(), l.sha256.as_str())).collect();
    let (b, c) = ("b".repeat(64), "c".repeat(64));
    assert_eq!(got, [("EFI/BOOT/BOOTAA64.EFI", a.as_str()), ("m1n1/boot.bin", &b), ("psboot/plugins/wifi.psb", &c)]);
}

#[test]
fn a_list_with_a_bad_line_is_refused() {
    let a = "a".repeat(64);
    let bad = |path: &str| parse(&format!("{a}  ok\n{a}  {path}\n")).unwrap_err();
    for (path, why) in [
        ("/EFI/BOOT/x.efi", "not from the top of the ESP"),
        ("EFI\\BOOT\\x.efi", "a backslash"),
        ("EFI//x.efi", "an empty component"),
        ("EFI/", "an empty component"),
        ("", "an empty component"),
        ("EFI/../x", "a .. component"),
        ("./.", "a . component"),
        ("EFI/./x", "a . component"),
        ("EFI/x.efi.new", ".new at the end, which the update's own copies have"),
        ("a:b", "a character FAT has in no name"),
        ("a\tb", "a character FAT has in no name"),
        ("EFI./x", "EFI. ends with a dot or a space"),
    ] {
        assert_eq!(bad(path), format!("SHA256SUMS, line 2: {}: {why}", path.strip_prefix("./").unwrap_or(path)));
    }
    assert_eq!(bad("OK"), "SHA256SUMS, line 2: OK is listed twice");
    assert_eq!(bad("ok/x"), "SHA256SUMS, line 2: ok/x and ok are a file and a directory of it");
    let short = parse(&format!("{}  x\n", "a".repeat(63))).unwrap_err();
    assert_eq!(short, "SHA256SUMS, line 1: no SHA-256 first");
    assert_eq!(parse(&format!("{}  x\n", "g".repeat(64))).unwrap_err(), "SHA256SUMS, line 1: no SHA-256 first");
    assert_eq!(parse(&format!("{a} x\n")).unwrap_err(), "SHA256SUMS, line 1: no path after the SHA-256");
    assert_eq!(parse(&format!("\\{a}  x\\\\y\n")).unwrap_err(), "SHA256SUMS, line 1: no SHA-256 first");
    assert_eq!(parse("\n").unwrap_err(), "SHA256SUMS lists no file");
    let many = |n: usize| (0..n).map(|n| format!("{a}  f{n}\n")).collect::<String>();
    assert_eq!(parse(&many(FILES_MAX + 1)).unwrap_err(), format!("SHA256SUMS: more than {FILES_MAX} files"));
    assert_eq!(parse(&many(FILES_MAX)).unwrap().len(), FILES_MAX);
}

#[test]
fn urls_of_paths() {
    assert_eq!(url_of("https://h/esp", "EFI/BOOT/BOOTAA64.EFI"), "https://h/esp/EFI/BOOT/BOOTAA64.EFI");
    assert_eq!(url_of("https://h", "a b/c#d?e%"), "https://h/a%20b/c%23d%3Fe%25");
    assert_eq!(host_of("https://asahi.psboot.dev/esp"), "asahi.psboot.dev");
    assert_eq!(host_of("https://h:8443"), "h:8443");
}

/// An ESP's tree: psboot.efi the same, boot.bin changed, a plugin new, an unlisted file.
fn esp(name: &str) -> (PathBuf, Vec<Listed>) {
    let top = tmp(name);
    put_file(&top, "EFI/BOOT/BOOTAA64.EFI", b"psboot");
    put_file(&top, "m1n1/boot.bin", b"old m1n1");
    put_file(&top, "ubootefi.var", b"variables");
    let list = vec![
        listed("EFI/BOOT/BOOTAA64.EFI", b"psboot"),
        listed("m1n1/boot.bin", b"new m1n1"),
        listed("psboot/plugins/x.psb", b"plugin"),
    ];
    (top, list)
}

#[test]
fn same_changed_and_new() {
    let (top, list) = esp("plan");
    let p = plan(&top, &list).unwrap();
    let got: Vec<(Change, u64)> = p.iter().map(|p| (p.change, p.old)).collect();
    assert_eq!(got, [(Change::Same, 6), (Change::Changed, 8), (Change::New, 0)]);
    assert!(p.iter().all(|p| p.version.is_none()));
    // A directory where the list has a file, a file where it has a directory, a link: refused.
    fs::create_dir_all(top.join("psboot/plugins/x.psb")).unwrap();
    assert_eq!(plan(&top, &list).unwrap_err(), "psboot/plugins/x.psb on the ESP is not a regular file");
    fs::remove_dir(top.join("psboot/plugins/x.psb")).unwrap();
    fs::remove_dir(top.join("psboot/plugins")).unwrap();
    fs::write(top.join("psboot/plugins"), b"").unwrap();
    assert_eq!(plan(&top, &list).unwrap_err(), "psboot/plugins on the ESP is not a directory");
    fs::remove_file(top.join("psboot/plugins")).unwrap();
    std::os::unix::fs::symlink("/etc/passwd", top.join("m1n1/boot.bin.x")).unwrap();
    let linked = [listed("m1n1/boot.bin.x", b"")];
    assert_eq!(plan(&top, &linked).unwrap_err(), "m1n1/boot.bin.x on the ESP is not a regular file");
}

/// A stand-in for the update's host: each URL's bytes, and the URLs asked for.
fn host(files: &[(&str, &[u8])]) -> (HashMap<String, Vec<u8>>, Mutex<Vec<String>>) {
    (files.iter().map(|(p, b)| (url_of("https://h/esp", p), b.to_vec())).collect(), Mutex::new(vec![]))
}

#[test]
fn every_file_checked_before_any_is_written() {
    let (top, list) = esp("download");
    let before = tree(&top);
    let p = plan(&top, &list).unwrap();
    let (files, asked) = host(&[("m1n1/boot.bin", b"new m1n1"), ("psboot/plugins/x.psb", b"not the plugin")]);
    let get = |u: &str, max: u64| {
        asked.lock().unwrap().push(u.to_string());
        let b = files.get(u).cloned().ok_or(format!("{u}: 404"))?;
        if b.len() as u64 > max { Err(format!("{u}: too big")) } else { Ok(b) }
    };
    // The same file is not downloaded; the second is not as listed: an error, and nothing to write.
    let e = download("https://h/esp", &p, &get).unwrap_err();
    assert_eq!(
        e,
        format!(
            "psboot/plugins/x.psb: its SHA-256 is {}, not the {} SHA256SUMS lists; nothing written",
            oci::digest(b"not the plugin"),
            hex(b"plugin")
        )
    );
    assert_eq!(*asked.lock().unwrap(), ["https://h/esp/m1n1/boot.bin", "https://h/esp/psboot/plugins/x.psb"]);
    assert_eq!(tree(&top), before);
    let (files, _) = host(&[("m1n1/boot.bin", b"new m1n1")]);
    let get = |u: &str, _| files.get(u).cloned().ok_or(format!("{u}: 404"));
    assert_eq!(download("https://h/esp", &p, &get).unwrap_err(), "https://h/esp/psboot/plugins/x.psb: 404");
    assert_eq!(tree(&top), before);
}

#[test]
fn written_beside_and_renamed_nothing_deleted() {
    let (top, list) = esp("write");
    // A .new left by an update that stopped: written over.
    put_file(&top, "m1n1/boot.bin.new", b"half");
    let p = plan(&top, &list).unwrap();
    let (files, _) = host(&[("m1n1/boot.bin", b"new m1n1"), ("psboot/plugins/x.psb", b"plugin")]);
    let got = download("https://h/esp", &p, &|u, _| Ok(files[u].clone())).unwrap();
    let changes: Vec<(&Planned, &[u8])> =
        p.iter().filter(|p| p.change != Change::Same).zip(got.iter().map(Vec::as_slice)).collect();
    let same = fs::metadata(top.join("EFI/BOOT/BOOTAA64.EFI")).unwrap().modified().unwrap();
    write(&top, &changes).unwrap();
    let want: Vec<(String, Vec<u8>)> = [
        ("EFI/BOOT/BOOTAA64.EFI", &b"psboot"[..]),
        ("m1n1/boot.bin", b"new m1n1"),
        ("psboot/plugins/x.psb", b"plugin"),
        ("ubootefi.var", b"variables"),
    ]
    .iter()
    .map(|(p, b)| (p.to_string(), b.to_vec()))
    .collect();
    assert_eq!(tree(&top), want);
    assert_eq!(fs::metadata(top.join("EFI/BOOT/BOOTAA64.EFI")).unwrap().modified().unwrap(), same);
    assert!(plan(&top, &list).unwrap().iter().all(|p| p.change == Change::Same));
}

#[test]
fn a_failed_write_says_what_was_replaced() {
    let top = tmp("failed");
    put_file(&top, "a", b"old a");
    put_file(&top, "c", b"old c");
    let list = vec![listed("a", b"new a"), listed("b/x", b"x"), listed("c", b"new c")];
    let p = plan(&top, &list).unwrap();
    // b, which the plan found missing, is a file by the time it is written.
    fs::write(top.join("b"), b"in the way").unwrap();
    let files: Vec<(&Planned, &[u8])> = p.iter().zip([&b"new a"[..], b"x", b"new c"]).collect();
    let e = write(&top, &files).unwrap_err();
    assert!(e.starts_with("b/x: ") && e.ends_with("; replaced: a; not replaced: b/x, c"), "{e}");
    assert_eq!(fs::read(top.join("a")).unwrap(), b"new a");
    assert_eq!(fs::read(top.join("c")).unwrap(), b"old c");
    assert!(tree(&top).iter().all(|(p, _)| !p.ends_with(NEW)), "{:?}", tree(&top));
}

#[test]
fn room_for_each_beside_its_old_copy() {
    let pl = |change, old| Planned { listed: listed("f", b""), change, old, version: None };
    let (big, small, new) = (pl(Change::Changed, 4096), pl(Change::Changed, 1), pl(Change::New, 0));
    let b = vec![0u8; 4096];
    // Each changed file frees its old copy's room once renamed: the largest new copy is what must fit.
    assert_eq!(room(&[(&big, &b), (&big, &b), (&big, &b)], 0, 4096, 512), Ok(()));
    assert!(room(&[(&big, &b)], 0, 4095, 512).is_err());
    // A new file frees nothing; a directory made takes a cluster; a byte takes a whole cluster.
    assert!(room(&[(&new, &b), (&big, &b)], 0, 8191, 512).is_err());
    assert_eq!(room(&[(&new, &b), (&big, &b)], 0, 8192, 512), Ok(()));
    assert!(room(&[(&new, &b)], 1, 4096, 512).is_err());
    assert_eq!(room(&[(&small, &b[..1]), (&small, &b[..1])], 0, 512, 512), Ok(()));
    assert_eq!(room(&[(&small, &b[..1]), (&new, &b[..1])], 0, 512, 512), Ok(()));
    assert_eq!(
        room(&[(&new, &b[..1]), (&new, &b[..1])], 0, 512, 512).unwrap_err(),
        "the ESP has 512 bytes free, too few for f beside its old copy; nothing written"
    );
}

/// A stand-in for the update's host over http on 127.0.0.1: GET and HEAD of each path, with a Date.
fn serve(files: Vec<(String, Vec<u8>)>) -> String {
    use std::io::{BufRead, BufReader};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/esp", server.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut s in server.incoming().flatten() {
            let mut lines = BufReader::new(s.try_clone().unwrap()).lines();
            let first = lines.next().and_then(Result::ok).unwrap_or_default();
            while lines.next().and_then(Result::ok).is_some_and(|l| !l.is_empty()) {}
            let mut w = first.split(' ');
            let (method, path) = (w.next().unwrap_or(""), w.next().unwrap_or(""));
            let body =
                path.strip_prefix("/esp/").and_then(|p| files.iter().find(|(f, _)| url_of("", f) == format!("/{p}")));
            let (status, body) = match body {
                Some((_, b)) => ("200 OK", b.as_slice()),
                None => ("404 Not Found", &b""[..]),
            };
            let n = body.len();
            let date = "Mon, 14 Dec 2026 12:00:00 GMT";
            let head = format!("HTTP/1.1 {status}\r\nDate: {date}\r\nContent-Length: {n}\r\nConnection: close\r\n\r\n");
            let _ = s.write_all(head.as_bytes());
            if method != "HEAD" {
                let _ = s.write_all(body);
            }
        }
    });
    url
}

fn sums(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    files.iter().map(|(p, b)| format!("{}  {p}\n", hex(b))).collect::<String>().into_bytes()
}

fn have(cmd: &str) -> bool {
    Command::new("sh").args(["-c", &format!("command -v {cmd}")]).output().is_ok_and(|o| o.status.success())
}

/// A FAT file system on a loop device, an ESP: EFI/BOOT/BOOTX64.EFI and a file the update does not list.
struct Fat {
    img: PathBuf,
    dev: String,
    dir: PathBuf,
}

impl Fat {
    fn new(name: &str, mkfs: &[&str]) -> Option<Fat> {
        let dir = tmp(name);
        let img = dir.join("esp.img");
        File::create(&img).unwrap().set_len(64 << 20).unwrap();
        assert!(Command::new(mkfs[0]).args(&mkfs[1..]).arg(&img).output().unwrap().status.success());
        let o = Command::new("losetup").args(["-f", "--show"]).arg(&img).output().ok()?;
        let dev = String::from_utf8_lossy(&o.stdout).trim().to_string();
        if !o.status.success() || dev.is_empty() {
            return None;
        }
        Some(Fat { img, dev, dir })
    }

    fn mount(&self) -> PathBuf {
        let at = self.dir.join("mnt");
        fs::create_dir_all(&at).unwrap();
        assert!(Command::new("mount").arg(&self.dev).arg(&at).status().unwrap().success());
        at
    }

    fn umount(&self) {
        let _ = Command::new("umount").arg(self.dir.join("mnt")).status();
    }

    /// Its files, mounted read-only.
    fn tree(&self) -> Vec<(String, Vec<u8>)> {
        let t = tree(&self.mount());
        self.umount();
        t
    }
}

impl Drop for Fat {
    fn drop(&mut self) {
        self.umount();
        let _ = Command::new("losetup").args(["-d", &self.dev]).status();
        let _ = fs::remove_file(&self.img);
    }
}

/// On a FAT loop device, from a stand-in host over http: checked, updated, up to date again; nothing unlisted
/// touched. Refused: mounted, not FAT, no EFI/.
#[test]
#[ignore = "needs root, losetup, mkfs.vfat and vfat"]
fn updated_on_a_fat_loop_device() {
    let fat = fs::read_to_string("/proc/filesystems").unwrap_or_default().contains("vfat");
    if unsafe { libc::geteuid() } != 0 || !fat || !have("mkfs.vfat") || !have("mkfs.ext4") {
        return;
    }
    let Some(esp) = Fat::new("loop", &["mkfs.vfat", "-n", "ESP"]) else { return };
    let top = esp.mount();
    put_file(&top, "EFI/BOOT/BOOTX64.EFI", b"old psboot");
    put_file(&top, "ubootefi.var", b"variables");
    esp.umount();
    let new: Vec<(String, Vec<u8>)> = vec![
        ("EFI/BOOT/BOOTX64.EFI".into(), b"new psboot".to_vec()),
        ("psboot/plugins/a b.psb".into(), vec![7; 3 << 20]),
    ];
    let mut served = new.clone();
    served.push((SUMS.into(), sums(&new)));
    let url = serve(served);
    let before = esp.tree();
    online(&url, &esp.dev, true).unwrap();
    assert_eq!(esp.tree(), before);
    online(&url, &esp.dev, false).unwrap();
    let mut want = new.clone();
    want.push(("ubootefi.var".into(), b"variables".to_vec()));
    want.sort();
    assert_eq!(esp.tree(), want);
    assert!(mounts::of(&esp.dev).is_empty());
    online(&url, &esp.dev, false).unwrap();
    assert_eq!(esp.tree(), want);
    // Mounted elsewhere: refused, not mounted again.
    let at = esp.mount();
    assert_eq!(
        online(&url, &esp.dev, false).unwrap_err(),
        format!("{} is mounted on {}; not updating it while it is", esp.dev, at.display())
    );
    esp.umount();
    // No EFI/: refused.
    let top = esp.mount();
    fs::rename(top.join("EFI"), top.join("OTHER")).unwrap();
    esp.umount();
    assert_eq!(online(&url, &esp.dev, true).unwrap_err(), format!("{} has no EFI/ directory: not an ESP", esp.dev));
    // Not FAT, not a partition: refused.
    let Some(ext4) = Fat::new("ext4", &["mkfs.ext4", "-q", "-F"]) else { return };
    assert_eq!(online(&url, &ext4.dev, true).unwrap_err(), format!("{} is not FAT (ext4): not an ESP", ext4.dev));
    assert_eq!(online(&url, "/dev/null", true).unwrap_err(), "/dev/null: not a partition");
}

/// Unmounted while a child forked by another thread still holds one of its files, as one spawned beside it can.
#[test]
#[ignore = "needs root, losetup, mkfs.vfat and vfat"]
fn unmounted_while_a_child_holds_a_file() {
    let fat = fs::read_to_string("/proc/filesystems").unwrap_or_default().contains("vfat");
    if unsafe { libc::geteuid() } != 0 || !fat || !have("mkfs.vfat") {
        return;
    }
    let Some(esp) = Fat::new("busy", &["mkfs.vfat", "-n", "ESP"]) else { return };
    put_file(&esp.mount(), "EFI/BOOT/BOOTX64.EFI", b"psboot");
    esp.umount();
    let mut child = mounted(&esp.dev, true, |top| {
        let p = CString::new(top.join("EFI/BOOT/BOOTX64.EFI").as_os_str().as_bytes()).unwrap();
        let fd = unsafe { libc::open(p.as_ptr(), libc::O_RDONLY) };
        assert!(fd >= 0);
        let child = Command::new("sleep").arg("10").spawn().unwrap();
        unsafe { libc::close(fd) };
        Ok(child)
    })
    .unwrap();
    assert!(mounts::of(&esp.dev).is_empty());
    let _ = child.kill();
    let _ = child.wait();
}
