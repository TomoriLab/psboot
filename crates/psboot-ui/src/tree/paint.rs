//! A native tree's paint: fills of a colour with alpha or a gradient, rounded and stroked boxes, soft shadows and
//! arcs, on psboot's canvas inside a clip. Gradients and shadows are made once per size as pictures and kept.
use super::draw::Px;
use super::value::{Rgba, native_color, number};
use crate::gfx::Canvas;
use crate::icons::Sprite;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

/// The most colours of a gradient.
pub const STOPS_MAX: usize = 3;
/// The largest blur and spread of a shadow, and how far it may be moved, in theme pixels.
pub const BLUR_MAX: f32 = 128.0;
pub const SPREAD_MAX: f32 = 128.0;
pub const OFFSET_MAX: f32 = 1024.0;
/// The most pixels of one kept picture, of all of them, and how many are kept.
const SPRITE_MAX: i64 = 8 << 20;
const KEPT_MAX: usize = 24 << 20;
const KEPT_COUNT: usize = 256;
/// Functions inside a value's arguments at most.
const DEPTH_MAX: usize = 8;

/// A `fill` value.
#[derive(Clone, Debug, PartialEq)]
pub enum Fill {
    Color(Rgba),
    /// `linear(deg, c1, c2[, c3])`: as CSS, 180 is from top to bottom.
    Linear(f32, Vec<Rgba>),
    /// `radial(c1, c2)`: from the middle out to the corners.
    Radial(Rgba, Rgba),
}

/// `args` split at its commas outside parentheses; `None` when they do not pair or nest too deep.
fn split_args(args: &str) -> Option<Vec<&str>> {
    let (mut out, mut depth, mut from) = (vec![], 0usize, 0);
    for (i, b) in args.bytes().enumerate() {
        match b {
            b'(' => {
                depth += 1;
                if depth > DEPTH_MAX {
                    return None;
                }
            }
            b')' => depth = depth.checked_sub(1)?,
            b',' if depth == 0 => {
                out.push(&args[from..i]);
                from = i + 1;
            }
            _ => {}
        }
    }
    (depth == 0).then(|| {
        out.push(&args[from..]);
        out
    })
}

/// A `fill` value: a colour, `linear(deg, c1, c2[, c3])` or `radial(c1, c2)`; `None` for anything else.
pub fn fill(v: &str) -> Option<Fill> {
    let v = v.trim();
    let call = |name: &str| v.strip_prefix(name).and_then(|a| a.strip_prefix('(')).and_then(|a| a.strip_suffix(')'));
    if let Some(args) = call("linear") {
        let a = split_args(args)?;
        let deg = number(a.first()?)?;
        let stops: Option<Vec<Rgba>> = a[1..].iter().map(|c| native_color(c)).collect();
        let stops = stops?;
        return (2..=STOPS_MAX).contains(&stops.len()).then(|| Fill::Linear(deg.rem_euclid(360.0), stops));
    }
    if let Some(args) = call("radial") {
        return match split_args(args)?.as_slice() {
            [a, b] => Some(Fill::Radial(native_color(a)?, native_color(b)?)),
            _ => None,
        };
    }
    native_color(v).map(Fill::Color)
}

/// A `shadow` value, in theme pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    pub x: f32,
    pub y: f32,
    pub blur: f32,
    pub spread: f32,
    pub color: Rgba,
}

/// `"x y blur spread colour"`, e.g. `"0 12 32 0 #00000073"`; the colour may hold spaces.
pub fn shadow(v: &str) -> Option<Shadow> {
    let mut rest = v.trim_start();
    let mut n = [0f32; 4];
    for k in &mut n {
        let end = rest.find(char::is_whitespace)?;
        *k = number(&rest[..end])?;
        rest = rest[end..].trim_start();
    }
    let color = native_color(rest)?;
    let c = |v: f32, m: f32| v.clamp(-m, m);
    Some(Shadow {
        x: c(n[0], OFFSET_MAX),
        y: c(n[1], OFFSET_MAX),
        blur: n[2].clamp(0.0, BLUR_MAX),
        spread: c(n[3], SPREAD_MAX),
        color,
    })
}

