//! A laid-out tree drawn on psboot's canvas: rectangles in theme pixels times the scale, pictures scaled with
//! psboot's filters, text in psboot's fonts at its size times the scale.
use super::layout::{Laid, Rect};
use super::node::Node;
use super::paint::{self, Kept};
use super::pf2::{self, Face, Faces};
use super::value::CELL_H;
use super::value::{
    Axis, Bitmap, Dialect, Kind, NativeFont, Rgba, Scale, Sheet, bitmap_of, color_of, font_of, int, native_font,
};
use super::value::{native_size, number, pick};
use crate::gfx::{self, Area, Canvas, Fonts};
use crate::icons::{self, Sprite};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// The most bytes a theme's picture may have.
const FILE_MAX: u64 = 16 << 20;
/// The most pixels of scaled pictures kept between frames.
const KEPT_MAX: usize = 24 << 20;
/// The most characters of one text drawn or measured.
pub const TEXT_MAX: usize = 256;
/// Tiles narrower or lower than this many pixels are repeated into one larger picture first.
const TILE_MIN: usize = 64;
/// The most glyph tiles kept, and the widest or highest one.
const GLYPHS_KEPT: usize = 256;
const GLYPH_TILE_MAX: usize = 1024;
/// The most `*` a passphrase is shown as.
const TYPED_MAX: usize = 1024;

/// What is typed, for an edit or password widget to show.
#[derive(Clone, Copy, Debug)]
pub enum Typed<'a> {
    /// A line, the caret before char `.1`.
    Line(&'a str, usize),
    /// Lines, the caret in line `.1 .0` before char `.1 .1`.
    Lines(&'a [String], (usize, usize)),
    /// So many characters of a passphrase.
    Stars(usize),
}

/// A theme's scale on a screen `h` pixels high: a 1080-line screen's theme pixels are this many pixels.
pub fn scale(h: usize) -> f32 {
    (h as f32 / 1080.0).max(1.0)
}

/// The first [`TEXT_MAX`] characters of `t`.
pub fn shown(t: &str) -> &str {
    t.char_indices().nth(TEXT_MAX).map_or(t, |(i, _)| &t[..i])
}

/// A picture file's bytes: a regular file, no link, at most [`FILE_MAX`].
fn read(p: &Path) -> Option<Vec<u8>> {
    if !fs::symlink_metadata(p).ok()?.is_file() {
        return None;
    }
    let f = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(p).ok()?;
    let mut b = vec![];
    f.take(FILE_MAX + 1).read_to_end(&mut b).ok()?;
    (b.len() as u64 <= FILE_MAX).then_some(b)
}

/// Whether BURG reads `p` as a TGA picture: by its name's `.tga`, as video/bitmap.c matches it.
fn tga(p: &Path) -> bool {
    p.extension().is_some_and(|e| e == "tga")
}

/// What a scaled picture was made from: the file, how often it is repeated across and down, the part of that
/// (x, y, w, h), and its size.
type Made = (PathBuf, (usize, usize), [usize; 4], (usize, usize));

/// Pictures' sizes, by file and whether SVG and ICNS files are read.
type Sizes = HashMap<(PathBuf, bool), Option<(u32, u32)>>;

/// The theme's pictures: their sizes, and the scaled ones drawn, kept between frames.
#[derive(Default)]
pub struct Images {
    sizes: RefCell<Sizes>,
    scaled: HashMap<Made, Option<Sprite>>,
    kept: usize,
    /// The last picture decoded at its own size.
    last: Option<(PathBuf, bool, Option<Rc<Sprite>>)>,
    /// Glyph fills' tiles by code point, colour and scale.
    glyphs: HashMap<(u32, u32, u32), Option<Rc<Sprite>>>,
    /// SVG and ICNS files are pictures too: the theme is a native one.
    pub(crate) vector: Cell<bool>,
    /// A native theme's gradients and shadows, and the pictures its sources name.
    pub(crate) paint: Kept,
    pub(crate) pictures: Kept,
    /// The pictures of the sources in the tree drawn now, by where their nodes are ([`super::source::resolve`]).
    pub(crate) own: Vec<(Vec<usize>, Rc<Sprite>)>,
    /// What is under a subtree drawn see-through, kept for the next, and how many are being drawn.
    pool: Vec<Vec<u32>>,
    fading: usize,
}

/// A picture's own size from its bytes; an SVG's or ICNS's with `vector`.
fn size_of(p: &Path, b: &[u8], vector: bool) -> Option<(u32, u32)> {
    if tga(p) {
        return super::tga::size(b);
    }
    icons::picture_size(b).or_else(|| if vector { icons::vector_size(b) } else { None })
}

impl Images {
    /// A picture's own size; `None` when it does not load.
    pub fn size(&self, p: &Path) -> Option<(u32, u32)> {
        let key = (p.to_path_buf(), self.vector.get());
        if let Some(s) = self.sizes.borrow().get(&key) {
            return *s;
        }
        let s = read(p).and_then(|b| size_of(p, &b, key.1));
        self.sizes.borrow_mut().insert(key, s);
        s
    }

    fn whole(&mut self, p: &Path) -> Option<Rc<Sprite>> {
        let vector = self.vector.get();
        if let Some((q, v, s)) = &self.last
            && q == p
            && *v == vector
        {
            return s.clone();
        }
        let decode = |b: Vec<u8>| {
            if tga(p) {
                return super::tga::decode(&b);
            }
            let vec = || icons::vector_size(&b).and_then(|(w, h)| icons::decode(&b, w.max(h) as usize));
            icons::picture(&b).or_else(|| if vector { vec() } else { None })
        };
        let s = read(p).and_then(decode).map(Rc::new);
        self.last = Some((p.to_path_buf(), vector, s.clone()));
        s
    }

    /// An SVG at `p`, drawn `w`×`h` from its own lines rather than scaled from a picture; `None` for any other.
    fn drawn_svg(&self, p: &Path, w: usize, h: usize) -> Option<Sprite> {
        if !self.vector.get() || tga(p) {
            return None;
        }
        let b = read(p).filter(|b| icons::picture_size(b).is_none() && !b.starts_with(b"icns"))?;
        icons::decode(&b, w.max(h)).map(|s| icons::resize(&s, w, h))
    }

    /// The picture at `p`, repeated `rep` times, its part `part`, scaled to `size`.
    fn scaled(&mut self, made: Made) -> Option<&Sprite> {
        if !self.scaled.contains_key(&made) {
            let (w, h) = made.3;
            if self.kept.saturating_add(w.saturating_mul(h)) > KEPT_MAX {
                self.scaled.clear();
                self.kept = 0;
            }
            let whole =
                made.1 == (1, 1) && self.size(&made.0).is_some_and(|n| made.2 == [0, 0, n.0 as usize, n.1 as usize]);
            let drawn = if whole { self.drawn_svg(&made.0, w, h) } else { None };
            let s = drawn.or_else(|| {
                self.whole(&made.0).map(|s| {
                    let (rx, ry) = made.1;
                    let rep = if (rx, ry) == (1, 1) { None } else { Some(repeat(&s, rx, ry)) };
                    let s = rep.as_ref().unwrap_or(&s);
                    let [x, y, pw, ph] = made.2;
                    let part =
                        if (x, y, pw, ph) == (0, 0, s.w, s.h) { None } else { Some(icons::crop(s, x, y, pw, ph)) };
                    icons::resize(part.as_ref().unwrap_or(s), w, h)
                })
            });
            self.kept = self.kept.saturating_add(w.saturating_mul(h));
            self.scaled.insert(made.clone(), s);
        }
        self.scaled.get(&made).and_then(Option::as_ref)
    }
}

/// `s` side by side `rx` times and `ry` times down.
fn repeat(s: &Sprite, rx: usize, ry: usize) -> Sprite {
    let (w, h) = (s.w * rx, s.h * ry);
    let px = (0..h).flat_map(|y| (0..w).map(move |x| s.px[(y % s.h) * s.w + x % s.w])).collect();
    Sprite { w, h, px }
}

/// One cell of a glyph fill: the glyph of `code` in `color` on nothing, scaled by `s`. The cell is the glyph's
/// advance across and the font's ascent and descent down, as BURG's gfx_region tiles it; from `face` (BURG's
/// graphics font), else from the built-in font at BURG's cell height. `None` when neither has the character.
fn glyph_tile(face: Option<&Face>, code: u32, color: u32, s: f32) -> Option<Sprite> {
    let rgb = color & 0xff_ffff;
    let side = |v: f32| (v * s).round().clamp(1.0, GLYPH_TILE_MAX as f32) as usize;
    if let Some(face) = face
        && let Some(g) = face.glyph(code)
    {
        let (w, h) = (side(g.advance.max(1) as f32), side(face.ascent.saturating_add(face.descent).max(1) as f32));
        let (top, gx) = (face.ascent - g.y - g.h as i32, g.x);
        let mut px = vec![0; w * h];
        for (i, p) in px.iter_mut().enumerate() {
            let (x, y) = (((i % w) as f32 / s) as i32 - gx, ((i / w) as f32 / s) as i32 - top);
            if x >= 0 && y >= 0 && g.on(x as usize, y as usize) {
                *p = 0xff00_0000 | rgb;
            }
        }
        return Some(Sprite { w, h, px });
    }
    let size = CELL_H as f32 * s;
    let (m, bits, ascent) = gfx::builtin_glyph(char::from_u32(code)?, size)?;
    let (w, h) = (side(m.advance_width / s), side(CELL_H as f32));
    let (gx, gy) = (m.xmin as i64, ascent.round() as i64 - m.height as i64 - m.ymin as i64);
    let mut px = vec![0; w * h];
    for (i, &a) in bits.iter().enumerate() {
        let (x, y) = (gx + (i % m.width.max(1)) as i64, gy + (i / m.width.max(1)) as i64);
        if a > 0 && (0..w as i64).contains(&x) && (0..h as i64).contains(&y) {
            let a = a as u32;
            let ch = |sh: u32| (((rgb >> sh) & 0xff) * a + 127) / 255;
            px[y as usize * w + x as usize] = a << 24 | ch(16) << 16 | ch(8) << 8 | ch(0);
        }
    }
    Some(Sprite { w, h, px })
}

/// A box of whole pixels on the screen, edges included at the start and excluded at the end.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Px {
    pub x0: i64,
    pub y0: i64,
    pub x1: i64,
    pub y1: i64,
}

