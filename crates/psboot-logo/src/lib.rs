//! psboot's pictures for the screen before it, which uboot-shim draws and psboot-ui draws again: an 8-bit BMP (RLE
//! or not, bottom-up) its size on a 4K screen, every s-th pixel of it below 4K. [`LOGO`], psboot's logo, about a
//! quarter of the screen's height, in its middle; [`WORD`], the word psboot, 27% of its width, the picture of the
//! BGRT that uboot-shim makes where the firmware has none (its bgrt.rs), for the OS after psboot, its middle at 38.2%
//! from the top ([`BGRT`]).
//!
//! logo.bmp is web/logo.svg: `rsvg-convert -h 739 -b black web/logo.svg | convert - -trim +repage -dither None
//! -colors 128 -compress RLE BMP3:logo.bmp`. bgrt.svg is psboot as psboot.dev's title draws it, Terminus Bold
//! 10x18's 'p' 's' 'b' 'o' 'o' 't' (psboot-ui's fonts/terminus/ter-u18b.bin) side by side, cropped, a pixel a unit
//! square, "ps" in the logo's amber (psboot.dev's #fbbf24) and "boot" white. bgrt.bmp has 18 pixels to each, so they
//! stay whole at 1080p and 720p too: `rsvg-convert -w 1026 bgrt.svg | convert - -background black -flatten -type
//! Palette -compress RLE BMP3:bgrt.bmp`.
#![cfg_attr(not(test), no_std)]

pub const LOGO: &[u8] = include_bytes!("../logo.bmp");
pub const WORD: &[u8] = include_bytes!("../bgrt.bmp");

/// Where a picture goes on a screen: its top left corner and its size there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub x: u64,
    pub y: u64,
    pub w: u64,
    pub h: u64,
    s: u64,
    b: &'static [u8],
}

fn le(b: &[u8], at: usize, n: usize) -> u64 {
    (0..n).rev().fold(0, |v, i| v << 8 | *b.get(at + i).unwrap_or(&0) as u64)
}

/// b ([`LOGO`] or [`WORD`]) every s-th pixel, at 0,0; none for s past 8 or what is not such a BMP.
pub fn every(b: &'static [u8], s: u64) -> Option<Place> {
    let (lw, lh, bpp, rle) = (le(b, 18, 4), le(b, 22, 4), le(b, 28, 2), le(b, 30, 4));
    if b.get(..2) != Some(b"BM") || bpp != 8 || rle > 1 || !(1..9).contains(&s) {
        return None;
    }
    Some(Place { x: 0, y: 0, w: lw.div_ceil(s), h: lh.div_ceil(s), s, b })
}

/// Where a BGRT's picture has its middle, in thousandths of the height from the top: where Windows asks for it and
/// Plymouth's bgrt theme puts one whose offsets do not centre it (its spinner is at 70%).
pub const BGRT: u64 = 382;

/// The place of b ([`LOGO`] or [`WORD`]) in the middle of a w x h screen; none when it does not fit even at an
/// eighth.
pub fn place(b: &'static [u8], w: u64, h: u64) -> Option<Place> {
    place_at(b, w, h, 500)
}

/// [`place`], its middle `at` thousandths of the height from the top.
pub fn place_at(b: &'static [u8], w: u64, h: u64, at: u64) -> Option<Place> {
    let near = (2 * 2160 / h.max(1)).div_ceil(2).max(1);
    let p = (near..9).filter_map(|s| every(b, s)).find(|p| p.w * 5 <= w * 2 && p.h * 5 <= h * 2)?;
    Some(Place { x: (w - p.w) / 2, y: (h * at / 1000).saturating_sub(p.h / 2), ..p })
}

