//! A squashfs 4.0 image written as files come: their data blocks (LZ4) as they arrive, the tree in memory, its
//! tables at the end. No fragments, no export table; extended inodes throughout, so any can have xattrs.
//!
//! Or the same tree as several images, each under a size (FAT's 4 GiB), for overlayfs to stack: a file's data goes
//! whole into one of them, which has its paths; each has every directory, with the same metadata.
use crate::lz4;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

pub const BLOCK: usize = 128 << 10;
const META: usize = 8192;
const LZ4: u16 = 5;
const NO_FRAGMENTS: u16 = 0x10;
const NO_XATTRS: u16 = 0x200;
const COMP_OPTS: u16 = 0x400;
const NONE32: u32 = u32::MAX;
const NONE64: u64 = u64::MAX;
/// The superblock, then the LZ4 options in a metadata block.
const DATA: u64 = 96 + 2 + 8;
/// The superblock counts the uid/gid table in 16 bits.
const IDS_MAX: usize = u16::MAX as usize;
/// The owner of directories made only as parents, first in the id table.
const ROOT: u32 = 0;

pub trait Out {
    fn write_at(&mut self, at: u64, b: &[u8]) -> Result<(), String>;
}

/// An image in memory.
impl Out for Vec<u8> {
    fn write_at(&mut self, at: u64, b: &[u8]) -> Result<(), String> {
        let end = at as usize + b.len();
        if self.len() < end {
            self.resize(end, 0);
        }
        self[at as usize..end].copy_from_slice(b);
        Ok(())
    }
}

#[derive(Clone, Default)]
pub struct Meta {
    /// The permission bits, set-id and sticky included.
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub mtime: u32,
    pub xattrs: Vec<(String, Vec<u8>)>,
}

pub enum Kind {
    Dir(BTreeMap<String, usize>),
    File { start: u64, size: u64, blocks: Vec<u32> },
    Symlink(String),
    Block(u32),
    Char(u32),
    Fifo,
}

struct Node {
    kind: Kind,
    /// The image it is in, but a directory, which is in all.
    part: usize,
    mode: u16,
    uid: u16,
    gid: u16,
    mtime: u32,
    xattrs: u32,
    links: u32,
    /// A directory made only as the parent of something.
    implied: bool,
}

/// A metadata stream: blocks of META bytes, each LZ4-compressed unless that does not make it smaller.
#[derive(Default)]
struct Stream {
    out: Vec<u8>,
    cur: Vec<u8>,
    /// Where each block starts.
    starts: Vec<u64>,
}

impl Stream {
    /// Where the next byte goes: its block's start in the stream, its place in the block.
    fn at(&self) -> u64 {
        ((self.out.len() as u64) << 16) | self.cur.len() as u64
    }

    fn put(&mut self, b: &[u8], z: &mut Z) {
        self.cur.extend_from_slice(b);
        while self.cur.len() >= META {
            let rest = self.cur.split_off(META);
            self.flush(z);
            self.cur = rest;
        }
    }

    fn flush(&mut self, z: &mut Z) {
        if self.cur.is_empty() {
            return;
        }
        let (b, raw) = z.pack(&self.cur);
        self.starts.push(self.out.len() as u64);
        self.out.extend_from_slice(&(b.len() as u16 | if raw { 0x8000 } else { 0 }).to_le_bytes());
        self.out.extend_from_slice(b);
        self.cur.clear();
    }

    fn done(mut self, z: &mut Z) -> (Vec<u8>, Vec<u64>) {
        self.flush(z);
        (self.out, self.starts)
    }
}

/// LZ4 and its scratch.
#[derive(Default)]
struct Z {
    out: Vec<u8>,
    table: Vec<u32>,
    raw: Vec<u8>,
}

impl Z {
    /// `b` compressed, or as it is (true) when that is no smaller.
    fn pack(&mut self, b: &[u8]) -> (&[u8], bool) {
        lz4::compress(b, &mut self.out, &mut self.table);
        if self.out.len() < b.len() {
            (&self.out, false)
        } else {
            self.raw.clear();
            self.raw.extend_from_slice(b);
            (&self.raw, true)
        }
    }
}

/// What writing an image's inodes and directories goes through.
struct Tables<'a> {
    part: usize,
    number: &'a [u32],
    at: &'a mut [u64],
    inodes: &'a mut Stream,
    dirs: &'a mut Stream,
    z: &'a mut Z,
}