impl Px {
    fn new(x: i64, y: i64, w: i64, h: i64) -> Px {
        Px { x0: x, y0: y, x1: x.saturating_add(w.max(0)), y1: y.saturating_add(h.max(0)) }
    }

    pub fn w(self) -> i64 {
        self.x1.saturating_sub(self.x0).max(0)
    }

    pub fn h(self) -> i64 {
        self.y1.saturating_sub(self.y0).max(0)
    }

    pub fn empty(self) -> bool {
        self.w() == 0 || self.h() == 0
    }

    pub fn and(self, o: Px) -> Px {
        Px { x0: self.x0.max(o.x0), y0: self.y0.max(o.y0), x1: self.x1.min(o.x1), y1: self.y1.min(o.y1) }
    }

    /// The smallest box holding both; an empty one adds nothing.
    pub fn or(self, o: Px) -> Px {
        if self.empty() {
            return o;
        }
        if o.empty() {
            return self;
        }
        Px { x0: self.x0.min(o.x0), y0: self.y0.min(o.y0), x1: self.x1.max(o.x1), y1: self.y1.max(o.y1) }
    }

    /// The box as an area of a canvas `w`×`h`, cut to it.
    pub fn area(self, w: usize, h: usize) -> Area {
        let b = self.and(Px::new(0, 0, w as i64, h as i64));
        if b.empty() {
            return Area { x: 0, y: 0, w: 0, h: 0 };
        }
        Area { x: b.x0 as usize, y: b.y0 as usize, w: b.w() as usize, h: b.h() as usize }
    }
}

/// A rectangle in theme pixels on a screen of scale `s`.
pub fn px(r: Rect, s: f32) -> Px {
    let k = |v: i32| (v as f64 * f64::from(s)).round() as i64;
    Px { x0: k(r.x), y0: k(r.y), x1: k(r.right()), y1: k(r.bottom()) }
}

/// How many screen pixels a PF2 font's pixel is at scale `s`: whole, for crisp glyphs.
pub fn pf2_factor(s: f32) -> i64 {
    (s.floor() as i64).max(1)
}

/// The height, in pixels of its size, of the built-in font that draws what `face` lacks.
fn fallback_px(face: &Face) -> f32 {
    face.ascent.saturating_add(face.descent).clamp(1, 512) as f32
}

/// Width and line height of `t` in `face`, in its pixels; a character it lacks is measured in the built-in font.
pub fn pf2_size(face: &Face, f: &mut Fonts, t: &str) -> (u32, u32) {
    let mut w = 0f32;
    for ch in t.chars() {
        w += match face.glyph(ch as u32) {
            Some(g) => g.advance as f32,
            None => f.width(false, fallback_px(face), ch.encode_utf8(&mut [0; 4])),
        };
    }
    (w.max(0.0).ceil() as u32, face.height().max(0) as u32)
}

/// `t` in `face`, each of its pixels `k`×`k`, from `x` on the baseline `y`, inside `area`; a character it lacks in
/// the built-in font at the same height.
pub fn pf2_text(c: &mut Canvas, f: &mut Fonts, face: &Face, k: i64, area: Area, x: i64, y: i64, color: u32, t: &str) {
    let clip =
        Px::new(area.x as i64, area.y as i64, area.w as i64, area.h as i64).and(Px::new(0, 0, c.w as i64, c.h as i64));
    let mut pen = x;
    for ch in t.chars() {
        let Some(g) = face.glyph(ch as u32) else {
            let size = fallback_px(face) * k as f32;
            pen += f.text_in(c, area, false, size, pen as f32, y as f32, color, ch.encode_utf8(&mut [0; 4])).round()
                as i64;
            continue;
        };
        let top = y - (i64::from(g.y) + g.h as i64) * k;
        let left = pen + i64::from(g.x) * k;
        pen += i64::from(g.advance) * k;
        if Px::new(left, top, g.w as i64 * k, g.h as i64 * k).and(clip).empty() {
            continue;
        }
        for gy in 0..g.h {
            for gx in 0..g.w {
                let b = Px::new(left + gx as i64 * k, top + gy as i64 * k, k, k).and(clip);
                if g.on(gx, gy) && !b.empty() {
                    for py in b.y0..b.y1 {
                        c.px[py as usize * c.w + b.x0 as usize..py as usize * c.w + b.x1 as usize]
                            .fill(color & 0xff_ffff);
                    }
                }
            }
        }
    }
}

/// A premultiplied picture with its top left at (x, y), inside `clip`.
pub(crate) fn blit(c: &mut Canvas, s: &Sprite, x: i64, y: i64, clip: Px) {
    let b = Px::new(x, y, s.w as i64, s.h as i64).and(clip).and(Px::new(0, 0, c.w as i64, c.h as i64));
    if b.empty() {
        return;
    }
    let w = c.w;
    for py in b.y0..b.y1 {
        let from = (py - y) as usize * s.w + (b.x0 - x) as usize;
        let src = &s.px[from..from + b.w() as usize];
        let dst = &mut c.px[py as usize * w + b.x0 as usize..][..b.w() as usize];
        for (d, &p) in dst.iter_mut().zip(src) {
            let a = p >> 24;
            if a == 255 {
                *d = p & 0xff_ffff;
            } else if a > 0 {
                let ch = |sh: u32| ((p >> sh) & 0xff) + (((*d >> sh) & 0xff) * (255 - a) + 127) / 255;
                *d = ch(16).min(255) << 16 | ch(8).min(255) << 8 | ch(0).min(255);
            }
        }
    }
}

/// Pictures and plain boxes on a canvas whose theme pixels are `s` of its pixels; glyph fills from the font of
/// `faces` that BURG's graphics font name picks, read when a fill first needs it.
pub struct Pics<'a> {
    pub c: &'a mut Canvas,
    pub images: &'a mut Images,
    pub s: f32,
    pub faces: Option<&'a Faces>,
}