/// Pictures made for paint, by what they are, kept between frames.
#[derive(Default)]
pub struct Kept {
    made: HashMap<u64, Option<Rc<Sprite>>>,
    px: usize,
}

impl Kept {
    pub fn get(&mut self, key: u64, make: impl FnOnce() -> Option<Sprite>) -> Option<Rc<Sprite>> {
        match self.kept(key) {
            Some(s) => s,
            None => self.keep(key, make()),
        }
    }

    /// What is kept for `key`: `None` when nothing is, `Some(None)` when nothing could be made.
    pub fn kept(&self, key: u64) -> Option<Option<Rc<Sprite>>> {
        self.made.get(&key).cloned()
    }

    pub fn keep(&mut self, key: u64, s: Option<Sprite>) -> Option<Rc<Sprite>> {
        let s = s.map(Rc::new);
        let n = s.as_ref().map_or(0, |s| s.px.len());
        if self.made.len() >= KEPT_COUNT || self.px.saturating_add(n) > KEPT_MAX {
            self.made.clear();
            self.px = 0;
        }
        self.px += n;
        self.made.insert(key, s.clone());
        s
    }
}

pub fn key(what: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    what.hash(&mut h);
    h.finish()
}

/// `a` (0 to 1) of `rgb` over the pixel at `i`.
fn over(c: &mut Canvas, i: usize, rgb: u32, a: f32) {
    if a <= 0.0 {
        return;
    }
    let d = c.px[i];
    let ch = |sh: u32| {
        let (d, s) = (((d >> sh) & 0xff) as f32, ((rgb >> sh) & 0xff) as f32);
        ((d + (s - d) * a.min(1.0)).round() as u32) << sh
    };
    c.px[i] = ch(16) | ch(8) | ch(0);
}

