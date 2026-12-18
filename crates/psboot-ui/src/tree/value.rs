//! Property values (menu/ext/widget.c, menu/ext/data_type.c): lookup through `class`, `normal:selected`, sizes,
//! colours, bitmap specs, font names and the `parameters` of a template.
use super::node::{Node, confine};
use std::path::{Path, PathBuf};

/// BURG's character cell in theme pixels (Unifont 16).
pub const CELL_W: i32 = 8;
pub const CELL_H: i32 = 16;

/// The widget types of ui/coreui.c. A node with any other name is no widget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Screen,
    Panel,
    Image,
    Text,
    Password,
    Progressbar,
    CircularProgress,
    Edit,
    Term,
}

impl Kind {
    pub fn of(name: &str) -> Option<Kind> {
        Some(match name {
            "screen" => Kind::Screen,
            "panel" => Kind::Panel,
            "image" => Kind::Image,
            "text" => Kind::Text,
            "password" => Kind::Password,
            "progressbar" => Kind::Progressbar,
            "circular_progress" => Kind::CircularProgress,
            "edit" => Kind::Edit,
            "term" => Kind::Term,
            _ => return None,
        })
    }
}

/// Where the tree is drawn: on a picture in theme pixels, or on a terminal in character cells.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Graphics,
    Text,
}

/// Which format a tree is read in: BURG's, or psboot's own native one (a theme directory with `theme.toml`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Dialect {
    #[default]
    Burg,
    Native,
}

/// The root's `class` node: the style sheet, read in a mode and a dialect.
#[derive(Clone, Copy, Default)]
pub struct Sheet<'a> {
    pub classes: Option<&'a Node>,
    pub mode: Mode,
    pub dialect: Dialect,
    /// A native root's `scale`: `None` for `auto`.
    pub zoom: Option<f32>,
}

impl<'a> Sheet<'a> {
    pub fn new(root: &'a Node) -> Sheet<'a> {
        Sheet { classes: root.child("class"), mode: Mode::Graphics, dialect: Dialect::Burg, zoom: None }
    }

    /// The sheet of a tree read in `dialect`.
    pub fn of(root: &'a Node, dialect: Dialect) -> Sheet<'a> {
        match dialect {
            Dialect::Burg => Sheet::new(root),
            Dialect::Native => Sheet { dialect, zoom: root.prop("scale").and_then(zoom), ..Sheet::new(root) },
        }
    }

    pub fn in_mode(self, mode: Mode) -> Sheet<'a> {
        Sheet { mode, ..self }
    }

    /// A size value read in the sheet's mode and dialect: [`size`], [`native_size`] or [`cells`].
    pub fn size(&self, value: &str, parent: i32, axis: Axis) -> i32 {
        match (self.mode, self.dialect) {
            (Mode::Graphics, Dialect::Burg) => size(value, parent, axis),
            (Mode::Graphics, Dialect::Native) => native_size(value, parent, axis),
            (Mode::Text, _) => cells(value, parent),
        }
    }

    /// One half of a colour value in graphics mode as 0xRRGGBB: [`color`] for BURG; for native, [`native_color`]
    /// with nothing for an unknown or wholly transparent one. Its alpha is [`Sheet::rgba`]'s.
    pub fn color(&self, part: &str) -> Option<u32> {
        self.rgba(part).filter(|c| c.a > 0).map(|c| c.rgb)
    }

    /// One half of a colour value with its alpha; BURG's are opaque.
    pub fn rgba(&self, part: &str) -> Option<Rgba> {
        match self.dialect {
            Dialect::Burg => color(part).map(|rgb| Rgba { rgb, a: 255 }),
            Dialect::Native => native_color(part),
        }
    }

    /// One half of a bitmap value, as [`Bitmap::parse`]; a native one's colour field is a native colour, a
    /// translucent one with 255 less its alpha in the top byte.
    pub fn bitmap(&self, part: &str, default_fill: Option<u32>, themes_root: &Path) -> Bitmap {
        let mut b = Bitmap::parse(part, default_fill, themes_root);
        if self.dialect == Dialect::Native {
            let c = split_file(part).1.split(',').nth(1).and_then(|c| self.rgba(c)).filter(|c| c.a > 0);
            b.color = c.map(|c| u32::from(255 - c.a) << 24 | c.rgb);
        }
        b
    }

    /// How many screen pixels a theme pixel is on a screen `h` pixels high: BURG's `max(1, h/1080)`, or for native
    /// `h/1080` (`scale = auto`, at least 0.1) or the root's number.
    pub fn scale(&self, h: usize) -> f32 {
        match self.dialect {
            Dialect::Burg => super::draw::scale(h),
            Dialect::Native => self.zoom.unwrap_or((h as f32 / 1080.0).max(0.1)),
        }
    }

    /// One character cell, in the mode's units.
    pub fn cell(&self) -> (i32, i32) {
        match self.mode {
            Mode::Graphics => (CELL_W, CELL_H),
            Mode::Text => (1, 1),
        }
    }

    /// A text widget's text: `gfx_text` wins in graphics mode only.
    pub fn text<'b>(&'b self, node: &'b Node) -> &'b str {
        let gfx = if self.mode == Mode::Graphics { self.get(node, "gfx_text") } else { None };
        gfx.or_else(|| self.get(node, "text")).unwrap_or("")
    }

    /// `grub_widget_get_prop`: the node's own `key`, then each class named in its `class` property, then the
    /// class named after its widget type. Parents are not looked at.
    pub fn get<'b>(&'b self, node: &'b Node, key: &str) -> Option<&'b str> {
        if let Some(v) = node.prop(key) {
            return Some(v);
        }
        let classes = self.classes?;
        let named = node.prop("class").into_iter().flat_map(|c| c.split(','));
        let own = Kind::of(&node.name).map(|_| node.name.as_str());
        named.chain(own).find_map(|c| classes.child(c).and_then(|n| n.prop(key)))
    }

    /// `key` for the node's states: in a native tree `key@<state>` for the first of its states, by precedence,
    /// that is set ([`super::state`]), else the `normal:selected` half of `key`, which is all BURG has.
    pub fn get_state<'b>(&'b self, node: &'b Node, key: &str) -> Option<&'b str> {
        if self.dialect == Dialect::Native {
            for s in super::state::held(node) {
                if let Some(v) = self.get(node, &format!("{key}@{s}")) {
                    return Some(v);
                }
            }
        }
        self.get(node, key).map(|v| pick(v, node.selected))
    }

    /// `key` as [`Sheet::get_state`] finds it, but whole: a `key@state` value, else `key` with both its halves.
    pub fn get_held<'b>(&'b self, node: &'b Node, key: &str) -> Option<&'b str> {
        if self.dialect == Dialect::Native {
            for s in super::state::held(node) {
                if let Some(v) = self.get(node, &format!("{key}@{s}")) {
                    return Some(v);
                }
            }
        }
        self.get(node, key)
    }
}

/// The half of `normal:selected` that applies. A missing `:` gives the same value for both. A leading `(device)`
/// is skipped before the `:` is looked for.
pub fn pick(value: &str, selected: bool) -> &str {
    let from = if value.starts_with('(') { value.find(')').unwrap_or(0) } else { 0 };
    match value[from..].find(':') {
        Some(i) if selected => &value[from + i + 1..],
        Some(i) => &value[..from + i],
        None => value,
    }
}

/// `strtol` in base 10: the number, saturated, and the rest of the text.
fn strtol(s: &str) -> (i64, &str) {
    let t = s.trim_start_matches([' ', '\t', '\n']);
    let (neg, u) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let digits = u.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return (0, s);
    }
    let mut n: i64 = 0;
    for b in u[..digits].bytes() {
        n = n.saturating_mul(10).saturating_add(i64::from(b - b'0'));
    }
    (if neg { -n } else { n }, &u[digits..])
}