impl Pics<'_> {
    fn canvas(&self) -> Px {
        Px::new(0, 0, self.c.w as i64, self.c.h as i64)
    }

    /// `b` filled with `color`, inside `clip`; a native colour may have 255 less its alpha in its top byte.
    pub fn fill(&mut self, b: Px, clip: Px, color: u32) {
        let b = b.and(clip).and(self.canvas());
        if b.empty() {
            return;
        }
        if color >> 24 != 0 {
            let c = Rgba { rgb: color & 0xff_ffff, a: 255 - (color >> 24) as u8 };
            return paint::rounded(self.c, b, [b.x0 as f32, b.y0 as f32, b.w() as f32, b.h() as f32], 0.0, None, c);
        }
        let w = self.c.w;
        for y in b.y0 as usize..b.y1 as usize {
            self.c.px[y * w + b.x0 as usize..y * w + b.x1 as usize].fill(color & 0xff_ffff);
        }
    }

    /// A picture drawn whole with its top left at (x, y), inside `clip`.
    pub fn sprite(&mut self, s: &Sprite, x: i64, y: i64, clip: Px) {
        blit(self.c, s, x, y, clip);
    }

    /// The picture at `p` (`n` its own size, repeated `rep` times) scaled to the box `to`, inside `clip`. A box
    /// larger than the screen is scaled only where it is seen.
    fn put(&mut self, p: &Path, n: (u32, u32), rep: (usize, usize), to: Px, clip: Px) {
        let seen = to.and(clip).and(self.canvas());
        if seen.empty() {
            return;
        }
        let (sw, sh) = (n.0 as usize * rep.0, n.1 as usize * rep.1);
        let (tw, th) = (to.w(), to.h());
        let screen = (self.c.w as i64).saturating_mul(self.c.h as i64);
        let (part, at, size) = if tw.saturating_mul(th) <= screen {
            ([0, 0, sw, sh], (to.x0, to.y0), (tw as usize, th as usize))
        } else {
            let sx = |v: i64| ((v - to.x0) as f64 * sw as f64 / tw as f64).clamp(0.0, sw as f64);
            let sy = |v: i64| ((v - to.y0) as f64 * sh as f64 / th as f64).clamp(0.0, sh as f64);
            let (x0, y0) = (sx(seen.x0).floor() as usize, sy(seen.y0).floor() as usize);
            let (x1, y1) = (sx(seen.x1).ceil() as usize, sy(seen.y1).ceil() as usize);
            let part = [x0, y0, x1.saturating_sub(x0).max(1), y1.saturating_sub(y0).max(1)];
            (part, (seen.x0, seen.y0), (seen.w() as usize, seen.h() as usize))
        };
        if let Some(s) = self.images.scaled((p.to_path_buf(), rep, part, size)) {
            blit(self.c, s, at.0, at.1, clip);
        }
    }

    /// The glyph of `code` in `color` tiled over `to` from its top left, inside `clip`; false when no font has it.
    fn glyphs(&mut self, code: u32, color: u32, to: Px, clip: Px) -> bool {
        let key = (code, color, self.s.to_bits());
        if !self.images.glyphs.contains_key(&key) {
            if self.images.glyphs.len() >= GLYPHS_KEPT {
                self.images.glyphs.clear();
            }
            let face = self.faces.and_then(|f| f.find(pf2::DEFAULT));
            self.images.glyphs.insert(key, glyph_tile(face, code, color, self.s).map(Rc::new));
        }
        let Some(t) = self.images.glyphs.get(&key).cloned().flatten() else { return false };
        let seen = clip.and(to).and(self.canvas());
        let (w, h) = (t.w as i64, t.h as i64);
        let first = |from: i64, at: i64, t: i64| from + (at - from).max(0) / t * t;
        let mut y = first(to.y0, seen.y0, h);
        while !seen.empty() && y < seen.y1 {
            let mut x = first(to.x0, seen.x0, w);
            while x < seen.x1 {
                blit(self.c, &t, x, y, seen);
                x += w;
            }
            y += h;
        }
        true
    }

    /// A bitmap value in the box `to`, inside `clip`: scaled as its scale field says, else its colour where the
    /// file does not load and a fill is given.
    pub fn bitmap(&mut self, b: &Bitmap, to: Px, clip: Px) {
        let clip = clip.and(to);
        let Some((p, n)) = b.path().and_then(|p| Some((p.to_path_buf(), self.images.size(p)?))) else {
            // A glyph no font has is drawn as its colour alone; without a colour a glyph fill is nothing.
            match (b.fill, b.color) {
                (Some(0), c) => self.fill(to, clip, c.unwrap_or(0)),
                (Some(code), Some(c)) if !self.glyphs(code, c, to, clip) => self.fill(to, clip, c),
                _ => {}
            }
            return;
        };
        let s = f64::from(self.s);
        let (nw, nh) = (f64::from(n.0), f64::from(n.1));
        let (tw, th) = (to.w() as f64, to.h() as f64);
        // A box of size (w, h) in the middle of `to`.
        let middle = |w: f64, h: f64| {
            let (w, h) = (w.round() as i64, h.round() as i64);
            Px::new(to.x0 + (to.w() - w) / 2, to.y0 + (to.h() - h) / 2, w, h)
        };
        match b.scale {
            Scale::Stretch => self.put(&p, n, (1, 1), to, clip),
            Scale::Center => self.put(&p, n, (1, 1), middle(nw * s, nh * s), clip),
            Scale::MinFit | Scale::MaxFit => {
                let k = if b.scale == Scale::MinFit { (tw / nw).min(th / nh) } else { (tw / nw).max(th / nh) };
                if let Some(c) = b.color.filter(|_| b.scale == Scale::MinFit) {
                    self.fill(to, clip, c);
                }
                self.put(&p, n, (1, 1), middle(nw * k, nh * k), clip);
            }
            Scale::Tiling => {
                let (w, h) = ((nw * s).round().max(1.0) as i64, (nh * s).round().max(1.0) as i64);
                // Small tiles are repeated into one larger first, for fewer of them.
                let rep = |t: i64| (TILE_MIN as i64 / t + 1).clamp(1, TILE_MIN as i64) as usize;
                let (rx, ry) = (rep(w), rep(h));
                let (w, h) = (w * rx as i64, h * ry as i64);
                let seen = clip.and(self.canvas());
                if seen.empty() {
                    return;
                }
                let first = |from: i64, at: i64, t: i64| from + (at - from).max(0) / t * t;
                let mut y = first(to.y0, seen.y0, h);
                while y < seen.y1 {
                    let mut x = first(to.x0, seen.x0, w);
                    while x < seen.x1 {
                        self.put(&p, n, (rx, ry), Px::new(x, y, w, h), clip);
                        x += w;
                    }
                    y += h;
                }
            }
        }
    }
}

/// What drawing a tree needs besides the pictures: the fonts, the style sheet, where the files are, and how much
/// of the countdown has gone (0 to 1).
pub struct Draw<'a> {
    pub p: Pics<'a>,
    pub f: &'a mut Fonts,
    pub faces: &'a Faces,
    pub sheet: Sheet<'a>,
    pub themes_root: &'a Path,
    pub done: f32,
}

