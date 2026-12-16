//! newc cpio, as the kernel unpacks it: written for initrds, read for plugins ([`psboot_formats::cpio`]), and
//! unpacked.
pub use psboot_formats::cpio::{CHR, DIR, EMPTY, Entry, FILE, LINK, read, write};
use psboot_formats::cpio::{HEADER, header};
use std::ffi::{CString, OsStr};
use std::fs;
use std::io::{self, Write as _};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Component, Path, PathBuf};

/// `initrd` with `more` after it, as `out`: copied, not read into memory. `more` begins with the zeros that put
/// its archive at a multiple of 4.
pub fn append_to(initrd: &Path, more: &[u8], out: &Path) -> io::Result<()> {
    fs::copy(initrd, out)?;
    io::Write::write_all(&mut fs::File::options().append(true).open(out)?, more)
}

fn bad(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("cpio: {why}"))
}

/// `name` under `root`, or None when it would leave it.
pub fn under(root: &Path, name: &str) -> Option<PathBuf> {
    let mut p = root.to_path_buf();
    for c in Path::new(name).components() {
        match c {
            Component::Normal(c) => p.push(c),
            Component::CurDir | Component::RootDir => {}
            _ => return None,
        }
    }
    (p != root).then_some(p)
}

/// Directories, files and links of `entries` under `root`; a file there
/// already is replaced. Nothing is written through a link the archive made.
/// Returns the paths written.
pub fn unpack(entries: &[Entry], root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut links = vec![];
    let mut done = vec![];
    for e in entries {
        done.extend(put(root, e.name, e.mode, &mut links, e.data, &mut |f| f.write_all(e.data))?);
    }
    Ok(done)
}

/// The longest name the kernel unpacks: PATH_MAX.
const NAME_MAX: u32 = 4096;

/// [`unpack`] of the archives in the file `from`, each file's data copied from it, not read into memory: an
/// archive as big as the memory left. The names of one file are hard links, as the kernel makes them.
pub fn unpack_file(from: &Path, root: &Path) -> io::Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    use std::os::unix::fs::FileExt;
    let f = fs::File::open(from)?;
    let (len, mut at, mut links) = (f.metadata()?.len(), 0, vec![]);
    // The first path of each file that has more names in its archive.
    let mut first: Vec<((u32, u32, u32), PathBuf)> = vec![];
    while at < len {
        let mut h = [0u8; HEADER];
        f.read_exact_at(&mut h[..1], at)?;
        // Zeros between archives.
        if h[0] == 0 {
            at += 1;
            continue;
        }
        f.read_exact_at(&mut h, at)?;
        let h = header(&h)?;
        if h.namesize > NAME_MAX {
            return Err(bad("a name too long"));
        }
        let (mode, size, namesize) = (h.mode, u64::from(h.size), h.namesize as usize);
        let mut name = vec![0; namesize];
        f.read_exact_at(&mut name, at + HEADER as u64)?;
        let name = std::str::from_utf8(&name[..namesize.saturating_sub(1)]).map_err(|_| bad("name not UTF-8"))?;
        let data = (at + HEADER as u64 + namesize as u64).next_multiple_of(4);
        at = (data + size).next_multiple_of(4);
        if name == "TRAILER!!!" {
            first.clear();
            continue;
        }
        if data + size > len {
            return Err(bad("cut short"));
        }
        // A link's target, the one thing read whole.
        let mut target = vec![0; if mode & 0o170000 == LINK { size.min(4096) as usize } else { 0 }];
        f.read_exact_at(&mut target, data)?;
        let mut src = f.try_clone()?;
        src.seek(SeekFrom::Start(data))?;
        let mut copy = |out: &mut fs::File| io::copy(&mut (&mut src).take(size), out).map(drop);
        let old = h.linked().and_then(|k| first.iter().find(|f| f.0 == k)).map(|f| f.1.clone());
        match old.filter(|old| under(root, name).as_ref() != Some(old)) {
            Some(old) => link(&old, &place(root, name, &links)?, size, &mut copy)?,
            None => {
                let made = put(root, name, mode, &mut links, &target, &mut copy)?;
                first.extend(h.linked().zip(made).filter(|(k, _)| !first.iter().any(|f| f.0 == *k)));
            }
        }
    }
    Ok(())
}

