//! The menu as a picture in the theme's colours: big icons in rows, the picked one on a tile with a button that
//! counts down.
use crate::Item;
use crate::bind::{self, Shown};
use crate::gfx::{Area, Canvas, Fonts, Rect};
use crate::icons::{self, Sprite};
use crate::menu::BarAt;
use crate::osk::{self, Osk};
use crate::pad::Profile;
use crate::theme::{Selection, Theme};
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
    icon: usize,
    /// The countdown, to draw again alone ([`ring`]).
    pub ring: Option<Ring>,
    /// The bar, to draw again alone ([`bar_again`]).
    pub bar: Option<BarPlace>,
    /// The entries are a list: Up and Down pick the one before or after.
    list: bool,
    /// A BURG theme's countdown, to draw again alone.
    pub(crate) burg: Option<crate::burg::screen::Countdown>,
    /// A BURG theme's buttons, for a click.
    pub(crate) buttons: Vec<(Rect, crate::burg::keys::Action)>,
    /// A BURG theme's tree as drawn, for the focus to move in.
    pub(crate) drawn: Option<crate::burg::screen::Drawn>,
}

/// A bar's place: its top, and the picture under it.
pub struct BarPlace {
    top: f32,
    area: Area,
    under: Vec<u32>,
}

/// The countdown's ring: its middle, radius and line, and the picture under it.
pub struct Ring {
    at: (f32, f32, f32, f32),
    area: Area,
    under: Vec<u32>,
}

impl Layout {
    /// Entries in a list, in these boxes.
    pub(crate) fn listed(
        cells: Vec<Option<Rect>>,
        bar: Option<BarPlace>,
        burg: Option<crate::burg::screen::Countdown>,
        buttons: Vec<(Rect, crate::burg::keys::Action)>,
    ) -> Layout {
        Layout { cells, icon: 0, ring: None, bar, list: true, burg, buttons, drawn: None }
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
                d(a).total_cmp(&d(b))
            })
            .unwrap_or(sel)
    }
}

/// The background and icon pictures made for one size, kept between frames.
#[derive(Default)]
pub struct Cache {
    /// The pad there is, for its buttons in the hints.
    pub pad: Option<Profile>,
    bg: Option<Arc<Canvas>>,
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
    /// A BURG theme's pictures, and its list's scroll for so many entries.
    pub(crate) burg: crate::burg::draw::Images,
    pub(crate) burg_scroll: (usize, i32),
    /// A BURG theme's popup's scroll, and the node its focus is on when not on an item.
    pub(crate) burg_popup_scroll: (usize, i32),
    pub(crate) burg_focus: Option<Vec<usize>>,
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
                grey(sp);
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
    let burg = t.burg.as_ref().map(|b| {
        let mut h = DefaultHasher::new();
        (&b.themes_root, &b.name).hash(&mut h);
        h.finish()
    });
    let image = image.or(burg);
    let of = (w, h, t.top, t.bottom, t.vignette.to_bits(), image);
    let mut last = LAST.lock().unwrap();
    if let Some((_, b)) = last.as_ref().filter(|l| l.0 == of) {
        return b.clone();
    }
    let b = match &t.burg {
        Some(l) => l.background(w, h),
        None => {
            let mut b = Canvas::new(w, h);
            match t.image.as_deref().and_then(|i| icons::cover(i, w, h)) {
                Some(s) => b.sprite(&s, 0, 0),
                None => b.gradient(t.top, t.bottom, t.vignette),
            }
            b
        }
    };
    let b = Arc::new(b);
    *last = Some((of, b.clone()));
    b
}

/// Grey and a little faded, for what is not connected.
fn grey(s: &mut Sprite) {
    for p in &mut s.px {
        let ch = |sh: u32| (*p >> sh) & 0xff;
        let l = (ch(16) * 77 + ch(8) * 150 + ch(0) * 29) / 256 * 7 / 10;
        *p = (ch(24) * 7 / 10) << 24 | l << 16 | l << 8 | l;
    }
}