impl Draw<'_> {
    /// The tree from `n` (at `path` below the screen) in pre-order: each node that is shown, by its kind, inside
    /// its ancestors' areas. Subtrees at `skip` are left out, and so is the screen's background with `bare`.
    pub fn tree(&mut self, n: &Node, path: &mut Vec<usize>, skip: &[Vec<usize>], bare: bool) {
        if !n.laid.visible || skip.iter().any(|p| p == path) {
            return;
        }
        let fade = self.opacity(n);
        if fade.is_some_and(|k| k <= 0.0) {
            return;
        }
        // A see-through subtree is drawn over what is under it, then mixed with that.
        let under = match fade {
            Some(k) if self.p.images.fading < FADES_MAX => {
                let a = self.area(n).area(self.p.c.w, self.p.c.h);
                let mut buf = self.p.images.pool.pop().unwrap_or_default();
                buf.clear();
                for y in a.y..a.y + a.h {
                    buf.extend_from_slice(&self.p.c.px[y * self.p.c.w + a.x..][..a.w]);
                }
                self.p.images.fading += 1;
                Some((k, a, buf))
            }
            _ => None,
        };
        if !(bare && n.laid.kind == Some(Kind::Screen)) {
            self.node(n);
            self.own(n, path);
        }
        for (i, c) in n.children.iter().enumerate() {
            path.push(i);
            self.tree(c, path, skip, bare);
            path.pop();
        }
        if let Some((k, a, buf)) = under {
            paint::fade(self.p.c, a, &buf, k);
            self.p.images.fading -= 1;
            if self.p.images.pool.len() < FADES_MAX {
                self.p.images.pool.push(buf);
            }
        }
    }

    /// A native node's `opacity` below 1.
    fn opacity(&self, n: &Node) -> Option<f32> {
        if self.sheet.dialect != Dialect::Native {
            return None;
        }
        let k = self.sheet.get_state(n, "opacity").and_then(number)?;
        Some(k.clamp(0.0, 1.0)).filter(|&k| k < 1.0)
    }

    /// The picture of the source the node at `path` names, in the middle of its box ([`super::source`]).
    fn own(&mut self, n: &Node, path: &[usize]) {
        if self.sheet.dialect != Dialect::Native || n.laid.kind != Some(Kind::Image) {
            return;
        }
        let Some(sp) = self.p.images.own.iter().find(|o| o.0 == path).map(|o| o.1.clone()) else { return };
        let o = px(n.laid.outer, self.p.s);
        let clip = px(n.laid.clip, self.p.s).and(o);
        blit(self.p.c, &sp, o.x0 + (o.w() - sp.w as i64) / 2, o.y0 + (o.h() - sp.h as i64) / 2, clip);
    }

    /// A native colour property of the node for its selection state; `None` when it is not set or draws nothing.
    fn rgba(&self, n: &Node, key: &str) -> Option<Rgba> {
        self.sheet.get_state(n, key).and_then(|v| self.sheet.rgba(v)).filter(|c| c.a > 0)
    }

    /// Screen pixels a theme pixel of the node's own sizes (line, corner, shadow, font) is: smaller in a grid that
    /// shrinks its cells.
    fn ink(&self, n: &Node) -> f32 {
        self.p.s * if n.laid.shrink > 0.0 { n.laid.shrink } else { 1.0 }
    }

    /// A native node's `radius` in screen pixels for its box `b`: a size, or `full`.
    fn radius(&self, n: &Node, b: Px) -> f32 {
        let Some(v) = self.sheet.get_state(n, "radius") else { return 0.0 };
        if v.trim() == "full" {
            return b.w().min(b.h()) as f32 / 2.0;
        }
        native_size(v, 0, Axis::H).max(0) as f32 * self.ink(n)
    }

    /// A native panel's shadow in screen pixels, and the box it may fall in: past its parents' areas, as long as some
    /// of the panel shows.
    fn shadow_of(&self, n: &Node) -> Option<(paint::Shadow, Px)> {
        if self.sheet.dialect != Dialect::Native || n.laid.kind != Some(Kind::Panel) {
            return None;
        }
        let sh = self.sheet.get_state(n, "shadow").and_then(paint::shadow)?;
        let (s, k) = (self.p.s, self.ink(n));
        let sh = paint::Shadow { x: sh.x * k, y: sh.y * k, blur: sh.blur * k, spread: sh.spread * k, ..sh };
        let b = px(n.laid.border_rect(), s);
        let g = sh.spread.max(0.0) + sh.blur.ceil() + 1.0;
        let e = |v: f32| v.round() as i64;
        let reach =
            Px { x0: b.x0 + e(sh.x - g), y0: b.y0 + e(sh.y - g), x1: b.x1 + e(sh.x + g), y1: b.y1 + e(sh.y + g) };
        if b.and(px(n.laid.clip, s)).empty() {
            return None;
        }
        Some((sh, reach.and(self.p.canvas())))
    }

    /// Where the tree from `n` draws: its shown nodes' boxes and shadows, inside their ancestors' areas.
    pub fn area(&self, n: &Node) -> Px {
        if !n.laid.visible {
            return Px::default();
        }
        let own = px(n.laid.outer, self.p.s).and(px(n.laid.clip, self.p.s)).and(self.p.canvas());
        let own = match self.shadow_of(n) {
            Some((_, reach)) => own.or(reach.and(self.p.canvas())),
            None => own,
        };
        n.children.iter().fold(own, |a, c| a.or(self.area(c)))
    }

    /// One node, without its children.
    pub fn node(&mut self, n: &Node) {
        let l = &n.laid;
        let (outer, clip) = (px(l.outer, self.p.s), px(l.clip, self.p.s).and(px(l.outer, self.p.s)));
        let native = self.sheet.dialect == Dialect::Native;
        self.p.images.vector.set(native);
        if native && let Some((sh, reach)) = self.shadow_of(n) {
            let (b, r) = (px(l.border_rect(), self.p.s), self.radius(n, px(l.border_rect(), self.p.s)));
            paint::shadow_box(self.p.c, &mut self.p.images.paint, reach, b, r, &sh);
        }
        if clip.empty() && l.kind != Some(Kind::Screen) {
            return;
        }
        match l.kind {
            Some(Kind::Screen) => {
                let filled = fill_of(&mut self.p, &self.sheet, n, outer, outer, 0.0);
                let fill = if filled { None } else { Some(0) };
                if let Some(b) = bitmap_of(&self.sheet, n, "background", fill, self.themes_root) {
                    self.p.bitmap(&b, outer, outer);
                }
            }
            Some(Kind::Panel) if native => {
                let b = px(l.border_rect(), self.p.s);
                let r = self.radius(n, b);
                fill_of(&mut self.p, &self.sheet, n, b, clip, r);
                self.panel(n, l, clip);
                let line = self.sheet.get_state(n, "stroke_width").map(|v| native_size(v, 0, Axis::H));
                let line = line.unwrap_or(0).clamp(0, STROKE_MAX) as f32 * self.ink(n);
                if let Some(c) = self.rgba(n, "stroke").filter(|_| line > 0.0) {
                    let f = [b.x0 as f32, b.y0 as f32, b.w() as f32, b.h() as f32];
                    paint::rounded(self.p.c, clip, f, r, Some(line), c);
                }
            }
            Some(Kind::Panel) => self.panel(n, l, clip),
            Some(Kind::Image) => {
                if let Some(b) = bitmap_of(&self.sheet, n, "image", None, self.themes_root)
                    && super::source::of(&self.sheet, n).is_none()
                {
                    self.p.bitmap(&b, outer, clip);
                }
            }
            Some(Kind::Text) => self.text(n, outer, clip),
            Some(Kind::Progressbar) if native && self.sheet.get(n, "image").is_none() => self.bar(n, outer, clip),
            Some(Kind::Progressbar) => self.progressbar(n, outer, clip),
            Some(Kind::CircularProgress) if native && self.sheet.get(n, "style") == Some("arc") => {
                self.arc(n, outer, clip)
            }
            Some(Kind::CircularProgress) => self.circle(n, outer, clip),
            Some(Kind::Edit | Kind::Password | Kind::Term) | None => {}
        }
    }

    fn panel(&mut self, n: &Node, l: &Laid, clip: Px) {
        let s = self.p.s;
        let (border, frame) = (px(l.border_rect(), s), px(l.frame_rect(), s));
        let color = match self.sheet.dialect {
            Dialect::Burg => color_of(&self.sheet, n, "border_color"),
            Dialect::Native => self.rgba(n, "border_color").map(|c| u32::from(255 - c.a) << 24 | c.rgb),
        };
        if let Some(c) = color
            && border != frame
        {
            let (b, f) = (border, frame);
            self.p.fill(Px { y1: f.y0, ..b }, clip, c);
            self.p.fill(Px { y0: f.y1, ..b }, clip, c);
            self.p.fill(Px { x1: f.x0, y0: f.y0, y1: f.y1, ..b }, clip, c);
            self.p.fill(Px { x0: f.x1, y0: f.y0, y1: f.y1, ..b }, clip, c);
        }
        let (fr, d) = (l.frame_rect(), l.frame);
        let r = |x: i32, y: i32, w: i32, h: i32| px(Rect { x, y, w: w.max(0), h: h.max(0) }, s);
        let (x0, y0, xr, yb) = (fr.x, fr.y, fr.right().saturating_sub(d.r), fr.bottom().saturating_sub(d.b));
        let (xl, yt) = (fr.x.saturating_add(d.l), fr.y.saturating_add(d.t));
        let (mw, mh) = (xr.saturating_sub(xl), yb.saturating_sub(yt));
        let pieces = [
            ("background", r(xl, yt, mw, mh)),
            ("top_left", r(x0, y0, d.l, d.t)),
            ("top", r(xl, y0, mw, d.t)),
            ("top_right", r(xr, y0, d.r, d.t)),
            ("left", r(x0, yt, d.l, mh)),
            ("right", r(xr, yt, d.r, mh)),
            ("bottom_left", r(x0, yb, d.l, d.b)),
            ("bottom", r(xl, yb, mw, d.b)),
            ("bottom_right", r(xr, yb, d.r, d.b)),
        ];
        for (key, to) in pieces {
            if let Some(b) = bitmap_of(&self.sheet, n, key, None, self.themes_root) {
                self.p.bitmap(&b, to, clip);
            }
        }
    }

    fn text(&mut self, n: &Node, outer: Px, clip: Px) {
        let sheet = self.sheet;
        let t = sheet.get(n, "gfx_text").or_else(|| sheet.get(n, "text")).unwrap_or("");
        if sheet.dialect == Dialect::Native {
            return self.native_text(n, outer, clip, shown(t));
        }
        self.text_at(n, outer.x0, outer.y0, clip, shown(t));
    }

    /// A native text: its font (PF2 by name, else Inter's weight and size), its colour with alpha, in rows wrapped
    /// to its box or cut with `…`, each aligned in the box.
    fn native_text(&mut self, n: &Node, outer: Px, clip: Px, t: &str) {
        // A box is laid out at the theme's size and drawn scaled: its text may come out a pixel or two wider.
        const SLACK: f32 = 2.0;
        let Some(color) = self.rgba(n, "color") else { return };
        let st = TextStyle::of(&self.sheet, n);
        let t = st.shown(t);
        let faces = self.faces;
        let name = self.sheet.get_state(n, "font").unwrap_or(pf2::DEFAULT);
        let run = Run::new(faces.find(name), native_font(name), st.tracking, self.ink(n));
        // Set in the part of its box that shows: a name wider than its cell is cut there.
        let shows = Px { y0: outer.y0, y1: outer.y1, ..clip };
        let max = shows.w() as f32;
        let rows = {
            let f = RefCell::new(&mut *self.f);
            let width = |r: &str| run.width(&mut f.borrow_mut(), r);
            if st.wrap > 1 {
                super::dialog::wrap(&t, max.max(1.0) as u32, st.wrap, &|r| width(r).ceil() as u32)
            } else if st.ellipsis && width(&t) > max + SLACK {
                vec![fit(&t, max, &width)]
            } else {
                vec![t.into_owned()]
            }
        };
        let (ascent, line) = run.line(self.f);
        for (i, r) in rows.iter().enumerate() {
            let w = run.width(self.f, r);
            let x = shows.x0 as f32 + [0.0, (max - w) / 2.0, max - w][st.align as usize];
            run.draw(self.p.c, self.f, x, outer.y0 as f32 + ascent + line * i as f32, color, clip, r);
        }
    }

    /// `t` in the node's font and colour, its line's top left at (x, y), inside `clip`.
    fn text_at(&mut self, n: &Node, x: i64, y: i64, clip: Px, t: &str) {
        let color = color_of(&self.sheet, n, "color").unwrap_or(0);
        let area = clip.area(self.p.c.w, self.p.c.h);
        if let Some(face) = self.faces.find(self.sheet.get(n, "font").unwrap_or(pf2::DEFAULT)) {
            let k = pf2_factor(self.p.s);
            let y = y + i64::from(face.ascent) * k;
            return pf2_text(self.p.c, self.f, face, k, area, x, y, color, t);
        }
        let font = font_of(&self.sheet, n);
        let size = font.px as f32 * self.p.s;
        let (ascent, _) = self.f.line(font.bold, size);
        self.f.text_in(self.p.c, area, font.bold, size, x as f32, y as f32 + ascent, color, t);
    }

    /// In screen pixels: how wide `t` is in the node's font, its ascent and the height of its line.
    fn measure(&mut self, n: &Node, t: &str) -> (i64, i64, i64) {
        if let Some(face) = self.faces.find(self.sheet.get(n, "font").unwrap_or(pf2::DEFAULT)) {
            let k = pf2_factor(self.p.s);
            let (w, h) = pf2_size(face, self.f, t);
            return (i64::from(w) * k, i64::from(face.ascent.max(0)) * k, i64::from(h) * k);
        }
        let font = font_of(&self.sheet, n);
        let size = font.px as f32 * self.p.s;
        let (ascent, line) = self.f.line(font.bold, size);
        (self.f.width(font.bold, size, t).ceil() as i64, ascent.ceil() as i64, line.ceil() as i64)
    }

    /// What is typed, in an edit or password widget as BURG shows it (menu/ext/widget.c `edit_scroll_x`,
    /// gfx_region.c's cursor): the text scrolled to keep the caret in view, the caret a bar under the character it
    /// is on; a passphrase as one `*` a character.
    pub fn typed(&mut self, n: &Node, typed: Typed) {
        let l = &n.laid;
        if !l.visible {
            return;
        }
        let (inner, clip) = (px(l.inner, self.p.s), px(l.clip, self.p.s).and(px(l.outer, self.p.s)));
        let clip = clip.and(inner);
        if clip.empty() {
            return;
        }
        let stars;
        let one;
        let (lines, at): (&[String], (usize, usize)) = match typed {
            Typed::Line(t, at) => {
                one = [t.to_string()];
                (&one, (0, at))
            }
            Typed::Lines(ls, at) => (ls, at),
            Typed::Stars(count) => {
                stars = ["*".repeat(count.min(TYPED_MAX))];
                (&stars, (0, count.min(TYPED_MAX)))
            }
        };
        let line = lines.get(at.0).map_or("", String::as_str);
        let cut = line.char_indices().nth(at.1).map_or(line.len(), |c| c.0);
        let (caret_x, ascent, lh) = self.measure(n, &line[..cut]);
        let lh = lh.max(1);
        let under = line[cut..].chars().next().map_or(String::from("m"), String::from);
        let under = if matches!(typed, Typed::Stars(_)) { String::from("*") } else { under };
        let (cw, _, _) = self.measure(n, &under);
        // Across: the caret stays where it is while it is in view, else goes to the middle.
        let room = inner.w();
        let dx = if caret_x <= room - cw { 0 } else { caret_x - (room / 2).min(caret_x) };
        // Down: the same by lines.
        let rows = (inner.h() / lh).max(1) as usize;
        let first = if at.0 < rows { 0 } else { at.0 - rows / 2 };
        for (i, t) in lines.iter().enumerate().skip(first).take(rows + 1) {
            let y = inner.y0 + (i - first) as i64 * lh;
            self.text_at(n, inner.x0 - dx, y, clip, t);
        }
        if ascent < lh {
            let color = color_of(&self.sheet, n, "color").unwrap_or(0);
            let h = ((2.0 * self.p.s).round() as i64).max(1).min(lh - ascent);
            let y = inner.y0 + (at.0 - first) as i64 * lh + ascent;
            self.p.fill(Px::new(inner.x0 - dx + caret_x, y, cw.max(1), h), clip, color);
        }
    }

    fn progressbar(&mut self, n: &Node, outer: Px, clip: Px) {
        let full = Px {
            x1: outer.x0 + (outer.w() as f32 * n.run.part.unwrap_or(self.done).clamp(0.0, 1.0)).round() as i64,
            ..outer
        };
        if let Some(v) = self.sheet.get(n, "image") {
            let [fg, bg] = [false, true].map(|bg| self.sheet.bitmap(pick(v, bg), None, self.themes_root));
            self.p.bitmap(&bg, outer, clip);
            self.p.bitmap(&fg, outer, clip.and(full));
        } else if let Some(v) = self.sheet.get(n, "color") {
            let (fg, bg) = (self.sheet.color(pick(v, false)), self.sheet.color(pick(v, true)));
            if let Some(c) = bg {
                self.p.fill(outer, clip, c);
            }
            if let Some(c) = fg {
                self.p.fill(full, clip, c);
            }
        }
    }

    /// A native bar: its `track` (else the selected half of its `color`), then the part done in its colour, both
    /// with corners of its `radius`; for an installer bar that moves (bound to `bar.part`), or with `moving = yes`, a
    /// quarter of it going across and back by the bar's clock.
    fn bar(&mut self, n: &Node, outer: Px, clip: Px) {
        let v = self.sheet.get_held(n, "color");
        let fg = v.and_then(|v| self.sheet.rgba(pick(v, false))).filter(|c| c.a > 0);
        let bg = self.rgba(n, "track");
        let bg = bg.or_else(|| v.filter(|v| v.contains(':')).and_then(|v| self.sheet.rgba(pick(v, true))));
        let r = self.radius(n, outer);
        let f = [outer.x0 as f32, outer.y0 as f32, outer.w() as f32, outer.h() as f32];
        if let Some(bg) = bg {
            paint::rounded(self.p.c, clip, f, r, None, bg);
        }
        let moving = n.run.clock.is_some() || self.sheet.get_state(n, "moving") == Some("yes");
        let (from, to) = if moving {
            crate::look::moving(n.run.clock.unwrap_or(0.0))
        } else {
            (0.0, n.run.part.unwrap_or(self.done).clamp(0.0, 1.0))
        };
        if let Some(fg) = fg.filter(|_| to > from) {
            let w = ((to - from) * f[2]).max(2.0 * r).min(f[2]);
            paint::rounded(self.p.c, clip, [f[0] + from * f[2], f[1], w, f[3]], r, None, fg);
        }
    }

    /// A native countdown ring (`style = arc`): its `track` all round, and what is left of it in its `color`, from
    /// the top clockwise, `stroke_width` wide.
    fn arc(&mut self, n: &Node, outer: Px, clip: Px) {
        let line = self.sheet.get_state(n, "stroke_width").map_or(4, |v| native_size(v, 0, Axis::H));
        let line = line.clamp(0, STROKE_MAX) as f32 * self.ink(n);
        let r = (outer.w().min(outer.h()) as f32 - line) / 2.0;
        if r <= 0.0 || line <= 0.0 {
            return;
        }
        let (cx, cy) = (outer.x0 as f32 + outer.w() as f32 / 2.0, outer.y0 as f32 + outer.h() as f32 / 2.0);
        if let Some(c) = self.rgba(n, "track") {
            paint::arc(self.p.c, clip, cx, cy, r, line, 1.0, c);
        }
        if let Some(c) = self.rgba(n, "color") {
            paint::arc(self.p.c, clip, cx, cy, r, line, 1.0 - n.run.part.unwrap_or(self.done).clamp(0.0, 1.0), c);
        }
    }

    fn circle(&mut self, n: &Node, outer: Px, clip: Px) {
        let sheet = self.sheet;
        let bitmap = |key| bitmap_of(&sheet, n, key, None, self.themes_root);
        let (bg, tick) = (bitmap("background"), bitmap("tick"));
        let s = f64::from(self.p.s);
        let size = |b: &Option<Bitmap>| {
            let n = b.as_ref().and_then(|b| b.path()).and_then(|p| self.p.images.size(p)).unwrap_or((0, 0));
            ((f64::from(n.0) * s).round() as i64, (f64::from(n.1) * s).round() as i64)
        };
        let (bs, ts) = (size(&bg), size(&tick));
        let (cx, cy) = (outer.x0 + outer.w() / 2, outer.y0 + outer.h() / 2);
        if let Some(b) = &bg {
            self.p.bitmap(b, Px::new(cx - bs.0 / 2, cy - bs.1 / 2, bs.0, bs.1), clip);
        }
        let Some(tick) = tick else { return };
        let count = sheet.get(n, "num_ticks").map_or(24, int).clamp(1, 100);
        let start = sheet.get(n, "start_angle").map_or(0, int).clamp(-3600, 3600) as f64;
        let dir = if sheet.get(n, "clockwise").is_some() { -1.0 } else { 1.0 };
        let r = ((outer.w() - ts.0) / 2).min((outer.h() - ts.1) / 2).max(0) as f64;
        let shown = (f64::from(n.run.part.unwrap_or(self.done).clamp(0.0, 1.0)) * count as f64).floor() as i64;
        for i in 0..shown {
            let a = (start + dir * i as f64 * 360.0 / count as f64).to_radians();
            let (x, y) = (cx as f64 + r * a.cos(), cy as f64 - r * a.sin());
            let at = Px::new(x.round() as i64 - ts.0 / 2, y.round() as i64 - ts.1 / 2, ts.0, ts.1);
            self.p.bitmap(&tick, at, clip);
        }
    }
}

