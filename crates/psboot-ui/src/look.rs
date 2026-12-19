//! psboot's screens as pictures in the theme's colours: the boot menu through the theme's tree, and psboot's own
//! prompts, pages, console, entry editor and on-screen keyboard where the theme draws none.
use crate::Item;
use crate::bind::{self, Shown};
use crate::gfx::{Area, Canvas, Fonts, Rect};
use crate::icons::{self, Sprite};
use crate::menu::BarAt;
use crate::osk::{self, Osk};
use crate::pad::Profile;
use crate::theme::Theme;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex};

/// Sizes at [`crate::gfx::LINES`]: of titles, of text, of a row of it, and how high the hints' baseline is.
pub(crate) const TITLE: f32 = 34.0;
const TEXT: f32 = 24.0;
const ROW: f32 = 34.0;
const FOOT: f32 = 48.0;
/// What a field says while Caps Lock is on.
pub(crate) const CAPS: &str = "Caps Lock";
/// How wide text to read is at most.
const READING_WIDTH: f32 = 1600.0;

/// The hints' baseline.
pub(crate) fn foot(c: &Canvas) -> f32 {
    c.h as f32 - FOOT * c.scale()
}

/// Where the entries are: a box for each one on the screen.
#[derive(Default)]
pub struct Layout {
    pub cells: Vec<Option<Rect>>,
    /// The bar, to draw again alone ([`bar_again`]).
    pub bar: Option<BarPlace>,
    /// The entries are a list: Up and Down pick the one before or after.
    list: bool,
    /// A theme tree's countdown, to draw again alone.
    pub(crate) countdown: Option<crate::tree::screen::Countdown>,
    /// A BURG theme's buttons, for a click.
    pub(crate) buttons: Vec<(Rect, crate::tree::keys::Action)>,
    /// A BURG theme's tree as drawn, for the focus to move in.
    pub(crate) drawn: Option<crate::tree::screen::Drawn>,
    /// A native tree's boxes the pointer can be over, and the one it was over when drawn.
    pub(crate) hover: Vec<Rect>,
    pub(crate) hovered: Option<usize>,
    /// A native tree's installer bar, to draw again alone.
    pub(crate) tree_bar: Option<crate::tree::screen::BarDrawn>,
}

/// A bar's place: its top, and the picture under it.
pub struct BarPlace {
    top: f32,
    area: Area,
    under: Vec<u32>,
}

impl Layout {
    /// Entries in a list, in these boxes.
    pub(crate) fn listed(
        cells: Vec<Option<Rect>>,
        bar: Option<BarPlace>,
        countdown: Option<crate::tree::screen::Countdown>,
        buttons: Vec<(Rect, crate::tree::keys::Action)>,
    ) -> Layout {
        Layout { cells, list: true, bar, countdown, buttons, ..Default::default() }
    }

    /// Up and Down go by the boxes' places, as in psboot's own rows.
    pub(crate) fn by_place(&mut self) {
        self.list = false;
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<usize> {
        self.cells.iter().position(|c| c.is_some_and(|c| c.contains(x, y)))
    }

    /// The entry above or below `sel`, by the boxes' places.
    pub fn step(&self, sel: usize, down: bool) -> usize {
        if self.list {
            return if down { (sel + 1).min(self.cells.len().saturating_sub(1)) } else { sel.saturating_sub(1) };
        }
        let Some(Rect { x, y, .. }) = self.cells.get(sel).copied().flatten() else { return sel };
        let row = |c: &Option<Rect>| c.map(|c| c.y);
        let next = self.cells.iter().filter_map(row).filter(|&cy| if down { cy > y } else { cy < y });
        let Some(ny) = (if down { next.reduce(f32::min) } else { next.reduce(f32::max) }) else {
            return if down { (sel + 1).min(self.cells.len().saturating_sub(1)) } else { sel.saturating_sub(1) };
        };
        (0..self.cells.len())
            .filter(|&i| row(&self.cells[i]) == Some(ny))
            .min_by(|&a, &b| {
                let d = |i: usize| (self.cells[i].unwrap().x - x).abs();
                // Within a pixel is as near: a tree's boxes are rounded to whole pixels.
                match (d(a) - d(b)).abs() <= 1.0 {
                    true => std::cmp::Ordering::Equal,
                    false => d(a).total_cmp(&d(b)),
                }
            })
            .unwrap_or(sel)
    }
}

/// The background and icon pictures made for one size, kept between frames.
#[derive(Default)]
pub struct Cache {
    /// The pad there is, for its buttons in the hints.
    pub pad: Option<Profile>,
    pub(crate) bg: Option<Arc<Canvas>>,
    /// Each item's icon, by its look's name, its size and whether it is grey.
    got: Vec<Option<Got>>,
    /// A pad's buttons that are shapes, by name, size and colour.
    buttons: HashMap<(String, usize, u32), Option<Sprite>>,
    /// Caps Lock is on, for a field to say so.
    pub caps: bool,
    /// Where the hints drawn last are, each by its place among those asked for.
    pub hints: Vec<(usize, Rect)>,
    /// The mark on what is not to be trusted, and its size.
    warning: Option<(usize, Option<Sprite>)>,
    /// A theme tree's pictures, and its list's scroll for so many entries.
    pub(crate) images: crate::tree::draw::Images,
    pub(crate) scroll: (usize, i32),
    /// A theme tree's popup's scroll, and the node its focus is on when not on an item.
    pub(crate) popup_scroll: (usize, i32),
    pub(crate) focus: Option<Vec<usize>>,
    /// The countdown's whole seconds left, and where the pointer is, for a native tree.
    pub(crate) seconds: Option<u64>,
    pub(crate) pointer: Option<(f32, f32)>,
}

/// An item's icon, and what it was made for.
struct Got {
    name: String,
    size: usize,
    off: bool,
    icon: Option<Sprite>,
}

impl Cache {
    pub(crate) fn icon(&mut self, i: usize, it: &Item, t: &Theme, size: usize) -> Option<&Sprite> {
        if self.got.len() <= i {
            self.got.resize_with(i + 1, || None);
        }
        if self.got[i].as_ref().is_none_or(|g| (&g.name[..], g.size, g.off) != (&it.look.name[..], size, it.off)) {
            let mut icon = t.entry_icon(&it.look, t.text).and_then(|b| icons::decode(&b, size));
            if let Some(sp) = icon.as_mut().filter(|_| it.off) {
                icons::grey(sp);
            }
            self.got[i] = Some(Got { name: it.look.name.clone(), size, off: it.off, icon });
        }
        self.got[i].as_ref().and_then(|g| g.icon.as_ref())
    }

