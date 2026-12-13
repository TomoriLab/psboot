//! newc cpio, as the kernel unpacks it: written and read in memory; unpacking to files is psboot-core's.
use std::io::{self, Write as _};

pub const DIR: u32 = 0o040000;
pub const FILE: u32 = 0o100000;
pub const LINK: u32 = 0o120000;
pub const CHR: u32 = 0o020000;

/// An archive with nothing in it.
pub const EMPTY: &[u8] = b"07070100000000000000000000000000000000000000010000000000000000000000000000000000000000000000000000000B00000000TRAILER!!!\0\0\0\0";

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

fn bad(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("cpio: {why}"))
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
        at = (data_at + size).next_multiple_of(4);
        if name == "TRAILER!!!" {
            continue;
        }
        out.push(Entry { name, mode, data, rdev: (field(9)?, field(10)?) });
    }
    Ok(out)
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
}
