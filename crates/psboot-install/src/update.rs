//! `update`: psboot's own boot files, from the directory the platform's config names with update=, on the ESP psboot
//! was started from (`--esp`), as `SHA256SUMS` there lists them: each by its path from the top of the ESP, at
//! `<url>/<path>`. The files that differ are downloaded and checked, all of them, before the first is written; each is
//! then written beside its old copy and renamed over it. Nothing the list does not name is written, nothing is
//! deleted, and no other partition is read.
use crate::auto::{CANCEL, cancel_point};
use crate::mounts;
use crate::net::{address, network};
use crate::{Res, log, out, step};
use psboot_blk::probe::probe;
use psboot_core::uki;
use psboot_images::oci::{self, Sha256};
use std::ffi::CString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

pub const SUMS: &str = "SHA256SUMS";
/// The most the list may be, in bytes and in files; the most a file may be, and all that is downloaded.
const SUMS_MAX: u64 = 64 << 10;
const FILES_MAX: usize = 256;
const FILE_MAX: u64 = 256 << 20;
const ALL_MAX: u64 = 512 << 20;
/// After a file's name, its new copy while it is written.
const NEW: &str = ".new";
/// What a FAT name cannot have, besides `/`, `\` and control characters.
const NOT_FAT: &str = ":*?\"<>|";

/// A file `SHA256SUMS` lists: its path from the top of the ESP, its SHA-256 in lowercase hex.
#[derive(Clone, Debug, PartialEq)]
pub struct Listed {
    pub path: String,
    pub sha256: String,
}

/// sha256sum's lines (`<hex>  <path>`, or `<hex> *<path>`): a path with `./` first has it taken off; an absolute
/// one, one with an empty, `.` or `..` component, a backslash, or what FAT cannot name is refused, and so is the
/// whole list.
pub fn parse(text: &str) -> Res<Vec<Listed>> {
    let mut v: Vec<Listed> = vec![];
    for (n, l) in text.lines().enumerate() {
        let l = l.trim_end_matches('\r');
        if l.is_empty() {
            continue;
        }
        let at = |e: &str| format!("{SUMS}, line {}: {e}", n + 1);
        let (hex, rest) = l
            .split_at_checked(64)
            .filter(|(h, _)| h.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| at("no SHA-256 first"))?;
        let path = rest
            .strip_prefix("  ")
            .or_else(|| rest.strip_prefix(" *"))
            .ok_or_else(|| at("no path after the SHA-256"))?;
        let path = path.strip_prefix("./").unwrap_or(path);
        path_ok(path).map_err(|e| at(&format!("{path}: {e}")))?;
        let key = path.to_lowercase();
        for o in &v {
            let other = o.path.to_lowercase();
            if other == key {
                return Err(at(&format!("{path} is listed twice")));
            }
            if key.starts_with(&format!("{other}/")) || other.starts_with(&format!("{key}/")) {
                return Err(at(&format!("{path} and {} are a file and a directory of it", o.path)));
            }
        }
        if v.len() == FILES_MAX {
            return Err(format!("{SUMS}: more than {FILES_MAX} files"));
        }
        v.push(Listed { path: path.into(), sha256: hex.to_ascii_lowercase() });
    }
    if v.is_empty() {
        return Err(format!("{SUMS} lists no file"));
    }
    Ok(v)
}