/// `strtoul` in `base` (0: `0x` hex, `0` octal, else decimal), saturated.
fn strtoul(s: &str, base: u32) -> u64 {
    let (base, s) = match base {
        0 if s.starts_with("0x") || s.starts_with("0X") => (16, &s[2..]),
        0 if s.starts_with('0') => (8, s),
        0 => (10, s),
        16 => (16, s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s)),
        b => (b, s),
    };
    let mut n: u64 = 0;
    for d in s.chars().map_while(|c| c.to_digit(base)) {
        n = n.saturating_mul(u64::from(base)).saturating_add(u64::from(d));
    }
    n
}

fn clamp(n: i64) -> i32 {
    n.clamp(-(1 << 30), 1 << 30) as i32
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    H,
    V,
}

/// `grub_menu_parse_size` in graphics mode: `N` cells, `N%` of `parent`, `A/B` (any text after the number) `A`
/// pixels. `space`, margins, padding and borders are measured along `Axis::H` also when they are vertical.
pub fn size(value: &str, parent: i32, axis: Axis) -> i32 {
    let (n, rest) = strtol(value);
    if rest.starts_with('%') {
        return clamp(n.saturating_mul(i64::from(parent)) / 100);
    }
    if !rest.is_empty() {
        return clamp(n);
    }
    let cell = if axis == Axis::H { CELL_W } else { CELL_H };
    clamp(n.saturating_mul(i64::from(cell)))
}

/// `grub_menu_parse_size` in text mode, in cells: the part after a `/` when there is one, then `N%` of `parent`,
/// else `N` cells, whatever follows the number.
pub fn cells(value: &str, parent: i32) -> i32 {
    let value = value.split_once('/').map_or(value, |(_, b)| b);
    let (n, rest) = strtol(value);
    if rest.starts_with('%') {
        return clamp(n.saturating_mul(i64::from(parent)) / 100);
    }
    clamp(n)
}

/// A plain integer property (`extend`, `max_items`, `num_ticks`): its leading number, 0 if none.
pub fn int(value: &str) -> i64 {
    strtol(value).0
}