    fn button(&mut self, name: &str, size: usize, color: u32) -> Option<&Sprite> {
        let made = || icons::decode(button_svg(name, color)?.as_bytes(), size);
        self.buttons.entry((name.to_string(), size, color)).or_insert_with(made).as_ref()
    }

    pub(crate) fn warning(&mut self, t: &Theme, size: usize) -> Option<&Sprite> {
        if self.warning.as_ref().is_none_or(|w| w.0 != size) {
            self.warning = Some((size, t.icon(&["warning".into()]).and_then(|b| icons::decode(&b, size))));
        }
        self.warning.as_ref().and_then(|w| w.1.as_ref())
    }

    /// The theme's background on `c`.
    pub(crate) fn background(&mut self, c: &mut Canvas, t: &Theme) {
        if self.bg.as_ref().is_none_or(|b| (b.w, b.h) != (c.w, c.h)) {
            self.bg = Some(background(c.w, c.h, t));
        }
        c.px.copy_from_slice(&self.bg.as_ref().unwrap().px);
    }
}

/// The theme's background at a size. The last one made is kept from screen to screen: at 4K it is most of
/// what a new screen takes to draw.
fn background(w: usize, h: usize, t: &Theme) -> Arc<Canvas> {
    type Of = (usize, usize, u32, u32, u32, Option<u64>);
    static LAST: Mutex<Option<(Of, Arc<Canvas>)>> = Mutex::new(None);
    let image = t.image.as_ref().map(|i| {
        let mut h = DefaultHasher::new();
        i.hash(&mut h);
        h.finish()
    });
    let tree = t.own.as_ref().or(t.builtin.as_ref()).map(|b| {
        let mut h = DefaultHasher::new();
        (&b.themes_root, &b.name, b.root.child("vars").map(|v| &v.props)).hash(&mut h);
        h.finish()
    });
    let image = (image.is_some() || tree.is_some()).then(|| {
        let mut h = DefaultHasher::new();
        (image, tree).hash(&mut h);
        h.finish()
    });
    let of = (w, h, t.top, t.bottom, t.vignette.to_bits(), image);
    let mut last = LAST.lock().unwrap();
    if let Some((_, b)) = last.as_ref().filter(|l| l.0 == of) {
        return b.clone();
    }
    // A theme's own tree paints the background; the built-in tree does unless theme.toml gives a picture.
    let cover = t.own.is_none().then(|| t.image.as_deref().and_then(|i| icons::cover(i, w, h))).flatten();
    let b = match (&t.own, cover, &t.builtin) {
        (Some(l), _, _) | (None, None, Some(l)) => l.background(w, h),
        (None, Some(s), _) => {
            let mut b = Canvas::new(w, h);
            b.sprite(&s, 0, 0);
            b
        }
        (None, None, None) => {
            let mut b = Canvas::new(w, h);
            b.gradient(t.top, t.bottom, t.vignette);
            b
        }
    };
    let b = Arc::new(b);
    *last = Some((of, b.clone()));
    b
}

/// The letter of an entry without an icon, and the colour it is on: its OS's.
pub(crate) fn letter_of(it: &Item) -> (char, u32) {
    let name = if it.look.name.is_empty() { &it.title } else { &it.look.name };
    let ch = name.chars().find(|c| c.is_alphanumeric()).map_or('?', |c| c.to_ascii_uppercase());
    let color = it.look.color.unwrap_or_else(|| {
        const SOFT: [u32; 6] = [0x3b6fd4, 0x8a4fd1, 0x2f9e8f, 0xc0603a, 0x5a7a2e, 0xb8457a];
        SOFT[name.bytes().fold(0usize, |a, b| a.wrapping_mul(31).wrapping_add(b as usize)) % SOFT.len()]
    });
    (ch, color)
}

/// A pad's buttons that are shapes, by what a profile calls them.
pub(crate) fn shape(name: &str) -> Option<&'static str> {
    Some(match name {
        "cross" => r#"<path d="M11 11l10 10M21 11L11 21" stroke-width="2.6"/>"#,
        "circle" => r#"<circle cx="16" cy="16" r="5.5" stroke-width="2.4"/>"#,
        "square" => r#"<rect x="11" y="11" width="10" height="10" stroke-width="2.4"/>"#,
        "triangle" => r#"<path d="M16 9.5l6.5 11h-13z" stroke-width="2.4" stroke-linejoin="round"/>"#,
        "dpad" => r#"<path d="M13 6h6v7h7v6h-7v7h-6v-7H6v-6h7z" fill="currentColor" stroke="none"/>"#,
        _ => return None,
    })
}

/// One of them as a picture in `color`.
fn button_svg(name: &str, color: u32) -> Option<String> {
    let shape = shape(name)?;
    let ring = if name == "dpad" { "" } else { r#"<circle cx="16" cy="16" r="14" stroke-width="1.8"/>"# };
    Some(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32" color="#{color:06x}"><g fill="none" stroke="#{color:06x}">{ring}{shape}</g></svg>"##
    ))
}

/// A button at `x`, its middle at `y`; how wide it is. Drawn only with `c`.
pub(crate) fn button_glyph(
    c: Option<&mut Canvas>,
    f: &mut Fonts,
    cache: &mut Cache,
    name: &str,
    x: f32,
    y: f32,
    size: f32,
    color: u32,
) -> f32 {
    if name.is_empty() {
        return 0.0;
    }
    if shape(name).is_some() {
        if let Some((c, sp)) = c.zip(cache.button(name, size as usize, color)) {
            c.sprite(sp, x.round() as i64, (y - size / 2.0).round() as i64);
        }
        return size;
    }
    // Any other name, on a pill.
    let fs = size * 0.5;
    let w = f.width(true, fs, name) + size * 0.6;
    if let Some(c) = c {
        c.outline(x, y - size * 0.4, w, size * 0.8, size * 0.4, (size * 0.06).max(1.5), color, 0.9);
        f.text(c, true, fs, x + size * 0.3, y + fs * 0.36, color, name);
    }
    w
}

