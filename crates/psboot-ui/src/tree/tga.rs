//! Truevision TGA pictures, which BURG reads for a `.tga` file name: colour-mapped, true-colour and grey (types 1,
//! 2, 3), plain or run-length coded (9, 10, 11), of 8, 15, 16, 24 or 32 bits, from either corner.
use crate::icons::Sprite;

/// The most a picture is across or down, as for the other pictures.
const SIDE: usize = 4096;

struct Header {
    kind: u8,
    w: usize,
    h: usize,
    bits: u8,
    /// Bits of alpha a pixel has, from the descriptor.
    alpha: u8,
    /// Rows from the top; columns from the right.
    top: bool,
    right: bool,
    /// The colour map: its first index, its length, the bits of an entry, where it starts.
    map: (usize, usize, u8, usize),
    /// Where the pixels start.
    data: usize,
}

fn le16(b: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?) as usize)
}

fn bytes(bits: u8) -> usize {
    (bits as usize).div_ceil(8)
}

fn header(b: &[u8]) -> Option<Header> {
    let (id, map_type, kind) = (*b.first()? as usize, *b.get(1)?, *b.get(2)?);
    let (first, len, map_bits) = (le16(b, 3)?, le16(b, 5)?, *b.get(7)?);
    let (w, h, bits, desc) = (le16(b, 12)?, le16(b, 14)?, *b.get(16)?, *b.get(17)?);
    let colors = [15, 16, 24, 32];
    let ok = match kind & !8 {
        1 => map_type == 1 && len > 0 && colors.contains(&map_bits) && matches!(bits, 8 | 16),
        2 => colors.contains(&bits),
        3 => matches!(bits, 8 | 16),
        _ => false,
    };
    if !ok || kind > 11 || map_type > 1 || w == 0 || h == 0 || w > SIDE || h > SIDE {
        return None;
    }
    let map_at = 18 + id;
    let map_len = if map_type == 1 { len * bytes(map_bits) } else { 0 };
    let map = (first, len, map_bits, map_at);
    let (top, right, alpha) = (desc & 0x20 != 0, desc & 0x10 != 0, desc & 0x0f);
    Some(Header { kind, w, h, bits, alpha, top, right, map, data: map_at + map_len })
}

/// The size a TGA header gives; none for a kind not read or above [`SIDE`].
pub fn size(b: &[u8]) -> Option<(u32, u32)> {
    header(b).map(|h| (h.w as u32, h.h as u32))
}

/// One pixel of `bits` bits as 0xAARRGGBB, not premultiplied; `alpha` the descriptor's alpha bits.
fn color(p: &[u8], bits: u8, grey: bool, alpha: u8) -> u32 {
    let argb = |a: u32, r: u32, g: u32, b: u32| a << 24 | r << 16 | g << 8 | b;
    match (bits, grey) {
        (8, true) => argb(255, p[0] as u32, p[0] as u32, p[0] as u32),
        (16, true) => argb(p[1] as u32, p[0] as u32, p[0] as u32, p[0] as u32),
        (15 | 16, false) => {
            let v = u16::from_le_bytes([p[0], p[1]]) as u32;
            let five = |s: u32| ((v >> s) & 31) << 3 | ((v >> s) & 31) >> 2;
            let a = if bits == 16 && alpha > 0 && v & 0x8000 == 0 { 0 } else { 255 };
            argb(a, five(10), five(5), five(0))
        }
        (24, _) => argb(255, p[2] as u32, p[1] as u32, p[0] as u32),
        _ => argb(p[3] as u32, p[2] as u32, p[1] as u32, p[0] as u32),
    }
}

fn premultiply(c: u32) -> u32 {
    let a = c >> 24;
    let m = |s: u32| (((c >> s) & 0xff) * a + 127) / 255;
    a << 24 | m(16) << 16 | m(8) << 8 | m(0)
}