/// A letter on the OS's colour, for an entry without an icon.
fn letter(c: &mut Canvas, f: &mut Fonts, it: &Item, x: f32, y: f32, size: f32) {
    let name = if it.look.name.is_empty() { &it.title } else { &it.look.name };
    let ch = name.chars().find(|c| c.is_alphanumeric()).map_or('?', |c| c.to_ascii_uppercase());
    let color = it.look.color.unwrap_or_else(|| {
        const SOFT: [u32; 6] = [0x3b6fd4, 0x8a4fd1, 0x2f9e8f, 0xc0603a, 0x5a7a2e, 0xb8457a];
        SOFT[name.bytes().fold(0usize, |a, b| a.wrapping_mul(31).wrapping_add(b as usize)) % SOFT.len()]
    });
    let m = size * 0.08;
    c.rounded(x + m, y + m, size - 2.0 * m, size - 2.0 * m, size * 0.24, color, 1.0);
    let t = ch.to_string();
    let fs = size * 0.46;
    let w = f.width(true, fs, &t);
    f.text(c, true, fs, x + (size - w) / 2.0, y + size / 2.0 + fs * 0.36, 0xffffff, &t);
}

/// A pad's buttons that are shapes, by what a profile calls them.
fn shape(name: &str) -> Option<&'static str> {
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
fn button_glyph(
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
fn said(f: &mut Fonts, s: f32, w: f32, it: &Item) -> Vec<String> {
    let name = f.width(true, 28.0 * s, &it.title).min(w * 0.6);
    if it.root.is_empty() || name + f.width(false, TEXT * s, &format!("   {}", it.root)) <= w * 0.9 {
        return vec![];
    }
    words(f, false, TEXT * s, &it.root, w * 0.9, 3)
}

/// A cell's parts, in icon sizes from its top: the icon, the name's and the root's baselines, the button's centre.
const ICON_AT: f32 = 0.12;
const NAME_AT: f32 = 1.4;
const ROOT_AT: f32 = 1.62;
const BUTTON_AT: f32 = 2.0;
const CELL: (f32, f32) = (1.7, 2.26);
/// The corner icons' size at [`crate::gfx::LINES`] lines.
const TOOL: f32 = 34.0;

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
    if let Some(b) = &t.burg
        && let Some(l) = crate::burg::screen::frame(c, f, cache, t, b, title, items, sel, left, notes, bar, keys)
    {
        return l;
    }
    let s = c.scale();
    let (w, mid) = (c.w as f32, c.w as f32 / 2.0);
    cache.background(c, t);
    let mut top = 80.0 * s;
    // A menu to go back from has a name or a question of its own to show, whatever the theme draws; a bar has it.
    if t.title || (keys & bind::BACK != 0 && bar.is_none()) {
        let step = 44.0 * s;
        let rows = centred(c, f, true, TITLE * s, mid, 90.0 * s, step, t.text, title, w * 0.6, 2);
        top = 140.0 * s + step * rows.saturating_sub(1) as f32;
    }
    // The small icons in the top right corner, and what psboot is doing under them.
    let (tools, main): (Vec<usize>, Vec<usize>) = (0..items.len()).partition(|&i| items[i].tool);
    let small = (TOOL * s).round();
    let (tw, th) = (1.5 * small, 1.4 * small);
    let below = if tools.is_empty() { 0.0 } else { 24.0 * s + th };
    for (i, n) in notes.iter().enumerate() {
        let n = f.fit(false, 22.0 * s, n, w * 0.45);
        let nw = f.width(false, 22.0 * s, &n);
        f.text(c, false, 22.0 * s, w - 48.0 * s - nw, below + (52.0 + 32.0 * i as f32) * s, t.dim, &n);
    }
    // Under a bar, the entries' place is the bar's alone: they stay where they are however it changes.
    let bar = bar.map(|b| self::bar(c, f, t, (!t.title).then_some(title), b, top));
    match &bar {
        Some(b) => top = b.top + BAR_HIGH * s + 40.0 * s,
        None => top = top.max(below + (70.0 + 32.0 * notes.len() as f32) * s),
    }

    let foot = foot(c);
    let edit = items.get(sel).is_some_and(|i| i.edit);
    let keys = bind::MENU.hints(keys | if edit { bind::EDIT } else { 0 });
    hints(c, f, cache, t, mid, foot, s, &keys);
    // The picked entry in full: its name in the row may be cut short. Its place is the same whichever is picked.
    let under = items.iter().map(|it| said(f, s, w, it).len()).max().unwrap_or(0);
    let detail = foot - 64.0 * s - ROW * s * under as f32;
    if let Some(it) = items.get(sel) {
        let rows = said(f, s, w, it);
        let name = f.fit(true, 28.0 * s, &it.title, w * if rows.is_empty() { 0.6 } else { 0.9 });
        let root = if it.root.is_empty() || !rows.is_empty() { String::new() } else { format!("   {}", it.root) };
        let nw = f.width(true, 28.0 * s, &name) + f.width(false, TEXT * s, &root);
        let x = mid - nw / 2.0;
        let x = x + f.text(c, true, 28.0 * s, x, detail, t.text, &name);
        f.text(c, false, TEXT * s, x, detail, t.dim, &root);
        for (i, r) in rows.iter().enumerate() {
            let rw = f.width(false, TEXT * s, r);
            f.text(c, false, TEXT * s, mid - rw / 2.0, detail + ROW * s * (i + 1) as f32, t.dim, r);
        }
    }

    // The entries in rows.
    let bottom = detail - 50.0 * s;
    let at = main.iter().position(|&i| i == sel).unwrap_or(0);
    let entries = layout(w, t.icon * s, main.len(), top, bottom, at);
    let mut cells = vec![None; items.len()];
    for (k, &i) in main.iter().enumerate() {
        cells[i] = entries.cells[k];
    }
    for (k, &i) in tools.iter().enumerate() {
        let x = w - 36.0 * s - tw * (tools.len() - k) as f32;
        cells[i] = Some(Rect { x, y: 24.0 * s, w: tw, h: th });
    }
    let mut l = Layout { cells, icon: entries.icon, bar, ..Default::default() };
    let icon = l.icon as f32;
    for (i, (it, cell)) in items.iter().zip(&l.cells).enumerate() {
        let Some(Rect { x: cx, y: cy, w: cw, h: ch }) = *cell else { continue };
        if it.tool {
            if i == sel {
                c.rounded(cx, cy, cw, ch, 0.25 * small, t.selection, t.selection_alpha);
            }
            let (ix, iy) = (cx + (cw - small) / 2.0, cy + (ch - small) / 2.0);
            match cache.icon(i, it, t, small as usize) {
                Some(sp) => {
                    let (sx, sy) = (ix + (small - sp.w as f32) / 2.0, iy + (small - sp.h as f32) / 2.0);
                    c.sprite(sp, sx.round() as i64, sy.round() as i64)
                }
                None => letter(c, f, it, ix, iy, small),
            }
            continue;
        }
        let (on, m) = (i == sel, cx + cw / 2.0);
        let (ix, iy) = (m - icon / 2.0, cy + ICON_AT * icon);
        if on {
            let (pad, r) = (0.1 * icon, 0.14 * icon);
            match t.style {
                Selection::Tile => {
                    let h = (ROOT_AT + 0.1) * icon;
                    c.rounded(cx, cy, cw, h, r, t.selection, t.selection_alpha);
                }
                Selection::Ring => {
                    let side = icon + 2.0 * pad;
                    c.outline(
                        ix - pad,
                        iy - pad,
                        side,
                        side,
                        r,
                        (0.025 * icon).max(2.0),
                        t.selection,
                        t.selection_alpha,
                    );
                }
                Selection::Underline => {
                    let y = cy + (ROOT_AT + 0.06) * icon;
                    c.rounded(m - cw * 0.2, y, cw * 0.4, (0.03 * icon).max(3.0), 2.0, t.selection, t.selection_alpha);
                }
            }
        }
        match cache.icon(i, it, t, l.icon) {
            Some(sp) => {
                let (sx, sy) = (ix + (icon - sp.w as f32) / 2.0, iy + (icon - sp.h as f32) / 2.0);
                c.sprite(sp, sx.round() as i64, sy.round() as i64);
            }
            None => letter(c, f, it, ix, iy, icon),
        }
        let mark = (0.36 * icon).round();
        if let Some(sp) = cache.warning(t, mark as usize).filter(|_| it.warn) {
            c.sprite(sp, (ix + icon - mark).round() as i64, (iy + icon - mark).round() as i64);
        }
        let room = cw - 0.1 * icon;
        centre(c, f, on, 0.17 * icon, m, cy + NAME_AT * icon, t.text, &it.title, room);
        centre(c, f, false, 0.14 * icon, m, cy + ROOT_AT * icon, t.dim, &it.root, room);
        if on {
            l.ring = button(c, f, t, m, cy + BUTTON_AT * icon, 0.16 * icon, left);
        }
    }
    l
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
        // Across and back again.
        None => {
            let n = (b.at / ACROSS) % 2.0;
            let at = if n < 1.0 { n } else { 2.0 - n } * (1.0 - MOVING);
            (at, at + MOVING)
        }
    };
    if to > from {
        c.rounded(x + from * w, y, ((to - from) * w).max(h), h, h / 2.0, t.text, 0.85);
    }
    centre(c, f, false, 20.0 * s, mid, top + BAR_HIGH * s, t.dim, &b.bar.says(), w);
}