/// The hints along the bottom, centred on `mid`, their baseline at `y`. Where each is, for a click on it, is kept
/// in `cache`.
pub(crate) fn hints(
    c: &mut Canvas,
    f: &mut Fonts,
    cache: &mut Cache,
    t: &Theme,
    mid: f32,
    y: f32,
    s: f32,
    hints: &[Shown],
) {
    let (size, fs, gap) = (30.0 * s, 22.0 * s, 10.0 * s);
    let pad = cache.pad.as_ref();
    let line = |(i, h)| Some((i, bind::lines(std::slice::from_ref(h), pad).pop()?));
    let hints: Vec<(usize, (String, &str, &str))> = hints.iter().enumerate().filter_map(line).collect();
    let mut draw = |mut c: Option<&mut Canvas>, f: &mut Fonts, x0: f32| {
        let (mut x, mut at) = (x0, vec![]);
        for (n, (i, (pad, key, what))) in hints.iter().enumerate() {
            if n > 0 {
                x += 40.0 * s;
            }
            let from = x;
            let g = button_glyph(c.as_deref_mut(), f, cache, pad, x, y - fs * 0.36, size, t.dim);
            x += g + if g > 0.0 { gap } else { 0.0 };
            for (text, bold) in [(*key, true), (*what, false)].into_iter().filter(|p| !p.0.is_empty()) {
                if let Some(c) = c.as_deref_mut() {
                    f.text(c, bold, fs, x, y, if bold { t.text } else { t.dim }, text);
                }
                x += f.width(bold, fs, text) + gap;
            }
            // A little more than it is drawn on: half the room to the next one, and as high as two rows of it.
            let (m, mid) = (20.0 * s - gap, y - fs * 0.36);
            at.push((*i, Rect { x: from - m, y: mid - size, w: x - gap - from + 2.0 * m, h: 2.0 * size }));
        }
        (x - gap - x0, at)
    };
    let w = draw(None, f, 0.0).0;
    cache.hints = draw(Some(c), f, mid - w / 2.0).1;
}

fn centre(c: &mut Canvas, f: &mut Fonts, bold: bool, size: f32, cx: f32, y: f32, color: u32, s: &str, max: f32) {
    let s = f.fit(bold, size, s, max);
    let w = f.width(bold, size, &s);
    f.text(c, bold, size, cx - w / 2.0, y, color, &s);
}

/// What the picked entry says of itself, when the row with its name does not hold it too: in rows under the name,
/// over the screen's width.
pub(crate) fn said(f: &mut Fonts, s: f32, w: f32, it: &Item) -> Vec<String> {
    let name = f.width(true, 28.0 * s, &it.title).min(w * 0.6);
    if it.root.is_empty() || name + f.width(false, TEXT * s, &format!("   {}", it.root)) <= w * 0.9 {
        return vec![];
    }
    words(f, false, TEXT * s, &it.root, w * 0.9, 3)
}

/// The boot menu, drawn by the theme's tree ([`Theme::menu_tree`]); the theme's background alone when it has none.
pub fn frame(
    c: &mut Canvas,
    f: &mut Fonts,
    cache: &mut Cache,
    t: &Theme,
    title: &str,
    items: &[Item],
    sel: usize,
    left: Option<f32>,
    notes: &[String],
    bar: Option<&BarAt>,
    keys: u8,
) -> Layout {
    if let Some(b) = t.menu_tree()
        && let Some(l) = crate::tree::screen::frame(c, f, cache, t, b, title, items, sel, left, notes, bar, keys)
    {
        return l;
    }
    cache.background(c, t);
    Layout::default()
}

/// How wide a bar is, of the screen's width; how much of it one that moves fills; how long it takes across.
const BAR_WIDTH: f32 = 0.5;
const MOVING: f32 = 0.25;
const ACROSS: f32 = 2.0;
/// How high a bar is with its step over it and what it says under it, to that line's baseline.
const BAR_HIGH: f32 = 98.0;

/// `b` from `top` down, under `title` when the theme draws none: its step, the bar, what it says under it, the same
/// height whatever it says.
pub(crate) fn bar(c: &mut Canvas, f: &mut Fonts, t: &Theme, title: Option<&str>, b: &BarAt, top: f32) -> BarPlace {
    let (s, w) = (c.scale(), c.w as f32);
    let top = match title {
        Some(title) => {
            centre(c, f, true, 28.0 * s, w / 2.0, top + 30.0 * s, t.text, title, w * 0.8);
            top + 50.0 * s
        }
        None => top,
    };
    // As wide as its step may be, down to under what it says.
    let (x0, y0) = ((w * 0.1) as usize, top as usize);
    let area =
        Area { x: x0, y: y0, w: c.w - 2 * x0, h: (((BAR_HIGH + 12.0) * s) as usize).min(c.h.saturating_sub(y0)) };
    let place = BarPlace { top, area, under: c.grab(area) };
    bar_parts(c, f, t, b, top);
    place
}

/// The bar alone again, over what was under it ([`Layout::bar`]); where that is.
pub fn bar_again(c: &mut Canvas, f: &mut Fonts, t: &Theme, place: &BarPlace, b: &BarAt) -> Area {
    c.restore(place.area, &place.under);
    bar_parts(c, f, t, b, place.top);
    place.area
}

fn bar_parts(c: &mut Canvas, f: &mut Fonts, t: &Theme, b: &BarAt, top: f32) {
    let s = c.scale();
    let (w, mid) = (c.w as f32 * BAR_WIDTH, c.w as f32 / 2.0);
    let (x, y, h) = (mid - w / 2.0, top + 54.0 * s, 14.0 * s);
    centre(c, f, false, TEXT * s, mid, top + 30.0 * s, t.dim, &b.bar.step, c.w as f32 * 0.8);
    c.rounded(x, y, w, h, h / 2.0, t.dim, 0.3);
    let (from, to) = match b.bar.part {
        Some(_) => (0.0, b.at.clamp(0.0, 1.0)),
        None => moving(b.at),
    };
    if to > from {
        c.rounded(x + from * w, y, ((to - from) * w).max(h), h, h / 2.0, t.text, 0.85);
    }
    centre(c, f, false, 20.0 * s, mid, top + BAR_HIGH * s, t.dim, &b.bar.says(), w);
}

/// The part of a bar that moves, `at` seconds after it began: across and back again.
pub(crate) fn moving(at: f32) -> (f32, f32) {
    let n = (at / ACROSS) % 2.0;
    let at = if n < 1.0 { n } else { 2.0 - n } * (1.0 - MOVING);
    (at, at + MOVING)
}