/// The next image of a split one: made when the one before is full.
pub type Next<O> = Box<dyn FnMut(usize) -> Result<O, String>>;

/// An image: where it starts in `out`, and the next data block's place in it.
struct Part<O> {
    out: O,
    base: u64,
    pos: u64,
}

/// Where a split image's next image comes from, and the most each holds.
struct Split<O> {
    next: Next<O>,
    max: u64,
    /// What each keeps for its tables: its data ends before `max` less this.
    reserve: u64,
}

impl<O: Out> Part<O> {
    /// `b` at `end`: where it went.
    fn put(&mut self, end: &mut u64, b: &[u8]) -> Result<u64, String> {
        let start = *end;
        self.out.write_at(self.base + start, b)?;
        *end += b.len() as u64;
        Ok(start)
    }
}

pub struct Writer<O: Out> {
    parts: Vec<Part<O>>,
    split: Option<Split<O>>,
    nodes: Vec<Node>,
    ids: Vec<u32>,
    id_of: BTreeMap<u32, u16>,
    sets: Vec<Vec<(String, Vec<u8>)>>,
    set_of: BTreeMap<Vec<(String, Vec<u8>)>, u32>,
    z: Z,
    /// The data of the file being written that is not a whole block yet.
    block: Vec<u8>,
    file: Option<usize>,
}

fn le16(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_le_bytes());
}

fn le32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}

fn le64(v: &mut Vec<u8>, x: u64) {
    v.extend_from_slice(&x.to_le_bytes());
}

/// The kernel's new_encode_dev.
pub fn dev(major: u32, minor: u32) -> u32 {
    (minor & 0xff) | (major << 8) | ((minor & !0xff) << 12)
}

impl<O: Out> Writer<O> {
    /// An image at `base` in `out`, holding an empty root.
    pub fn new(out: O, base: u64) -> Self {
        let mut w = Writer {
            parts: vec![Part { out, base, pos: DATA }],
            split: None,
            nodes: vec![],
            ids: vec![ROOT],
            id_of: BTreeMap::from([(ROOT, 0)]),
            sets: vec![],
            set_of: BTreeMap::new(),
            z: Z::default(),
            block: vec![],
            file: None,
        };
        w.implied_dir();
        w
    }

    /// Images of at most `max` bytes each, the first `first`, the next ones from `next`: a file goes into the next
    /// one when its size does not fit in this one's data, `reserve` kept for the tables.
    pub fn split(first: O, next: Next<O>, max: u64, reserve: u64) -> Self {
        let mut w = Writer::new(first, 0);
        w.split = Some(Split { next, max, reserve });
        w
    }

    /// The size of the images so far.
    pub fn size(&self) -> u64 {
        self.parts.iter().map(|p| p.pos).sum()
    }

    fn part(&mut self) -> &mut Part<O> {
        self.parts.last_mut().unwrap()
    }

    /// The image for a file of `size` bytes: the one being written, or the next one when it is too full.
    fn room(&mut self, size: u64) -> Result<(), String> {
        let Some(s) = &mut self.split else { return Ok(()) };
        let data = s.max.saturating_sub(s.reserve);
        if size > data.saturating_sub(DATA) {
            return Err(format!("a file of {size} bytes: more than one image of {} bytes holds", s.max));
        }
        let pos = self.parts.last().map_or(DATA, |p| p.pos);
        if pos.saturating_add(size) > data && pos > DATA {
            let n = self.parts.len();
            let out = (s.next)(n)?;
            self.parts.push(Part { out, base: 0, pos: DATA });
        }
        Ok(())
    }

    /// How many images there are so far.
    pub fn parts(&self) -> usize {
        self.parts.len()
    }

    /// `id`'s place in the id table.
    fn id(&mut self, id: u32) -> Result<u16, String> {
        if let Some(&n) = self.id_of.get(&id) {
            return Ok(n);
        }
        if self.ids.len() >= IDS_MAX {
            return Err(format!("more than {IDS_MAX} owners in the image"));
        }
        let n = self.ids.len() as u16;
        self.ids.push(id);
        self.id_of.insert(id, n);
        Ok(n)
    }

    fn set(&mut self, x: &[(String, Vec<u8>)]) -> u32 {
        let x: Vec<_> = x.iter().filter(|(k, _)| prefix(k).is_some()).cloned().collect();
        if x.is_empty() {
            return NONE32;
        }
        if let Some(&n) = self.set_of.get(&x) {
            return n;
        }
        let n = self.sets.len() as u32;
        self.sets.push(x.clone());
        self.set_of.insert(x, n);
        n
    }