/// The screen's background of a theme on a new canvas `w`×`h`: its `background` bitmap, black where it draws
/// nothing.
pub fn background(
    screen: &Node,
    sheet: Sheet,
    themes_root: &Path,
    faces: Option<&Faces>,
    w: usize,
    h: usize,
) -> Canvas {
    let mut c = Canvas::new(w, h);
    let mut images = Images::default();
    images.vector.set(sheet.dialect == Dialect::Native);
    let mut p = Pics { c: &mut c, images: &mut images, s: sheet.scale(h), faces };
    let all = Px::new(0, 0, w as i64, h as i64);
    let fill = if fill_of(&mut p, &sheet, screen, all, all, 0.0) { None } else { Some(0) };
    if let Some(b) = bitmap_of(&sheet, screen, "background", fill, themes_root) {
        p.bitmap(&b, all, all);
    }
    c
}

/// A native node's `fill` (darker at the corners by its `vignette`) in the box `b` with corners of radius `r`,
/// inside `clip`; whether it has one. A screen's is drawn at once, a panel's gradient kept for its size.
fn fill_of(p: &mut Pics, sheet: &Sheet, n: &Node, b: Px, clip: Px, r: f32) -> bool {
    if sheet.dialect != Dialect::Native {
        return false;
    }
    let Some(f) = sheet.get_state(n, "fill").and_then(paint::fill) else { return false };
    let v = sheet.get_state(n, "vignette").and_then(number).map_or(0.0, |v| v.clamp(0.0, 1.0));
    match n.laid.kind {
        Some(Kind::Screen) => paint::fill_direct(p.c, clip, b, r, &f, v),
        _ => paint::fill_box(p.c, &mut p.images.paint, clip, b, r, &f, v),
    }
    true
}