/// `text` in rows no wider than `max`, `most` of them, broken between words (inside one wider than a row); … at
/// the end of the last when there is more.
pub(crate) fn words(f: &mut Fonts, bold: bool, size: f32, text: &str, max: f32, most: usize) -> Vec<String> {
    let mut rows = vec![];
    for l in text.lines() {
        let mut row = String::new();
        for word in l.split_whitespace() {
            let with = if row.is_empty() { word.to_string() } else { format!("{row} {word}") };
            if f.width(bold, size, &with) <= max {
                row = with;
                continue;
            }
            if !row.is_empty() {
                rows.push(std::mem::take(&mut row));
            }
            for c in word.chars() {
                if !row.is_empty() && f.width(bold, size, &row) + f.width(bold, size, c.encode_utf8(&mut [0; 4])) > max
                {
                    rows.push(std::mem::take(&mut row));
                }
                row.push(c);
            }
        }
        rows.push(row);
    }
    if rows.len() > most {
        rows.truncate(most);
        if let Some(last) = rows.last_mut() {
            *last = f.fit(bold, size, &format!("{last}…"), max);
        }
    }
    rows
}

/// [`words`] centred on `cx`, the first row's baseline at `y`, each `step` under the one before; how many rows.
pub(crate) fn centred(
    c: &mut Canvas,
    f: &mut Fonts,
    bold: bool,
    size: f32,
    cx: f32,
    y: f32,
    step: f32,
    color: u32,
    text: &str,
    max: f32,
    most: usize,
) -> usize {
    let rows = words(f, bold, size, text, max, most);
    for (i, r) in rows.iter().enumerate() {
        let w = f.width(bold, size, r);
        f.text(c, bold, size, cx - w / 2.0, y + step * i as f32, color, r);
    }
    rows.len()
}

fn wrap(f: &mut Fonts, size: f32, text: &str, max: f32) -> Vec<String> {
    let mut rows = vec![];
    for l in text.lines() {
        let (mut row, mut w) = (String::new(), 0.0);
        for c in l.replace('\t', "    ").chars().filter(|c| !c.is_control()) {
            let a = f.width(false, size, c.encode_utf8(&mut [0; 4]));
            if w + a > max && !row.is_empty() {
                rows.push(std::mem::take(&mut row));
                w = 0.0;
            }
            row.push(c);
            w += a;
        }
        rows.push(row);
    }
    rows
}

/// `text` under `title` and `head`, from row `first` (past the end: its last page). Returns the first row
/// shown and the rows a page holds.
pub fn page(
    c: &mut Canvas,
    f: &mut Fonts,
    cache: &mut Cache,
    t: &Theme,
    title: &str,
    head: &str,
    text: &str,
    first: usize,
    keys: &[Shown],
) -> (usize, usize) {
    if let Some(st) = crate::styled::Style::of(t) {
        return crate::styled::page(c, f, cache, t, &st, title, head, text, first, keys);
    }
    let s = c.scale();
    let (w, mid) = (c.w as f32, c.w as f32 / 2.0);
    let bw = (READING_WIDTH * s).min(w * 0.9);
    cache.background(c, t);
    centre(c, f, true, TITLE * s, mid, 80.0 * s, t.text, title, bw);
    centre(c, f, true, 26.0 * s, mid, 130.0 * s, t.dim, head, bw);
    let foot = foot(c);
    hints(c, f, cache, t, mid, foot, s, keys);
    let (size, line, top) = (TEXT * s, ROW * s, 190.0 * s);
    let rows = wrap(f, size, text, bw);
    let per = (((foot - 60.0 * s - top) / line) as usize).max(1);
    let first = first.min(rows.len().saturating_sub(per));
    for (i, r) in rows.iter().skip(first).take(per).enumerate() {
        f.text(c, false, size, mid - bw / 2.0, top + line * i as f32, t.text, r);
    }
    (first, per)
}

/// As much of `s` as fits in `max` around char `at`, with … where it is cut; and `at` in it.
fn window(f: &mut Fonts, size: f32, s: &str, at: usize, max: f32) -> (String, usize) {
    if f.width(true, size, s) <= max {
        return (s.to_string(), at);
    }
    let cs: Vec<char> = s.chars().collect();
    let room = max - 2.0 * f.width(true, size, "…");
    let mut adv = |i: usize| f.width(true, size, cs[i].encode_utf8(&mut [0; 4]));
    let (mut a, mut b, mut w) = (at, at, 0.0);
    // Most of the room before the caret, the rest after; then whatever is left before it.
    for (share, right) in [(0.7, false), (1.0, true), (1.0, false)] {
        loop {
            let i = if right { b } else { a.wrapping_sub(1) };
            if i >= cs.len() || w + adv(i) > room * share {
                break;
            }
            w += adv(i);
            if right { b += 1 } else { a -= 1 }
        }
    }
    let cut = |c: bool| if c { "…" } else { "" };
    let shown = format!("{}{}{}", cut(a > 0), cs[a..b].iter().collect::<String>(), cut(b < cs.len()));
    (shown, at - a + usize::from(a > 0))
}

/// A field with the line being typed in it, `text` in bold after `label`, a caret at char `at`; `caps`: Caps Lock
/// is on, which it says at its end.
fn field(
    c: &mut Canvas,
    f: &mut Fonts,
    t: &Theme,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    label: &str,
    text: &str,
    at: usize,
    caps: bool,
) {
    let s = c.scale();
    // In parts of its height, 72 at 1080 lines when it is the one thing asked.
    let (u, mid) = (h / 72.0, y + h / 2.0);
    let (size, base) = (34.0 * u, mid + 12.0 * u);
    c.rounded(x, y, w, h, h / 2.0, t.selection, t.selection_alpha);
    c.outline(x, y, w, h, h / 2.0, 2.0 * s, t.selection, (t.selection_alpha * 2.5).min(1.0));
    let mut room = w - 60.0 * u;
    if caps {
        room -= caps_lock(c, f, t, x + w - 18.0 * u, mid, u) + 6.0 * u;
    }
    let lw = f.text(c, false, size, x + 32.0 * u, base, t.dim, label);
    let x = x + 32.0 * u + lw;
    let (shown, at) = window(f, size, text, at, room - lw);
    f.text(c, true, size, x, base, t.text, &shown);
    let before: String = shown.chars().take(at).collect();
    c.rounded(x + f.width(true, size, &before), mid - 22.0 * u, 3.0 * s, 44.0 * u, 0.0, t.text, 0.8);
}