/// The round button that starts the picked entry, a ring round it with `left` of the countdown.
fn button(c: &mut Canvas, f: &mut Fonts, t: &Theme, x: f32, y: f32, r: f32, left: Option<f32>) -> Option<Ring> {
    c.rounded(x - r, y - r, 2.0 * r, 2.0 * r, r, t.selection, (t.selection_alpha * 1.6).min(1.0));
    let size = r * 1.3;
    let aw = f.width(true, size, "→");
    f.text(c, true, size, x - aw / 2.0, y + size * 0.36, t.text, "→");
    let line = (r * 0.16).max(2.5);
    let (at, o) = ((x, y, r + line * 1.8, line), r + line * 2.8 + 1.0);
    let (x0, y0) = ((x - o).max(0.0) as usize, (y - o).max(0.0) as usize);
    let (x1, y1) = (((x + o).ceil() as usize).min(c.w), ((y + o).ceil() as usize).min(c.h));
    let area = Area { x: x0, y: y0, w: x1.saturating_sub(x0), h: y1.saturating_sub(y0) };
    let ring = Ring { at, area, under: c.grab(area) };
    self::ring(c, t, &ring, left?);
    Some(ring)
}

/// The countdown's ring with `left` of it, over what was under it; where that is.
pub fn ring(c: &mut Canvas, t: &Theme, ring: &Ring, left: f32) -> Area {
    let (x, y, r, line) = ring.at;
    c.restore(ring.area, &ring.under);
    c.arc(x, y, r, line, 1.0, t.dim, 0.3);
    c.arc(x, y, r, line, left.clamp(0.0, 1.0), t.text, 0.95);
    ring.area
}