/// Why `path` is no path from the top of an ESP to write, if it is not.
fn path_ok(path: &str) -> Res {
    if path.starts_with('/') {
        return Err("not from the top of the ESP".into());
    }
    if path.contains('\\') {
        return Err("a backslash".into());
    }
    if path.chars().any(|c| c.is_control() || NOT_FAT.contains(c)) {
        return Err("a character FAT has in no name".into());
    }
    for c in path.split('/') {
        match c {
            "" => return Err("an empty component".into()),
            "." | ".." => return Err(format!("a {c} component")),
            // FAT drops them.
            c if c.ends_with(['.', ' ']) => return Err(format!("{c} ends with a dot or a space")),
            _ => {}
        }
    }
    if path.ends_with(NEW) {
        return Err(format!("{NEW} at the end, which the update's own copies have"));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Change {
    Same,
    Changed,
    New,
}

impl Change {
    pub fn word(self) -> &'static str {
        match self {
            Change::Same => "same",
            Change::Changed => "changed",
            Change::New => "new",
        }
    }
}

/// A listed file, how its copy on the ESP differs, that copy's size, and the psboot version that copy is.
#[derive(Clone, Debug, PartialEq)]
pub struct Planned {
    pub listed: Listed,
    pub change: Change,
    pub old: u64,
    pub version: Option<String>,
}

/// How each listed file is on the ESP mounted at `top`: none there, the same, or another. A listed path whose
/// directory is a file there, or that is not a regular file, is refused.
pub fn plan(top: &Path, list: &[Listed]) -> Res<Vec<Planned>> {
    let mut v = vec![];
    for l in list {
        let (change, old, version) = match on_esp(top, &l.path)? {
            None => (Change::New, 0, None),
            Some(p) => {
                let mut f = open_plain(&p).map_err(|e| format!("{}: {e}", l.path))?;
                let old = f.metadata().map_err(|e| format!("{}: {e}", l.path))?.len();
                let version = version(&mut f);
                let same = sha256(&mut f).map_err(|e| format!("{}: {e}", l.path))? == format!("sha256:{}", l.sha256);
                (if same { Change::Same } else { Change::Changed }, old, version)
            }
        };
        v.push(Planned { listed: l.clone(), change, old, version });
    }
    Ok(v)
}

/// The listed file `path` on the ESP at `top`, if it is there; an error when it, or a directory on its way, is
/// something else.
fn on_esp(top: &Path, path: &str) -> Res<Option<PathBuf>> {
    let parts: Vec<&str> = path.split('/').collect();
    let mut p = top.to_path_buf();
    for (n, c) in parts.iter().enumerate() {
        p.push(c);
        let last = n + 1 == parts.len();
        match fs::symlink_metadata(&p) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{path}: {e}")),
            Ok(m) if last && m.is_file() => return Ok(Some(p)),
            Ok(m) if !last && m.is_dir() => {}
            Ok(_) => {
                let what = if last { "regular file" } else { "directory" };
                return Err(format!("{} on the ESP is not a {what}", parts[..=n].join("/")));
            }
        }
    }
    Ok(None)
}

fn open_plain(p: &Path) -> io::Result<File> {
    File::options().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC).open(p)
}

/// "sha256:<hex>" of what is in f, from its start.
fn sha256(f: &mut File) -> io::Result<String> {
    f.rewind()?;
    let (mut h, mut b) = (Sha256::new(), vec![0u8; 1 << 20]);
    loop {
        match f.read(&mut b)? {
            0 => return Ok(h.finish()),
            n => h.update(&b[..n]),
        }
    }
}

/// The psboot version of a UKI (its .psbver), as psbootctl reads it; None for any other file.
fn version(f: &mut (impl Read + Seek)) -> Option<String> {
    let v = uki::section(f, 0, uki::VERSION, 4096).ok()??;
    String::from_utf8_lossy(&v).split_whitespace().next().map(String::from)
}