/// "Caps Lock" in a pill that ends at `right`, its middle at `mid`, sized by `u`; how wide it is.
pub(crate) fn caps_lock(c: &mut Canvas, f: &mut Fonts, t: &Theme, right: f32, mid: f32, u: f32) -> f32 {
    let s = c.scale();
    let (fs, ph) = (20.0 * u, 36.0 * u);
    let pw = f.width(true, fs, CAPS) + ph;
    let px = right - pw;
    c.outline(px, mid - ph / 2.0, pw, ph, ph / 2.0, (1.5 * s).max(1.5), t.dim, 0.9);
    f.text(c, true, fs, px + ph / 2.0, mid + fs * 0.36, t.dim, CAPS);
    pw
}

/// The size of the console's text, and how wide its rows are.
fn console_text(c: &Canvas) -> (f32, f32) {
    let s = c.scale();
    (TEXT * s, (READING_WIDTH * s).min(c.w as f32 * 0.9))
}

/// `text` in rows as wide as the console's.
pub fn rows(c: &Canvas, f: &mut Fonts, text: &str) -> Vec<String> {
    let (size, bw) = console_text(c);
    wrap(f, size, text, bw)
}

/// The command line: `rows` up to `back` from the end, the line being typed under them, and the keyboard on
/// the screen with `osk`. Returns the rows a page holds and the keyboard's keys' boxes.
pub fn console(
    c: &mut Canvas,
    f: &mut Fonts,
    cache: &mut Cache,
    t: &Theme,
    title: &str,
    rows: &[String],
    back: usize,
    typed: Option<(&str, &str, usize)>,
    osk: Option<&Osk>,
    keys: &[Shown],
) -> (usize, Vec<Rect>) {
    if let Some(st) = crate::styled::Style::of(t) {
        return crate::styled::console(c, f, cache, t, &st, title, rows, back, typed, osk, keys);
    }
    let s = c.scale();
    let mid = c.w as f32 / 2.0;
    let (size, bw) = console_text(c);
    let x = mid - bw / 2.0;
    cache.background(c, t);
    centre(c, f, true, 30.0 * s, mid, 70.0 * s, t.text, title, bw);
    let foot = foot(c);
    hints(c, f, cache, t, mid, foot, s, keys);
    // From the bottom: the keyboard, the field over it, the rows in what is left.
    let unit = (bw / osk::WIDTH).min(64.0 * s);
    let keys_top = foot - 56.0 * s - if osk.is_some() { osk::HEIGHT as f32 * unit } else { 0.0 };
    let (h, line, top) = (56.0 * s, ROW * s, 130.0 * s);
    let y = keys_top - 20.0 * s - h;
    let per = (((y - 20.0 * s - top) / line) as usize + 1).max(1);
    let back = back.min(rows.len().saturating_sub(per));
    let shown = &rows[rows.len().saturating_sub(back + per)..rows.len() - back];
    for (i, r) in shown.iter().enumerate() {
        f.text(c, false, size, x, top + line * i as f32, t.text, r);
    }
    if back > 0 {
        let more = format!("↓ {back}");
        let mw = f.width(false, size, &more);
        f.text(c, false, size, x + bw - mw, 70.0 * s, t.dim, &more);
    }
    if let Some((prompt, text, at)) = typed {
        field(c, f, t, x, y, bw, h, prompt, text, at, cache.caps);
    }
    (per, osk.map(|o| keyboard(c, f, cache, t, o, keys_top, unit)).unwrap_or_default())
}

/// An entry's `lines`, the one with the caret (line `at.0`, char `at.1`) in a field, `note` under them and the
/// keyboard on the screen with `osk`. Returns the keyboard's keys' boxes.
pub fn entry(
    c: &mut Canvas,
    f: &mut Fonts,
    cache: &mut Cache,
    t: &Theme,
    title: &str,
    head: &str,
    lines: &[String],
    at: (usize, usize),
    note: &str,
    osk: Option<&Osk>,
    keys: &[Shown],
) -> Vec<Rect> {
    if let Some(st) = crate::styled::Style::of(t) {
        return crate::styled::entry(c, f, cache, t, &st, title, head, lines, at, note, osk, keys);
    }
    let s = c.scale();
    let mid = c.w as f32 / 2.0;
    let bw = (1500.0 * s).min(c.w as f32 * 0.9);
    let x = mid - bw / 2.0;
    cache.background(c, t);
    centre(c, f, true, TITLE * s, mid, 80.0 * s, t.text, title, bw);
    centre(c, f, false, 26.0 * s, mid, 128.0 * s, t.dim, head, bw);
    let foot = foot(c);
    hints(c, f, cache, t, mid, foot, s, keys);
    // From the bottom: the keyboard, the note over it, the lines in what is left.
    let unit = (bw / osk::WIDTH).min(64.0 * s);
    let keys_top = foot - 56.0 * s - if osk.is_some() { osk::HEIGHT as f32 * unit } else { 0.0 };
    centre(c, f, false, TEXT * s, mid, keys_top - 28.0 * s, t.dim, note, bw);
    let (h, step, top) = (56.0 * s, 66.0 * s, 170.0 * s);
    let room = (((keys_top - 70.0 * s - top) / step) as usize).max(1);
    let first = at.0.saturating_sub(room - 1).min(lines.len().saturating_sub(room));
    // As the field has its text.
    let (u, size) = (h / 72.0, 34.0 * h / 72.0);
    for (i, l) in lines.iter().enumerate().skip(first).take(room) {
        let y = top + step * (i - first) as f32;
        if i == at.0 {
            field(c, f, t, x, y, bw, h, "", l, at.1, cache.caps);
        } else {
            let l = f.fit(false, size, l, bw - 60.0 * u);
            f.text(c, false, size, x + 32.0 * u, y + h / 2.0 + 12.0 * u, t.dim, &l);
        }
    }
    osk.map(|o| keyboard(c, f, cache, t, o, keys_top, unit)).unwrap_or_default()
}