/// The most rows a native text wraps into, the most space it puts between its letters and the widest line a
/// native stroke or ring has, in theme pixels; the largest font size drawn, in screen pixels.
pub const WRAP_MAX: usize = 8;
pub const TRACKING_MAX: f32 = 100.0;
const STROKE_MAX: i32 = 128;
const FONT_DRAWN_MAX: f32 = 1024.0;
/// See-through subtrees inside each other at most; deeper ones are drawn opaque.
const FADES_MAX: usize = 2;

/// How a native text is set: `align` (left, center, right), `wrap` (rows at most), `ellipsis` (`end`, or `none`),
/// `tracking` (theme pixels between letters), `transform` (`upper`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextStyle {
    pub align: u8,
    pub wrap: usize,
    pub ellipsis: bool,
    pub tracking: f32,
    pub upper: bool,
}

impl TextStyle {
    pub fn of(sheet: &Sheet, n: &Node) -> TextStyle {
        let get = |k: &str| sheet.get_state(n, k);
        TextStyle {
            align: match get("align") {
                Some("center") => 1,
                Some("right") => 2,
                _ => 0,
            },
            wrap: get("wrap").map_or(1, |v| int(v).clamp(1, WRAP_MAX as i64) as usize),
            ellipsis: get("ellipsis") != Some("none"),
            tracking: get("tracking").and_then(number).map_or(0.0, |t| t.clamp(-TRACKING_MAX, TRACKING_MAX)),
            upper: get("transform") == Some("upper"),
        }
    }

    /// `t` as it is drawn.
    pub fn shown<'t>(&self, t: &'t str) -> std::borrow::Cow<'t, str> {
        match self.upper {
            true => std::borrow::Cow::Owned(shown(&t.to_uppercase()).to_string()),
            false => std::borrow::Cow::Borrowed(t),
        }
    }
}

/// `t` cut with `…` to fit `max`.
fn fit(t: &str, max: f32, width: &dyn Fn(&str) -> f32) -> String {
    let mut out = t.to_string();
    while !out.is_empty() && width(&format!("{}…", out.trim_end())) > max {
        out.pop();
    }
    format!("{}…", out.trim_end())
}

/// A line of native text in a PF2 face or psboot's Inter, its letters `tracking` theme pixels apart, at scale `s`.
struct Run<'f> {
    face: Option<&'f Face>,
    font: NativeFont,
    track: f32,
    s: f32,
}

