//! newc cpio, as the kernel unpacks it: written and read in memory; unpacking to files is psboot-core's.
use std::io::{self, Write as _};

pub const DIR: u32 = 0o040000;
pub const FILE: u32 = 0o100000;
pub const LINK: u32 = 0o120000;
pub const CHR: u32 = 0o020000;

/// An archive with nothing in it.
pub const EMPTY: &[u8] = b"07070100000000000000000000000000000000000000010000000000000000000000000000000000000000000000000000000B00000000TRAILER!!!\0\0\0\0";

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Entry<'a> {
    pub name: &'a str,
    /// Type and permissions, as st_mode.
    pub mode: u32,
    /// A file's bytes, a link's target.
    pub data: &'a [u8],
    /// A device node's major and minor.
    pub rdev: (u32, u32),
}

impl<'a> Entry<'a> {
    pub fn new(name: &'a str, mode: u32, data: &'a [u8]) -> Self {
        Entry { name, mode, data, rdev: (0, 0) }
    }
}

fn pad(b: &mut Vec<u8>) {
    b.resize(b.len().next_multiple_of(4), 0);
}

/// A size as newc has it: 32 bits.
fn size(n: usize, what: &str) -> io::Result<u32> {
    u32::try_from(n).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, format!("cpio: {what} of 4 GiB or more")))
}

/// The entries, then the trailer; an error (InvalidInput) for an entry or a name of 4 GiB or more, which newc's
/// 32-bit sizes cannot hold.
pub fn write<'a>(entries: impl IntoIterator<Item = Entry<'a>>) -> io::Result<Vec<u8>> {
    let mut b = vec![];
    for (ino, e) in (1..).zip(entries.into_iter().chain([Entry::new("TRAILER!!!", 0, &[])])) {
        let name = e.name.trim_start_matches('/');
        let (len, namesize) = (size(e.data.len(), "an entry")?, size(name.len() + 1, "a name")?);
        let f = [ino, e.mode, 0, 0, 1, 0, len, 0, 0, e.rdev.0, e.rdev.1, namesize, 0];
        b.extend(b"070701");
        for x in f {
            let _ = write!(b, "{x:08x}");
        }
        b.extend(name.bytes());
        b.push(0);
        pad(&mut b);
        b.extend(e.data);
        pad(&mut b);
    }
    Ok(b)
}

/// `entries`, each after the directories above it (0755) that no entry before it is: the kernel makes no
/// directory a file's name needs.
pub fn with_dirs<'a>(entries: impl IntoIterator<Item = Entry<'a>>) -> Vec<Entry<'a>> {
    let mut out: Vec<Entry<'a>> = vec![];
    for e in entries {
        let name = e.name.trim_start_matches('/');
        for (i, _) in name.match_indices('/') {
            if !out.iter().any(|o| o.name.trim_start_matches('/') == &name[..i]) {
                out.push(Entry::new(&name[..i], DIR | 0o755, &[]));
            }
        }
        out.push(e);
    }
    out
}

fn bad(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("cpio: {why}"))
}

const TRAILER: &str = "TRAILER!!!";

/// The entry whose header is at `at` (a trailer's without its device), and where the one after it may start.
fn entry(b: &[u8], at: usize) -> io::Result<(Entry<'_>, usize)> {
    let head = b.get(at..at + 110).ok_or_else(|| bad("cut short"))?;
    if &head[..6] != b"070701" && &head[..6] != b"070702" {
        return Err(bad("not newc"));
    }
    let field = |i: usize| {
        std::str::from_utf8(&head[6 + i * 8..14 + i * 8])
            .ok()
            .and_then(|s| u32::from_str_radix(s, 16).ok())
            .ok_or_else(|| bad("bad header"))
    };
    let (mode, size, namesize) = (field(1)?, field(6)? as usize, field(11)? as usize);
    let name_at = at + 110;
    let name = b.get(name_at..name_at + namesize.saturating_sub(1)).ok_or_else(|| bad("name past the end"))?;
    let name = std::str::from_utf8(name).map_err(|_| bad("name not UTF-8"))?;
    let data_at = (name_at + namesize).next_multiple_of(4);
    let data = b.get(data_at..data_at + size).ok_or_else(|| bad("data past the end"))?;
    let rdev = if name == TRAILER { (0, 0) } else { (field(9)?, field(10)?) };
    Ok((Entry { name, mode, data, rdev }, (data_at + size).next_multiple_of(4)))
}