/// What is being typed (a passphrase as dots) and the keyboard on the screen with `osk`; with `typed` None, a
/// message. Returns the keyboard's keys' boxes.
pub fn prompt(
    c: &mut Canvas,
    f: &mut Fonts,
    cache: &mut Cache,
    t: &Theme,
    title: &str,
    label: &str,
    typed: Option<(&str, usize)>,
    note: &str,
    osk: Option<&Osk>,
    keys: &[Shown],
) -> Vec<Rect> {
    let s = c.scale();
    let (w, mid) = (c.w as f32, c.w as f32 / 2.0);
    let bw = (900.0 * s).min(w * 0.9);
    // Room for the keyboard under it.
    let top = if osk.is_some() { 200.0 } else { 330.0 } * s;
    cache.background(c, t);
    centre(c, f, true, TITLE * s, mid, top, t.text, title, bw);
    // What is under a row that wraps is as much lower.
    let (step, foot) = (36.0 * s, foot(c));
    let more = |rows: usize| step * rows.saturating_sub(1) as f32;
    let top = top + more(centred(c, f, false, 28.0 * s, mid, top + 70.0 * s, step, t.text, label, bw, 3));
    hints(c, f, cache, t, mid, foot, s, keys);
    let Some((typed, at)) = typed else {
        let y = top + 130.0 * s;
        let room = ((foot - 60.0 * s - y) / step) as usize + 1;
        centred(c, f, false, TEXT * s, mid, y, step, t.dim, note, bw, room);
        return vec![];
    };
    let (y, h) = (top + 110.0 * s, 72.0 * s);
    field(c, f, t, mid - bw / 2.0, y, bw, h, "", typed, at, cache.caps);
    // No more rows than leave the keyboard on the screen.
    let unit = (bw / osk::WIDTH).min(80.0 * s);
    let under = if osk.is_some() { osk::HEIGHT as f32 * unit + 52.0 * s } else { 0.0 };
    let room = ((foot - 60.0 * s - under - (y + h + 68.0 * s)) / step) as usize + 1;
    let y = y + more(centred(c, f, false, TEXT * s, mid, y + h + 68.0 * s, step, t.dim, note, bw, room.clamp(1, 3)));
    let Some(osk) = osk else { return vec![] };
    keyboard(c, f, cache, t, osk, y + h + 120.0 * s, unit)
}

