//! A native tree's picture sources: an image whose `image` is `@entry`, `@letter`, `@warning`, `@icon/<id>` or
//! `@pad/<button>` shows psboot's own picture, found and drawn as psboot's own look does, at its box's size.
use super::draw::px;
use super::node::Node;
use super::paint::key;
use super::value::{Dialect, Kind, Sheet};
use crate::gfx::{Canvas, Fonts, cover};
use crate::icons::{self, Sprite};
use crate::look::{self, Cache};
use crate::menu::Item;
use crate::theme::Theme;
use std::rc::Rc;

/// The longest icon id or button name.
pub const NAME_MAX: usize = 64;
/// The widest or highest picture a source makes, in screen pixels.
pub const SIDE_MAX: i64 = 2048;

/// What an `@` picture source names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source<'a> {
    /// The entry's icon as psboot's menu finds it, else its letter tile.
    Entry,
    /// The entry's letter on its OS's colour.
    Letter,
    /// The mark on what is not to be trusted.
    Warning,
    /// An icon by id: the theme's, a pack's, or psboot's own.
    Icon(&'a str),
    /// A pad's button by the name the pad's profile gives it: its shape, else its name on a pill.
    Pad(&'a str),
}

/// A picture source, `None` for anything else (a file name).
pub fn source(v: &str) -> Option<Source<'_>> {
    let ok = |n: &str| {
        !n.is_empty() && n.len() <= NAME_MAX && n.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.+".contains(&b))
    };
    match v.trim() {
        "@entry" => Some(Source::Entry),
        "@letter" => Some(Source::Letter),
        "@warning" => Some(Source::Warning),
        v => match (v.strip_prefix("@icon/"), v.strip_prefix("@pad/")) {
            (Some(id), _) => ok(id).then_some(Source::Icon(id)),
            (_, Some(b)) => ok(b).then_some(Source::Pad(b)),
            _ => None,
        },
    }
}

/// The source an image node of a native tree shows, for its selection state.
pub fn of<'a>(sheet: &'a Sheet, n: &'a Node) -> Option<Source<'a>> {
    if sheet.dialect != Dialect::Native {
        return None;
    }
    sheet.get_state(n, "image").and_then(source)
}

/// The letter tile of `it`, `size` across, as psboot's own look draws it.
fn letter(f: &mut Fonts, it: &Item, size: usize) -> Sprite {
    let (ch, color) = look::letter_of(it);
    let s = size as f32;
    let mut c = Canvas::new(size, size);
    c.px.fill(color);
    let (t, fs) = (ch.to_string(), s * 0.46);
    let w = f.width(true, fs, &t);
    f.text(&mut c, true, fs, (s - w) / 2.0, s / 2.0 + fs * 0.36, 0xffffff, &t);
    let m = s * 0.08;
    let r = (s * 0.24).min((s - 2.0 * m) / 2.0);
    let mut px = c.px;
    for (i, p) in px.iter_mut().enumerate() {
        let k = cover(m, m, s - 2.0 * m, s - 2.0 * m, r, None, (i % size) as i64, (i / size) as i64);
        *p = premul(*p, (k * 255.0).round() as u32);
    }
    Sprite { w: size, h: size, px }
}

/// `rgb` at alpha `a` (0 to 255), premultiplied.
fn premul(rgb: u32, a: u32) -> u32 {
    let ch = |sh: u32| (((rgb >> sh) & 0xff) * a + 127) / 255;
    a << 24 | ch(16) << 16 | ch(8) << 8 | ch(0)
}

/// A pad's button `name`, `h` high, in `tint`, as psboot's hints draw it.
fn pad(f: &mut Fonts, cache: &mut Cache, name: &str, h: usize, tint: u32) -> Option<Sprite> {
    let size = h as f32;
    let w = look::button_glyph(None, f, cache, name, 0.0, 0.0, size, 0xffffff).ceil() as i64;
    if w <= 0 || w > SIDE_MAX {
        return None;
    }
    // White on black: how bright a pixel is, is how much of the button it is.
    let mut c = Canvas::new(w as usize, h);
    look::button_glyph(Some(&mut c), f, cache, name, 0.0, size / 2.0, size, 0xffffff);
    let px = c.px.iter().map(|p| premul(tint, (p >> 16 & 0xff).max(p >> 8 & 0xff).max(p & 0xff))).collect();
    Some(Sprite { w: w as usize, h, px })
}