/// How far the middle of pixel (px, py) is outside a box from (x, y), `w`×`h`, with corners of radius `r`;
/// negative inside it.
fn outside(x: f32, y: f32, w: f32, h: f32, r: f32, px: i64, py: i64) -> f32 {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let qx = (px as f32 + 0.5 - x - w / 2.0).abs() - (w / 2.0 - r);
    let qy = (py as f32 + 0.5 - y - h / 2.0).abs() - (h / 2.0 - r);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

/// How much of pixel (px, py) the box covers, its edge smoothed over a pixel; with `line`, its edge `line` wide
/// inside it.
pub fn cover(x: f32, y: f32, w: f32, h: f32, r: f32, line: Option<f32>, px: i64, py: i64) -> f32 {
    let d = outside(x, y, w, h, r, px, py);
    let d = line.map_or(d, |l| (d + l / 2.0).abs() - l / 2.0);
    (0.5 - d).clamp(0.0, 1.0)
}

/// The box `b` (in screen pixels, fractional) with corners of radius `r`, or its edge `line` wide inside it, in
/// `color`, inside `clip`.
pub fn rounded(c: &mut Canvas, clip: Px, b: [f32; 4], r: f32, line: Option<f32>, color: Rgba) {
    let [x, y, w, h] = b;
    if color.a == 0 || w <= 0.0 || h <= 0.0 {
        return;
    }
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let seen = Px { x0: x.floor() as i64, y0: y.floor() as i64, x1: (x + w).ceil() as i64, y1: (y + h).ceil() as i64 }
        .and(clip)
        .and(Px { x0: 0, y0: 0, x1: c.w as i64, y1: c.h as i64 });
    let a = f32::from(color.a) / 255.0;
    // Away from the corners and edges a filled box covers its pixels wholly.
    let (ix0, ix1) = ((x + r.max(1.0)).ceil() as i64, (x + w - r.max(1.0)).floor() as i64);
    let (iy0, iy1) = ((y + r.max(1.0)).ceil() as i64, (y + h - r.max(1.0)).floor() as i64);
    // A wholly covered pixel's channels, by what they were, as [`over`] makes them.
    let whole_px: [[u32; 256]; 3] = [16, 8, 0].map(|sh| {
        let s = ((color.rgb >> sh) & 0xff) as f32;
        std::array::from_fn(|d| ((d as f32 + (s - d as f32) * a.min(1.0)).round() as u32) << sh)
    });
    // Between the corners, so are all but the outermost pixels.
    let (jx0, jx1) = ((x + 1.0).ceil() as i64, (x + w - 1.0).floor() as i64);
    let (jy0, jy1) = ((y + 1.0).ceil() as i64, (y + h - 1.0).floor() as i64);
    // An edge `line` wide leaves the pixels further than that and the corners from every side alone.
    let m = r.max(line.unwrap_or(0.0)) + 1.0;
    let (ex0, ex1) = ((x + m).ceil() as i64, (x + w - m).floor() as i64 - 1);
    let (ey0, ey1) = ((y + m).ceil() as i64, (y + h - m).floor() as i64 - 1);
    for py in seen.y0..seen.y1 {
        let row = py as usize * c.w;
        let hollow = line.is_some() && (ey0..ey1).contains(&py) && ex0 < ex1;
        for px in seen.x0..seen.x1 {
            if hollow && (ex0..ex1).contains(&px) {
                continue;
            }
            let whole = line.is_none()
                && (((ix0..ix1).contains(&px) && (jy0..jy1).contains(&py))
                    || ((jx0..jx1).contains(&px) && (iy0..iy1).contains(&py)));
            if whole {
                let d = c.px[row + px as usize];
                c.px[row + px as usize] = whole_px[0][(d >> 16 & 0xff) as usize]
                    | whole_px[1][(d >> 8 & 0xff) as usize]
                    | whole_px[2][(d & 0xff) as usize];
                continue;
            }
            over(c, row + px as usize, color.rgb, cover(x, y, w, h, r, line, px, py) * a);
        }
    }
}

/// A premultiplied pixel of `color` at `k` of its alpha.
fn premul(color: Rgba, k: f32, dither: f32) -> u32 {
    let a = (f32::from(color.a) * k).clamp(0.0, 255.0);
    let ch = |sh: u32| (((color.rgb >> sh) & 0xff) as f32 * a / 255.0 + dither).round().clamp(0.0, a.round()) as u32;
    (a.round() as u32) << 24 | ch(16) << 16 | ch(8) << 8 | ch(0)
}

/// An ordered 4×4 dither, -0.47 to 0.47 of a step.
fn bayer(x: usize, y: usize) -> f32 {
    const M: [u8; 16] = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5];
    (f32::from(M[(y & 3) * 4 + (x & 3)]) - 7.5) / 16.0
}

/// `a` to `b`, `t` of the way, alpha too.
fn lerp(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    let ch = |sh: u32| {
        let (x, y) = (((a.rgb >> sh) & 0xff) as f32, ((b.rgb >> sh) & 0xff) as f32);
        ((x + (y - x) * t).round() as u32) << sh
    };
    let alpha = f32::from(a.a) + (f32::from(b.a) - f32::from(a.a)) * t;
    Rgba { rgb: ch(16) | ch(8) | ch(0), a: alpha.round() as u8 }
}

/// A gradient fill at (x, y) of a `w`×`h` box.
fn shade(f: &Fill, x: f32, y: f32, w: f32, h: f32) -> Rgba {
    match f {
        Fill::Color(c) => *c,
        Fill::Linear(deg, stops) => {
            let (s, c) = deg.to_radians().sin_cos();
            let len = (w * s).abs() + (h * c).abs();
            let t = ((x - w / 2.0) * s - (y - h / 2.0) * c) / len.max(1e-3) + 0.5;
            let t = t.clamp(0.0, 1.0) * (stops.len() - 1) as f32;
            let i = (t.floor() as usize).min(stops.len() - 2);
            lerp(stops[i], stops[i + 1], t - i as f32)
        }
        Fill::Radial(a, b) => {
            let (rx, ry) = (w / 2.0 * std::f32::consts::SQRT_2, h / 2.0 * std::f32::consts::SQRT_2);
            let (dx, dy) = ((x - w / 2.0) / rx.max(1e-3), (y - h / 2.0) / ry.max(1e-3));
            lerp(*a, *b, (dx * dx + dy * dy).sqrt())
        }
    }
}