/// The keyboard on the screen, its top at `y0`, a key `unit` wide. Returns its keys' boxes.
pub(crate) fn keyboard(
    c: &mut Canvas,
    f: &mut Fonts,
    cache: &mut Cache,
    t: &Theme,
    osk: &Osk,
    y0: f32,
    unit: f32,
) -> Vec<Rect> {
    let s = c.scale();
    let (x0, kh, gap) = (c.w as f32 / 2.0 - unit * osk::WIDTH / 2.0, unit * 0.86, unit * 0.12);
    let here = osk.at();
    osk.caps()
        .iter()
        .map(|k| {
            let (kx, ky, kw) = (x0 + k.x * unit + gap / 2.0, y0 + k.row as f32 * unit, k.w * unit - gap);
            let on = k.row == here.row && k.x == here.x;
            let lit = k.label == "Shift" && osk.shift;
            let alpha =
                if on { (t.selection_alpha * 3.0).min(1.0) } else { t.selection_alpha * if lit { 2.0 } else { 0.8 } };
            c.rounded(kx, ky, kw, kh, 10.0 * s, t.selection, alpha);
            if on {
                c.outline(kx, ky, kw, kh, 10.0 * s, 2.5 * s, t.text, 0.9);
            }
            let size = if k.label.chars().count() > 1 { 22.0 } else { 30.0 } * s;
            // The wide keys show their pad button too.
            let pad = &bind::name(cache.pad.as_ref(), bind::wide(k.press)).to_string();
            let (lw, gw) = (f.width(on, size, &k.label), button_glyph(None, f, cache, pad, 0.0, 0.0, kh * 0.45, t.dim));
            let lx = kx + (kw - lw - if gw > 0.0 { gw + 10.0 * s } else { 0.0 }) / 2.0;
            f.text(c, on, size, lx, ky + kh / 2.0 + size * 0.36, t.text, &k.label);
            button_glyph(Some(c), f, cache, pad, lx + lw + 10.0 * s, ky + kh / 2.0, kh * 0.45, t.dim);
            Rect { x: kx, y: ky, w: kw, h: kh }
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::input::Key;
    use psboot_core::icon::Look;
    use std::io::Write;

    #[test]
    fn rows() {
        assert_eq!((Layout::default().step(0, true), Layout::default().step(0, false)), (0, 0));
        // Nothing to show.
        let mut t = Theme::default();
        t.builtin = crate::tree::screen::Loaded::builtin(std::path::Path::new("/"), "", &[]);
        let (mut c, mut f, mut cache) = (Canvas::new(640, 480), Fonts::new(), Cache::default());
        let none = frame(&mut c, &mut f, &mut cache, &t, "psboot", &[], 0, None, &[], None, bind::BACK);
        assert_eq!((none.cells.len(), none.hit(320.0, 240.0), none.step(0, true)), (0, None, 0));
    }

    #[test]
    fn buttons() {
        let (mut c, mut f, mut cache) = (Canvas::new(200, 60), Fonts::new(), Cache::default());
        // Measured and drawn frame after frame, a shape is made once.
        for _ in 0..3 {
            assert_eq!(button_glyph(None, &mut f, &mut cache, "cross", 0.0, 0.0, 30.0, 0xffffff), 30.0);
            assert_eq!(button_glyph(Some(&mut c), &mut f, &mut cache, "cross", 4.0, 30.0, 30.0, 0xffffff), 30.0);
        }
        assert_eq!(cache.buttons.len(), 1);
        assert_eq!(c.px.iter().any(|&p| p != 0), cfg!(feature = "svg"));
        // Another size or colour is another picture; a name on a pill is none.
        button_glyph(Some(&mut c), &mut f, &mut cache, "cross", 50.0, 30.0, 20.0, 0xffffff);
        button_glyph(Some(&mut c), &mut f, &mut cache, "cross", 90.0, 30.0, 20.0, 0xa3a9b3);
        assert!(button_glyph(Some(&mut c), &mut f, &mut cache, "L1", 130.0, 30.0, 30.0, 0xffffff) > 30.0);
        assert_eq!(cache.buttons.len(), 3);
    }

    #[test]
    fn caret() {
        let mut f = Fonts::new();
        let s = "root=UUID=1234 rw quiet splash ostree=/ostree/boot.1/default/0 amdgpu.dc=1 console=tty0";
        assert_eq!(window(&mut f, 30.0, "short", 2, 900.0), ("short".into(), 2));
        for at in [0, 40, 60, s.len()] {
            let (shown, i) = window(&mut f, 30.0, s, at, 400.0);
            assert!(f.width(true, 30.0, &shown) <= 400.0, "{shown}");
            let (cut, edge) = (shown.starts_with('…'), usize::from(shown.starts_with('…')));
            assert_eq!(shown.chars().skip(edge).take(i - edge).collect::<String>(), s[at - (i - edge)..at]);
            assert_eq!(cut, at > 0);
        }
    }

    #[test]
    fn rows_of_words() {
        let mut f = Fonts::new();
        let text = "Nothing checks what comes from tftp://192.168.7.1: anyone on this network can have put it there.";
        let rows = words(&mut f, false, 24.0, text, 400.0, 9);
        assert!(rows.len() > 2 && rows.iter().all(|r| f.width(false, 24.0, r) <= 400.0), "{rows:?}");
        assert_eq!(rows.join(" "), text);
        // Its own line breaks stay; a word wider than a row is broken inside; … for what is left out.
        assert_eq!(words(&mut f, false, 24.0, "one\n\ntwo  words", 400.0, 9), ["one", "", "two words"]);
        let long = words(&mut f, false, 24.0, &"x".repeat(100), 400.0, 9);
        assert!(long.len() > 1 && long.concat() == "x".repeat(100));
        let cut = words(&mut f, false, 24.0, text, 400.0, 2);
        assert!(cut.len() == 2 && cut[1].ends_with('…') && f.width(false, 24.0, &cut[1]) <= 400.0, "{cut:?}");
        assert!(words(&mut f, false, 24.0, "", 400.0, 9).is_empty());
    }

    /// PSBOOT_UI_PPM=<file> keeps the menu's picture, to look at, and the others' beside it (<file>.console);
    /// PSBOOT_UI_THEME=<dir> draws them in that theme.
    pub(crate) fn keep(c: &Canvas, name: &str) {
        if let Some(mut p) = std::env::var_os("PSBOOT_UI_PPM") {
            p.push(name);
            let mut out = std::fs::File::create(p).unwrap();
            writeln!(out, "P6 {} {} 255", c.w, c.h).unwrap();
            let rgb: Vec<u8> = c.px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
            out.write_all(&rgb).unwrap();
        }
    }

    fn theme() -> Theme {
        match std::env::var_os("PSBOOT_UI_THEME").filter(|d| !d.is_empty()) {
            // psboot's own screens in the theme's colours, as a theme without a native tree has them.
            Some(d) => {
                let d = std::path::Path::new(&d);
                let mut t = Theme::from_dir(&std::fs::read_to_string(d.join("theme.toml")).unwrap(), d);
                (t.own, t.builtin) = (None, None);
                t
            }
            None => Theme::default(),
        }
    }

    #[test]
    fn console_picture() {
        let (mut c, mut f, mut cache, t) = (Canvas::new(1920, 1080), Fonts::new(), Cache::default(), theme());
        let mut said = super::rows(
            &c,
            &mut f,
            "psboot> ls\n/dev/vda1: ext4 LABEL=kroot UUID=11111111-2222-3333-4444-555555555555\n",
        );
        said.extend(super::rows(&c, &mut f, &"a long line of what a command wrote, to wrap; ".repeat(8)));
        let (_, width) = console_text(&c);
        assert!(said.len() > 3 && said.iter().all(|r| f.width(false, 24.0, r) <= width));
        said.extend((0..40).map(|i| format!("row {i}")));
        let typed = Some(("psboot> ", "linux /boot/vmlinuz-6.17 root=UUID=1234 rw", 12));
        let osk = Osk::default();
        // Fewer rows over the keyboard, each of its keys a box; the last rows unless it is scrolled back.
        let (all, none) =
            console(&mut c, &mut f, &mut cache, &t, "psboot", &said, 0, typed, None, &bind::CONSOLE.screen.hints(0));
        let (per, keys) = console(
            &mut c,
            &mut f,
            &mut cache,
            &t,
            "psboot",
            &said,
            7,
            typed,
            Some(&osk),
            &bind::CONSOLE.screen.hints(0),
        );
        assert!(per > 3 && per < all && none.is_empty());
        assert_eq!(keys.len(), osk.caps().len());
        keep(&c, ".console");
        // More rows back than there are.
        console(&mut c, &mut f, &mut cache, &t, "psboot", &said[..2], 9, None, None, &bind::CONSOLE.screen.hints(0));
    }

    #[test]
    fn entry_picture() {
        let (mut c, mut f, mut cache, t) = (Canvas::new(1920, 1080), Fonts::new(), Cache::default(), theme());
        let mut lines = vec![
            format!("linux /boot/vmlinuz-6.17.9 root=UUID=1234 rw quiet {}", "console=tty0 ".repeat(12)),
            "initrd /boot/initramfs-6.17.9.img".to_string(),
        ];
        let (osk, keys) = (Osk::default(), bind::ENTRY.screen.hints(bind::SHELL));
        assert_eq!((keys.len(), bind::ENTRY.screen.hints(0).len()), (6, 5));
        let none = entry(&mut c, &mut f, &mut cache, &t, "psboot", "Fedora Linux 43", &lines, (1, 6), "", None, &keys);
        assert!(none.is_empty());
        // More lines than fit over the keyboard, the caret in the last one.
        lines.extend((0..20).map(|i| format!("line {i}")));
        let note = "For this boot only";
        let boxes = entry(
            &mut c,
            &mut f,
            &mut cache,
            &t,
            "psboot",
            "Fedora Linux 43",
            &lines,
            (21, 3),
            note,
            Some(&osk),
            &keys,
        );
        assert_eq!(boxes.len(), osk.caps().len());
        entry(
            &mut c,
            &mut f,
            &mut cache,
            &t,
            "psboot",
            "Fedora Linux 43",
            &lines[..2],
            (0, 40),
            note,
            Some(&osk),
            &keys,
        );
        keep(&c, ".entry");
    }

    /// In a BURG theme, which psboot draws its own bar over: Cancel and Log are where they are whatever the bar says,
    /// however much of it there is, and with notes; the bar drawn again alone changes nothing outside its place.
    #[test]
    fn a_bar_keeps_the_entries_in_place() {
        let themes = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/burg/themes");
        let items: Vec<Item> = [("Cancel", "Stop the install", "warning"), ("Log", "What it said so far", "file")]
            .map(|(title, root, icon)| Item {
                title: title.into(),
                root: root.into(),
                look: Look::system(icon, title, crate::accent::DEVICE),
                ..Default::default()
            })
            .into();
        let bar = |step: &str, part, detail: &str, at| BarAt {
            bar: crate::Bar { step: step.into(), part, detail: detail.into() },
            at,
        };
        let notes: Vec<String> = (0..12).map(|i| format!("psboot-install: line {i}")).collect();
        let head = "Installing Fedora on SSD";
        let download = bar("Downloading the image", Some(0.413), "1.2 of 2.9 GB · 31 MB/s", 0.4);
        // A 14-inch MacBook Pro's screen too.
        for (w, h, name) in [(1920, 1080, ""), (3024, 1964, ".mac")] {
            let t = Theme::burg(&themes, "plain").unwrap();
            let (mut c, mut f, mut cache) = (Canvas::new(w, h), Fonts::new(), Cache::default());
            let mut cells = vec![];
            for (b, notes) in [
                (bar("Getting ready", None, "", 0.0), &[][..]),
                (download.clone(), &[][..]),
                (bar("Installing the image", None, "3.1 GB · 140 MB/s", 1.3), &notes[..]),
                (bar("Writing the boot files", Some(1.0), "", 1.0), &notes[..3]),
            ] {
                let l = frame(&mut c, &mut f, &mut cache, &t, head, &items, 0, None, notes, Some(&b), bind::BACK);
                cells.push(l.cells);
                keep(&c, &format!(".burg-bar{}{name}", cells.len()));
            }
            assert!(cells.iter().all(|c| *c == cells[0]));
            let l = frame(&mut c, &mut f, &mut cache, &t, head, &items, 0, None, &[], Some(&download), bind::BACK);
            let was = c.px.clone();
            let a = bar_again(&mut c, &mut f, &t, l.bar.as_ref().unwrap(), &download);
            assert!(c.px == was);
            bar_again(&mut c, &mut f, &t, l.bar.as_ref().unwrap(), &bar("Downloading the image", Some(0.6), "", 0.6));
            let changed: Vec<usize> = (0..was.len()).filter(|&i| c.px[i] != was[i]).collect();
            let inside = |i: &usize| (a.x..a.x + a.w).contains(&(i % c.w)) && (a.y..a.y + a.h).contains(&(i / c.w));
            assert!(!changed.is_empty() && changed.iter().all(inside));
            let without = frame(&mut c, &mut f, &mut cache, &t, head, &items, 0, None, &[], None, bind::BACK);
            assert!(without.cells[0].is_some() && cells[0][0].is_some());
        }
    }

    /// What an answer says of itself is whole, in rows under its name, when its row does not hold it.
    #[test]
    fn a_question_and_its_answers() {
        let mut f = Fonts::new();
        let gone =
            "Fedora Linux 43 on it and everything else it holds are gone, and nothing brings them back. ".repeat(3);
        let items: Vec<Item> = [("Back", ""), ("Delete it", gone.trim_end())]
            .map(|(title, root)| Item { title: title.into(), root: root.into(), ..Default::default() })
            .into();
        let rows = said(&mut f, 1.0, 1920.0, &items[1]);
        assert!(rows.len() > 1 && rows.join(" ") == items[1].root, "{rows:?}");
        assert!(said(&mut f, 1.0, 1920.0, &items[0]).is_empty());
    }

    #[test]
    fn prompt_pictures() {
        let (mut c, mut f, mut cache, t) = (Canvas::new(1920, 1080), Fonts::new(), Cache::default(), theme());
        let why = "Nothing checks what comes from tftp://192.168.7.1:\nanyone on this network can have put it there.";
        prompt(
            &mut c,
            &mut f,
            &mut cache,
            &t,
            "fedora-bootc",
            "Boot Fedora Linux 43?",
            None,
            why,
            None,
            &bind::CONFIRM.hints(0),
        );
        keep(&c, ".confirm");
        // A click on a hint: each has its place, the ones not drawn without a pad keep theirs.
        let at = cache.hints.clone();
        assert_eq!(at.iter().map(|h| h.0).collect::<Vec<_>>(), [0, 1]);
        assert!(at[0].1.x + at[0].1.w <= at[1].1.x && at[0].1.contains(at[0].1.x + 30.0, foot(&c) - 8.0));
        assert_eq!([0, 1, 2].map(|i| bind::CONFIRM.hint(0, i)), [Some(Key::Boot), Some(Key::Back), None]);
        page(&mut c, &mut f, &mut cache, &t, "psboot", "Log", "a line", 0, &bind::READ.hints(0));
        assert_eq!(cache.hints.iter().map(|h| h.0).collect::<Vec<_>>(), [0, 2]);
        assert_eq!(bind::READ.hint(0, 2), Some(bind::Read::Done));
        // A question and a note longer than a row, and a note that leaves the keyboard its room.
        let label = "Could not write the boot files to the EFI system partition of Samsung SSD 990 PRO 2TB";
        let note = "The drive is full, or it stopped answering. ".repeat(6);
        let before = c.px.clone();
        prompt(&mut c, &mut f, &mut cache, &t, "fedora-bootc", label, None, &note, None, &bind::TELL.hints(0));
        keep(&c, ".tell");
        assert!(c.px != before);
        let (osk, keys) = (Osk::default(), bind::LINE.screen.hints(0));
        let boxes =
            prompt(&mut c, &mut f, &mut cache, &t, "fedora-bootc", label, Some(("", 0)), &note, Some(&osk), &keys);
        keep(&c, ".ask");
        let low = boxes.iter().map(|b| b.y + b.h).fold(0.0, f32::max);
        assert!(boxes.len() == osk.caps().len() && low < foot(&c) - 30.0, "{low}");
        // Caps Lock says so in the field, and nowhere else.
        let before = c.px.clone();
        cache.caps = true;
        prompt(&mut c, &mut f, &mut cache, &t, "fedora-bootc", label, Some(("", 0)), &note, Some(&osk), &keys);
        keep(&c, ".caps");
        let changed: Vec<usize> = (0..before.len()).filter(|&i| c.px[i] != before[i]).collect();
        assert!(!changed.is_empty() && changed.iter().all(|i| i / c.w < boxes[0].y as usize && i % c.w > c.w / 2));
    }
}