/// Pictures for the native image nodes of `screen` (laid out, its paths from it) that name a source, by where they
/// are; inside an item's subtree `items` gives the entry (its path, its item). `s` is the scale; pictures are kept
/// in the cache between frames.
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve(
    f: &mut Fonts,
    cache: &mut Cache,
    t: &Theme,
    screen: &Node,
    sheet: Sheet,
    s: f32,
    items: &[(&[usize], &Item)],
    out: &mut Vec<(Vec<usize>, Rc<Sprite>)>,
) {
    if sheet.dialect != Dialect::Native {
        return;
    }
    let mut stack: Vec<(Vec<usize>, &Node)> = vec![(vec![], screen)];
    while let Some((path, n)) = stack.pop() {
        if !n.laid.visible {
            continue;
        }
        for (i, c) in n.children.iter().enumerate().rev() {
            let mut p = path.clone();
            p.push(i);
            stack.push((p, c));
        }
        let Some(src) = of(&sheet, n).filter(|_| n.laid.kind == Some(Kind::Image)) else { continue };
        let b = px(n.laid.outer, s);
        if b.empty() || b.w() > SIDE_MAX || b.h() > SIDE_MAX {
            continue;
        }
        let item = items.iter().enumerate().find(|(_, (p, _))| path.starts_with(p));
        let tint = sheet.get_state(n, "tint").and_then(|v| sheet.color(v)).unwrap_or(t.text);
        let grey = sheet.get_state(n, "filter") == Some("grey");
        let side = b.w().min(b.h()) as usize;
        let who = item.map(|(i, (_, it))| (i, &it.look.name, &it.title));
        let k = key((format!("{src:?}"), who, b.w(), b.h(), tint, grey));
        let made = match cache.images.pictures.kept(k) {
            Some(m) => m,
            None => {
                let mut sp = match (src, item.map(|i| i.1.1)) {
                    (Source::Entry, Some(it)) => {
                        let icon = t.entry_icon(&it.look, tint).and_then(|b| icons::decode(&b, side));
                        Some(icon.unwrap_or_else(|| letter(f, it, side)))
                    }
                    (Source::Letter, Some(it)) => Some(letter(f, it, side)),
                    (Source::Entry | Source::Letter, None) => None,
                    (Source::Warning, _) => t.icon(&["warning".into()]).and_then(|b| icons::decode(&b, side)),
                    (Source::Icon(id), _) => t.icon_in(&[id.into()], tint).and_then(|b| icons::decode(&b, side)),
                    (Source::Pad(name), _) => pad(f, cache, name, b.h() as usize, tint),
                };
                if let Some(sp) = sp.as_mut().filter(|_| grey) {
                    icons::grey(sp);
                }
                cache.images.pictures.keep(k, sp)
            }
        };
        if let Some(sp) = made {
            out.push((path, sp));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use psboot_core::icon::Look;

    #[test]
    fn sources_by_name() {
        assert_eq!(source("@entry"), Some(Source::Entry));
        assert_eq!(source(" @letter "), Some(Source::Letter));
        assert_eq!(source("@warning"), Some(Source::Warning));
        assert_eq!(source("@icon/efi-shell"), Some(Source::Icon("efi-shell")));
        assert_eq!(source("@pad/cross"), Some(Source::Pad("cross")));
        for bad in ["@icon/", "@icon/../x", "@icon/a b", "@pad/", "@entry/selected", "@Entry", "entry", "x.png", ""] {
            assert_eq!(source(bad), None, "{bad}");
        }
        assert_eq!(source(&format!("@icon/{}", "x".repeat(NAME_MAX + 1))), None);
    }

    #[test]
    fn a_letter_tile_and_a_button() {
        let mut f = Fonts::new();
        let it = Item {
            title: "Arch Linux".into(),
            look: Look { name: "Arch Linux".into(), color: Some(0x1793d1), ..Default::default() },
            ..Default::default()
        };
        let l = letter(&mut f, &it, 64);
        // Its corners are clear, its middle the letter's white, its edge the OS's colour.
        assert_eq!((l.px[0], l.px[32 * 64 + 8] & 0xffffff, l.px[32 * 64 + 8] >> 24), (0, 0x1793d1, 255));
        assert!(l.px.contains(&0xffffffff));
        let mut cache = Cache::default();
        let cross = pad(&mut f, &mut cache, "cross", 30, 0x00ff00).unwrap();
        assert_eq!((cross.w, cross.h), (30, 30));
        assert!(cross.px.iter().all(|&p| p & 0xff00ff == 0));
        // Shapes are drawn from SVG, as in psboot's own hints.
        assert_eq!(cross.px.iter().any(|&p| p >> 24 > 200), cfg!(feature = "svg"));
        let menu = pad(&mut f, &mut cache, "Menu", 30, 0xffffff).unwrap();
        assert!(menu.w > 40 && menu.h == 30);
    }
}