/// Where `name` goes under `root`, its directory made; an error when that is outside or through one of `links`.
fn place(root: &Path, name: &str, links: &[PathBuf]) -> io::Result<PathBuf> {
    let Some(p) = under(root, name) else { return Err(bad(&format!("{name} leaves the root"))) };
    if links.iter().any(|l| p.starts_with(l)) {
        return Err(bad(&format!("{name} is through a link of the archive")));
    }
    if let Some(d) = p.parent() {
        fs::create_dir_all(d)?;
    }
    Ok(p)
}

type Data<'a> = &'a mut dyn FnMut(&mut fs::File) -> io::Result<()>;

/// `p` as another name of the file `old`; `size` bytes of data that come with this name become the file's.
fn link(old: &Path, p: &Path, size: u64, write: Data) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let _ = fs::remove_file(p);
    fs::hard_link(old, p)?;
    if size > 0 {
        let mut f = fs::File::options().write(true).custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC).open(p)?;
        f.set_len(size)?;
        write(&mut f)?;
    }
    Ok(())
}

/// One entry under `root`, its data written by `write`, a link's target `target`: the path written, if any.
fn put(
    root: &Path,
    name: &str,
    mode: u32,
    links: &mut Vec<PathBuf>,
    target: &[u8],
    write: Data,
) -> io::Result<Option<PathBuf>> {
    use std::os::unix::fs::OpenOptionsExt;
    let p = place(root, name, links)?;
    match mode & 0o170000 {
        DIR => fs::create_dir_all(&p)?,
        FILE => {
            // Removed first: it may be a running program's.
            let _ = fs::remove_file(&p);
            let mut f = fs::File::options()
                .write(true)
                .create_new(true)
                .mode(mode & 0o7777)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(&p)?;
            write(&mut f)?;
            f.set_permissions(fs::Permissions::from_mode(mode & 0o7777))?;
        }
        LINK => {
            let _ = fs::remove_file(&p);
            let to = std::str::from_utf8(target).map_err(|_| bad("link not UTF-8"))?;
            symlink(to, &p)?;
            links.push(p.clone());
        }
        _ => return Ok(None),
    }
    Ok(Some(p))
}

/// [`unpack`], but through no link at all, the root's own or the archive's: what is written stays where its
/// name says.
pub fn unpack_without_links(entries: &[Entry], root: &Path) -> io::Result<Vec<PathBuf>> {
    fs::create_dir_all(root)?;
    let top = fs::File::open(root)?;
    let mut done = vec![];
    for e in entries {
        let Some(p) = under(root, e.name) else { return Err(bad(&format!("{} leaves the root", e.name))) };
        let names: Vec<&OsStr> = p.strip_prefix(root).unwrap_or(&p).iter().collect();
        let Some((name, dirs)) = names.split_last() else { continue };
        let mut dir = top.try_clone()?;
        for d in dirs {
            dir = dir_at(&dir, d).map_err(|err| bad(&format!("{}: {err}", e.name)))?;
        }
        match e.mode & 0o170000 {
            DIR => drop(dir_at(&dir, name).map_err(|err| bad(&format!("{}: {err}", e.name)))?),
            FILE => {
                let _ = at(&dir, name, |d, n| unsafe { libc::unlinkat(d, n, 0) });
                let mode = e.mode & 0o7777;
                let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
                let fd = at(&dir, name, |d, n| unsafe { libc::openat(d, n, flags, mode) })?;
                let mut f = unsafe { fs::File::from_raw_fd(fd) };
                f.write_all(e.data)?;
                f.set_permissions(fs::Permissions::from_mode(mode))?;
            }
            LINK => {
                let _ = at(&dir, name, |d, n| unsafe { libc::unlinkat(d, n, 0) });
                let to = CString::new(e.data).map_err(|_| bad("link with a NUL"))?;
                at(&dir, name, |d, n| unsafe { libc::symlinkat(to.as_ptr(), d, n) })?;
            }
            _ => continue,
        }
        done.push(p);
    }
    Ok(done)
}

/// Directory `name` in `dir`, made when it is not there; an error when it is a link.
fn dir_at(dir: &fs::File, name: &OsStr) -> io::Result<fs::File> {
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let open = |d, n| unsafe { libc::openat(d, n, flags) };
    let fd = match at(dir, name, open) {
        Err(e) if e.raw_os_error() == Some(libc::ENOENT) => {
            match at(dir, name, |d, n| unsafe { libc::mkdirat(d, n, 0o777) }) {
                Err(e) if e.raw_os_error() != Some(libc::EEXIST) => return Err(e),
                _ => at(dir, name, open)?,
            }
        }
        r => r?,
    };
    Ok(unsafe { fs::File::from_raw_fd(fd) })
}