    fn node(&mut self, kind: Kind, m: &Meta) -> Result<usize, String> {
        let (uid, gid, xattrs) = (self.id(m.uid)?, self.id(m.gid)?, self.set(&m.xattrs));
        let (mode, part) = ((m.mode & 0o7777) as u16, self.parts.len() - 1);
        self.nodes.push(Node { kind, part, mode, uid, gid, mtime: m.mtime, xattrs, links: 1, implied: false });
        Ok(self.nodes.len() - 1)
    }

    /// A directory made only as a parent, root's and 755 until a layer's entry for it says otherwise.
    fn implied_dir(&mut self) -> usize {
        let kind = Kind::Dir(BTreeMap::new());
        let (mode, xattrs) = (0o755, NONE32);
        self.nodes.push(Node { kind, part: 0, mode, uid: 0, gid: 0, mtime: 0, xattrs, links: 1, implied: true });
        self.nodes.len() - 1
    }

    /// The node at `path`.
    pub fn find(&self, path: &str) -> Option<usize> {
        let mut at = 0;
        for p in path.split('/').filter(|p| !p.is_empty() && *p != ".") {
            let Kind::Dir(d) = &self.nodes[at].kind else { return None };
            at = *d.get(p)?;
        }
        Some(at)
    }

    /// The directory at `path`, made (with its parents) as needed; None under something that is not one.
    pub fn dir(&mut self, path: &str) -> Option<usize> {
        let mut at = 0;
        for p in path.split('/').filter(|p| !p.is_empty() && *p != ".") {
            let Kind::Dir(d) = &self.nodes[at].kind else { return None };
            at = match d.get(p) {
                Some(&n) => n,
                None => {
                    let n = self.implied_dir();
                    self.child(at, p, n);
                    n
                }
            };
        }
        matches!(self.nodes[at].kind, Kind::Dir(_)).then_some(at)
    }

    fn child(&mut self, dir: usize, name: &str, n: usize) {
        if let Kind::Dir(d) = &mut self.nodes[dir].kind {
            d.insert(name.to_string(), n);
        }
    }

    /// Whether `n` is a directory only made as a parent: a layer's own entry for it gives it its metadata.
    pub fn implied(&self, n: usize) -> bool {
        self.nodes[n].implied
    }

    pub fn is_dir(&self, n: usize) -> bool {
        matches!(self.nodes[n].kind, Kind::Dir(_))
    }

    /// Takes `path` out of its directory; what it named is left out of the image unless another path has it.
    pub fn unlink(&mut self, path: &str) {
        let (dir, base) = path.rsplit_once('/').unwrap_or(("", path));
        let Some(d) = self.find(dir) else { return };
        if let Kind::Dir(children) = &mut self.nodes[d].kind
            && let Some(n) = children.remove(base)
        {
            self.nodes[n].links -= 1;
        }
    }

    /// Gives the directory `n` `m`.
    pub fn describe(&mut self, n: usize, m: &Meta) -> Result<(), String> {
        let (uid, gid, xattrs) = (self.id(m.uid)?, self.id(m.gid)?, self.set(&m.xattrs));
        let x = &mut self.nodes[n];
        (x.mode, x.uid, x.gid, x.mtime, x.xattrs, x.implied) =
            ((m.mode & 0o7777) as u16, uid, gid, m.mtime, xattrs, false);
        Ok(())
    }

    /// Adds `kind` as `name` in the directory `dir`; a file's data follows through [`Writer::data`], as many bytes
    /// as its `size` says at most.
    pub fn add(&mut self, dir: usize, name: &str, kind: Kind, m: &Meta) -> Result<usize, String> {
        self.end_file()?;
        let file = matches!(kind, Kind::File { .. });
        let kind = match kind {
            Kind::File { size, .. } => {
                self.room(size)?;
                Kind::File { start: self.part().pos, size: 0, blocks: vec![] }
            }
            k => k,
        };
        let n = self.node(kind, m)?;
        self.child(dir, name, n);
        if file {
            self.file = Some(n);
        }
        Ok(n)
    }

    /// Another name for `n`, a hard link; none to a directory.
    pub fn link(&mut self, dir: usize, name: &str, n: usize) -> Result<(), String> {
        self.end_file()?;
        if matches!(self.nodes[n].kind, Kind::Dir(_)) {
            return Ok(());
        }
        self.nodes[n].links += 1;
        self.child(dir, name, n);
        Ok(())
    }

