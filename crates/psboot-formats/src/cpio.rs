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

/// A header's length; the name follows it.
pub const HEADER: usize = 110;

/// What a header says of its entry.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Header {
    /// Type and permissions, as st_mode.
    pub mode: u32,
    /// The length of the data, and of the name with its NUL.
    pub size: u32,
    pub namesize: u32,
    /// How many names the file has, its inode and its device's major and minor: 0 where they are not hex.
    pub nlink: u32,
    pub ino: u32,
    pub dev: (u32, u32),
}

impl Header {
    /// What the kernel tells a file's other names in an archive by; None for what has one name or is no file.
    pub fn linked(&self) -> Option<(u32, u32, u32)> {
        (self.mode & 0o170000 == FILE && self.nlink >= 2).then_some((self.dev.0, self.dev.1, self.ino))
    }
}

/// The eight hex digits of field `i` of the header `head`.
fn field(head: &[u8], i: usize) -> io::Result<u32> {
    std::str::from_utf8(&head[6 + i * 8..14 + i * 8])
        .ok()
        .and_then(|s| u32::from_str_radix(s, 16).ok())
        .ok_or_else(|| bad("bad header"))
}

/// The header at the start of `b`: newc's 070701, or 070702, whose checksum is not looked at.
pub fn header(b: &[u8]) -> io::Result<Header> {
    let head = b.get(..HEADER).ok_or_else(|| bad("cut short"))?;
    if &head[..6] != b"070701" && &head[..6] != b"070702" {
        return Err(bad("not newc"));
    }
    let or_0 = |i: usize| field(head, i).unwrap_or(0);
    Ok(Header {
        mode: field(head, 1)?,
        size: field(head, 6)?,
        namesize: field(head, 11)?,
        nlink: or_0(4),
        ino: or_0(0),
        dev: (or_0(7), or_0(8)),
    })
}

/// The entry whose header is at `at` (a trailer's without its device), its header, and where the one after it
/// may start.
fn entry(b: &[u8], at: usize) -> io::Result<(Entry<'_>, Header, usize)> {
    let head = b.get(at..).ok_or_else(|| bad("cut short"))?;
    let h = header(head)?;
    let (mode, size, namesize) = (h.mode, h.size as usize, h.namesize as usize);
    let past = |from: usize, n: usize, what: &str| from.checked_add(n).ok_or_else(|| bad(what));
    let name_at = at + HEADER;
    let name = b.get(name_at..).and_then(|b| b.get(..namesize.saturating_sub(1)));
    let name = name.ok_or_else(|| bad("name past the end"))?;
    let name = std::str::from_utf8(name).map_err(|_| bad("name not UTF-8"))?;
    let data_at = past(name_at, namesize, "name past the end")?.next_multiple_of(4);
    let data = b.get(data_at..).and_then(|b| b.get(..size)).ok_or_else(|| bad("data past the end"))?;
    let rdev = if name == TRAILER { (0, 0) } else { (field(head, 9)?, field(head, 10)?) };
    Ok((Entry { name, mode, data, rdev }, h, past(data_at, size, "data past the end")?.next_multiple_of(4)))
}

/// Adds `e` to `out`. A file's names in one archive (`names`, with their places in `out`) all get its data, as
/// the kernel links them: cpio writes the data once, after the last name.
fn push<'a>(out: &mut Vec<Entry<'a>>, names: &mut Vec<((u32, u32, u32), usize)>, mut e: Entry<'a>, h: &Header) {
    if let Some(k) = h.linked() {
        let mut same = names.iter().filter(|n| n.0 == k).map(|n| n.1);
        if e.data.is_empty() {
            e.data = same.next_back().map_or(e.data, |i| out[i].data);
        } else {
            same.for_each(|i| out[i].data = e.data);
        }
        names.push((k, out.len()));
    }
    out.push(e);
}

/// Every entry of one or more archives one after the other, zeros between
/// them allowed, as the kernel takes them.
pub fn read(b: &[u8]) -> io::Result<Vec<Entry<'_>>> {
    let (mut out, mut names) = (vec![], vec![]);
    let mut at = 0;
    while at < b.len() {
        if b[at] == 0 {
            at += 1;
            continue;
        }
        let (e, h, next) = entry(b, at)?;
        at = next;
        if e.name == TRAILER {
            names.clear();
            continue;
        }
        push(&mut out, &mut names, e, &h);
    }
    Ok(out)
}

/// The one archive at the start of `b`: its entries, and what follows its trailer, from the next multiple of 4.
pub fn first(b: &[u8]) -> io::Result<(Vec<Entry<'_>>, &[u8])> {
    let (mut out, mut names, mut at) = (vec![], vec![], 0);
    loop {
        let (e, h, next) = entry(b, at)?;
        at = next;
        if e.name == TRAILER {
            return Ok((out, b.get(at..).ok_or_else(|| bad("cut short"))?));
        }
        push(&mut out, &mut names, e, &h);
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

    /// A file with `nlink` names as cpio writes one of them, on device 0:3.
    fn newc(ino: u32, nlink: u32, name: &str, data: &[u8]) -> Vec<u8> {
        let (mode, size, namesize) = (FILE | 0o644, data.len(), name.len() + 1);
        let mut b = format!("070701{ino:08x}{mode:08x}{:016x}{nlink:08x}{:08x}{size:08x}", 0, 0).into_bytes();
        b.extend(format!("{:08x}{:08x}{:016x}{namesize:08x}{:08x}{name}\0", 0, 3, 0, 0).bytes());
        pad(&mut b);
        b.extend(data);
        pad(&mut b);
        b
    }

    /// The names of one file all have its data, whichever name it comes with; a file of another archive with
    /// the same inode does not.
    #[test]
    fn hard_links() {
        let mut c = [newc(7, 2, "a", b""), newc(8, 1, "x", b""), newc(7, 2, "b", b"data")].concat();
        c.extend(EMPTY);
        c.extend(newc(7, 2, "c", b""));
        let got: Vec<_> = read(&c).unwrap().iter().map(|e| (e.name, e.data)).collect();
        assert_eq!(got, [("a", &b"data"[..]), ("x", b""), ("b", b"data"), ("c", b"")]);
        let c = [newc(7, 2, "a", b"data"), newc(7, 2, "b", b""), EMPTY.to_vec()].concat();
        assert_eq!(first(&c).unwrap().0[1].data, b"data");
        assert_eq!(header(&c).unwrap().linked(), Some((0, 3, 7)));
        assert!(header(b"07070").is_err() && header(&[&b"070707"[..], &c[6..]].concat()).is_err());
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