/// Every entry of one or more archives one after the other, zeros between
/// them allowed, as the kernel takes them.
pub fn read(b: &[u8]) -> io::Result<Vec<Entry<'_>>> {
    let mut out = vec![];
    let mut at = 0;
    while at < b.len() {
        if b[at] == 0 {
            at += 1;
            continue;
        }
        let (e, next) = entry(b, at)?;
        at = next;
        if e.name == TRAILER {
            continue;
        }
        out.push(e);
    }
    Ok(out)
}

/// The one archive at the start of `b`: its entries, and what follows its trailer, from the next multiple of 4.
pub fn first(b: &[u8]) -> io::Result<(Vec<Entry<'_>>, &[u8])> {
    let (mut out, mut at) = (vec![], 0);
    loop {
        let (e, next) = entry(b, at)?;
        at = next;
        if e.name == TRAILER {
            return Ok((out, b.get(at..).ok_or_else(|| bad("cut short"))?));
        }
        out.push(e);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_entry_of_4_gib() {
        assert_eq!(size(u32::MAX as usize, "an entry").unwrap(), u32::MAX);
        let e = size(1 << 32, "an entry").unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn round_trip() {
        let c = write([Entry::new("/a", FILE | 0o400, b"xy"), Entry::new("d", DIR | 0o755, &[])]).unwrap();
        assert!(c.starts_with(
            b"070701\
            00000001000081000000000000000000000000010000000000000002"
        ));
        assert_eq!(c.len() % 4, 0);
        let mut two = c.clone();
        two.extend([0; 8]);
        two.extend(write([Entry::new("l", LINK | 0o777, b"a")]).unwrap());
        let e = read(&two).unwrap();
        let got: Vec<_> = e.iter().map(|e| (e.name, e.mode, e.data)).collect();
        assert_eq!(got, [("a", FILE | 0o400, &b"xy"[..]), ("d", DIR | 0o755, b""), ("l", LINK | 0o777, b"a")]);
        assert!(read(EMPTY).unwrap().is_empty());
        assert!(read(&c[..c.len() - 20]).is_err());
    }

    #[test]
    fn the_first_archive_and_what_follows() {
        let c = write([Entry::new("settings", FILE | 0o600, b"abc")]).unwrap();
        let both = [&c[..], b"MZ and more"].concat();
        let (e, rest) = first(&both).unwrap();
        assert_eq!((e.len(), e[0].name, e[0].data, rest), (1, "settings", &b"abc"[..], &b"MZ and more"[..]));
        assert_eq!(first(EMPTY).unwrap(), (vec![], &[][..]));
        assert!(first(&both[..c.len() - 4]).is_err() && first(b"MZ").is_err());
        assert!(read(&both).is_err(), "read takes all of it for archives");
    }

    #[test]
    fn directories_first() {
        let files = [
            Entry::new("lib/firmware/nxp/a.bin", FILE | 0o644, b"a"),
            Entry::new("lib/firmware/amdgpu/b.bin", FILE | 0o644, b"b"),
            Entry::new("psboot", DIR | 0o700, &[]),
            Entry::new("psboot/connection.json", FILE | 0o600, b"{}"),
            Entry::new("top", FILE | 0o644, b""),
        ];
        let got: Vec<_> = with_dirs(files).iter().map(|e| (e.name, e.mode)).collect();
        let dir = DIR | 0o755;
        assert_eq!(
            got,
            [
                ("lib", dir),
                ("lib/firmware", dir),
                ("lib/firmware/nxp", dir),
                ("lib/firmware/nxp/a.bin", FILE | 0o644),
                ("lib/firmware/amdgpu", dir),
                ("lib/firmware/amdgpu/b.bin", FILE | 0o644),
                ("psboot", DIR | 0o700),
                ("psboot/connection.json", FILE | 0o600),
                ("top", FILE | 0o644)
            ]
        );
    }
}