/// `path` under the URL `base`, its bytes but letters, digits, `/` and `-._~` in %XX.
pub fn url_of(base: &str, path: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"/-._~".contains(&b);
    let enc: String =
        path.bytes().map(|b| if plain(b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    format!("{base}/{enc}")
}

/// The changed and new files of `plan`, each from `get` (a URL, the most bytes), checked against its SHA-256: all
/// of them, or an error and none.
pub fn download(base: &str, plan: &[Planned], get: &dyn Fn(&str, u64) -> Res<Vec<u8>>) -> Res<Vec<Vec<u8>>> {
    let mut v = vec![];
    let mut all = 0u64;
    for p in plan.iter().filter(|p| p.change != Change::Same) {
        cancel_point()?;
        let path = &p.listed.path;
        log(&format!("downloading {path}"));
        let b = get(&url_of(base, path), FILE_MAX.min(ALL_MAX - all))?;
        all += b.len() as u64;
        let got = oci::digest(&b);
        if got != format!("sha256:{}", p.listed.sha256) {
            return Err(format!(
                "{path}: its SHA-256 is {got}, not the {} {SUMS} lists; nothing written",
                p.listed.sha256
            ));
        }
        log(&format!("{path}: {} bytes, as {SUMS} has it", b.len()));
        v.push(b);
    }
    Ok(v)
}

/// Whether the new copies fit beside the old in `free` bytes, written in turn, each old copy's room free again once
/// its new copy is renamed over it: in `cluster`s, with one for each of `dirs`, the directories made.
pub fn room(files: &[(&Planned, &[u8])], dirs: u64, free: u64, cluster: u64) -> Res {
    let up = |n: u64| n.div_ceil(cluster.max(1)) * cluster.max(1);
    let mut have = free.checked_sub(dirs * up(1));
    for (p, b) in files {
        match have.and_then(|h| h.checked_sub(up(b.len() as u64))) {
            None => {
                return Err(format!(
                    "the ESP has {free} bytes free, too few for {} beside its old copy; nothing written",
                    p.listed.path
                ));
            }
            Some(h) => have = Some(h + if p.change == Change::Changed { up(p.old) } else { 0 }),
        }
    }
    Ok(())
}

/// The directories `files` need on the ESP at `top` that are not there.
fn new_dirs(top: &Path, files: &[(&Planned, &[u8])]) -> u64 {
    let mut dirs: Vec<String> = vec![];
    for (p, _) in files {
        let parts: Vec<&str> = p.listed.path.split('/').collect();
        for n in 1..parts.len() {
            let d = parts[..n].join("/");
            if !top.join(&d).is_dir() && !dirs.iter().any(|x| x.eq_ignore_ascii_case(&d)) {
                dirs.push(d);
            }
        }
    }
    dirs.len() as u64
}

/// Free bytes on the file system at `top`, and its cluster.
pub(crate) fn free(top: &Path) -> Res<(u64, u64)> {
    let c = CString::new(top.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return Err(format!("{}: {}", top.display(), io::Error::last_os_error()));
    }
    Ok((s.f_bavail as u64 * s.f_frsize as u64, s.f_bsize as u64))
}

/// `files` on the ESP mounted at `top`, after the room for them is checked: each as `<name>.new` beside it, synced,
/// renamed over it, its directory synced; the file system synced at the end. A failure says which were replaced.
pub fn write(top: &Path, files: &[(&Planned, &[u8])]) -> Res {
    let (have, cluster) = free(top)?;
    room(files, new_dirs(top, files), have, cluster)?;
    let mut done: Vec<&str> = vec![];
    for (n, (p, b)) in files.iter().enumerate() {
        let path = p.listed.path.as_str();
        if let Err((replaced, e)) = put(top, path, b) {
            if replaced {
                done.push(path);
            }
            let left: Vec<&str> =
                files[n + usize::from(replaced)..].iter().map(|(p, _)| p.listed.path.as_str()).collect();
            let done = if done.is_empty() { "none".to_string() } else { done.join(", ") };
            return Err(format!("{path}: {e}; replaced: {done}; not replaced: {}", left.join(", ")));
        }
        log(&format!("replaced {path}"));
        done.push(path);
    }
    let d = File::open(top).map_err(|e| format!("{}: {e}", top.display()))?;
    if unsafe { libc::syncfs(d.as_raw_fd()) } != 0 {
        return Err(format!("syncing the ESP: {}; all {} files replaced", io::Error::last_os_error(), files.len()));
    }
    Ok(())
}

/// `data` at `path` under `top` by its `.new` copy; the error, and whether the file was replaced before it came.
fn put(top: &Path, path: &str, data: &[u8]) -> Result<(), (bool, io::Error)> {
    let target = top.join(path);
    let dir = target.parent().unwrap_or(top);
    let mut tmp = target.clone().into_os_string();
    tmp.push(NEW);
    let tmp = PathBuf::from(tmp);
    let written = fs::create_dir_all(dir)
        .and_then(|_| match fs::remove_file(&tmp) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        })
        .and_then(|_| {
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o644)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(&tmp)?;
            f.write_all(data)?;
            f.sync_all()
        })
        .and_then(|_| fs::rename(&tmp, &target));
    if let Err(e) = written {
        let _ = fs::remove_file(&tmp);
        return Err((false, e));
    }
    File::open(dir).and_then(|d| d.sync_all()).map_err(|e| (true, e))
}