    /// Sets the xattr `name` of each node to what `value` gives for its path (`/` the root) and file type (st_mode's
    /// bits); None leaves the node as it is. Returns how many it set. A node with hard links goes by its first path,
    /// and /sysroot comes last: an ostree layer's files are hard links into its repository there.
    pub fn relabel(&mut self, name: &str, value: &mut dyn FnMut(&str, u32) -> Option<Vec<u8>>) -> usize {
        let mut seen = vec![false; self.nodes.len()];
        let mut stack = vec![(0, String::from("/"))];
        let mut set = 0;
        while let Some((n, path)) = stack.pop() {
            if core::mem::replace(&mut seen[n], true) {
                continue;
            }
            let mode = match &self.nodes[n].kind {
                Kind::Dir(d) => {
                    let base = if n == 0 { "" } else { &path };
                    let at = stack.len();
                    stack.extend(d.iter().rev().map(|(k, &c)| (c, format!("{base}/{k}"))));
                    if n == 0
                        && let Some(i) = stack[at..].iter().position(|s| s.1 == "/sysroot")
                    {
                        let s = stack.remove(at + i);
                        stack.insert(at, s);
                    }
                    0o040000
                }
                Kind::File { .. } => 0o100000,
                Kind::Symlink(_) => 0o120000,
                Kind::Block(_) => 0o060000,
                Kind::Char(_) => 0o020000,
                Kind::Fifo => 0o010000,
            };
            let Some(v) = value(&path, mode) else { continue };
            let mut x = self.sets.get(self.nodes[n].xattrs as usize).cloned().unwrap_or_default();
            x.retain(|(k, _)| k != name);
            x.push((name.to_string(), v));
            self.nodes[n].xattrs = self.set(&x);
            set += 1;
        }
        set
    }

    /// More of the file last added.
    pub fn data(&mut self, mut b: &[u8]) -> Result<(), String> {
        while !b.is_empty() {
            let n = (BLOCK - self.block.len()).min(b.len());
            self.block.extend_from_slice(&b[..n]);
            b = &b[n..];
            if self.block.len() == BLOCK {
                self.flush_block()?;
            }
        }
        Ok(())
    }

    fn flush_block(&mut self) -> Result<(), String> {
        let Some(f) = self.file else { return Ok(()) };
        let n = self.block.len() as u64;
        let size = if self.block.iter().all(|&b| b == 0) {
            // A hole: nothing stored.
            0
        } else {
            let (b, raw) = self.z.pack(&self.block);
            let p = self.parts.last_mut().unwrap();
            if self.split.as_ref().is_some_and(|s| p.pos + b.len() as u64 > s.max) {
                return Err("a file longer than its size said".into());
            }
            p.out.write_at(p.base + p.pos, b)?;
            p.pos += b.len() as u64;
            b.len() as u32 | if raw { 1 << 24 } else { 0 }
        };
        if let Kind::File { size: s, blocks, .. } = &mut self.nodes[f].kind {
            *s += n;
            blocks.push(size);
        }
        self.block.clear();
        Ok(())
    }

    fn end_file(&mut self) -> Result<(), String> {
        if !self.block.is_empty() {
            self.flush_block()?;
        }
        self.file = None;
        Ok(())
    }

    /// Writes the tables and the superblocks: each image, and its size, padded to 4 KiB.
    pub fn finish(mut self, mtime: u32) -> Result<Vec<(O, u64)>, String> {
        self.end_file()?;
        let parts = core::mem::take(&mut self.parts);
        let mut done = vec![];
        for (p, part) in parts.into_iter().enumerate() {
            done.push(self.finish_part(p, part, mtime)?);
        }
        Ok(done)
    }

    /// Whether `n` is in image `p`.
    fn within(&self, n: usize, p: usize) -> bool {
        matches!(self.nodes[n].kind, Kind::Dir(_)) || self.nodes[n].part == p
    }