/// `call` with `dir`'s descriptor and `name`: its result, or the error a negative one says.
fn at(dir: &fs::File, name: &OsStr, call: impl Fn(i32, *const libc::c_char) -> i32) -> io::Result<i32> {
    let name = CString::new(name.as_bytes()).map_err(|_| bad("name with a NUL"))?;
    let r = call(dir.as_raw_fd(), name.as_ptr());
    if r < 0 { Err(io::Error::last_os_error()) } else { Ok(r) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stays_under_root() {
        let dir = std::env::temp_dir().join(format!("psboot-cpio-{}", std::process::id()));
        let c = write([Entry::new("x/y", FILE | 0o644, b"1"), Entry::new("z", LINK | 0o777, b"x/y")]).unwrap();
        unpack(&read(&c).unwrap(), &dir).unwrap();
        assert_eq!(fs::read(dir.join("z")).unwrap(), b"1");
        let evil = write([Entry::new("../evil", FILE | 0o644, b"1")]).unwrap();
        assert!(unpack(&read(&evil).unwrap(), &dir).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    /// Two archives in a file, zeros between them, a running program's file replaced, nothing past the root.
    #[test]
    fn from_a_file() {
        let dir = std::env::temp_dir().join(format!("psboot-cpio-file-{}", std::process::id()));
        let (root, file) = (dir.join("root"), dir.join("initrd"));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("init"), b"old").unwrap();
        let big = vec![7u8; 3 << 20];
        let mut c =
            write([Entry::new("root.squashfs", FILE | 0o600, &big), Entry::new("d", DIR | 0o755, &[])]).unwrap();
        c.extend([0; 8]);
        c.extend(write([Entry::new("init", FILE | 0o755, b"new"), Entry::new("sh", LINK | 0o777, b"init")]).unwrap());
        fs::write(&file, &c).unwrap();
        unpack_file(&file, &root).unwrap();
        assert_eq!(fs::read(root.join("root.squashfs")).unwrap(), big);
        assert_eq!(fs::metadata(root.join("root.squashfs")).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::read(root.join("sh")).unwrap(), b"new");
        assert!(root.join("d").is_dir());
        fs::write(&file, write([Entry::new("../evil", FILE | 0o644, b"1")]).unwrap()).unwrap();
        assert!(unpack_file(&file, &root).is_err() && !dir.join("evil").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    /// A file with `nlink` names as cpio writes one of them.
    fn newc(ino: u32, nlink: u32, name: &str, data: &[u8]) -> Vec<u8> {
        let (mode, size, namesize) = (FILE | 0o644, data.len(), name.len() + 1);
        let mut b = format!("070701{ino:08x}{mode:08x}{:016x}{nlink:08x}{:08x}{size:08x}", 0, 0).into_bytes();
        b.extend(format!("{:032x}{namesize:08x}{:08x}{name}\0", 0, 0).bytes());
        b.resize(b.len().next_multiple_of(4), 0);
        b.extend(data);
        b.resize(b.len().next_multiple_of(4), 0);
        b
    }

    /// The names of one file are one file with its data; an archive cut short, another cpio format and a name
    /// of 4 GiB are errors.
    #[test]
    fn as_the_kernel_unpacks() {
        use std::os::unix::fs::MetadataExt;
        let dir = std::env::temp_dir().join(format!("psboot-cpio-kernel-{}", std::process::id()));
        let (root, file) = (dir.join("root"), dir.join("initrd"));
        fs::create_dir_all(&root).unwrap();
        let c = [newc(7, 2, "bin/a", b""), newc(8, 1, "x", b"x"), newc(7, 2, "b", b"data"), EMPTY.to_vec()].concat();
        fs::write(&file, &c).unwrap();
        unpack_file(&file, &root).unwrap();
        assert_eq!(
            (fs::read(root.join("bin/a")).unwrap(), fs::read(root.join("b")).unwrap()),
            (b"data".into(), b"data".into())
        );
        assert_eq!(fs::metadata(root.join("bin/a")).unwrap().ino(), fs::metadata(root.join("b")).unwrap().ino());
        assert_eq!(fs::read(root.join("x")).unwrap(), b"x");
        let short = write([Entry::new("cut", FILE | 0o644, &[1; 64])]).unwrap();
        fs::write(&file, &short[..HEADER + 4 + 32]).unwrap();
        assert!(unpack_file(&file, &root).is_err());
        fs::write(&file, [&b"070707"[..], &c[6..]].concat()).unwrap();
        assert!(unpack_file(&file, &root).is_err());
        let mut long = newc(9, 1, "long", b"");
        long[94..102].copy_from_slice(b"ffffffff");
        fs::write(&file, &long).unwrap();
        assert!(unpack_file(&file, &root).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn nothing_through_its_own_links() {
        let dir = std::env::temp_dir().join(format!("psboot-cpio-links-{}", std::process::id()));
        let (root, out) = (dir.join("root"), dir.join("out"));
        fs::create_dir_all(root.join("usr/lib")).unwrap();
        fs::create_dir_all(&out).unwrap();
        let out_s = out.to_str().unwrap();
        // The root's own links are followed: a merged /usr.
        symlink("usr/lib", root.join("lib")).unwrap();
        unpack(&read(&write([Entry::new("lib/m.ko", FILE | 0o644, b"m")]).unwrap()).unwrap(), &root).unwrap();
        assert_eq!(fs::read(root.join("usr/lib/m.ko")).unwrap(), b"m");
        for evil in [
            write([Entry::new("a", LINK | 0o777, out_s.as_bytes()), Entry::new("a/f", FILE | 0o644, b"1")]).unwrap(),
            write([Entry::new("b", LINK | 0o777, out_s.as_bytes()), Entry::new("b/d", DIR | 0o755, &[])]).unwrap(),
            write([Entry::new("c", LINK | 0o777, b"../out/f"), Entry::new("c", FILE | 0o644, b"1")]).unwrap(),
        ] {
            assert!(unpack(&read(&evil).unwrap(), &root).is_err());
        }
        assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn nothing_through_any_link() {
        let dir = std::env::temp_dir().join(format!("psboot-cpio-nolinks-{}", std::process::id()));
        let (root, out) = (dir.join("root"), dir.join("out"));
        fs::create_dir_all(root.join("usr/share/x")).unwrap();
        fs::create_dir_all(&out).unwrap();
        fs::write(root.join("usr/share/x/old"), b"old").unwrap();
        let c = write([
            Entry::new("usr/share/x/old", FILE | 0o600, b"new"),
            Entry::new("/usr/share/./y//z", FILE | 0o644, b"z"),
            Entry::new("usr/share/d", DIR | 0o755, &[]),
            Entry::new("usr/share/l", LINK | 0o777, b"x/old"),
        ])
        .unwrap();
        let done = unpack_without_links(&read(&c).unwrap(), &root).unwrap();
        assert_eq!(done.len(), 4);
        assert_eq!(fs::read(root.join("usr/share/x/old")).unwrap(), b"new");
        assert_eq!(fs::metadata(root.join("usr/share/x/old")).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::read(root.join("usr/share/y/z")).unwrap(), b"z");
        assert!(root.join("usr/share/d").is_dir());
        assert_eq!(fs::read_link(root.join("usr/share/l")).unwrap(), Path::new("x/old"));
        // The root's own links, a plugin's before, and the archive's.
        symlink(&out, root.join("usr/share/psboot")).unwrap();
        symlink(&out, root.join("lib")).unwrap();
        for evil in [
            write([Entry::new("usr/share/psboot/themes/t", FILE | 0o644, b"1")]).unwrap(),
            write([Entry::new("lib/modules", DIR | 0o755, &[])]).unwrap(),
            write([Entry::new("lib", FILE | 0o644, b"1"), Entry::new("lib/f", FILE | 0o644, b"1")]).unwrap(),
            write([Entry::new("a", LINK | 0o777, out.to_str().unwrap().as_bytes()), Entry::new("a/f", FILE, b"1")])
                .unwrap(),
            write([Entry::new("../evil", FILE | 0o644, b"1")]).unwrap(),
        ] {
            assert!(unpack_without_links(&read(&evil).unwrap(), &root).is_err());
        }
        assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
        fs::remove_dir_all(dir).unwrap();
    }
}