/// The ESP `dev` mounted on a directory of psboot-install's own, read-only or not, for f.
pub(crate) fn mounted<T>(dev: &str, ro: bool, f: impl FnOnce(&Path) -> Res<T>) -> Res<T> {
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let at = Path::new("/run").join(format!("psboot-install.esp.{}.{n}", std::process::id()));
    fs::create_dir_all("/run").and_then(|_| fs::create_dir(&at)).map_err(|e| format!("{}: {e}", at.display()))?;
    let c = |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(|e| e.to_string());
    let (cdev, cat) = (c(Path::new(dev))?, c(&at)?);
    let flags = libc::MS_NODEV | libc::MS_NOSUID | libc::MS_NOEXEC | if ro { libc::MS_RDONLY } else { 0 };
    let r = unsafe { libc::mount(cdev.as_ptr(), cat.as_ptr(), c"vfat".as_ptr(), flags, std::ptr::null()) };
    if r != 0 {
        let e = io::Error::last_os_error();
        let _ = fs::remove_dir(&at);
        return Err(match e.raw_os_error() {
            Some(libc::EBUSY) => format!("{dev} is in use: it is mounted"),
            _ => format!("mounting {dev}: {e}"),
        });
    }
    let r = match at.join("EFI").is_dir() {
        true => f(&at),
        false => Err(format!("{dev} has no EFI/ directory: not an ESP")),
    };
    // EBUSY: a child another thread forked holds a file of it until it execs; what f wrote is synced.
    let u = match unsafe { libc::umount(cat.as_ptr()) } {
        0 => Ok(()),
        _ if io::Error::last_os_error().raw_os_error() == Some(libc::EBUSY)
            && unsafe { libc::umount2(cat.as_ptr(), libc::MNT_DETACH) } == 0 =>
        {
            Ok(())
        }
        _ => Err(format!("unmounting {dev}: {}", io::Error::last_os_error())),
    };
    let _ = fs::remove_dir(&at);
    let v = r?;
    u.map(|_| v)
}

/// The partition `dev` when it is a FAT one mounted nowhere: a second mount of it would share the mounted one's
/// state, and the kernel refuses one read-write beside one read-only. `doing` it is refused otherwise.
pub(crate) fn esp_ok(dev: &str, doing: &str) -> Res {
    let m = fs::metadata(dev).map_err(|e| format!("{dev}: {e}"))?;
    if !m.file_type().is_block_device() {
        return Err(format!("{dev}: not a partition"));
    }
    match probe(Path::new(dev)).map(|f| f.kind) {
        Some("vfat") => {}
        k => return Err(format!("{dev} is not FAT ({}): not an ESP", k.unwrap_or("no file system"))),
    }
    match mounts::of(dev).first() {
        Some(m) => Err(format!("{dev} is mounted on {}; not {doing} it while it is", m.display())),
        None => Ok(()),
    }
}

/// `host` of an https:// URL.
fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split('/').next().unwrap_or(rest)
}