    fn finish_part(&mut self, p: usize, mut part: Part<O>, mtime: u32) -> Result<(O, u64), String> {
        // Inode numbers in the order the inodes are written: children before their directory.
        let mut number = vec![0u32; self.nodes.len()];
        let mut count = 0;
        self.number(0, p, &mut number, &mut count);
        let (mut inodes, mut dirs) = (Stream::default(), Stream::default());
        let mut at = vec![NONE64; self.nodes.len()];
        let mut z = core::mem::take(&mut self.z);
        let mut t = Tables { part: p, number: &number, at: &mut at, inodes: &mut inodes, dirs: &mut dirs, z: &mut z };
        let root = self.write(0, count + 1, &mut t);
        let mut end = part.pos;
        let inode_table = part.put(&mut end, &inodes.done(&mut z).0)?;
        let dir_table = part.put(&mut end, &dirs.done(&mut z).0)?;
        // uid and gid table: its blocks, then where each is.
        let mut ids = Stream::default();
        for i in &self.ids {
            ids.put(&i.to_le_bytes(), &mut z);
        }
        let (b, starts) = ids.done(&mut z);
        let id_blocks = part.put(&mut end, &b)?;
        let id_table = part.put(&mut end, &index(id_blocks, &starts))?;
        let mut flags = NO_FRAGMENTS | COMP_OPTS;
        let mut xattr_table = NONE64;
        if self.sets.is_empty() {
            flags |= NO_XATTRS;
        } else {
            let (mut kv, mut list) = (Stream::default(), Stream::default());
            for s in &self.sets {
                let (r, mut size) = (kv.at(), 0);
                for (k, v) in s {
                    let (p, name) = prefix(k).unwrap_or_default();
                    let mut e = vec![];
                    le16(&mut e, p);
                    le16(&mut e, name.len() as u16);
                    e.extend_from_slice(name.as_bytes());
                    le32(&mut e, v.len() as u32);
                    e.extend_from_slice(v);
                    kv.put(&e, &mut z);
                    size += (name.len() + v.len()) as u32;
                }
                let mut e = vec![];
                le64(&mut e, r);
                le32(&mut e, s.len() as u32);
                le32(&mut e, size);
                list.put(&e, &mut z);
            }
            let kv_start = part.put(&mut end, &kv.done(&mut z).0)?;
            let (b, starts) = list.done(&mut z);
            let list_blocks = part.put(&mut end, &b)?;
            let mut head = vec![];
            le64(&mut head, kv_start);
            le32(&mut head, self.sets.len() as u32);
            le32(&mut head, 0);
            head.extend(index(list_blocks, &starts));
            xattr_table = part.put(&mut end, &head)?;
        }
        self.z = z;
        let used = end;
        let padded = used.next_multiple_of(4096);
        if let Some(s) = self.split.as_ref().filter(|s| padded > s.max) {
            return Err(format!(
                "image {p}: {padded} bytes, more than {}: its tables took more than kept for them",
                s.max
            ));
        }
        if padded > used {
            part.put(&mut end, &vec![0; (padded - used) as usize])?;
        }
        let mut sb = vec![];
        le32(&mut sb, 0x73717368);
        le32(&mut sb, count);
        le32(&mut sb, mtime);
        le32(&mut sb, BLOCK as u32);
        le32(&mut sb, 0);
        le16(&mut sb, LZ4);
        le16(&mut sb, BLOCK.trailing_zeros() as u16);
        le16(&mut sb, flags);
        le16(&mut sb, self.ids.len() as u16);
        le16(&mut sb, 4);
        le16(&mut sb, 0);
        for v in [root, used, id_table, xattr_table, inode_table, dir_table, NONE64, NONE64] {
            le64(&mut sb, v);
        }
        // LZ4's options, uncompressed: version 1 (legacy), no flags.
        le16(&mut sb, 8 | 0x8000);
        le32(&mut sb, 1);
        le32(&mut sb, 0);
        part.out.write_at(part.base, &sb)?;
        Ok((part.out, padded))
    }

    fn number(&self, n: usize, p: usize, number: &mut [u32], count: &mut u32) {
        if number[n] != 0 {
            return;
        }
        if let Kind::Dir(d) = &self.nodes[n].kind {
            for &c in d.values().filter(|&&c| self.within(c, p)) {
                self.number(c, p, number, count);
            }
        }
        *count += 1;
        number[n] = *count;
    }