/// The premultiplied pixel at (x, y) of a `w`×`h` box filled with `f`, corners of radius `r`, darker towards its
/// corners by `vignette`, dithered.
fn paint_px(f: &Fill, x: usize, y: usize, w: f32, h: f32, r: f32, vignette: f32) -> u32 {
    let mut c = shade(f, x as f32 + 0.5, y as f32 + 0.5, w, h);
    if vignette > 0.0 {
        let (nx, ny) = ((x as f32 + 0.5) / w * 2.0 - 1.0, (y as f32 + 0.5) / h * 2.0 - 1.0);
        let dark = (vignette * (nx * nx + ny * ny) * 0.5).min(1.0);
        c = Rgba { rgb: lerp(Rgba { a: 255, ..c }, Rgba { rgb: 0, a: 255 }, dark).rgb, ..c };
    }
    let k = if r > 0.0 { cover(0.0, 0.0, w, h, r, None, x as i64, y as i64) } else { 1.0 };
    premul(c, k, bayer(x, y))
}

/// The fill `f` of a `w`×`h` box as a premultiplied picture ([`paint_px`]).
pub fn fill_sprite(f: &Fill, w: usize, h: usize, r: f32, vignette: f32) -> Sprite {
    let (fw, fh) = (w as f32, h as f32);
    let r = r.min(fw / 2.0).min(fh / 2.0).max(0.0);
    let px = (0..h).flat_map(|y| (0..w).map(move |x| paint_px(f, x, y, fw, fh, r, vignette))).collect();
    Sprite { w, h, px }
}

/// A premultiplied pixel over the canvas's pixel at `i`.
fn put(c: &mut Canvas, i: usize, p: u32) {
    let a = p >> 24;
    let d = c.px[i];
    let ch = |sh: u32| (((p >> sh) & 0xff) + (((d >> sh) & 0xff) * (255 - a) + 127) / 255).min(255);
    c.px[i] = ch(16) << 16 | ch(8) << 8 | ch(0);
}

/// The fill `f` of the box `b` (screen pixels), corners of radius `r`, inside `clip`, drawn at once, nothing kept:
/// for a box drawn once, as a screen's background is.
pub fn fill_direct(c: &mut Canvas, clip: Px, b: Px, r: f32, f: &Fill, vignette: f32) {
    let seen = b.and(clip).and(Px { x0: 0, y0: 0, x1: c.w as i64, y1: c.h as i64 });
    let (fw, fh) = (b.w() as f32, b.h() as f32);
    let r = r.min(fw / 2.0).min(fh / 2.0).max(0.0);
    for y in seen.y0..seen.y1 {
        for x in seen.x0..seen.x1 {
            let p = paint_px(f, (x - b.x0) as usize, (y - b.y0) as usize, fw, fh, r, vignette);
            put(c, y as usize * c.w + x as usize, p);
        }
    }
}

/// The fill `f` of the box `b` (screen pixels), corners of radius `r`, inside `clip`: a colour drawn at once, a
/// gradient made once for its size and kept in `kept`.
pub fn fill_box(c: &mut Canvas, kept: &mut Kept, clip: Px, b: Px, r: f32, f: &Fill, vignette: f32) {
    if let (Fill::Color(color), false) = (f, vignette > 0.0) {
        return rounded(c, clip, [b.x0 as f32, b.y0 as f32, b.w() as f32, b.h() as f32], r, None, *color);
    }
    if b.and(clip).empty() {
        return;
    }
    if b.w().saturating_mul(b.h()) > SPRITE_MAX {
        return fill_direct(c, clip, b, r, f, vignette);
    }
    let (w, h) = (b.w() as usize, b.h() as usize);
    let k = key(("fill", format!("{f:?}"), w, h, r.to_bits(), vignette.to_bits()));
    if let Some(s) = kept.get(k, || Some(fill_sprite(f, w, h, r, vignette))) {
        super::draw::blit(c, &s, b.x0, b.y0, clip);
    }
}

/// Where a shadow's picture goes from its box's top left: `s` in screen pixels.
fn shadow_at(s: &Shadow) -> (f32, f32) {
    let reach = s.blur.ceil();
    ((s.x - s.spread - reach).round(), (s.y - s.spread - reach).round())
}