/// BURG's colour names in VGA order, from psboot#161.
pub const NAMED: [(&str, u32); 16] = [
    ("black", 0x000000),
    ("blue", 0x0000aa),
    ("green", 0x00aa00),
    ("cyan", 0x00aaaa),
    ("red", 0xaa0000),
    ("magenta", 0xaa00aa),
    ("brown", 0xaa5500),
    ("light-gray", 0xaaaaaa),
    ("dark-gray", 0x555555),
    ("light-blue", 0x5555ff),
    ("light-green", 0x55ff55),
    ("light-cyan", 0x55ffff),
    ("light-red", 0xff5555),
    ("light-magenta", 0xff55ff),
    ("yellow", 0xffff55),
    ("white", 0xffffff),
];

/// One half of a colour value in graphics mode as 0xRRGGBB; `None` when the half is empty. As BURG: `#rgb` is the
/// number 0xrgb, text after the hex digits is ignored, and an unknown name is light gray.
pub fn color(part: &str) -> Option<u32> {
    if part.is_empty() {
        return None;
    }
    if let Some(hex) = part.strip_prefix('#') {
        return Some((strtoul(hex, 16) & 0xff_ffff) as u32);
    }
    let fg = part.split(['/', ',']).next().unwrap_or("");
    Some(NAMED.iter().find(|n| n.0 == fg).map_or(0xaaaaaa, |n| n.1))
}

/// A colour property of `node` for its selection state; `None` when it is not set.
pub fn color_of(sheet: &Sheet, node: &Node, key: &str) -> Option<u32> {
    sheet.get_state(node, key).and_then(|v| sheet.color(v))
}

/// A colour with its alpha, 0 (none) to 255 (opaque).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgba {
    pub rgb: u32,
    pub a: u8,
}

/// Colour functions inside colour functions at most.
const COLOR_DEPTH: usize = 4;

/// A native colour value: `#rgb` (as CSS), `#rrggbb`, `#rrggbbaa`, a VGA name, `none`, or `alpha(colour, 0..1)`
/// (the colour's alpha times the number, which may be a product `a*b`). `None` for anything else.
pub fn native_color(value: &str) -> Option<Rgba> {
    native_color_in(value, 0)
}

fn native_color_in(value: &str, depth: usize) -> Option<Rgba> {
    let v = value.trim();
    if v == "none" {
        return Some(Rgba { rgb: 0, a: 0 });
    }
    if let Some(hex) = v.strip_prefix('#') {
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let n = u32::from_str_radix(hex, 16).ok()?;
        return match hex.len() {
            3 => {
                let d = |sh: u32| ((n >> sh) & 0xf) * 0x11;
                Some(Rgba { rgb: d(8) << 16 | d(4) << 8 | d(0), a: 255 })
            }
            6 => Some(Rgba { rgb: n, a: 255 }),
            8 => Some(Rgba { rgb: n >> 8, a: n as u8 }),
            _ => None,
        };
    }
    if let Some(args) = v.strip_prefix("alpha(").and_then(|a| a.strip_suffix(')')) {
        if depth >= COLOR_DEPTH {
            return None;
        }
        let (c, k) = args.rsplit_once(',')?;
        let c = native_color_in(c, depth + 1)?;
        let k = match k.split_once('*') {
            Some((a, b)) => number(a)? * number(b)?.clamp(-FACTOR_MAX, FACTOR_MAX),
            None => number(k)?,
        };
        let k = k.clamp(0.0, 1.0);
        return Some(Rgba { a: (f32::from(c.a) * k).round() as u8, ..c });
    }
    NAMED.iter().find(|n| n.0 == v).map(|n| Rgba { rgb: n.1, a: 255 })
}

/// A plain decimal number, finite: digits with an optional sign and fraction.
pub fn number(s: &str) -> Option<f32> {
    let s = s.trim();
    let digits = s.strip_prefix(['-', '+']).unwrap_or(s);
    let ok = !digits.is_empty()
        && digits.len() <= 32
        && digits.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && digits.bytes().filter(|&b| b == b'.').count() <= 1
        && digits.bytes().any(|b| b.is_ascii_digit());
    if !ok {
        return None;
    }
    s.parse::<f32>().ok().filter(|v| v.is_finite())
}

/// The largest factor of a size product.
const FACTOR_MAX: f32 = 1000.0;

/// A native size: `N` theme pixels (a fraction is rounded), `Nc` cells, `N%` of `parent`, `A/B` `A` pixels, any
/// other text after the number pixels; `"<size>*<number>"` is that size times the number.
pub fn native_size(value: &str, parent: i32, axis: Axis) -> i32 {
    let (base, k) = match value.split_once('*') {
        Some((b, k)) => (b, number(k).unwrap_or(0.0).clamp(-FACTOR_MAX, FACTOR_MAX)),
        None => (value, 1.0),
    };
    let t = base.trim();
    let end = t.char_indices().find(|&(i, c)| !(c.is_ascii_digit() || c == '.' || (i == 0 && matches!(c, '-' | '+'))));
    let (n, rest) = t.split_at(end.map_or(t.len(), |e| e.0));
    let n = f64::from(number(n).unwrap_or(0.0));
    let cell = if axis == Axis::H { CELL_W } else { CELL_H };
    let v = match rest {
        "c" => n * f64::from(cell),
        r if r.starts_with('%') => n * f64::from(parent) / 100.0,
        _ => n,
    };
    let v = (v * f64::from(k)).round();
    v.clamp(-(1 << 30) as f64, (1 << 30) as f64) as i32
}