    /// Writes `n`, children first: its inode's place.
    fn write(&self, n: usize, parent: u32, t: &mut Tables) -> u64 {
        if t.at[n] != NONE64 {
            return t.at[n];
        }
        let number = t.number;
        let x = &self.nodes[n];
        let mut b = vec![];
        let head = |b: &mut Vec<u8>, t: u16| {
            le16(b, t);
            le16(b, x.mode);
            le16(b, x.uid);
            le16(b, x.gid);
            le32(b, x.mtime);
            le32(b, number[n]);
        };
        match &x.kind {
            Kind::Dir(d) => {
                let part = t.part;
                let children: Vec<(&String, usize, u64)> = d
                    .iter()
                    .filter(|&(_, &c)| self.within(c, part))
                    .map(|(k, &c)| (k, c, self.write(c, number[n], t)))
                    .collect();
                let start = t.dirs.at();
                let mut list = vec![];
                let mut i = 0;
                while i < children.len() {
                    let (block, base) = (children[i].2 >> 16, number[children[i].1]);
                    let mut j = i;
                    while j < children.len()
                        && j - i < 256
                        && children[j].2 >> 16 == block
                        && (number[children[j].1] as i64 - base as i64).abs() < 0x7fff
                    {
                        j += 1;
                    }
                    le32(&mut list, (j - i - 1) as u32);
                    le32(&mut list, block as u32);
                    le32(&mut list, base);
                    for &(name, c, r) in &children[i..j] {
                        le16(&mut list, (r & 0xffff) as u16);
                        le16(&mut list, (number[c] as i64 - base as i64) as i16 as u16);
                        le16(&mut list, self.basic(c));
                        le16(&mut list, name.len() as u16 - 1);
                        list.extend_from_slice(name.as_bytes());
                    }
                    i = j;
                }
                t.dirs.put(&list, t.z);
                let subdirs = children.iter().filter(|c| matches!(self.nodes[c.1].kind, Kind::Dir(_))).count();
                head(&mut b, 8);
                le32(&mut b, 2 + subdirs as u32);
                le32(&mut b, list.len() as u32 + 3);
                le32(&mut b, (start >> 16) as u32);
                le32(&mut b, parent);
                le16(&mut b, 0);
                le16(&mut b, (start & 0xffff) as u16);
                le32(&mut b, x.xattrs);
            }
            Kind::File { start, size, blocks } => {
                head(&mut b, 9);
                le64(&mut b, *start);
                le64(&mut b, *size);
                le64(&mut b, 0);
                le32(&mut b, x.links);
                le32(&mut b, NONE32);
                le32(&mut b, 0);
                le32(&mut b, x.xattrs);
                for &s in blocks {
                    le32(&mut b, s);
                }
            }
            Kind::Symlink(t) => {
                head(&mut b, 10);
                le32(&mut b, x.links);
                le32(&mut b, t.len() as u32);
                b.extend_from_slice(t.as_bytes());
                le32(&mut b, x.xattrs);
            }
            Kind::Block(r) | Kind::Char(r) => {
                head(&mut b, if matches!(x.kind, Kind::Block(_)) { 11 } else { 12 });
                le32(&mut b, x.links);
                le32(&mut b, *r);
                le32(&mut b, x.xattrs);
            }
            Kind::Fifo => {
                head(&mut b, 13);
                le32(&mut b, x.links);
                le32(&mut b, x.xattrs);
            }
        }
        t.at[n] = t.inodes.at();
        t.inodes.put(&b, t.z);
        t.at[n]
    }

    /// The basic inode type a directory entry names.
    fn basic(&self, n: usize) -> u16 {
        match self.nodes[n].kind {
            Kind::Dir(_) => 1,
            Kind::File { .. } => 2,
            Kind::Symlink(_) => 3,
            Kind::Block(_) => 4,
            Kind::Char(_) => 5,
            Kind::Fifo => 6,
        }
    }
}

/// Where a table's blocks are, the table written at `start`.
fn index(start: u64, starts: &[u64]) -> Vec<u8> {
    starts.iter().flat_map(|s| (start + s).to_le_bytes()).collect()
}