/// The picture's pixels at p's size: column and row from its top left, and 0x00RRGGBB. What the BMP skips is not
/// given.
pub fn paint(p: &Place, mut put: impl FnMut(u64, u64, u32)) {
    let b = p.b;
    let (data, lw, lh, rle) = (le(b, 10, 4) as usize, le(b, 18, 4), le(b, 22, 4), le(b, 30, 4));
    let s = p.s;
    // The palette's B, G, R.
    let mut px = |x: u64, y: u64, i: u8| {
        if x < lw && y < lh && x.is_multiple_of(s) && y.is_multiple_of(s) {
            put(x / s, p.h - 1 - y / s, le(b, 54 + i as usize * 4, 3) as u32);
        }
    };
    let byte = |i: usize| *b.get(i).unwrap_or(&0);
    if rle == 0 {
        let stride = (lw as usize + 3) & !3;
        for y in 0..lh {
            for x in 0..lw {
                px(x, y, byte(data + y as usize * stride + x as usize));
            }
        }
        return;
    }
    let (mut x, mut y, mut i) = (0u64, 0u64, data);
    while i + 1 < b.len() {
        let (n, c) = (b[i], b[i + 1]);
        i += 2;
        match (n, c) {
            (0, 0) => (x, y) = (0, y + 1),
            (0, 1) => break,
            (0, 2) => {
                (x, y) = (x + byte(i) as u64, y + byte(i + 1) as u64);
                i += 2;
            }
            (0, k) => {
                for j in 0..k as usize {
                    px(x, y, byte(i + j));
                    x += 1;
                }
                i += (k as usize + 1) & !1;
            }
            (n, c) => {
                for _ in 0..n {
                    px(x, y, c);
                    x += 1;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn pixels(p: &Place) -> HashMap<(u64, u64), u32> {
        let mut m = HashMap::new();
        paint(p, |c, r, v| {
            assert!(c < p.w && r < p.h, "({c}, {r}) outside {}x{}", p.w, p.h);
            m.insert((c, r), v);
        });
        m
    }

    #[test]
    fn whole_at_4k_halved_at_1080p() {
        for b in [LOGO, WORD] {
            let big = place(b, 3840, 2160).unwrap();
            let small = place(b, 1920, 1080).unwrap();
            assert_eq!((big.s, small.s), (1, 2));
            assert_eq!((big.w, big.h), (le(b, 18, 4), le(b, 22, 4)));
            assert_eq!((small.w, small.h), (big.w.div_ceil(2), big.h.div_ceil(2)));
            assert_eq!((big.x, big.y), ((3840 - big.w) / 2, (2160 - big.h) / 2));
            assert_eq!(small.y, 540 - small.h / 2);
            // Where Plymouth's two-step puts a BGRT image whose offsets do not centre it.
            let bgrt = place_at(b, 3840, 2160, BGRT).unwrap();
            assert_eq!((bgrt.x, bgrt.y), (big.x, 2160 * 382 / 1000 - big.h / 2));
            assert_eq!(place_at(b, 3840, 2160, 500), Some(big));
            assert_eq!(place(b, 1280, 720).unwrap().s, 3);
            assert_eq!(place(b, 2560, 1440).unwrap().s, 2);
            assert_eq!(place(b, 10, 10), None);
            assert_eq!(every(b, 2), Some(Place { x: 0, y: 0, ..small }));
            assert_eq!((every(b, 0), every(b, 9)), (None, None));
        }
        assert_eq!(place(LOGO, 3840, 2160).unwrap().h * 4, 2160);
        assert_eq!((place(WORD, 3840, 2160).unwrap().w * 100).div_ceil(3840), 27);
        assert_eq!(every(b"BM no picture", 1), None);
    }

    #[test]
    fn the_words_pixels_stay_whole() {
        for (w, h) in [(1920, 1080), (1280, 720)] {
            let p = place(WORD, w, h).unwrap();
            let (m, k) = (pixels(&p), 18 / p.s);
            assert_eq!(m.len() as u64, p.w * p.h);
            for (&(c, r), &v) in &m {
                assert_eq!(m[&(c / k * k, r / k * k)], v, "({c}, {r}) at {w}x{h}");
            }
        }
    }

    #[test]
    fn halved_is_every_other_pixel_from_the_bottom() {
        for b in [LOGO, WORD] {
            let (big, small) = (place(b, 3840, 2160).unwrap(), place(b, 1920, 1080).unwrap());
            let (b, s) = (pixels(&big), pixels(&small));
            assert!(!s.is_empty());
            for (&(c, r), &v) in &s {
                // Row r from the top at half size is BMP row 2 * (h - 1 - r) from the bottom.
                let y = 2 * (small.h - 1 - r);
                assert_eq!(b.get(&(2 * c, big.h - 1 - y)), Some(&v));
            }
        }
    }
}