/// Rows of cells centred between `top` and `bottom`, smaller when many;
/// when even the smallest do not fit, the rows around `sel`.
fn layout(width: f32, icon: f32, n: usize, top: f32, bottom: f32, sel: usize) -> Layout {
    let room = (width * 0.92, (bottom - top).max(1.0));
    let mut fit = (1.0, 1, 1, 1);
    for k in [1.0, 0.85, 0.7, 0.6, 0.5] {
        let (cw, ch) = (CELL.0 * icon * k, CELL.1 * icon * k);
        let cols = ((room.0 / cw) as usize).clamp(1, n.max(1));
        let rows = n.div_ceil(cols);
        let shown = ((room.1 / ch) as usize).max(1).min(rows);
        fit = (k, cols, rows, shown);
        if shown == rows {
            break;
        }
    }
    let (k, cols, rows, shown) = fit;
    let (cw, ch) = (CELL.0 * icon * k, CELL.1 * icon * k);
    let first = (sel / cols).saturating_sub(shown.saturating_sub(1)).min(rows - shown);
    // A little above the middle, as the eye expects.
    let y0 = top + (room.1 - shown as f32 * ch) * 0.42;
    let cells = (0..n)
        .map(|i| {
            let (r, col) = (i / cols, i % cols);
            if r < first || r >= first + shown {
                return None;
            }
            let in_row = (n - r * cols).min(cols);
            let x0 = (width - in_row as f32 * cw) / 2.0;
            let gap = 0.06 * icon * k;
            Some(Rect { x: x0 + col as f32 * cw + gap, y: y0 + (r - first) as f32 * ch, w: cw - 2.0 * gap, h: ch })
        })
        .collect();
    Layout { cells, icon: (icon * k).round() as usize, ..Default::default() }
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
        let l = layout(1920.0, 150.0, 12, 80.0, 900.0, 11);
        let ys: Vec<f32> = l.cells.iter().flatten().map(|c| c.y).collect();
        assert_eq!(ys.len(), 12);
        assert!(ys.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(l.step(0, true), l.cells.iter().position(|c| c.unwrap().y > ys[0]).unwrap());
        let many = layout(1920.0, 150.0, 80, 80.0, 900.0, 79);
        assert!(many.cells[79].is_some() && many.cells[0].is_none());
        assert_eq!((Layout::default().step(0, true), Layout::default().step(0, false)), (0, 0));
        // Nothing to show.
        assert!(layout(1920.0, 150.0, 0, 80.0, 900.0, 0).cells.is_empty());
        let (mut c, mut f, mut cache) = (Canvas::new(640, 480), Fonts::new(), Cache::default());
        let none = frame(&mut c, &mut f, &mut cache, &Theme::default(), "psboot", &[], 0, None, &[], None, bind::BACK);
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
            Some(d) => {
                let d = std::path::Path::new(&d);
                Theme::from_dir(&std::fs::read_to_string(d.join("theme.toml")).unwrap(), d)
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

    /// Cancel and Log are where they are whatever the bar says, however much of it there is, and with notes; the bar
    /// drawn again alone changes nothing outside its place.
    #[test]
    fn a_bar_keeps_the_entries_in_place() {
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
            let (mut c, mut f, mut cache, t) = (Canvas::new(w, h), Fonts::new(), Cache::default(), theme());
            let mut cells = vec![];
            for (b, notes) in [
                (bar("Getting ready", None, "", 0.0), &[][..]),
                (download.clone(), &[][..]),
                (bar("Installing the image", None, "3.1 GB · 140 MB/s", 1.3), &notes[..]),
                (bar("Writing the boot files", Some(1.0), "", 1.0), &notes[..3]),
            ] {
                let l = frame(&mut c, &mut f, &mut cache, &t, head, &items, 0, None, notes, Some(&b), bind::BACK);
                cells.push(l.cells);
                keep(&c, &format!(".bar{}{name}", cells.len()));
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

    /// A question is a menu's title: drawn in a menu to go back from though the theme draws none, and what an answer
    /// says of itself is whole, in rows, the answers in the same place whichever is picked.
    #[test]
    fn a_question_and_its_answers() {
        let (mut c, mut f, mut cache) = (Canvas::new(1920, 1080), Fonts::new(), Cache::default());
        let t = Theme::default();
        let gone =
            "Fedora Linux 43 on it and everything else it holds are gone, and nothing brings them back. ".repeat(3);
        let items: Vec<Item> = [("Back", ""), ("Delete it", gone.trim_end())]
            .map(|(title, root)| Item {
                title: title.into(),
                root: root.into(),
                look: Look::system("disk", title, crate::accent::DEVICE),
                ..Default::default()
            })
            .into();
        let head = "Delete partition 5 of nvme0n1 for good?";
        let top = |c: &Canvas| c.px[..c.w * 120].to_vec();
        frame(&mut c, &mut f, &mut cache, &t, head, &items, 1, None, &[], None, bind::COMMANDS);
        let untitled = top(&c);
        let picked = frame(&mut c, &mut f, &mut cache, &t, head, &items, 1, None, &[], None, bind::BACK);
        keep(&c, ".question");
        assert!(top(&c) != untitled);
        let rows = said(&mut f, 1.0, 1920.0, &items[1]);
        assert!(rows.len() > 1 && rows.join(" ") == items[1].root, "{rows:?}");
        let other = frame(&mut c, &mut f, &mut cache, &t, head, &items, 0, None, &[], None, bind::BACK);
        assert!(picked.cells == other.cells);
        // Under the answers, over the hints.
        let Rect { y, h, .. } = picked.cells[1].unwrap();
        assert!(y + h < foot(&c) - 64.0 - ROW * rows.len() as f32);
        assert!(said(&mut f, 1.0, 1920.0, &items[0]).is_empty());
    }

    #[test]
    fn picture() {
        let mut c = Canvas::new(1920, 1080);
        let mut f = Fonts::new();
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">
            <circle cx="32" cy="32" r="30" fill="#8a2be2"/><path d="M20 18h16a10 10 0 0 1 0 20H26v8h-6z" fill="#fff"/></svg>"##;
        let png = crate::icons::tests::png_file(256, 256, [0x3c, 0x6e, 0xb4]);
        let look = |name: &str, color, icon: Option<&[u8]>| Look {
            name: name.into(),
            color,
            icon: icon.map(Into::into),
            ..Default::default()
        };
        let items: Vec<Item> = [
            ("Bazzite 43.20261201.0 (ostree:0)", "USB drive", look("Bazzite", Some(0x8a2be2), Some(&svg[..]))),
            ("Bazzite 43.20261128.0 (ostree:1)", "USB drive", look("Bazzite", Some(0x8a2be2), Some(&svg[..]))),
            ("Fedora Linux 43 (ostree:0)", "SSD", look("Fedora Linux", None, Some(&png))),
            ("Arch Linux", "SSD", look("Arch Linux", Some(0x1793d1), None)),
            ("Fedora Linux 43", "Network", Look::system("network", "Network", crate::accent::NETWORK)),
        ]
        .into_iter()
        .map(|(t, r, look)| Item {
            title: t.into(),
            root: r.into(),
            look,
            edit: true,
            warn: r == "Network",
            ..Default::default()
        })
        .chain([("Wi-Fi", "wifi"), ("Bluetooth", "bluetooth"), ("Power", "power")].map(|(t, id)| Item {
            title: t.into(),
            root: "Not connected".into(),
            look: Look::system(id, t, crate::accent::DEVICE),
            tool: true,
            off: id == "wifi",
            ..Default::default()
        }))
        .collect();
        let notes = ["Bluetooth: connected to Wireless Controller".to_string(), "Network: eth0: 192.168.7.20".into()];
        let (t, mut cache) = (theme(), Cache::default());
        let l = frame(
            &mut c,
            &mut f,
            &mut cache,
            &t,
            "fedora-bootc",
            &items,
            1,
            Some(5.0 / 8.0),
            &notes,
            None,
            bind::COMMANDS,
        );
        // The ring drawn again alone is the frame's own; with less of it left, nothing outside its box changes.
        let (was, ring) = (c.px.clone(), l.ring.as_ref().unwrap());
        let a = self::ring(&mut c, &t, ring, 5.0 / 8.0);
        assert!(c.px == was);
        self::ring(&mut c, &t, ring, 0.5);
        let changed: Vec<usize> = (0..was.len()).filter(|&i| c.px[i] != was[i]).collect();
        let inside = |i: &usize| (a.x..a.x + a.w).contains(&(i % c.w)) && (a.y..a.y + a.h).contains(&(i / c.w));
        assert!(!changed.is_empty() && changed.iter().all(inside));
        self::ring(&mut c, &t, ring, 5.0 / 8.0);
        let Rect { x, y, w, h } = l.cells[1].unwrap();
        assert_eq!(l.hit(x + w / 2.0, y + h / 2.0), Some(1));
        assert_eq!(l.hit(1.0, 1.0), None);
        assert_eq!((l.step(1, true), l.step(1, false)), (2, 5));
        c.arrow(x + w / 2.0, y + h / 2.0, 1.6);
        keep(&c, "");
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