/// The picture of the shadow `s` (screen pixels) of a box `w`×`h` with corners of radius `r`: the box grown by the
/// spread and blurred, and none of it under the box itself, as CSS draws one.
fn shadow_sprite(w: f32, h: f32, r: f32, s: &Shadow) -> Option<Sprite> {
    let (sw, sh) = (w + 2.0 * s.spread, h + 2.0 * s.spread);
    if sw <= 0.0 || sh <= 0.0 {
        return None;
    }
    let reach = s.blur.ceil();
    let (pw, ph) = ((sw + 2.0 * reach).ceil() as i64, (sh + 2.0 * reach).ceil() as i64);
    if pw.saturating_mul(ph) > SPRITE_MAX {
        return None;
    }
    let (ox, oy) = shadow_at(s);
    let sr = (r + s.spread).max(0.0);
    let sigma = (s.blur / 2.0).max(0.01);
    let mut px = Vec::with_capacity((pw * ph) as usize);
    for y in 0..ph {
        for x in 0..pw {
            let d = outside(reach, reach, sw, sh, sr, x, y);
            let k = if s.blur < 0.5 { (0.5 - d).clamp(0.0, 1.0) } else { 0.5 * (1.0 - erf(d / (sigma * 1.414))) };
            let inside = cover(0.0, 0.0, w, h, r, None, x + ox as i64, y + oy as i64);
            px.push(premul(s.color, k * (1.0 - inside), 0.0));
        }
    }
    Some(Sprite { w: pw as usize, h: ph as usize, px })
}

/// `erf`, to about 1e-4.
fn erf(x: f32) -> f32 {
    let t = 1.0 / (1.0 + 0.3275911 * x.abs());
    let p = t * (0.2548296 + t * (-0.28449672 + t * (1.4214138 + t * (-1.4531521 + t * 1.0614054))));
    (1.0 - p * (-x * x).exp()).copysign(x)
}

/// The shadow `s` (screen pixels) of the box `b` with corners of radius `r`, inside `clip`; kept by its size.
pub fn shadow_box(c: &mut Canvas, kept: &mut Kept, clip: Px, b: Px, r: f32, s: &Shadow) {
    if s.color.a == 0 || b.empty() {
        return;
    }
    let (w, h) = (b.w() as f32, b.h() as f32);
    let k = key(("shadow", b.w(), b.h(), r.to_bits(), [s.x, s.y, s.blur, s.spread].map(f32::to_bits), s.color));
    if let Some(sp) = kept.get(k, || shadow_sprite(w, h, r, s)) {
        let (ox, oy) = shadow_at(s);
        super::draw::blit(c, &sp, b.x0 + ox as i64, b.y0 + oy as i64, clip);
    }
}

/// Part of a ring round (cx, cy) of radius `r` and `line` wide, from the top clockwise, `part` of the way round,
/// inside `clip`.
pub fn arc(c: &mut Canvas, clip: Px, cx: f32, cy: f32, r: f32, line: f32, part: f32, color: Rgba) {
    if color.a == 0 || part <= 0.0 {
        return;
    }
    let o = r + line;
    let seen = Px {
        x0: (cx - o).floor() as i64,
        y0: (cy - o).floor() as i64,
        x1: (cx + o).ceil() as i64,
        y1: (cy + o).ceil() as i64,
    }
    .and(clip)
    .and(Px { x0: 0, y0: 0, x1: c.w as i64, y1: c.h as i64 });
    let a = f32::from(color.a) / 255.0;
    for py in seen.y0..seen.y1 {
        for px in seen.x0..seen.x1 {
            let (dx, dy) = (px as f32 + 0.5 - cx, py as f32 + 0.5 - cy);
            let turn = (dx.atan2(-dy) / std::f32::consts::TAU).rem_euclid(1.0);
            if turn <= part {
                let d = ((dx * dx + dy * dy).sqrt() - r).abs() - line / 2.0;
                over(c, py as usize * c.w + px as usize, color.rgb, (0.5 - d).clamp(0.0, 1.0) * a);
            }
        }
    }
}

