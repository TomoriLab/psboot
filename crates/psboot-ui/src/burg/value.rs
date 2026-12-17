//! Property values (menu/ext/widget.c, menu/ext/data_type.c): lookup through `class`, `normal:selected`, sizes,
//! colours, bitmap specs, font names and the `parameters` of a template.
use super::tree::{Node, confine};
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

/// The root's `class` node: the style sheet, read in a mode.
#[derive(Clone, Copy, Default)]
pub struct Sheet<'a> {
    pub classes: Option<&'a Node>,
    pub mode: Mode,
}

impl<'a> Sheet<'a> {
    pub fn new(root: &'a Node) -> Sheet<'a> {
        Sheet { classes: root.child("class"), mode: Mode::Graphics }
    }

    pub fn in_mode(self, mode: Mode) -> Sheet<'a> {
        Sheet { mode, ..self }
    }

    /// A size value read in the sheet's mode: [`size`] or [`cells`].
    pub fn size(&self, value: &str, parent: i32, axis: Axis) -> i32 {
        match self.mode {
            Mode::Graphics => size(value, parent, axis),
            Mode::Text => cells(value, parent),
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
    sheet.get(node, key).and_then(|v| color(pick(v, node.selected)))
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
        let from = if part.starts_with('(') { part.find(')').unwrap_or(0) } else { 0 };
        let (file, rest) = match part[from..].find(',') {
            Some(i) => (&part[..from + i], &part[from + i + 1..]),
            None => (part, ""),
        };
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
    sheet.get(node, key).map(|v| Bitmap::parse(pick(v, node.selected), default_fill, root))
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
    use crate::burg::tree::parse_str;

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
        let r = crate::burg::tree::tests::scratch("bitmap");
        crate::burg::tree::tests::put(&r, "t/a.png", "");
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
        let r = crate::burg::tree::tests::scratch("bitmapout");
        for bad in ["/etc/passwd", "../x.png", "(hd0,1)/boot/x.png,center", "t/../../x.png"] {
            assert!(matches!(Bitmap::parse(bad, None, &r).file, File::Refused(_)), "{bad}");
        }
        crate::burg::tree::tests::put(&r, "real.png", "");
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
}