/// squashfs's xattr prefixes.
fn prefix(k: &str) -> Option<(u16, &str)> {
    [("user.", 0), ("trusted.", 1), ("security.", 2)].iter().find_map(|(p, n)| Some((*n, k.strip_prefix(p)?)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn m(mode: u32) -> Meta {
        Meta { mode, uid: 1000, gid: 1000, mtime: 1_700_000_000, xattrs: vec![] }
    }

    /// More owners than the id table holds are an error, not another file's owner.
    #[test]
    fn owners() {
        let mut w = Writer::new(vec![], 0);
        let owned = |uid| Meta { uid, gid: ROOT, ..m(0o644) };
        let fifo = |w: &mut Writer<Vec<u8>>, uid: u32| w.add(0, &format!("{uid}"), Kind::Fifo, &owned(uid)).map(|_| ());
        for uid in 1..IDS_MAX as u32 {
            fifo(&mut w, uid).unwrap();
        }
        assert!(fifo(&mut w, 70_000).is_err());
        assert!(w.describe(0, &owned(70_000)).is_err());
        fifo(&mut w, 1).unwrap();
        let (out, _) = w.finish(0).unwrap().remove(0);
        assert_eq!(out[26..28], u16::MAX.to_le_bytes(), "the superblock's id count");
    }

    /// A file whose header says a size near the top of a u64 is more than an image holds; it does not wrap.
    #[test]
    fn a_size_that_overflows() {
        let next: Next<Vec<u8>> = Box::new(|_| Ok(vec![]));
        let mut w = Writer::split(vec![], next, 1 << 20, 4096);
        let file = |size| Kind::File { start: 0, size, blocks: vec![] };
        assert!(w.add(0, "huge", file(u64::MAX - 8), &m(0o644)).is_err());
        w.add(0, "small", file(16), &m(0o644)).unwrap();
        assert_eq!(w.parts(), 1);
    }

    #[test]
    fn unsquashfs_reads_it() {
        let dir = std::env::temp_dir().join(format!("psboot-squashfs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 7 bytes before the image, as in a cpio.
        let mut w = Writer::new(vec![7u8; 7], 7);
        let usr = w.dir("usr/bin").unwrap();
        let big: Vec<u8> = (0..300_000u32).flat_map(|i| (i % 251).to_le_bytes()).collect();
        let f = w.add(usr, "big", Kind::File { start: 0, size: 0, blocks: vec![] }, &m(0o755)).unwrap();
        w.data(&big[..1000]).unwrap();
        w.data(&big[1000..]).unwrap();
        let mut caps = m(0o4755);
        caps.xattrs = vec![("security.capability".into(), vec![1, 0, 0, 2]), ("system.x".into(), vec![1])];
        w.add(usr, "ping", Kind::File { start: 0, size: 0, blocks: vec![] }, &caps).unwrap();
        w.data(b"ping").unwrap();
        w.add(usr, "empty", Kind::File { start: 0, size: 0, blocks: vec![] }, &m(0o644)).unwrap();
        w.add(usr, "holes", Kind::File { start: 0, size: 0, blocks: vec![] }, &m(0o644)).unwrap();
        w.data(&vec![0; BLOCK * 2 + 5]).unwrap();
        w.link(usr, "big2", f).unwrap();
        let etc = w.dir("etc").unwrap();
        w.add(etc, "link", Kind::Symlink("../usr/bin/big".into()), &m(0o777)).unwrap();
        w.add(etc, "null", Kind::Char(dev(1, 3)), &m(0o666)).unwrap();
        w.add(etc, "fifo", Kind::Fifo, &m(0o600)).unwrap();
        for i in 0..600 {
            w.add(etc, &format!("f{i:04}"), Kind::File { start: 0, size: 0, blocks: vec![] }, &m(0o644)).unwrap();
            w.data(format!("{i}").as_bytes()).unwrap();
        }
        assert_eq!(w.find("usr/bin/big"), Some(f));
        assert!(w.find("usr/bin/new").is_none());
        assert!(w.find("etc/link/x").is_none());
        assert!(w.dir("etc/link").is_none());
        let (out, size) = w.finish(1_700_000_000).unwrap().remove(0);
        assert_eq!(size % 4096, 0);
        let img = dir.join("img");
        std::fs::write(&img, &out[7..7 + size as usize]).unwrap();
        let list = Command::new("unsquashfs").args(["-lln", "-UTC"]).arg(&img).output().unwrap();
        let list: Vec<String> = String::from_utf8_lossy(&list.stdout)
            .lines()
            .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect();
        let has = |l: &str| assert!(list.iter().any(|x| x == l), "{l}: {list:?}");
        has("-rwsr-xr-x 1000/1000 4 2023-11-14 22:13 squashfs-root/usr/bin/ping");
        has("crw-rw-rw- 1000/1000 1, 3 2023-11-14 22:13 squashfs-root/etc/null");
        has("lrwxrwxrwx 1000/1000 14 2023-11-14 22:13 squashfs-root/etc/link -> ../usr/bin/big");
        has("prw------- 1000/1000 0 2023-11-14 22:13 squashfs-root/etc/fifo");
        let x = dir.join("x");
        // The device node is checked in the listing: extracting it needs CAP_MKNOD (a package build has none).
        let mut r = Command::new("unsquashfs");
        let r = r.args(["-no-xattrs", "-excludes", "-d"]).arg(&x).arg(&img).arg("etc/null").output().unwrap();
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
        assert_eq!(std::fs::read(x.join("usr/bin/big")).unwrap(), big);
        assert_eq!(std::fs::read(x.join("usr/bin/big2")).unwrap(), big);
        assert_eq!(std::fs::read(x.join("usr/bin/holes")).unwrap(), vec![0; BLOCK * 2 + 5]);
        assert_eq!(std::fs::read_to_string(x.join("etc/f0599")).unwrap(), "599");
        let stat = Command::new("unsquashfs").arg("-s").arg(&img).output().unwrap();
        assert!(String::from_utf8_lossy(&stat.stdout).contains("Xattrs are compressed"), "xattrs");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Bytes LZ4 does not make smaller.
    fn noise(n: usize, seed: u32) -> Vec<u8> {
        let mut x = seed.wrapping_mul(2654435761) | 1;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect()
    }

    /// Split under a size: each file whole in one image with its hard links, each image under the size, every
    /// directory in each with the same metadata; a file no image holds is an error.
    #[test]
    fn split_under_a_size() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let dir = std::env::temp_dir().join(format!("psboot-squashfs-split-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        const MAX: u64 = 1 << 20;
        let file = |size| Kind::File { start: 0, size, blocks: vec![] };
        let mut w = Writer::split(vec![], Box::new(|_| Ok(vec![])), MAX, 64 << 10);
        let empty = w.dir("empty").unwrap();
        w.describe(empty, &m(0o700)).unwrap();
        let d = w.dir("usr/lib").unwrap();
        let mut sizes = vec![];
        for (i, n) in [300_000usize, 300_000, 300_000, 300_000, 5, 300_000].into_iter().enumerate() {
            w.add(d, &format!("f{i}"), file(n as u64), &m(0o644)).unwrap();
            w.data(&noise(n, i as u32)).unwrap();
            sizes.push(n);
        }
        assert_eq!(w.parts(), 2);
        let f0 = w.find("usr/lib/f0").unwrap();
        let etc = w.dir("etc").unwrap();
        w.link(etc, "hard", f0).unwrap();
        w.add(etc, "link", Kind::Symlink("../usr/lib/f5".into()), &m(0o777)).unwrap();
        let usr = w.find("usr").unwrap();
        w.describe(usr, &m(0o750)).unwrap();
        assert!(w.add(d, "big", file(MAX), &m(0o644)).is_err());
        let parts = w.finish(0).unwrap();
        assert_eq!(parts.len(), 2);
        let mut found = std::collections::BTreeMap::new();
        for (p, (out, size)) in parts.iter().enumerate() {
            assert!(*size <= MAX, "image {p}: {size}");
            let img = dir.join(format!("{p}.img"));
            std::fs::write(&img, &out[..*size as usize]).unwrap();
            let x = dir.join(format!("x{p}"));
            let r = Command::new("unsquashfs").args(["-no-xattrs", "-d"]).arg(&x).arg(&img).output().unwrap();
            assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
            let mode = |p: &str| std::fs::symlink_metadata(x.join(p)).unwrap().permissions().mode() & 0o7777;
            assert_eq!((mode("empty"), mode("usr"), mode("usr/lib"), mode("etc")), (0o700, 0o750, 0o755, 0o755));
            for e in ["usr/lib", "etc"].iter().flat_map(|d| std::fs::read_dir(x.join(d)).unwrap()) {
                let e = e.unwrap();
                assert!(found.insert(e.file_name(), (p, e.path())).is_none(), "{:?} twice", e.file_name());
            }
        }
        for (i, n) in sizes.iter().enumerate() {
            let (p, path) = &found[std::ffi::OsStr::new(&format!("f{i}"))];
            assert_eq!(*p, if i < 3 { 0 } else { 1 }, "f{i}");
            assert_eq!(std::fs::read(path).unwrap(), noise(*n, i as u32), "f{i}");
        }
        let (p, hard) = &found[std::ffi::OsStr::new("hard")];
        assert_eq!((*p, std::fs::metadata(hard).unwrap().nlink()), (0, 2));
        assert_eq!(found[std::ffi::OsStr::new("link")].0, 1);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