/// A native root's `scale`: `auto` is `None`; a number from 0.1 to 16.
fn zoom(v: &str) -> Option<f32> {
    number(v).map(|n| n.clamp(0.1, 16.0))
}

/// How a bitmap fills its box (video/bitmap_scale.c).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scale {
    /// Stretched to the box, nearest neighbour.
    #[default]
    Stretch,
    Center,
    Tiling,
    /// Aspect kept, fitting inside the box; the rest in the colour.
    MinFit,
    /// Aspect kept, covering the box.
    MaxFit,
}

/// The file of a bitmap spec.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum File {
    None,
    /// A path that may be opened: below the themes root and through no link.
    Found(PathBuf),
    /// Why the named file may not be read.
    Refused(String),
}

/// A bitmap value's file and the fields after it. A leading `(device)` keeps its commas.
fn split_file(part: &str) -> (&str, &str) {
    let from = if part.starts_with('(') { part.find(')').unwrap_or(0) } else { 0 };
    match part[from..].find(',') {
        Some(i) => (&part[..from + i], &part[from + i + 1..]),
        None => (part, ""),
    }
}

/// `file[,scale[,color[,#fill]]]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bitmap {
    pub file: File,
    pub scale: Scale,
    pub color: Option<u32>,
    /// `None` is BURG's -1: nothing is drawn when the file does not load. `Some(0)` is a solid fill in `color`,
    /// anything else a code point whose glyph is tiled.
    pub fill: Option<u32>,
}

impl Bitmap {
    /// One half of a bitmap value. `default_fill` is `Some(0)` for the screen's background, else `None`. The file
    /// is resolved relative to `themes_root` (`$$` gives absolute names below it).
    pub fn parse(part: &str, default_fill: Option<u32>, themes_root: &Path) -> Bitmap {
        let (file, rest) = split_file(part);
        let mut f = rest.split(',');
        let scale = match f.next().unwrap_or("") {
            "center" => Scale::Center,
            "tiling" => Scale::Tiling,
            "minfit" => Scale::MinFit,
            "maxfit" => Scale::MaxFit,
            _ => Scale::Stretch,
        };
        let color = f.next().and_then(color);
        let fill = match f.next() {
            Some(x) if x.starts_with('#') => Some(strtoul(&x[1..], 0).min(u64::from(u32::MAX)) as u32),
            _ => default_fill,
        };
        let file = match file {
            "" | "none" => File::None,
            name => match confine(themes_root, Path::new(""), name) {
                Ok(p) => File::Found(p),
                Err(e) => File::Refused(e),
            },
        };
        Bitmap { file, scale, color, fill }
    }

    pub fn path(&self) -> Option<&Path> {
        match &self.file {
            File::Found(p) => Some(p),
            _ => None,
        }
    }
}

/// A bitmap property of `node` for its selection state.
pub fn bitmap_of(sheet: &Sheet, node: &Node, key: &str, default_fill: Option<u32>, root: &Path) -> Option<Bitmap> {
    sheet.get_state(node, key).map(|v| sheet.bitmap(v, default_fill, root))
}

/// A font name mapped to psboot's built-in Inter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Font {
    /// SemiBold rather than Regular.
    pub bold: bool,
    /// Pixel size at 1080 lines.
    pub px: u32,
}

/// BURG's default graphics font, "Unifont Regular 16".
pub const DEFAULT_FONT: Font = Font { bold: false, px: 16 };

/// `Family Style Size`: `Bold` in a word after the family gives bold; the last word, when a number from 1 to 256,
/// is the size, else 16.
pub fn font(name: &str) -> Font {
    let words: Vec<&str> = name.split_whitespace().collect();
    let px = match words.last().map(|w| strtol(w)) {
        Some((n, "")) if (1..=256).contains(&n) => n as u32,
        _ => 16,
    };
    let bold = words.iter().skip(1).any(|w| w.contains("Bold"));
    Font { bold, px }
}

/// A font in psboot's two built-in weights: SemiBold for a weight above 500; its size in theme pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NativeFont {
    pub bold: bool,
    pub px: f32,
}

/// The largest font size, in theme pixels.
pub const FONT_PX_MAX: f32 = 256.0;

/// CSS's weight names.
const WEIGHTS: [(&str, u32); 9] = [
    ("Thin", 100),
    ("ExtraLight", 200),
    ("Light", 300),
    ("Regular", 400),
    ("Medium", 500),
    ("SemiBold", 600),
    ("Bold", 700),
    ("ExtraBold", 800),
    ("Black", 900),
];