/// What `update` prints, a line each, for psboot's menu: `now VERSION PATH` for a listed psboot on the ESP; then
/// `changed BYTES PATH` and `new BYTES PATH` (BYTES `?` when the host does not say); with `check`, `download BYTES`
/// last. Once updated, `version OLD NEW PATH` for each psboot replaced (OLD `-` for a new one).
pub fn command(url: &str, esp: &str, check: bool) -> Res {
    let _ = fs::remove_file(CANCEL);
    esp_ok(esp, "updating")?;
    let Some((up, _)) = network(None, None) else {
        return Err("no network: connect psboot to one, or plug in the ethernet cable".into());
    };
    log(&match address(&up) {
        Some(a) => format!("network on {up}: {a}"),
        None => format!("network on {up}"),
    });
    let sums = format!("{url}/{SUMS}");
    crate::clock::set_by(host_of(url), || psboot_registry::head(&sums)?.date.ok_or_else(|| format!("{sums}: no Date")));
    online(url, esp, check)
}

/// [`command`] once the network is up and the clock set.
fn online(url: &str, esp: &str, check: bool) -> Res {
    esp_ok(esp, "updating")?;
    let sums = format!("{url}/{SUMS}");
    step("Looking for new files");
    log(&format!("reading {sums}"));
    let text = psboot_registry::get_up_to(&sums, SUMS_MAX)?;
    let list = parse(&String::from_utf8(text).map_err(|_| format!("{sums}: not text"))?)?;
    let plan = mounted(esp, true, |top| plan(top, &list))?;
    let length = |u: &str| psboot_registry::head(u).ok()?.length;
    run(url, esp, check, &plan, &|u, max| psboot_registry::get_up_to(u, max), &length)
}

/// The rest of [`command`], from the plan of the ESP as it was read.
fn run(
    url: &str,
    esp: &str,
    check: bool,
    plan: &[Planned],
    get: &dyn Fn(&str, u64) -> Res<Vec<u8>>,
    length: &dyn Fn(&str) -> Option<u64>,
) -> Res {
    for p in plan.iter().filter(|p| p.change != Change::New) {
        if let Some(v) = &p.version {
            out(&format!("now {v} {}", p.listed.path));
        }
    }
    let changes: Vec<&Planned> = plan.iter().filter(|p| p.change != Change::Same).collect();
    let same = plan.len() - changes.len();
    if changes.is_empty() {
        log(&format!("psboot is up to date: the {same} files {SUMS} lists are on {esp} as it has them"));
        return Ok(());
    }
    log(&format!("{} of the {} files {SUMS} lists differ on {esp}", changes.len(), plan.len()));
    if check {
        let mut all = 0;
        for p in &changes {
            let n = length(&url_of(url, &p.listed.path));
            all += n.unwrap_or(0);
            let n = n.map_or("?".to_string(), |n| n.to_string());
            out(&format!("{} {n} {}", p.change.word(), p.listed.path));
        }
        out(&format!("download {all}"));
        return Ok(());
    }
    step("Downloading psboot's new files");
    let files = download(url, plan, get)?;
    cancel_point()?;
    let files: Vec<(&Planned, &[u8])> = changes.iter().copied().zip(files.iter().map(Vec::as_slice)).collect();
    step("Writing psboot's new files");
    log(&format!("writing {} files on {esp}; this is not cancelled", files.len()));
    mounted(esp, false, |top| {
        let again = self::plan(top, &plan.iter().map(|p| p.listed.clone()).collect::<Vec<_>>())?;
        if again != plan {
            return Err(format!("{esp} changed while the files were downloaded; nothing written"));
        }
        write(top, &files)
    })?;
    report(&files);
    Ok(())
}

/// The versions of the psboot files replaced, and the end.
fn report(files: &[(&Planned, &[u8])]) {
    for (p, b) in files {
        if let Some(new) = version(&mut io::Cursor::new(b)) {
            out(&format!("version {} {new} {}", p.version.as_deref().unwrap_or("-"), p.listed.path));
        }
    }
    log("psboot is updated: restart to use it");
}

#[cfg(test)]
mod tests;