/// `under` (what was there before) and the canvas's pixels now in `area` mixed: `k` of what is there now.
pub fn fade(c: &mut Canvas, area: crate::gfx::Area, under: &[u32], k: f32) {
    let k = k.clamp(0.0, 1.0);
    for (r, y) in (area.y..area.y + area.h).enumerate() {
        let row = &mut c.px[y * c.w + area.x..][..area.w];
        for (d, &u) in row.iter_mut().zip(&under[r * area.w..][..area.w]) {
            let ch = |sh: u32| {
                let (n, o) = (((*d >> sh) & 0xff) as f32, ((u >> sh) & 0xff) as f32);
                ((o + (n - o) * k).round() as u32) << sh
            };
            *d = ch(16) | ch(8) | ch(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgba(rgb: u32, a: u8) -> Rgba {
        Rgba { rgb, a }
    }

    #[test]
    fn fills_parse_as_css() {
        assert_eq!(fill("#ff000080"), Some(Fill::Color(rgba(0xff0000, 0x80))));
        assert_eq!(fill("linear(180, #fff, #000)"), Some(Fill::Linear(180.0, vec![rgba(0xffffff, 255), rgba(0, 255)])));
        assert_eq!(
            fill(" linear(-90, alpha(#fff, 0.5), #000, red) "),
            Some(Fill::Linear(270.0, vec![rgba(0xffffff, 128), rgba(0, 255), rgba(0xaa0000, 255)]))
        );
        assert_eq!(fill("radial(#2c313a, #0c0e11)"), Some(Fill::Radial(rgba(0x2c313a, 255), rgba(0x0c0e11, 255))));
        for bad in [
            "linear(180, #fff)",
            "linear(180, #fff, #000, #111, #222)",
            "linear(x, #fff, #000)",
            "linear(180, #fff, #000",
            "linear(180, alpha(#fff, 1)), #000)",
            "radial(#fff)",
            "radial(#fff, #000, #111)",
            "conic(#fff, #000)",
            "",
        ] {
            assert_eq!(fill(bad), None, "{bad}");
        }
        let deep = format!("linear(0, {}#fff{}, #000)", "alpha(".repeat(20), ", 1)".repeat(20));
        assert_eq!(fill(&deep), None);
    }

    #[test]
    fn shadows_parse_with_their_caps() {
        assert_eq!(
            shadow("0 12 32 0 #00000073"),
            Some(Shadow { x: 0.0, y: 12.0, blur: 32.0, spread: 0.0, color: rgba(0, 0x73) })
        );
        let s = shadow("0 0 36 4 alpha(#3d8bfd, 0.55)").unwrap();
        assert_eq!((s.spread, s.color), (4.0, rgba(0x3d8bfd, 140)));
        let s = shadow("99999 -99999 999 -999 #000").unwrap();
        assert_eq!((s.x, s.y, s.blur, s.spread), (OFFSET_MAX, -OFFSET_MAX, BLUR_MAX, -SPREAD_MAX));
        for bad in ["0 12 32 #000", "0 12 32 0", "a b c d #000", "0 0 0 0 gray", ""] {
            assert_eq!(shadow(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_translucent_rounded_box_and_its_edge() {
        let mut c = Canvas::new(20, 20);
        let all = Px { x0: 0, y0: 0, x1: 20, y1: 20 };
        rounded(&mut c, all, [2.0, 2.0, 16.0, 16.0], 6.0, None, rgba(0xffffff, 128));
        assert_eq!((c.px[10 * 20 + 10], c.px[0], c.px[2 * 20 + 2]), (0x808080, 0, 0));
        // Cut to the clip.
        let mut c = Canvas::new(20, 20);
        rounded(&mut c, Px { x0: 0, y0: 0, x1: 10, y1: 20 }, [0.0, 0.0, 20.0, 20.0], 0.0, None, rgba(0xff, 255));
        assert_eq!((c.px[5 * 20 + 9], c.px[5 * 20 + 10]), (0xff, 0));
        // Only its edge, inside it.
        let mut c = Canvas::new(20, 20);
        rounded(&mut c, all, [0.0, 0.0, 20.0, 20.0], 0.0, Some(2.0), rgba(0xff, 255));
        assert_eq!(
            (cover(0.0, 0.0, 4.0, 4.0, 0.0, None, 1, 1), cover(0.0, 0.0, 4.0, 4.0, 0.0, None, 4, 1)),
            (1.0, 0.0)
        );
        assert_eq!((c.px[10 * 20], c.px[10 * 20 + 1], c.px[10 * 20 + 2], c.px[10 * 20 + 10]), (0xff, 0xff, 0, 0));
    }

    #[test]
    fn gradients_run_as_css_says_and_are_kept() {
        let s = fill_sprite(&fill("linear(180, #000, #fff)").unwrap(), 4, 100, 0.0, 0.0);
        let at = |x: usize, y: usize| s.px[y * 4 + x] & 0xff;
        assert!(
            at(0, 0) < 4 && at(0, 99) > 251 && at(0, 50).abs_diff(128) < 4 && at(0, 10) == at(3, 10)
                || at(0, 10).abs_diff(at(3, 10)) <= 1
        );
        let s = fill_sprite(&fill("linear(90, #000, #fff)").unwrap(), 100, 2, 0.0, 0.0);
        assert!((s.px[0] & 0xff) < 4 && (s.px[99] & 0xff) > 251);
        // Round corners leave its corners clear; a radial gradient is darker away from the middle.
        let s = fill_sprite(&fill("radial(#fff, #000)").unwrap(), 40, 40, 10.0, 0.0);
        assert_eq!(s.px[0] >> 24, 0);
        assert!((s.px[20 * 40 + 20] & 0xff) > (s.px[20 * 40 + 2] & 0xff));
        let mut kept = Kept::default();
        let mut c = Canvas::new(30, 30);
        let all = Px { x0: 0, y0: 0, x1: 30, y1: 30 };
        let f = fill("linear(180, #000, #fff)").unwrap();
        fill_box(&mut c, &mut kept, all, Px { x0: 5, y0: 5, x1: 25, y1: 25 }, 0.0, &f, 0.0);
        fill_box(&mut c, &mut kept, all, Px { x0: 5, y0: 5, x1: 25, y1: 25 }, 0.0, &f, 0.0);
        assert_eq!(kept.made.len(), 1);
        assert!(c.px[24 * 30 + 10] & 0xff > 200 && c.px[4 * 30 + 10] == 0);
    }

    #[test]
    fn a_shadow_falls_outside_its_box() {
        let mut kept = Kept::default();
        let mut c = Canvas::new(60, 60);
        c.px.fill(0xffffff);
        let all = Px { x0: 0, y0: 0, x1: 60, y1: 60 };
        let b = Px { x0: 20, y0: 20, x1: 40, y1: 40 };
        shadow_box(&mut c, &mut kept, all, b, 4.0, &shadow("0 6 8 0 #000000ff").unwrap());
        // Under the box nothing; below it darker than beside it; far away nothing.
        assert_eq!((c.px[30 * 60 + 30], c.px[2 * 60 + 2]), (0xffffff, 0xffffff));
        assert!((c.px[44 * 60 + 30] & 0xff) < (c.px[30 * 60 + 44] & 0xff));
        assert!((c.px[44 * 60 + 30] & 0xff) < 0xc0);
        // Too large to make: nothing.
        let huge = Px { x0: 0, y0: 0, x1: 1 << 20, y1: 1 << 20 };
        shadow_box(&mut c, &mut kept, all, huge, 0.0, &shadow("0 0 8 0 #000").unwrap());
    }

    #[test]
    fn an_arc_from_the_top() {
        let mut c = Canvas::new(40, 40);
        let all = Px { x0: 0, y0: 0, x1: 40, y1: 40 };
        arc(&mut c, all, 20.0, 20.0, 15.0, 3.0, 0.25, rgba(0xffffff, 255));
        // The top and the right; not the bottom or the left.
        assert!(c.px[5 * 40 + 21] != 0 && c.px[19 * 40 + 35] != 0);
        assert!(c.px[35 * 40 + 20] == 0 && c.px[20 * 40 + 5] == 0);
    }
}