/// A native font name, `Family [weight] <size>`: the weight a CSS name or 1 to 1000 (400 when none; another word
/// with `Bold` in it is 700, as BURG reads it), the size a number from 1 to [`FONT_PX_MAX`], fractions too (16
/// when none), or a product `a*b` of two. `Inter 600 25.5`, `Theme Bold 22`, `Inter 400 150*0.17`.
pub fn native_font(name: &str) -> NativeFont {
    let words: Vec<&str> = name.split_whitespace().take(8).collect();
    let size = |w: &str| match w.split_once('*') {
        Some((a, b)) => Some(number(a)? * number(b)?.clamp(-FACTOR_MAX, FACTOR_MAX)),
        None => number(w),
    };
    let (px, rest) = match words.split_last() {
        Some((last, rest)) => match size(last).filter(|n| (1.0..=FONT_PX_MAX).contains(n)) {
            Some(n) => (n, rest),
            None => (16.0, &words[..]),
        },
        None => (16.0, &words[..]),
    };
    let weight = rest.iter().skip(1).rev().find_map(|w| {
        let named = WEIGHTS.iter().find(|n| n.0 == *w).map(|n| n.1);
        let number = number(w).filter(|n| (1.0..=1000.0).contains(n)).map(|n| n as u32);
        named.or(number).or_else(|| w.contains("Bold").then_some(700))
    });
    NativeFont { bold: weight.unwrap_or(400) > 500, px }
}

pub fn font_of(sheet: &Sheet, node: &Node) -> Font {
    sheet.get(node, "font").map_or(DEFAULT_FONT, font)
}

/// The node a parameter path names from `node`: each part a direct child by name, else a descendant by `id`.
fn step<'a>(node: &'a mut Node, part: &str) -> Option<&'a mut Node> {
    if let Some(i) = node.children.iter().position(|c| c.name == part) {
        return node.children.get_mut(i);
    }
    let path = node.find_id(part)?;
    node.at_mut(&path)
}