impl<'f> Run<'f> {
    fn new(face: Option<&'f Face>, font: NativeFont, tracking: f32, s: f32) -> Run<'f> {
        Run { face, font, track: tracking * s, s }
    }

    fn size(&self) -> f32 {
        (self.font.px * self.s).min(FONT_DRAWN_MAX)
    }

    fn width(&self, f: &mut Fonts, t: &str) -> f32 {
        let gaps = self.track * t.chars().count() as f32;
        match self.face {
            Some(face) => pf2_size(face, f, t).0 as f32 * pf2_factor(self.s) as f32 + gaps,
            None => f.width(self.font.bold, self.size(), t) + gaps,
        }
    }

    /// How far a line rises above its baseline, and how high it is.
    fn line(&self, f: &Fonts) -> (f32, f32) {
        match self.face {
            Some(face) => {
                let k = pf2_factor(self.s) as f32;
                (face.ascent.max(0) as f32 * k, face.height().max(0) as f32 * k)
            }
            None => f.line(self.font.bold, self.size()),
        }
    }

    /// `t` from `x` on the baseline `y`, inside `clip`; a PF2 face's opaque.
    #[allow(clippy::too_many_arguments)]
    fn draw(&self, c: &mut Canvas, f: &mut Fonts, x: f32, y: f32, color: Rgba, clip: Px, t: &str) {
        let area = clip.area(c.w, c.h);
        let mut pen = x;
        let pieces: Box<dyn Iterator<Item = &str>> = if self.track == 0.0 {
            Box::new(std::iter::once(t))
        } else {
            Box::new(t.char_indices().map(|(i, ch)| &t[i..i + ch.len_utf8()]))
        };
        for piece in pieces {
            match self.face {
                Some(face) => {
                    let k = pf2_factor(self.s);
                    pf2_text(c, f, face, k, area, pen.round() as i64, y.round() as i64, color.rgb, piece);
                    pen += pf2_size(face, f, piece).0 as f32 * k as f32;
                }
                None => {
                    let a = f32::from(color.a) / 255.0;
                    pen += f.text_alpha(c, area, self.font.bold, self.size(), pen, y, color.rgb, a, piece);
                }
            }
            pen += self.track;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::layout::{Env, layout};
    use crate::tree::node::tests::{put, scratch};
    use crate::tree::value::File;

    /// An opaque `w`×`h` PNG, each pixel `px(x, y)`.
    fn png(w: u32, h: u32, px: impl Fn(u32, u32) -> u32) -> Vec<u8> {
        let mut out = vec![];
        let mut e = png::Encoder::new(&mut out, w, h);
        e.set_color(png::ColorType::Rgba);
        let mut wr = e.write_header().unwrap();
        let data: Vec<u8> = (0..w * h)
            .flat_map(|i| {
                let [_, r, g, b] = px(i % w, i / w).to_be_bytes();
                [r, g, b, 255]
            })
            .collect();
        wr.write_image_data(&data).unwrap();
        drop(wr);
        out
    }

    fn file(dir: &Path, name: &str, b: &[u8]) -> PathBuf {
        let p = dir.join(name);
        fs::write(&p, b).unwrap();
        p
    }

    fn bitmap(p: &Path, scale: Scale, color: Option<u32>, fill: Option<u32>) -> Bitmap {
        Bitmap { file: File::Found(p.to_path_buf()), scale, color, fill }
    }

    /// `b` drawn into `to` on a black 40×40 canvas at scale `s`.
    fn drawn(b: &Bitmap, to: Px, s: f32) -> Canvas {
        let (mut c, mut images) = (Canvas::new(40, 40), Images::default());
        let all = Px::new(0, 0, 40, 40);
        Pics { c: &mut c, images: &mut images, s, faces: None }.bitmap(b, to, all);
        c
    }

    /// The box of the pixels that are not black.
    fn lit(c: &Canvas) -> Px {
        let mut b = Px::default();
        for (i, &p) in c.px.iter().enumerate() {
            if p != 0 {
                let (x, y) = ((i % c.w) as i64, (i / c.w) as i64);
                b = b.or(Px::new(x, y, 1, 1));
            }
        }
        b
    }

    #[test]
    fn scales() {
        assert_eq!((scale(720), scale(1080), scale(2160)), (1.0, 1.0, 2.0));
        assert_eq!(shown(&"é".repeat(300)).chars().count(), TEXT_MAX);
        assert_eq!(px(Rect { x: 3, y: 4, w: 5, h: 6 }, 1.5), Px { x0: 5, y0: 6, x1: 12, y1: 15 });
    }

    #[test]
    fn bitmaps_scale_as_they_say() {
        let dir = scratch("bitmaps");
        let red = file(&dir, "red.png", &png(4, 2, |_, _| 0xff0000));
        let to = Px::new(10, 10, 20, 20);
        // Stretched over the box and nothing else.
        let c = drawn(&bitmap(&red, Scale::Stretch, None, None), to, 1.0);
        assert_eq!(lit(&c), to);
        assert!(c.px[15 * 40 + 15] == 0xff0000);
        // At its own size times the scale, in the middle.
        assert_eq!(lit(&drawn(&bitmap(&red, Scale::Center, None, None), to, 2.0)), Px::new(16, 18, 8, 4));
        // Fitted inside, the rest in its colour; or covering the box, cut at its edges.
        let c = drawn(&bitmap(&red, Scale::MinFit, Some(0x0000ff), None), to, 1.0);
        assert_eq!((lit(&c), c.px[11 * 40 + 20], c.px[20 * 40 + 20]), (to, 0x0000ff, 0xff0000));
        let c = drawn(&bitmap(&red, Scale::MaxFit, Some(0x0000ff), None), to, 1.0);
        assert!(lit(&c) == to && c.px[11 * 40 + 11] == 0xff0000);
        // Tiled from the box's corner.
        let check = file(&dir, "check.png", &png(2, 2, |x, y| if (x + y) % 2 == 0 { 0xffffff } else { 0x00ff00 }));
        let c = drawn(&bitmap(&check, Scale::Tiling, None, None), to, 1.0);
        assert_eq!(lit(&c), to);
        for (x, y) in [(10, 10), (11, 11), (29, 29), (20, 12)] {
            assert_eq!(c.px[y * 40 + x], 0xffffff, "{x},{y}");
        }
        assert_eq!(c.px[10 * 40 + 11], 0x00ff00);
    }

    #[test]
    fn a_missing_picture_is_its_colour_or_nothing() {
        let gone = Path::new("/nonexistent/psboot/x.png");
        let to = Px::new(10, 10, 5, 5);
        let c = drawn(&bitmap(gone, Scale::Stretch, Some(0x123456), Some(0)), to, 1.0);
        assert!(lit(&c) == to && c.px[12 * 40 + 12] == 0x123456);
        // A solid fill with no colour is black; a glyph with no colour or no fill at all draws nothing.
        let mut c = Canvas::new(40, 40);
        c.px.fill(7);
        let mut images = Images::default();
        let all = Px::new(0, 0, 40, 40);
        let mut p = Pics { c: &mut c, images: &mut images, s: 1.0, faces: None };
        p.bitmap(&bitmap(gone, Scale::Stretch, None, Some(0)), to, all);
        p.bitmap(&bitmap(gone, Scale::Stretch, None, Some(0x2588)), Px::new(0, 0, 5, 5), all);
        p.bitmap(&bitmap(gone, Scale::Stretch, Some(1), None), Px::new(30, 30, 5, 5), all);
        assert_eq!(c.px.iter().filter(|&&p| p == 0).count(), 25);
        assert_eq!(c.px.iter().filter(|&&p| p == 7).count(), 1600 - 25);
    }

    #[test]
    fn glyph_fills_tile_the_graphics_fonts_glyph() {
        use crate::tree::pf2::tests::{draft, write};
        // A 2×2 dot in a cell of 4 across (its advance) and 4 down (ascent 3 + descent 1), one in from the left
        // and its bottom on the baseline.
        let font = write("Unifont Regular 16", "Unifont", false, 4, 3, 1, &[draft(0x2591, &["##", "##"], 1, 0, 4)]);
        let faces = Faces::new(vec![font]);
        let gone = Path::new("/nonexistent/psboot/x.png");
        let fill = |code, s: f32, faces: Option<&Faces>| {
            let (mut c, mut images) = (Canvas::new(40, 40), Images::default());
            let all = Px::new(0, 0, 40, 40);
            let b = bitmap(gone, Scale::Stretch, Some(0x00ff00), Some(code));
            Pics { c: &mut c, images: &mut images, s, faces }.bitmap(&b, Px::new(2, 2, 10, 6), all);
            c
        };
        let c = fill(0x2591, 1.0, Some(&faces));
        let on: Vec<(usize, usize)> = (0..1600).filter(|&i| c.px[i] != 0).map(|i| (i % 40, i / 40)).collect();
        let mut want: Vec<(usize, usize)> = [3, 4, 7, 8, 11]
            .iter()
            .flat_map(|&x| [3, 4].map(move |y| (x, y)))
            .chain([3, 4, 7, 8, 11].map(|x| (x, 7)))
            .collect();
        want.sort_by_key(|&(x, y)| (y, x));
        assert_eq!(on, want);
        assert!(on.iter().all(|&(x, y)| c.px[y * 40 + x] == 0x00ff00));
        // Twice as large at scale 2, from the same corner: one dot of 4×4 fits in the box.
        let c = fill(0x2591, 2.0, Some(&faces));
        assert_eq!(lit(&c), Px::new(4, 4, 4, 4));
        // Without the graphics font, the built-in font's glyph at the cell's height; a character no font has is
        // its colour.
        let c = fill('#' as u32, 1.0, None);
        let lit_px = c.px.iter().filter(|&&p| p != 0).count();
        assert!(lit_px > 0 && lit_px < 60 && lit(&c).and(Px::new(2, 2, 10, 6)) == lit(&c));
        let c = fill(0xe000, 1.0, Some(&faces));
        assert_eq!(lit(&c), Px::new(2, 2, 10, 6));
    }

    #[test]
    fn bad_pictures_and_huge_boxes() {
        let dir = scratch("bad");
        let jpeg = fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/burg/themes/plain/back.jpg")).unwrap();
        assert_eq!(icons::picture_size(&jpeg), Some((640, 360)));
        let s = icons::picture(&jpeg).unwrap();
        assert_eq!((s.w, s.h, s.px.len()), (640, 360, 640 * 360));
        // Cut short, garbage or empty: no picture, no panic.
        for (i, b) in
            [&jpeg[..jpeg.len() / 2], &jpeg[..40], &[0xff, 0xd8, 0xff, 0, 1, 2][..], b"\x89PNG\r\n\x1a\nxx", b""]
                .into_iter()
                .enumerate()
        {
            let _ = icons::picture(b);
            let p = file(&dir, &format!("{i}.jpg"), b);
            let c = drawn(&bitmap(&p, Scale::Stretch, None, None), Px::new(0, 0, 40, 40), 1.0);
            assert!(c.px.len() == 1600);
        }
        assert_eq!(icons::picture_size(&[0xff, 0xd8, 0xff]), None);
        // A box of millions of pixels a side scales only the part seen.
        let red = file(&dir, "red.png", &png(3, 3, |x, _| [0xff0000, 0x00ff00, 0x0000ff][x as usize]));
        let huge = Px::new(-1 << 30, -1 << 30, 1 << 31, 1 << 31);
        let c = drawn(&bitmap(&red, Scale::Stretch, None, None), huge, 1.0);
        assert!(c.px.iter().all(|&p| p == 0x00ff00));
        for scale in [Scale::Center, Scale::MinFit, Scale::MaxFit, Scale::Tiling] {
            let _ = drawn(&bitmap(&red, scale, None, None), huge, 1.0);
            let _ = drawn(&bitmap(&red, scale, None, None), Px::new(5, 5, 0, 0), 1.0);
        }
    }

    #[test]
    fn tga_pictures_by_their_name() {
        let dir = scratch("tga");
        let b = crate::tree::tga::tests::rgba_2x2(0x20);
        let (tga, upper) = (file(&dir, "a.tga", &b), file(&dir, "a.TGA", &b));
        let images = Images::default();
        assert_eq!((images.size(&tga), images.size(&upper)), (Some((2, 2)), None));
        let c = drawn(&bitmap(&tga, Scale::Stretch, None, None), Px::new(0, 0, 4, 4), 1.0);
        assert_eq!([c.px[0], c.px[3], c.px[3 * 40]], [0xff0000, 0x00ff00, 0x0000ff]);
    }

    /// A theme of a nine-piece panel and a bar, laid out at 100×100 and drawn with `done` gone.
    fn panel_and_bar(done: f32) -> Canvas {
        let dir = scratch("panel");
        fs::create_dir_all(dir.join("t")).unwrap();
        for (name, rgb) in [("c", 0xff0000), ("e", 0x00ff00), ("m", 0x0000ff)] {
            file(&dir, &format!("t/{name}.png"), &png(2, 2, |_, _| rgb));
        }
        put(
            &dir,
            "t/theme",
            r##"screen {
                panel {
                    attach_left = 10/1
                    attach_top = 10/1
                    width = 40/1
                    height = 40/1
                    top_left = "$$/c.png"
                    top = "$$/e.png"
                    top_right = "$$/c.png"
                    left = "$$/e.png"
                    background = "$$/m.png"
                    right = "$$/e.png"
                    bottom_left = "$$/c.png"
                    bottom = "$$/e.png"
                    bottom_right = "$$/c.png"
                }
                progressbar {
                    attach_left = 0/1
                    attach_top = 80/1
                    width = 100/1
                    height = 10/1
                    color = "#ffffff:#808080"
                }
            }"##,
        );
        let (mut root, warnings) = super::super::node::load(&dir, &super::super::theme_files(&dir, "t"));
        assert!(warnings.is_empty(), "{warnings:?}");
        let images = Images::default();
        let sizes = |p: &Path| images.size(p);
        let text = |_: &str, _: &str| (0, 0);
        let screen = root.children.iter_mut().find(|n| n.name == "screen").unwrap();
        {
            let sheet_root = Node::default();
            let env = Env { sheet: Sheet::new(&sheet_root), themes_root: &dir, image_size: &sizes, text_size: &text };
            layout(screen, &env, 100, 100);
        }
        let screen = screen.clone();
        let (mut c, mut images, mut f) = (Canvas::new(100, 100), Images::default(), Fonts::new());
        let sheet_root = Node::default();
        let mut d = Draw {
            p: Pics { c: &mut c, images: &mut images, s: 1.0, faces: None },
            f: &mut f,
            faces: &Faces::default(),
            sheet: Sheet::new(&sheet_root),
            themes_root: &dir,
            done,
        };
        d.tree(&screen, &mut vec![], &[], false);
        c
    }

    #[test]
    fn pf2_text_is_drawn_as_it_is_measured() {
        let face = Face::parse(pf2::tests::small("T Regular 3", "T", false, 3)).unwrap();
        let mut f = Fonts::new();
        // A 4, B 4, space 3, and C from the built-in font at the font's height (ascent 3 + descent 1).
        let c_w = f.width(false, 4.0, "C");
        assert_eq!(pf2_size(&face, &mut f, "AB "), (11, 5));
        assert_eq!(pf2_size(&face, &mut f, "AB C"), ((11.0 + c_w).ceil() as u32, 5));
        assert_eq!((pf2_factor(1.0), pf2_factor(1.33), pf2_factor(2.0), pf2_factor(2.9)), (1, 1, 2, 2));
        // At twice the size: A's 3×3 bits from the pen, its bottom on the baseline; B's 2×2 lifted by one and
        // moved right by one.
        let mut c = Canvas::new(40, 20);
        let all = c.all();
        pf2_text(&mut c, &mut f, &face, 2, all, 2, 10, 0xffffff, "AB");
        let at = |x: usize, y: usize| c.px[y * 40 + x] != 0;
        assert!(at(2, 4) && at(7, 9) && !at(4, 6) && !at(4, 7) && at(4, 8) && !at(2, 10) && !at(1, 4));
        assert!(at(12, 4) && at(15, 7) && !at(11, 6) && !at(12, 8) && !at(16, 6));
        assert_eq!(lit(&c), Px { x0: 2, y0: 4, x1: 16, y1: 10 });
        // Cut to the area.
        let mut c = Canvas::new(40, 20);
        pf2_text(&mut c, &mut f, &face, 2, Area { x: 0, y: 0, w: 5, h: 20 }, 2, 10, 0xffffff, "AB");
        assert_eq!(lit(&c), Px { x0: 2, y0: 4, x1: 5, y1: 10 });
    }

    #[test]
    fn nine_pieces_and_a_bar() {
        let c = panel_and_bar(0.25);
        let at = |x: usize, y: usize| c.px[y * 100 + x];
        // Corners, edges and middle at the sizes of their pictures.
        assert_eq!(
            [at(10, 10), at(11, 11), at(48, 49), at(12, 10), at(10, 30), at(49, 30), at(30, 30)],
            [0xff0000, 0xff0000, 0xff0000, 0x00ff00, 0x00ff00, 0x00ff00, 0x0000ff]
        );
        assert_eq!((at(9, 9), at(50, 50)), (0, 0));
        // A quarter of the bar is done.
        assert_eq!(
            (at(0, 85), at(24, 85), at(25, 85), at(99, 85), at(50, 79)),
            (0xffffff, 0xffffff, 0x808080, 0x808080, 0)
        );
    }
}