/// A TGA file as a premultiplied picture; `None` for a kind not read, a size above [`SIDE`] or a file cut short.
pub fn decode(b: &[u8]) -> Option<Sprite> {
    let h = header(b)?;
    let (n, size) = (h.w * h.h, bytes(h.bits));
    let mapped = h.kind & !8 == 1;
    let palette: Vec<u32> = if mapped {
        let (_, len, bits, at) = h.map;
        let raw = b.get(at..at + len * bytes(bits))?;
        raw.chunks_exact(bytes(bits)).map(|p| color(p, bits, false, h.alpha)).collect()
    } else {
        vec![]
    };
    let pixel = |p: &[u8]| -> u32 {
        if mapped {
            let i = if size == 1 { p[0] as usize } else { u16::from_le_bytes([p[0], p[1]]) as usize };
            i.checked_sub(h.map.0).and_then(|i| palette.get(i)).copied().unwrap_or(0)
        } else {
            color(p, h.bits, h.kind & !8 == 3, h.alpha)
        }
    };
    let mut src = b.get(h.data..)?;
    // Enough bytes for every pixel, before any is kept: a packet gives at most 128.
    let rle = h.kind & 8 != 0;
    if (!rle && src.len() < n * size) || (rle && src.len().saturating_mul(128) < n) {
        return None;
    }
    let mut out = Vec::with_capacity(n);
    if !rle {
        out.extend(src[..n * size].chunks_exact(size).map(pixel));
    }
    while out.len() < n {
        let (&head, rest) = src.split_first()?;
        let count = (head & 0x7f) as usize + 1;
        let left = n - out.len();
        if head & 0x80 != 0 {
            let p = pixel(rest.get(..size)?);
            out.extend(std::iter::repeat_n(p, count.min(left)));
            src = &rest[size..];
        } else {
            let take = count.min(left);
            out.extend(rest.get(..take * size)?.chunks_exact(size).map(pixel));
            src = &rest[take * size..];
        }
    }
    let mut px = vec![0; n];
    for (i, c) in out.into_iter().enumerate() {
        let (r, col) = (i / h.w, i % h.w);
        let y = if h.top { r } else { h.h - 1 - r };
        let x = if h.right { h.w - 1 - col } else { col };
        px[y * h.w + x] = premultiply(c);
    }
    Some(Sprite { w: h.w, h: h.h, px })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A TGA header: kind, map (type, first, length, bits), size, bits, descriptor.
    pub(crate) fn head(kind: u8, map: (u8, u16, u16, u8), w: u16, h: u16, bits: u8, desc: u8) -> Vec<u8> {
        let mut b = vec![0, map.0, kind];
        b.extend(map.1.to_le_bytes());
        b.extend(map.2.to_le_bytes());
        b.push(map.3);
        b.extend([0; 4]);
        b.extend(w.to_le_bytes());
        b.extend(h.to_le_bytes());
        b.extend([bits, desc]);
        b
    }

    /// A 2×2 true-colour picture of 32 bits, rows from the top: red, green / blue, half-transparent white.
    pub(crate) fn rgba_2x2(desc: u8) -> Vec<u8> {
        let mut b = head(2, (0, 0, 0, 0), 2, 2, 32, desc | 8);
        for p in [[0, 0, 255, 255], [0, 255, 0, 255], [255, 0, 0, 255], [255, 255, 255, 128]] {
            b.extend(p);
        }
        b
    }

    const RED: u32 = 0xffff0000;
    const GREEN: u32 = 0xff00ff00;
    const BLUE: u32 = 0xff0000ff;
    const HALF: u32 = 0x80808080;

    #[test]
    fn origins() {
        let px = |desc| decode(&rgba_2x2(desc)).unwrap().px;
        assert_eq!(px(0x20), [RED, GREEN, BLUE, HALF]);
        assert_eq!(px(0x00), [BLUE, HALF, RED, GREEN]);
        assert_eq!(px(0x30), [GREEN, RED, HALF, BLUE]);
        assert_eq!(px(0x10), [HALF, BLUE, GREEN, RED]);
        assert_eq!(size(&rgba_2x2(0)), Some((2, 2)));
    }

    #[test]
    fn every_kind() {
        // True colour of 24 bits, and 16 and 15 bits (5 each, the top bit alpha where the descriptor says so).
        let mut b = head(2, (0, 0, 0, 0), 2, 1, 24, 0x20);
        b.extend([0, 0, 255, 10, 20, 30]);
        assert_eq!(decode(&b).unwrap().px, [RED, 0xff1e140a]);
        let mut b = head(2, (0, 0, 0, 0), 3, 1, 16, 0x21);
        b.extend([0x00, 0xfc, 0x1f, 0x00, 0xe0, 0x03]);
        assert_eq!(decode(&b).unwrap().px, [RED, 0, 0]);
        let mut b = head(2, (0, 0, 0, 0), 3, 1, 15, 0x20);
        b.extend([0x00, 0x7c, 0x1f, 0x00, 0xe0, 0x03]);
        assert_eq!(decode(&b).unwrap().px, [RED, BLUE, GREEN]);
        // Grey, with and without alpha.
        let mut b = head(3, (0, 0, 0, 0), 2, 1, 8, 0x20);
        b.extend([0x40, 0xff]);
        assert_eq!(decode(&b).unwrap().px, [0xff404040, 0xffffffff]);
        let mut b = head(3, (0, 0, 0, 0), 1, 1, 16, 0x28);
        b.extend([0xff, 0x80]);
        assert_eq!(decode(&b).unwrap().px, [HALF]);
        // Colour-mapped, the map starting at index 2, of 24 bits; an index outside it is transparent.
        let mut b = head(1, (1, 2, 2, 24), 3, 1, 8, 0x20);
        b.extend([0, 0, 255, 0, 255, 0]);
        b.extend([2, 3, 9]);
        assert_eq!(decode(&b).unwrap().px, [RED, GREEN, 0]);
        // A colour map in a true-colour file is skipped.
        let mut b = head(2, (1, 0, 1, 32), 1, 1, 24, 0x20);
        b.extend([1, 2, 3, 4, 255, 0, 0]);
        assert_eq!(decode(&b).unwrap().px, [BLUE]);
        // Run-length coded: a run of 3, then 2 raw; of each kind.
        let mut b = head(10, (0, 0, 0, 0), 5, 1, 24, 0x20);
        b.extend([0x82, 0, 0, 255, 0x01, 0, 255, 0, 255, 0, 0]);
        assert_eq!(decode(&b).unwrap().px, [RED, RED, RED, GREEN, BLUE]);
        let mut b = head(11, (0, 0, 0, 0), 4, 1, 8, 0x20);
        b.extend([0x83, 0x40]);
        assert_eq!(decode(&b).unwrap().px, [0xff404040; 4]);
        let mut b = head(9, (1, 0, 2, 24), 2, 2, 8, 0x00);
        b.extend([0, 0, 255, 255, 0, 0]);
        b.extend([0x81, 1, 0x81, 0]);
        assert_eq!(decode(&b).unwrap().px, [RED, RED, BLUE, BLUE]);
    }

    #[test]
    fn broken_pictures() {
        // A run or a raw packet past the picture's end only fills it.
        let mut b = head(10, (0, 0, 0, 0), 2, 1, 24, 0x20);
        b.extend([0xff, 0, 0, 255]);
        assert_eq!(decode(&b).unwrap().px, [RED, RED]);
        let mut b = head(10, (0, 0, 0, 0), 2, 1, 24, 0x20);
        b.extend([0x05, 0, 0, 255, 0, 0, 255, 1, 1, 1]);
        assert_eq!(decode(&b).unwrap().px, [RED, RED]);
        // Cut short anywhere: none.
        let good = rgba_2x2(0);
        for n in 0..good.len() {
            assert!(decode(&good[..n]).is_none(), "{n}");
        }
        let mut b = head(10, (0, 0, 0, 0), 4, 1, 24, 0x20);
        b.extend([0x01, 0, 0, 255, 0, 0, 255, 0x81]);
        assert!(decode(&b).is_none());
        // Kinds, sizes and depths not read; a huge size with few bytes allocates nothing.
        for b in [
            head(0, (0, 0, 0, 0), 1, 1, 24, 0),
            head(32, (0, 0, 0, 0), 1, 1, 24, 0),
            head(2, (0, 0, 0, 0), 0, 1, 24, 0),
            head(2, (0, 0, 0, 0), 4097, 1, 24, 0),
            head(2, (0, 0, 0, 0), 1, 1, 12, 0),
            head(3, (0, 0, 0, 0), 1, 1, 24, 0),
            head(1, (0, 0, 0, 0), 1, 1, 8, 0),
            head(1, (1, 0, 1, 8), 1, 1, 8, 0),
            head(2, (2, 0, 0, 0), 1, 1, 24, 0),
        ] {
            assert!(size(&b).is_none() && decode(&b).is_none());
        }
        let mut b = head(10, (0, 0, 0, 0), 4096, 4096, 32, 0);
        b.extend([0xff, 1, 2, 3, 4]);
        assert_eq!(size(&b), Some((4096, 4096)));
        assert!(decode(&b).is_none());
    }
}