/// `grub_dialog_set_parm`: sets the parameter `name` of a template's root `node` to `value` through the node's
/// `parameters` (`name=a.b.prop:...`). A name that is not listed is set as a property of `node` itself; a path
/// that names no node sets nothing.
pub fn set_parm(node: &mut Node, name: &str, value: &str) {
    let params = node.prop("parameters").unwrap_or("").to_string();
    let path = params.split(':').find_map(|p| p.split_once('=').filter(|(n, _)| *n == name).map(|(_, p)| p));
    let Some(path) = path else { return node.set(name, value) };
    let mut parts: Vec<&str> = path.split('.').collect();
    let key = parts.pop().unwrap_or("");
    let mut at = node;
    for p in parts {
        match step(at, p) {
            Some(n) => at = n,
            None => return,
        }
    }
    at.set(key, value);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::node::parse_str;

    fn tree(text: &str) -> Node {
        parse_str(Path::new("/themes"), text).0
    }

    #[test]
    fn own_property_wins() {
        let t = tree("class { text { color = red } a { color = blue } } s { text { color = green class = a } }");
        let s = Sheet::new(&t);
        assert_eq!(s.get(&t.children[1].children[0], "color"), Some("green"));
    }

    #[test]
    fn classes_are_looked_up_in_order_then_the_widget_type() {
        let t = tree(
            "class { text { color = red font = f } a { x = 1 } b { color = blue x = 2 } }
             s { text { class = \"a,b\" } text { class = zz } }",
        );
        let s = Sheet::new(&t);
        let n = &t.children[1].children[0];
        assert_eq!(s.get(n, "x"), Some("1"));
        assert_eq!(s.get(n, "color"), Some("blue"));
        assert_eq!(s.get(n, "font"), Some("f"));
        assert_eq!(s.get(&t.children[1].children[1], "color"), Some("red"));
    }

    #[test]
    fn no_inheritance_from_parents() {
        let t = tree("class { panel { color = red } } s { panel { color = blue text { } } }");
        let s = Sheet::new(&t);
        assert_eq!(s.get(&t.children[1].children[0].children[0], "color"), None);
    }

    #[test]
    fn no_type_class_for_a_node_that_is_no_widget() {
        let t = tree("class { thing { color = red } } s { thing { } }");
        assert_eq!(Sheet::new(&t).get(&t.children[1].children[0], "color"), None);
    }

    #[test]
    fn normal_and_selected_halves() {
        assert_eq!(pick("a:b", false), "a");
        assert_eq!(pick("a:b", true), "b");
        assert_eq!(pick("a", true), "a");
        assert_eq!(pick(":,,green,#0", false), "");
        assert_eq!(pick("x.png:", true), "");
        assert_eq!(pick("(hd0,1:x)/a:b", true), "b");
        assert_eq!(pick("(hd0,1:x)/a:b", false), "(hd0,1:x)/a");
    }

    #[test]
    fn a_plain_number_is_cells() {
        assert_eq!(size("3", 0, Axis::H), 24);
        assert_eq!(size("3", 0, Axis::V), 48);
        assert_eq!(size("-2", 0, Axis::H), -16);
    }

    #[test]
    fn a_percent_is_of_the_parent() {
        assert_eq!(size("50%", 300, Axis::H), 150);
        assert_eq!(size("80%", 0, Axis::H), 0);
        assert_eq!(size("100%/5", 64, Axis::V), 64);
    }

    #[test]
    fn a_slash_value_is_pixels_and_never_multiplied() {
        assert_eq!(size("20/1", 0, Axis::V), 20);
        assert_eq!(size("3/0", 0, Axis::H), 3);
        // As BURG: any suffix after the number means pixels.
        assert_eq!(size("5px", 0, Axis::H), 5);
        assert_eq!(size("abc", 0, Axis::H), 0);
    }

    #[test]
    fn text_mode_sizes_are_cells() {
        assert_eq!(cells("3", 0), 3);
        assert_eq!(cells("-2", 0), -2);
        assert_eq!(cells("64/5", 0), 5);
        assert_eq!(cells("50%", 79), 39);
        assert_eq!(cells("300/40%", 25), 10);
        assert_eq!(cells("50%/7", 80), 7);
        assert_eq!(cells("3/", 0), 0);
        assert_eq!(cells("5px", 0), 5);
        assert_eq!(cells("1/99999999999999999999", 0), 1 << 30);
        let t = tree("s { }");
        let s = Sheet::new(&t).in_mode(Mode::Text);
        assert_eq!((s.size("2", 0, Axis::V), s.size("16/1", 0, Axis::V), s.cell()), (2, 1, (1, 1)));
        assert_eq!((Sheet::new(&t).size("2", 0, Axis::V), Sheet::new(&t).cell()), (32, (8, 16)));
    }

    #[test]
    fn sizes_that_overflow_saturate() {
        assert_eq!(size("99999999999999999999999", 0, Axis::H), 1 << 30);
        assert_eq!(size("-99999999999999999999999%", i32::MAX, Axis::H), -(1 << 30));
        assert_eq!(size("999999999%", i32::MAX, Axis::H), 1 << 30);
    }

    #[test]
    fn hex_colours_are_numbers_not_css() {
        assert_eq!(color("#808080"), Some(0x808080));
        assert_eq!(color("#fff"), Some(0x000fff));
        assert_eq!(color("#ffffff/blue/black"), Some(0xffffff));
        assert_eq!(color("#zz"), Some(0));
        assert_eq!(color("#ffffffffffffffffffff"), Some(0xffffff));
    }

    #[test]
    fn native_colours_are_css_like() {
        let c = |rgb, a| Some(Rgba { rgb, a });
        assert_eq!(native_color("#fff"), c(0xffffff, 255));
        assert_eq!(native_color("#1a2"), c(0x11aa22, 255));
        assert_eq!(native_color(" #2f6fed "), c(0x2f6fed, 255));
        assert_eq!(native_color("#ffffff1f"), c(0xffffff, 0x1f));
        assert_eq!(native_color("light-gray"), c(0xaaaaaa, 255));
        assert_eq!(native_color("none"), c(0, 0));
        assert_eq!(native_color("alpha(#ffffff, 0.14)"), c(0xffffff, 36));
        assert_eq!(native_color("alpha(alpha(#000000, 0.5), 0.5)"), c(0, 64));
        assert_eq!(native_color("alpha(white, 7)"), c(0xffffff, 255));
        assert_eq!(native_color("alpha(#ffffff, 0.14*1.6)"), c(0xffffff, 57));
        assert_eq!(native_color("alpha(#2f6fed, 1*1.6)"), c(0x2f6fed, 255));
        for bad in [
            "alpha(#fff, 0.5*)",
            "alpha(#fff, 0.5*2*2)",
            "#ffff",
            "#12345",
            "#gggggg",
            "#+12",
            "gray",
            "White",
            "",
            "alpha(#fff)",
            "alpha(#fff, x)",
            "mix(red, blue, 0.5)",
        ] {
            assert_eq!(native_color(bad), None, "{bad}");
        }
        let deep = format!("{}#fff{}", "alpha(".repeat(9), ", 1)".repeat(9));
        assert_eq!(native_color(&deep), None);
        // An unknown or wholly transparent colour draws nothing; BURG's stay as they were.
        let t = tree("s { }");
        let n = Sheet::of(&t, Dialect::Native);
        assert_eq!((n.color("#fff"), n.color("none"), n.color("gray")), (Some(0xffffff), None, None));
        assert_eq!(n.rgba("#00000080"), c(0, 0x80));
        let b = Sheet::new(&t);
        assert_eq!((b.color("#fff"), b.color("gray"), b.rgba("#fff")), (Some(0xfff), Some(0xaaaaaa), c(0xfff, 255)));
        let root = Path::new("/t");
        assert_eq!(n.bitmap(",,#fff,#0", Some(0), root).color, Some(0xffffff));
        assert_eq!(n.bitmap(",,none", None, root).color, None);
        assert_eq!(b.bitmap(",,#fff,#0", Some(0), root), Bitmap::parse(",,#fff,#0", Some(0), root));
        assert_eq!(b.bitmap(",,#fff,#0", Some(0), root).color, Some(0xfff));
    }

    #[test]
    fn native_sizes_are_pixels() {
        assert_eq!(native_size("3", 0, Axis::H), 3);
        assert_eq!(native_size("-24", 0, Axis::V), -24);
        assert_eq!(native_size("25.5", 0, Axis::V), 26);
        assert_eq!((native_size("3c", 0, Axis::H), native_size("3c", 0, Axis::V)), (24, 48));
        assert_eq!(native_size("60%", 500, Axis::H), 300);
        assert_eq!(native_size("20/1", 0, Axis::V), 20);
        assert_eq!(native_size("5px", 0, Axis::H), 5);
        assert_eq!(native_size("abc", 0, Axis::H), 0);
        assert_eq!(native_size("150*1.7", 0, Axis::H), 255);
        assert_eq!(native_size("150*0.14", 0, Axis::H), 21);
        assert_eq!(native_size("50%*0.5", 200, Axis::H), 50);
        assert_eq!(native_size("2c*2", 0, Axis::V), 64);
        assert_eq!(native_size("10*x", 0, Axis::H), 0);
        assert_eq!(native_size("10*2*2", 0, Axis::H), 0);
        assert_eq!(native_size("99999999999999999999*1000", 0, Axis::H), 1 << 30);
        assert_eq!(native_size("-99999999999999999999%", i32::MAX, Axis::H), -(1 << 30));
        let t = tree("s { }");
        let n = Sheet::of(&t, Dialect::Native);
        assert_eq!((n.size("2", 0, Axis::V), n.size("2c", 0, Axis::V)), (2, 32));
        assert_eq!(n.in_mode(Mode::Text).size("2", 0, Axis::V), 2);
    }

    #[test]
    fn the_native_scale_is_psboots() {
        let t = tree("s { }");
        let n = Sheet::of(&t, Dialect::Native);
        assert_eq!((n.scale(720), n.scale(1080), n.scale(2160), n.scale(0)), (720.0 / 1080.0, 1.0, 2.0, 0.1));
        assert_eq!(Sheet::new(&t).scale(720), 1.0);
        for (v, want) in [("auto", 720.0 / 1080.0), ("1.5", 1.5), ("0", 0.1), ("1e9", 720.0 / 1080.0), ("99", 16.0)] {
            let t = tree(&format!("scale = \"{v}\""));
            assert_eq!(Sheet::of(&t, Dialect::Native).scale(720), want, "{v}");
            assert_eq!(Sheet::of(&t, Dialect::Burg).scale(720), 1.0);
        }
    }

    #[test]
    fn named_colours_use_the_vga_palette() {
        assert_eq!(color("light-gray"), Some(0xaaaaaa));
        assert_eq!(color("cyan/blue"), Some(0x00aaaa));
        assert_eq!(color("brown"), Some(0xaa5500));
        assert_eq!(color(""), None);
    }

    #[test]
    fn unknown_colour_names_are_light_gray() {
        assert_eq!(color("gray"), Some(0xaaaaaa));
        assert_eq!(color("light-grey"), Some(0xaaaaaa));
        assert_eq!(color("White"), Some(0xaaaaaa));
    }

    #[test]
    fn colours_follow_the_selection() {
        let mut t = tree("s { text { color = \"light-gray:black\" } }");
        let s = Sheet::new(&t);
        assert_eq!(color_of(&s, &t.children[0].children[0], "color"), Some(0xaaaaaa));
        t.children[0].children[0].selected = true;
        let s = Sheet::new(&t);
        assert_eq!(color_of(&s, &t.children[0].children[0], "color"), Some(0));
    }

    #[test]
    fn bitmap_fields() {
        let r = crate::tree::node::tests::scratch("bitmap");
        crate::tree::node::tests::put(&r, "t/a.png", "");
        let root = std::path::absolute(&r).unwrap();
        let b = Bitmap::parse(&format!("{}/t/a.png,maxfit,blue,#0", root.display()), None, &r);
        assert_eq!(b.file, File::Found(root.join("t/a.png")));
        assert_eq!((b.scale, b.color, b.fill), (Scale::MaxFit, Some(0x0000aa), Some(0)));
        let b = Bitmap::parse(",,blue", Some(0), &r);
        assert_eq!((b.file, b.scale, b.color, b.fill), (File::None, Scale::Stretch, Some(0x0000aa), Some(0)));
        let b = Bitmap::parse(",tiling,white/black,#0x2554", None, &r);
        assert_eq!((b.scale, b.fill), (Scale::Tiling, Some(0x2554)));
        assert_eq!(Bitmap::parse("none", None, &r).file, File::None);
        assert_eq!(Bitmap::parse("t/a.png,center", None, &r).scale, Scale::Center);
        assert_eq!(Bitmap::parse("t/a.png,bogus", None, &r).file, File::Found(root.join("t/a.png")));
    }

    #[test]
    fn a_bitmap_fill_defaults_per_widget() {
        assert_eq!(Bitmap::parse("x.png", None, Path::new("/t")).fill, None);
        assert_eq!(Bitmap::parse("x.png", Some(0), Path::new("/t")).fill, Some(0));
        assert_eq!(Bitmap::parse("x.png,,,0", None, Path::new("/t")).fill, None);
    }

    #[test]
    fn a_bitmap_file_is_confined() {
        let r = crate::tree::node::tests::scratch("bitmapout");
        for bad in ["/etc/passwd", "../x.png", "(hd0,1)/boot/x.png,center", "t/../../x.png"] {
            assert!(matches!(Bitmap::parse(bad, None, &r).file, File::Refused(_)), "{bad}");
        }
        crate::tree::node::tests::put(&r, "real.png", "");
        std::os::unix::fs::symlink(r.join("real.png"), r.join("link.png")).unwrap();
        assert!(matches!(Bitmap::parse("link.png", None, &r).file, File::Refused(_)));
        // Metro's `background = "#250040"` names a file, which is not there.
        let b = Bitmap::parse("#250040", Some(0), &r);
        assert!(matches!(b.file, File::Refused(_)));
        assert_eq!((b.color, b.fill), (None, Some(0)));
    }

    #[test]
    fn a_device_name_keeps_its_commas() {
        let b = Bitmap::parse("(hd0,1)/x.png,center,red", None, Path::new("/t"));
        assert_eq!((b.scale, b.color), (Scale::Center, Some(0xaa0000)));
    }

    #[test]
    fn font_names_give_weight_and_size() {
        assert_eq!(font("Helvetica Bold 27"), Font { bold: true, px: 27 });
        assert_eq!(font("Unifont Regular 16"), Font { bold: false, px: 16 });
        assert_eq!(font("Sans BoldItalic 12"), Font { bold: true, px: 12 });
        assert_eq!(font("Bold"), Font { bold: false, px: 16 });
        assert_eq!(font("Fixed Bold 0"), Font { bold: true, px: 16 });
        assert_eq!(font("x 99999999999999999999"), Font { bold: false, px: 16 });
        assert_eq!(font(""), DEFAULT_FONT);
    }

    #[test]
    fn parameters_set_through_paths() {
        let mut t = tree(
            "panel { parameters = \"class=image.class:title=panel.text.text:x=lbl.text\"
                     image { } panel { text { } } box { text { id = lbl } } }",
        );
        let p = &mut t.children[0];
        set_parm(p, "class", "ubuntu");
        set_parm(p, "title", "Ubuntu");
        set_parm(p, "x", "by id");
        set_parm(p, "other", "root");
        assert_eq!(p.children[0].prop("class"), Some("ubuntu"));
        assert_eq!(p.children[1].children[0].prop("text"), Some("Ubuntu"));
        assert_eq!(p.children[2].children[0].prop("text"), Some("by id"));
        assert_eq!(p.prop("other"), Some("root"));
    }

    #[test]
    fn a_parameter_path_that_names_nothing_sets_nothing() {
        let mut t = tree("panel { parameters = \"title=panel.text.text\" image { } }");
        let before = t.clone();
        set_parm(&mut t.children[0], "title", "x");
        assert_eq!(t, before);
    }

    #[test]
    fn native_font_names_give_weight_and_size() {
        let f = |n: &str| {
            let f = native_font(n);
            (f.bold, f.px)
        };
        assert_eq!(f("Inter 600 25.5"), (true, 25.5));
        assert_eq!(f("Inter 500 20"), (false, 20.0));
        assert_eq!(f("Inter SemiBold 18"), (true, 18.0));
        assert_eq!(f("Theme Bold 22"), (true, 22.0));
        assert_eq!(f("Inter Thin 22"), (false, 22.0));
        assert_eq!(f("Inter 24"), (false, 24.0));
        assert_eq!(f("Inter"), (false, 16.0));
        assert_eq!(f("Inter 900 99999"), (true, 16.0));
        assert_eq!(f("Inter 600 150*0.5"), (true, 75.0));
        assert_eq!((f("Inter 150*9"), f("Inter 600 1*2*3")), ((false, 16.0), (true, 16.0)));
        assert_eq!(f(""), (false, 16.0));
    }

    #[test]
    fn a_native_value_follows_the_nodes_states_by_precedence() {
        use crate::tree::state::{HOVER, OFF};
        let root = crate::tree::node::parse_str_in(
            Path::new("/themes"),
            "class { text { color = \"#111111\" color@hover = \"#222222\" color@off = \"#333333\" } }
             screen { text { color@selected = \"#444444\" } }",
            true,
        )
        .0;
        let sheet = Sheet::of(&root, Dialect::Native);
        let mut n = root.child("screen").unwrap().children[0].clone();
        let c = |n: &Node| color_of(&sheet, n, "color");
        assert_eq!(c(&n), Some(0x111111));
        n.run.states = HOVER;
        assert_eq!(c(&n), Some(0x222222));
        n.selected = true;
        assert_eq!(c(&n), Some(0x444444));
        n.run.states |= OFF;
        assert_eq!(c(&n), Some(0x333333));
        // BURG has no states: its own `normal:selected` half.
        let burg = tree("screen { text { color = \"red:blue\" color@hover = green } }");
        let mut b = burg.child("screen").unwrap().children[0].clone();
        (b.run.states, b.selected) = (HOVER, true);
        assert_eq!(color_of(&Sheet::new(&burg), &b, "color"), Some(0x0000aa));
        assert_eq!(Sheet::new(&burg).get_state(&b, "color"), Some("blue"));
    }
}
