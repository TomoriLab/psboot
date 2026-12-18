//! BURG's layout (menu/ext/widget.c `grub_widget_init`): natural sizes children first, then placement parents
//! first, then `grub_widget_scroll`. Everything is in theme pixels (cells in text mode) and saturating.
use super::draw::{TEXT_MAX, TextStyle, shown};
use super::keys;
use super::node::{Node, TREE_DEPTH};
use super::pf2;
use super::source::{self, Source};
use super::value::{Axis, Bitmap, Dialect, Kind, Mode, Sheet, int, pick};
use std::path::Path;

/// Nodes below this depth are not laid out. A menu puts a template's subtree inside the screen's, so a laid
/// tree may be twice as deep as a parsed one.
const DEPTH_MAX: usize = 2 * TREE_DEPTH + 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn shrink(self, s: Sides) -> Rect {
        Rect {
            x: self.x.saturating_add(s.l),
            y: self.y.saturating_add(s.t),
            w: self.w.saturating_sub(s.l).saturating_sub(s.r).max(0),
            h: self.h.saturating_sub(s.t).saturating_sub(s.b).max(0),
        }
    }

    pub fn right(self) -> i32 {
        self.x.saturating_add(self.w)
    }

    pub fn bottom(self) -> i32 {
        self.y.saturating_add(self.h)
    }

    pub fn intersect(self, o: Rect) -> Rect {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        let (r, b) = (self.right().min(o.right()), self.bottom().min(o.bottom()));
        Rect { x, y, w: r.saturating_sub(x).max(0), h: b.saturating_sub(y).max(0) }
    }

    pub fn is_empty(self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    #[cfg(test)]
    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }
}

/// Widths of the four sides of a frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sides {
    pub l: i32,
    pub r: i32,
    pub t: i32,
    pub b: i32,
}

impl Sides {
    fn plus(self, o: Sides) -> Sides {
        Sides {
            l: self.l.saturating_add(o.l),
            r: self.r.saturating_add(o.r),
            t: self.t.saturating_add(o.t),
            b: self.b.saturating_add(o.b),
        }
    }

    fn w(self) -> i32 {
        self.l.saturating_add(self.r)
    }

    fn h(self) -> i32 {
        self.t.saturating_add(self.b)
    }
}

/// What layout found for one node. Rectangles are absolute, in theme pixels.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Laid {
    /// `None`: the node is no widget, and it and its subtree are not drawn.
    pub kind: Option<Kind>,
    pub outer: Rect,
    /// Where the children go: `outer` less padding, border, frame and margin.
    pub inner: Rect,
    /// The part of the screen the node may draw on: its ancestors' inner areas.
    pub clip: Rect,
    /// Not hidden, a widget, and so are its ancestors.
    pub visible: bool,
    /// A panel's padding, border, nine-slice frame and margin, from the outside in. A screen has a margin only.
    pub padding: Sides,
    pub border: Sides,
    pub frame: Sides,
    pub margin: Sides,
    /// A `command` that maps to a fixed action, and a size above 0.
    pub focusable: bool,
    pub anchor: bool,
    /// How much smaller than its theme sizes a grid draws the node: 0 or 1, as they are.
    pub shrink: f32,
    w: i32,
    h: i32,
    fixed_w: bool,
    fixed_h: bool,
}

impl Laid {
    /// The border's outer edge: `outer` less the padding.
    pub fn border_rect(&self) -> Rect {
        self.outer.shrink(self.padding)
    }

    /// The nine-slice frame's outer edge: inside the border.
    pub fn frame_rect(&self) -> Rect {
        self.border_rect().shrink(self.border)
    }
}

/// What layout needs from outside: the style sheet, where files are, and the sizes of images and text.
pub struct Env<'a> {
    pub sheet: Sheet<'a>,
    pub themes_root: &'a Path,
    /// The natural size of an image file, `None` when it does not load.
    pub image_size: &'a dyn Fn(&Path) -> Option<(u32, u32)>,
    /// Width and line height of `text` in the font a `font` value names ([`pf2::DEFAULT`] where none does).
    pub text_size: &'a dyn Fn(&str, &str) -> (u32, u32),
}

impl Env<'_> {
    /// An image's size; none in text mode, where bitmaps never load.
    fn image(&self, p: &Path) -> Option<(u32, u32)> {
        if self.sheet.mode == Mode::Text { None } else { (self.image_size)(p) }
    }
}

/// How children flow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    TopToBottom,
    BottomToTop,
    LeftToRight,
    RightToLeft,
}

impl Direction {
    pub fn of(sheet: &Sheet, node: &Node) -> Direction {
        match sheet.get(node, "direction") {
            Some("bottom_to_top") => Direction::BottomToTop,
            Some("left_to_right") => Direction::LeftToRight,
            Some("right_to_left") => Direction::RightToLeft,
            _ => Direction::TopToBottom,
        }
    }

    pub fn horizontal(self) -> bool {
        matches!(self, Direction::LeftToRight | Direction::RightToLeft)
    }

    pub fn reverse(self) -> bool {
        matches!(self, Direction::BottomToTop | Direction::RightToLeft)
    }
}

fn wh(s: (u32, u32)) -> (i32, i32) {
    (s.0.min(1 << 30) as i32, s.1.min(1 << 30) as i32)
}

/// A property read for its sizes: in a native tree for the node's states ([`Sheet::get_state`]).
fn prop<'a>(s: &'a Sheet, node: &'a Node, key: &str) -> Option<&'a str> {
    match s.dialect {
        Dialect::Native => s.get_state(node, key),
        Dialect::Burg => s.get(node, key),
    }
}

fn get_size(env: &Env, node: &Node, key: &str, parent: i32, axis: Axis) -> Option<i32> {
    prop(&env.sheet, node, key).map(|v| env.sheet.size(v, parent, axis))
}

/// `<prefix>_size` for all four sides, each overridden by `<prefix>_left` and so on. All are horizontal sizes.
fn sides(env: &Env, node: &Node, prefix: &str) -> Sides {
    let all = get_size(env, node, &format!("{prefix}_size"), 0, Axis::H).unwrap_or(0);
    let one = |s: &str| get_size(env, node, &format!("{prefix}_{s}"), 0, Axis::H).unwrap_or(all);
    Sides { l: one("left"), r: one("right"), t: one("top"), b: one("bottom") }
}

/// The natural size of a frame piece: its normal image, else its selected one, else one cell for a fill.
fn piece(env: &Env, node: &Node, key: &str) -> Option<(i32, i32)> {
    let v = env.sheet.get(node, key)?;
    let halves = [false, true].map(|sel| Bitmap::parse(pick(v, sel), None, env.themes_root));
    let loaded = halves.iter().find_map(|b| b.path().and_then(|p| env.image(p)));
    loaded.map(wh).or_else(|| halves.iter().any(|b| b.fill.is_some()).then_some(env.sheet.cell()))
}

/// A native text's size `width` wide (`None`: as wide as it is): its rows wrapped as it is drawn, its letters as
/// far apart as its `tracking` says.
fn native_text(env: &Env, node: &Node, width: Option<i32>) -> (i32, i32) {
    let s = &env.sheet;
    let st = TextStyle::of(s, node);
    let t = st.shown(shown(s.text(node)));
    let font = s.get_state(node, "font").unwrap_or(pf2::DEFAULT);
    let w = |r: &str| {
        let gaps = st.tracking * r.chars().count() as f32;
        ((env.text_size)(r, font).0 as f32 + gaps).ceil().max(0.0) as u32
    };
    let line = wh((env.text_size)("", font)).1;
    match width.filter(|&w| w > 0 && st.wrap > 1) {
        Some(most) => {
            let rows = super::dialog::wrap(&t, most as u32, st.wrap, &w).len().max(1) as i32;
            (most, line.saturating_mul(rows))
        }
        None => (wh((w(&t), 0)).0, line),
    }
}

/// The natural size of a native picture source: a square of its `height` or `width` when it has one, else of
/// 64 pixels; a pad's button that is no shape is its name on a pill that high.
fn source_size(env: &Env, node: &Node, src: Source) -> (i32, i32) {
    let side = ["height", "width"].iter().find_map(|k| get_size(env, node, k, 0, Axis::H).filter(|&v| v > 0));
    let side = side.unwrap_or(64);
    match src {
        Source::Pad(name) if crate::look::shape(name).is_none() => {
            let text = (env.text_size)(name, &format!("Inter 600 {}", side as f32 * 0.5)).0 as f32;
            ((text + side as f32 * 0.6).ceil() as i32, side)
        }
        _ => (side, side),
    }
}

/// A native text's height when it wraps in `width`; `None` for any other node.
fn wrapped_height(env: &Env, node: &Node, width: i32) -> Option<i32> {
    let native_text = env.sheet.dialect == Dialect::Native && env.sheet.mode == Mode::Graphics;
    if !native_text || Kind::of(&node.name) != Some(Kind::Text) || TextStyle::of(&env.sheet, node).wrap < 2 {
        return None;
    }
    Some(self::native_text(env, node, Some(width)).1)
}

/// The natural size of the widget itself, without children.
fn own_size(env: &Env, node: &Node, kind: Kind) -> (i32, i32) {
    let s = &env.sheet;
    if s.mode == Mode::Graphics && s.dialect == Dialect::Native {
        match kind {
            Kind::Text => {
                let width = prop(s, node, "width").map(|v| s.size(v, 0, Axis::H));
                return native_text(env, node, width);
            }
            Kind::Image => {
                if let Some(src) = source::of(s, node) {
                    return source_size(env, node, src);
                }
            }
            _ => {}
        }
    }
    let text = |t: &str| {
        if s.mode == Mode::Text {
            return (t.chars().filter(|&c| c != '\n').take(TEXT_MAX).count() as i32, 1);
        }
        wh((env.text_size)(t, s.get(node, "font").unwrap_or(pf2::DEFAULT)))
    };
    let count = |key: &str, default: i64| s.get(node, key).map_or(default, int).clamp(0, 1000) as i32;
    // A bitmap's natural size, as `grub_menu_parse_bitmap` makes it: its picture's, else one cell for a fill.
    let bitmap = |v: &str| {
        let b = Bitmap::parse(v, None, env.themes_root);
        b.path().and_then(|p| env.image(p)).map(wh).or_else(|| b.fill.is_some().then_some(s.cell()))
    };
    match kind {
        Kind::Image => s.get_state(node, "image").and_then(bitmap).unwrap_or((0, 0)),
        Kind::Text => text(s.text(node)),
        Kind::Password => {
            let (w, h) = text("*");
            (w.saturating_mul(count("columns", 20)), h)
        }
        Kind::Edit | Kind::Term => {
            let (w, h) = text("m");
            (w.saturating_mul(count("columns", 20)), h.saturating_mul(count("lines", 1)))
        }
        // As `progressbar_init_size`: the bar's bitmap, else the background's.
        Kind::Progressbar => {
            let v = s.get(node, "image");
            v.and_then(|v| bitmap(pick(v, false)).or_else(|| bitmap(pick(v, true)))).unwrap_or((0, 0))
        }
        // As `circular_progress_init_size`: the background's size, and none without a tick.
        Kind::CircularProgress => {
            let one = |key: &str| s.get(node, key).and_then(|v| bitmap(pick(v, false)));
            one("tick").and(one("background")).unwrap_or((0, 0))
        }
        Kind::Screen | Kind::Panel => (0, 0),
    }
}

/// `min_*`/`max_*` against a parent of size 0, clamped to the screen.
fn min_max(env: &Env, node: &Node, v: i32, key: &str, screen: i32, axis: Axis) -> i32 {
    let lim = |k: String| get_size(env, node, &k, 0, axis).map(|x| x.min(screen));
    let mut v = v;
    if let Some(mx) = lim(format!("max_{key}")) {
        v = v.min(mx);
    }
    if let Some(mn) = lim(format!("min_{key}")) {
        v = v.max(mn);
    }
    v
}

/// `init_widget`: natural sizes, children first.
fn natural(node: &mut Node, env: &Env, screen: (i32, i32), depth: usize) {
    let kind = Kind::of(&node.name)
        .or_else(|| (env.sheet.dialect == Dialect::Native && node.name == "grid").then_some(Kind::Panel));
    node.laid = Laid { kind: kind.filter(|_| !node.run.dropped), ..Laid::default() };
    if depth > DEPTH_MAX {
        node.laid.kind = None;
        return;
    }
    for c in &mut node.children {
        natural(c, env, screen, depth + 1);
    }
    let Some(kind) = node.laid.kind else { return };
    let s = &env.sheet;
    let dir = Direction::of(s, node);
    let space = get_size(env, node, "space", 0, Axis::H).unwrap_or(0);
    let max_items = s.get(node, "max_items").map(int).filter(|&n| n > 0).unwrap_or(i64::MAX);
    let (mut main, mut cross, mut n) = (0i32, 0i32, 0i64);
    for c in node.children.iter().filter(|c| c.laid.kind.is_some()) {
        let (cm, cc) = if dir.horizontal() { (c.laid.w, c.laid.h) } else { (c.laid.h, c.laid.w) };
        if cm <= 0 {
            continue;
        }
        if n >= max_items {
            break;
        }
        if n > 0 {
            main = main.saturating_add(space);
        }
        main = main.saturating_add(cm);
        cross = cross.max(cc);
        n += 1;
    }
    let (cw, ch) = if dir.horizontal() { (main, cross) } else { (cross, main) };
    // As BURG: the children's size is no larger than the screen.
    let (cw, ch) = (cw.min(screen.0), ch.min(screen.1));
    let (ow, oh) = own_size(env, node, kind);
    let mut l = Laid { kind: Some(kind), ..Laid::default() };
    match kind {
        Kind::Panel => {
            l.padding = sides(env, node, "padding");
            l.border = sides(env, node, "border");
            l.margin = sides(env, node, "margin");
            let p = |k| piece(env, node, k);
            l.frame = Sides {
                l: p("left").map_or(0, |s| s.0),
                r: p("right").map_or(0, |s| s.0),
                t: p("top").map_or(0, |s| s.1),
                b: p("bottom").map_or(0, |s| s.1),
            };
        }
        Kind::Screen => l.margin = sides(env, node, "margin"),
        _ => {}
    }
    let deco = l.padding.plus(l.border).plus(l.frame).plus(l.margin);
    if kind == Kind::Screen {
        (l.w, l.h, l.fixed_w, l.fixed_h) = (screen.0, screen.1, true, true);
        node.laid = l;
        return;
    }
    match prop(s, node, "width") {
        Some(v) => (l.w, l.fixed_w) = (s.size(v, 0, Axis::H), true),
        None => {
            let w = min_max(env, node, cw.max(ow), "width", screen.0, Axis::H);
            l.w = w.saturating_add(deco.w());
        }
    }
    match prop(s, node, "height") {
        Some(v) => (l.h, l.fixed_h) = (s.size(v, 0, Axis::V), true),
        None => {
            let h = min_max(env, node, ch.max(oh), "height", screen.1, Axis::V);
            l.h = h.saturating_add(deco.h());
        }
    }
    node.laid = l;
}

/// Sets the node's own rectangles and flags, then places its children.
fn place(node: &mut Node, env: &Env, x: i32, y: i32, shown: bool, clip: Rect, depth: usize) {
    let s = &env.sheet;
    let command = s.get(node, "command").and_then(keys::action).is_some();
    let anchor = s.get(node, "anchor").is_some();
    let l = &mut node.laid;
    l.outer = Rect { x, y, w: l.w.max(0), h: l.h.max(0) };
    l.inner = l.outer.shrink(l.padding.plus(l.border).plus(l.frame).plus(l.margin));
    l.visible = shown && !node.hidden && l.kind.is_some();
    l.clip = clip;
    let sized = l.w > 0 && l.h > 0;
    l.focusable = command && sized;
    l.anchor = anchor && sized;
    place_children(node, env, depth);
}

/// A child's position along one axis from `attach_<start>`, `attach_<end>` or `attach_<center>`.
#[derive(Clone, Copy, Default)]
struct Attach {
    start: Option<i32>,
    end: Option<i32>,
    center: Option<i32>,
}

impl Attach {
    fn read(env: &Env, node: &Node, keys: [&str; 3], parent: i32, axis: Axis) -> Attach {
        let g = |k| get_size(env, node, k, parent, axis);
        Attach { start: g(keys[0]), end: g(keys[1]), center: g(keys[2]) }
    }

    fn fixed(self) -> bool {
        self.start.is_some() || self.end.is_some() || self.center.is_some()
    }

    /// As `init_size` sets x: `attach_left`, then `attach_right`, then `attach_hcenter`, the last one given wins.
    fn pos(self, parent: i32, len: i32) -> i32 {
        if let Some(c) = self.center {
            (parent.saturating_sub(len) / 2).saturating_add(c)
        } else if let Some(e) = self.end {
            parent.saturating_sub(len).saturating_sub(e)
        } else {
            self.start.unwrap_or(0)
        }
    }
}

/// `adjust_layout(node, 0)` and placement of each child.
fn place_children(node: &mut Node, env: &Env, depth: usize) {
    if node.laid.kind.is_none() || depth > DEPTH_MAX {
        for c in &mut node.children {
            c.laid.visible = false;
        }
        return;
    }
    if is_grid(&env.sheet, node) {
        return place_grid(node, env, depth);
    }
    let s = &env.sheet;
    let inner = node.laid.inner;
    let clip = node.laid.clip.intersect(inner);
    let shown = node.laid.visible;
    let (iw, ih) = (inner.w, inner.h);
    let dir = Direction::of(s, node);
    let horiz = dir.horizontal();
    let (inner_main, inner_cross) = if horiz { (iw, ih) } else { (ih, iw) };
    let space = get_size(env, node, "space", if horiz { iw } else { ih }, Axis::H).unwrap_or(0);
    let scroll = node.scroll;

    // init_size(child, 0): sizes against this node's inner area, then the attachments.
    let mut at: Vec<(Attach, Attach)> = Vec::with_capacity(node.children.len());
    for c in &mut node.children {
        if c.laid.kind.is_none() {
            at.push(Default::default());
            continue;
        }
        if let Some(v) = prop(s, c, "width") {
            (c.laid.w, c.laid.fixed_w) = (s.size(v, iw, Axis::H), true);
        }
        if let Some(v) = prop(s, c, "height") {
            (c.laid.h, c.laid.fixed_h) = (s.size(v, ih, Axis::V), true);
        }
        let ax = Attach::read(env, c, ["attach_left", "attach_right", "attach_hcenter"], iw, Axis::H);
        let ay = Attach::read(env, c, ["attach_top", "attach_bottom", "attach_vcenter"], ih, Axis::V);
        if let (Some(a), Some(b)) = (ax.start, ax.end) {
            (c.laid.w, c.laid.fixed_w) = (iw.saturating_sub(a).saturating_sub(b).max(0), true);
        }
        if let (Some(a), Some(b)) = (ay.start, ay.end) {
            (c.laid.h, c.laid.fixed_h) = (ih.saturating_sub(a).saturating_sub(b).max(0), true);
        }
        // A native text that wraps is as high as its rows are in the width it now has.
        if c.laid.fixed_w
            && !c.laid.fixed_h
            && let Some(h) = wrapped_height(env, c, c.laid.w)
        {
            c.laid.h = h;
        }
        at.push((ax, ay));
    }
    let main_of = |c: &Node| if horiz { c.laid.w } else { c.laid.h };
    // As BURG: a child flows when it has a size and no attachment; one attached on one axis only is aligned on the
    // other axis alone.
    let flows: Vec<bool> = (node.children.iter().zip(&at))
        .map(|(c, (ax, ay))| c.laid.kind.is_some() && c.laid.w > 0 && c.laid.h > 0 && !ax.fixed() && !ay.fixed())
        .collect();

    let extends = |c: &Node| s.get(c, "extend").is_some();
    let mut content = 0i32;
    let mut count = 0i32;
    for (n, (c, _)) in node.children.iter().zip(&flows).filter(|f| *f.1).enumerate() {
        if n > 0 {
            content = content.saturating_add(space);
        }
        content = content.saturating_add(main_of(c));
        count += i32::from(extends(c));
    }
    let mut extra = inner_main.saturating_sub(content);
    // As BURG: a reverse flow starts at the content's size, not the inner size, unless a child extends into spare
    // space.
    let mut cursor = match (dir.reverse(), extra > 0 && count > 0) {
        (false, _) => 0,
        (true, true) => inner_main,
        (true, false) => content,
    };
    // A native container places the whole flow in its spare room by its own `justify`, else its `halign` along
    // a row or `valign` along a column.
    if s.dialect == Dialect::Native && count == 0 && extra > 0 {
        let words = if horiz { ["left", "center", "right"] } else { ["top", "center", "bottom"] };
        let own = if horiz { "halign" } else { "valign" };
        let word = s.get(node, "justify").or_else(|| s.get(node, own));
        let word = match word {
            Some("start") => Some(words[0]),
            Some("end") => Some(words[2]),
            w => w,
        };
        let mut len = content;
        Align::read(word, words).apply(&mut cursor, &mut len, inner_main);
    }
    // As BURG: every extending child gets the same share of the spare space, whatever its `extend` value.
    extra = extra.max(0);
    if count > 1 {
        extra /= count;
    }
    for ((c, &flow), &(ax, ay)) in node.children.iter_mut().zip(&flows).zip(&at) {
        if c.laid.kind.is_none() {
            place(c, env, inner.x, inner.y, false, clip, depth + 1);
            continue;
        }
        let halign = Align::read(s.get(c, "halign"), ["left", "center", "right"]);
        let valign = Align::read(s.get(c, "valign"), ["top", "center", "bottom"]);
        let mut x = if ax.fixed() { ax.pos(iw, c.laid.w) } else { 0 };
        let mut y = if ay.fixed() { ay.pos(ih, c.laid.h) } else { 0 };
        let sized = c.laid.w > 0 && c.laid.h > 0;
        if flow {
            let (main_align, cross_align) = if horiz { (halign, valign) } else { (valign, halign) };
            let (mut len, mut cross) = if horiz { (c.laid.w, c.laid.h) } else { (c.laid.h, c.laid.w) };
            let slot = if extends(c) { len.saturating_add(extra) } else { len };
            let mut m = if dir.reverse() {
                cursor = cursor.saturating_sub(slot);
                let m = cursor;
                cursor = cursor.saturating_sub(space);
                m
            } else {
                let m = cursor;
                cursor = cursor.saturating_add(slot).saturating_add(space);
                m
            };
            m = m.saturating_add(scroll);
            let mut x2 = 0i32;
            if extends(c) {
                main_align.apply(&mut m, &mut len, slot);
            }
            cross_align.apply(&mut x2, &mut cross, inner_cross);
            if horiz {
                (x, y, c.laid.w, c.laid.h) = (m, x2, len, cross);
            } else {
                (x, y, c.laid.w, c.laid.h) = (x2, m, cross, len);
            }
        } else if sized && ax.fixed() != ay.fixed() {
            if ax.fixed() {
                valign.apply(&mut y, &mut c.laid.h, ih);
            } else {
                halign.apply(&mut x, &mut c.laid.w, iw);
            }
        }
        place(c, env, inner.x.saturating_add(x), inner.y.saturating_add(y), shown, clip, depth + 1);
    }
}

/// Cells a grid places at most, shrink steps it tries at most, rows it shows at most.
pub const GRID_CELLS: usize = 512;
pub const SHRINK_STEPS: usize = 8;
pub const GRID_ROWS: usize = 64;

/// A native `grid`: its children in rows of cells, as psboot's own look places its entries.
pub fn is_grid(s: &Sheet, node: &Node) -> bool {
    s.dialect == Dialect::Native && s.mode == Mode::Graphics && node.name == "grid"
}

/// How a grid places its cells.
struct Grid {
    /// A cell's size, and the room between two cells of a row, at full size.
    cell: (i32, i32),
    space: i32,
    /// The sizes it tries, largest first, until all its rows fit.
    shrink: Vec<f32>,
    /// Where the rows go in the spare room, from the top (0) to the bottom (1); where each row goes across.
    place: f32,
    across: f32,
    max_rows: usize,
}

impl Grid {
    fn read(env: &Env, node: &Node, first: Option<&Node>) -> Grid {
        let s = &env.sheet;
        let inner = node.laid.inner;
        let size = |k: &str, parent: i32, axis: Axis, own: i32| {
            get_size(env, node, k, parent, axis).unwrap_or(own).clamp(1, 1 << 20)
        };
        let num = |k: &str| s.get_state(node, k).and_then(super::value::number).filter(|n| n.is_finite());
        let mut shrink: Vec<f32> = (s.get_state(node, "shrink").unwrap_or("1").split_whitespace())
            .filter_map(super::value::number)
            .filter(|k| k.is_finite())
            .map(|k| k.clamp(0.1, 1.0))
            .take(SHRINK_STEPS)
            .collect();
        if shrink.is_empty() {
            shrink.push(1.0);
        }
        Grid {
            cell: (
                size("cell_width", inner.w, Axis::H, first.map_or(1, |c| c.laid.w)),
                size("cell_height", inner.h, Axis::V, first.map_or(1, |c| c.laid.h)),
            ),
            space: get_size(env, node, "space", inner.w, Axis::H).unwrap_or(0).clamp(0, 1 << 20),
            shrink,
            place: num("place").map_or(0.5, |p| p.clamp(0.0, 1.0)),
            across: match s.get_state(node, "rows_align") {
                Some("left") => 0.0,
                Some("right") => 1.0,
                _ => 0.5,
            },
            max_rows: s.get_state(node, "max_rows").map_or(GRID_ROWS as i64, int).clamp(1, GRID_ROWS as i64) as usize,
        }
    }
}

/// A grid's children in rows of cells of [`Grid`]: as many across as fit, at the first shrink step at which all
/// rows fit (else the last), the rows around the selected child shown and the others hidden.
fn place_grid(node: &mut Node, env: &Env, depth: usize) {
    let inner = node.laid.inner;
    let clip = node.laid.clip.intersect(inner);
    let shown = node.laid.visible;
    let cells: Vec<usize> =
        (0..node.children.len()).filter(|&i| node.children[i].laid.kind.is_some()).take(GRID_CELLS).collect();
    let g = Grid::read(env, node, cells.first().map(|&i| &node.children[i]));
    let n = cells.len();
    let (rw, rh) = (inner.w.max(0) as f32, inner.h.max(1) as f32);
    let mut fit = (1.0, 1, 0, 0);
    for &k in &g.shrink {
        let (pitch, ch) = ((g.cell.0 + g.space) as f32 * k, g.cell.1 as f32 * k);
        let cols = ((rw / pitch.max(1.0)) as usize).clamp(1, n.max(1));
        let rows = n.div_ceil(cols);
        let fits = ((rh / ch.max(1.0)) as usize).clamp(1, g.max_rows);
        fit = (k, cols, rows, fits.min(rows));
        if fit.3 == rows {
            break;
        }
    }
    let (k, cols, rows, many) = fit;
    let picked = cells.iter().position(|&i| node.children[i].selected);
    let first = match picked {
        Some(p) => (p / cols).saturating_sub(many.saturating_sub(1)),
        None => node.scroll.max(0) as usize,
    }
    .min(rows - many);
    node.scroll = first as i32;
    let (pitch, cw, ch) = ((g.cell.0 + g.space) as f32 * k, g.cell.0 as f32 * k, g.cell.1 as f32 * k);
    let y0 = inner.y as f32 + (rh - many as f32 * ch) * g.place;
    let far = Rect { x: -(1 << 28), y: -(1 << 28), w: 1 << 29, h: 1 << 29 };
    let mut at = 0;
    for i in 0..node.children.len() {
        let c = &mut node.children[i];
        let cell = (at < n && cells[at] == i).then(|| {
            at += 1;
            at - 1
        });
        let Some(j) = cell.filter(|&j| j / cols >= first && j / cols < first + many) else {
            place(c, env, inner.x, inner.y, false, clip, depth + 1);
            continue;
        };
        let (r, col) = (j / cols, j % cols);
        let in_row = (n - r * cols).min(cols);
        let x0 = inner.x as f32 + (rw - in_row as f32 * pitch) * g.across;
        let x = (x0 + col as f32 * pitch + (pitch - cw) / 2.0).round() as i32;
        let y = (y0 + (r - first) as f32 * ch).round() as i32;
        (c.laid.w, c.laid.h, c.laid.fixed_w, c.laid.fixed_h) = (g.cell.0, g.cell.1, true, true);
        place(c, env, x, y, shown, far, depth + 1);
        if k < 1.0 {
            scaled(c, x, y, k);
        }
        clipped(c, clip);
    }
}

/// The laid subtree of `n` made `k` times as large about (x, y).
fn scaled(n: &mut Node, x: i32, y: i32, k: f32) {
    let p = |v: i32, o: i32| (o as f32 + (v as f32 - o as f32) * k).round() as i32;
    let len = |v: i32| (v as f32 * k).round() as i32;
    let r = |r: Rect| Rect { x: p(r.x, x), y: p(r.y, y), w: len(r.w), h: len(r.h) };
    let sides = |s: Sides| Sides { l: len(s.l), r: len(s.r), t: len(s.t), b: len(s.b) };
    let l = &mut n.laid;
    (l.outer, l.inner, l.clip) = (r(l.outer), r(l.inner), r(l.clip));
    (l.padding, l.border, l.frame, l.margin) = (sides(l.padding), sides(l.border), sides(l.frame), sides(l.margin));
    l.shrink = k;
    for c in &mut n.children {
        scaled(c, x, y, k);
    }
}

/// The laid subtree of `n` drawn inside `clip` only.
fn clipped(n: &mut Node, clip: Rect) {
    n.laid.clip = n.laid.clip.intersect(clip);
    for c in &mut n.children {
        clipped(c, clip);
    }
}

/// `halign` or `valign` as `adjust_layout` reads them: anything but the three words stretches.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Align {
    Start,
    Center,
    End,
    Extend,
}

impl Align {
    fn read(v: Option<&str>, words: [&str; 3]) -> Align {
        match v {
            Some(v) if v == words[0] => Align::Start,
            Some(v) if v == words[1] => Align::Center,
            Some(v) if v == words[2] => Align::End,
            _ => Align::Extend,
        }
    }

    /// `align_x`/`align_y`: places or stretches a length at `pos` in `room`; nothing when it does not fit.
    fn apply(self, pos: &mut i32, len: &mut i32, room: i32) {
        let delta = room.saturating_sub(*len);
        if delta <= 0 {
            return;
        }
        match self {
            Align::Extend => *len = len.saturating_add(delta),
            Align::Center => *pos = pos.saturating_add(delta >> 1),
            Align::End => *pos = pos.saturating_add(delta),
            Align::Start => {}
        }
    }
}

/// Lays out `screen` (the clone of the theme's `screen` node) on a `w` x `h` theme-pixel screen. Each node's
/// `laid` holds the result.
pub fn layout(screen: &mut Node, env: &Env, w: i32, h: i32) {
    let (w, h) = (w.max(0), h.max(0));
    natural(screen, env, (w, h), 0);
    (screen.laid.w, screen.laid.h) = (w, h);
    let all = Rect { x: 0, y: 0, w, h };
    place(screen, env, 0, 0, true, all, 0);
}

/// `grub_dialog_popup`'s `grub_widget_init`: `node`, added as the last child of the laid `screen`, is laid out
/// alone as BURG lays out a dialog or popup: its natural size; `width`, `height` and `attach_*` against the
/// screen's inner area; at that area's corner on an axis nothing attaches; never stretched; the screen's other
/// children stay where they are.
pub fn layout_over(screen: &Node, node: &mut Node, env: &Env) {
    let (outer, inner) = (screen.laid.outer, screen.laid.inner);
    natural(node, env, (outer.w, outer.h), 1);
    let clip = screen.laid.clip.intersect(inner);
    if node.laid.kind.is_none() {
        place(node, env, inner.x, inner.y, false, clip, 1);
        return;
    }
    let s = &env.sheet;
    let (iw, ih) = (inner.w, inner.h);
    if let Some(v) = prop(s, node, "width") {
        (node.laid.w, node.laid.fixed_w) = (s.size(v, iw, Axis::H), true);
    }
    if let Some(v) = prop(s, node, "height") {
        (node.laid.h, node.laid.fixed_h) = (s.size(v, ih, Axis::V), true);
    }
    let ax = Attach::read(env, node, ["attach_left", "attach_right", "attach_hcenter"], iw, Axis::H);
    let ay = Attach::read(env, node, ["attach_top", "attach_bottom", "attach_vcenter"], ih, Axis::V);
    if let (Some(a), Some(b)) = (ax.start, ax.end) {
        (node.laid.w, node.laid.fixed_w) = (iw.saturating_sub(a).saturating_sub(b).max(0), true);
    }
    if let (Some(a), Some(b)) = (ay.start, ay.end) {
        (node.laid.h, node.laid.fixed_h) = (ih.saturating_sub(a).saturating_sub(b).max(0), true);
    }
    let x = if ax.fixed() { ax.pos(iw, node.laid.w) } else { 0 };
    let y = if ay.fixed() { ay.pos(ih, node.laid.h) } else { 0 };
    place(node, env, inner.x.saturating_add(x), inner.y.saturating_add(y), screen.laid.visible, clip, 1);
}

/// `grub_widget_scroll`: shifts the flowing siblings of the node at `path` (from `screen`) along their parent's
/// main axis so that the node lies inside the part of the parent's inner area that is not clipped. Layout keeps the
/// shift in the parent's `scroll`. Returns whether anything moved.
pub fn scroll_to(screen: &mut Node, env: &Env, path: &[usize]) -> bool {
    let Some((&last, up)) = path.split_last() else { return false };
    let Some(parent) = screen.at_mut(up).filter(|p| !is_grid(&env.sheet, p)) else { return false };
    let Some(c) = parent.children.get(last) else { return false };
    let horiz = Direction::of(&env.sheet, parent).horizontal();
    let (o, mut i) = (c.laid.outer, parent.laid.inner);
    // A parent wider than its own parent is drawn clipped to it, so the node must come inside the part that shows.
    let shown = i.intersect(parent.laid.clip);
    if !shown.is_empty() {
        i = shown;
    }
    let (s, e, is, ie) = if horiz { (o.x, o.right(), i.x, i.right()) } else { (o.y, o.bottom(), i.y, i.bottom()) };
    let delta = if s < is || e.saturating_sub(s) > ie.saturating_sub(is) {
        is.saturating_sub(s)
    } else if e > ie {
        ie.saturating_sub(e)
    } else {
        0
    };
    if delta == 0 {
        return false;
    }
    parent.scroll = parent.scroll.saturating_add(delta);
    place_children(parent, env, up.len());
    true
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::tree::node::parse_str;
    use std::path::PathBuf;

    /// Images are 10 x 20 unless their file name starts with `wxh-`, as in `$$/24x8-left.png`; text is 8 px per
    /// character (bold 9) and `px` high.
    pub(crate) fn fake_image(p: &Path) -> Option<(u32, u32)> {
        let name = p.file_name()?.to_str()?;
        if name.starts_with("missing") {
            return None;
        }
        let dims = name.split('-').next()?;
        match dims.split_once('x') {
            Some((w, h)) => Some((w.parse().ok()?, h.parse().ok()?)),
            None => Some((10, 20)),
        }
    }

    pub(crate) fn fake_text(t: &str, font: &str) -> (u32, u32) {
        let f = crate::tree::value::font(font);
        (t.chars().count() as u32 * if f.bold { 9 } else { 8 }, f.px)
    }

    /// `text` parsed in a new themes root that holds an empty file for each `$$/name` it names.
    pub(crate) fn setup(text: &str) -> (PathBuf, Node) {
        let dir = crate::tree::node::tests::scratch("layout");
        for part in text.split("$$/").skip(1) {
            let name: String = part.chars().take_while(|c| !matches!(c, '"' | ':' | ',')).collect();
            crate::tree::node::tests::put(&dir, &name, "");
        }
        let root = parse_str(&dir, text).0;
        (dir, root)
    }

    pub(crate) fn env<'a>(root: &'a Node, dir: &'a Path) -> Env<'a> {
        Env { sheet: Sheet::new(root), themes_root: dir, image_size: &fake_image, text_size: &fake_text }
    }

    /// Lays out the `screen` of `text` at `w` x `h`.
    pub(crate) fn laid(text: &str, w: i32, h: i32) -> (Node, Node) {
        let (dir, root) = setup(text);
        let mut screen = root.child("screen").cloned().unwrap_or_default();
        layout(&mut screen, &env(&root, &dir), w, h);
        (root, screen)
    }

    /// Lays out the `screen` of `text`, read as a native tree, at `w` x `h`.
    fn native(text: &str, w: i32, h: i32) -> Node {
        let dir = crate::tree::node::tests::scratch("native-layout");
        let root = parse_str(&dir, text).0;
        let mut screen = root.child("screen").cloned().unwrap_or_default();
        let env = Env { sheet: Sheet::of(&root, Dialect::Native), ..env(&root, &dir) };
        layout(&mut screen, &env, w, h);
        screen
    }

    fn r(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn a_native_container_places_its_flow_along_the_main_axis() {
        let kids = "panel { width = 10 height = 10 } panel { width = 20 height = 10 }";
        let row = |own: &str| {
            format!("screen {{ panel {{ width = 100 height = 40 direction = left_to_right {own} {kids} }} }}")
        };
        let xs = |s: &Node| (at(s, &[0, 0]).outer.x, at(s, &[0, 1]).outer.x);
        assert_eq!(xs(&native(&row(""), 100, 100)), (0, 10));
        assert_eq!(xs(&native(&row("halign = center"), 100, 100)), (35, 45));
        assert_eq!(xs(&native(&row("halign = right"), 100, 100)), (70, 80));
        assert_eq!(xs(&native(&row("justify = end halign = left"), 100, 100)), (70, 80));
        assert_eq!(xs(&native(&row("justify = center"), 100, 100)), (35, 45));
        // A column by its `valign`; a reverse flow keeps its order in the moved block.
        let col = |own: &str| format!("screen {{ panel {{ width = 100 height = 100 {own} {kids} }} }}");
        let ys = |s: &Node| (at(s, &[0, 0]).outer.y, at(s, &[0, 1]).outer.y);
        assert_eq!(ys(&native(&col("valign = center"), 100, 100)), (40, 50));
        assert_eq!(ys(&native(&col("valign = bottom direction = bottom_to_top"), 100, 100)), (90, 80));
        // An extending child takes the room instead; BURG ignores the container's own alignment.
        let ext = "screen { panel { width = 100 height = 40 direction = left_to_right halign = center
                     panel { width = 10 height = 10 extend = 1 } panel { width = 20 height = 10 } } }";
        assert_eq!(xs(&native(ext, 100, 100)), (0, 80));
        let (_, s) = laid(&row("halign = center"), 200, 200);
        assert_eq!(xs(&s), (0, 80));
    }

    fn at<'a>(n: &'a Node, path: &[usize]) -> &'a Laid {
        &n.at(path).unwrap().laid
    }

    #[test]
    fn the_screen_fills_the_screen_less_its_margin() {
        let (_, s) = laid("screen { margin_size = 1 margin_top = 2 }", 800, 600);
        assert_eq!(s.laid.outer, r(0, 0, 800, 600));
        // Vertical margins use the cell width too.
        assert_eq!(s.laid.inner, r(8, 16, 784, 576));
    }

    #[test]
    fn children_flow_top_to_bottom_with_space_and_stretch_across() {
        let (_, s) =
            laid("screen { space = 1 panel { width = 1/1 height = 2 } panel { width = 1/1 height = 3 } }", 100, 200);
        assert_eq!(at(&s, &[0]).outer, r(0, 0, 100, 32));
        assert_eq!(at(&s, &[1]).outer, r(0, 40, 100, 48));
    }

    #[test]
    fn left_to_right_flows_along_x() {
        let t =
            "screen { direction = left_to_right panel { width = 2 height = 1/1 } panel { width = 3 height = 1/1 } }";
        let (_, s) = laid(t, 100, 50);
        assert_eq!(at(&s, &[0]).outer, r(0, 0, 16, 50));
        assert_eq!(at(&s, &[1]).outer, r(16, 0, 24, 50));
    }

    #[test]
    fn reverse_flows_start_at_the_content_size() {
        let t = "screen { panel { height = 200 direction = bottom_to_top
                   panel { width = 1/1 height = 1 } panel { width = 1/1 height = 2 } } }";
        let (_, s) = laid(t, 100, 400);
        // As BURG: the block of content (48 px) sits at the top, its first child at the bottom of it.
        assert_eq!(at(&s, &[0, 0]).outer, r(0, 32, 100, 16));
        assert_eq!(at(&s, &[0, 1]).outer, r(0, 0, 100, 32));
        let t = "screen { panel { width = 100/1 height = 100/1 direction = right_to_left
                   panel { width = 1 height = 1/1 } panel { width = 2 height = 1/1 } } }";
        let (_, s) = laid(t, 400, 100);
        assert_eq!(at(&s, &[0, 0]).outer, r(16, 0, 8, 100));
        assert_eq!(at(&s, &[0, 1]).outer, r(0, 0, 16, 100));
    }

    #[test]
    fn reverse_flows_start_at_the_inner_size_with_an_extend_child() {
        let t = "screen { panel { height = 200/1 direction = bottom_to_top
                   panel { width = 1/1 height = 1 } panel { width = 1/1 height = 2 extend = 1 } } }";
        let (_, s) = laid(t, 100, 400);
        assert_eq!(at(&s, &[0, 0]).outer, r(0, 184, 100, 16));
        assert_eq!(at(&s, &[0, 1]).outer, r(0, 0, 100, 184));
    }

    #[test]
    fn extend_shares_the_spare_space_equally_by_integer_division() {
        let t = "screen { direction = left_to_right panel { width = 10/1 height = 1/1 extend = 1 }
                   panel { width = 10/1 height = 1/1 extend = 2 } panel { width = 10/1 height = 1/1 } }";
        let (_, s) = laid(t, 101, 10);
        // 71 spare: 35 each whatever the value, one pixel left over.
        assert_eq!(at(&s, &[0]).outer, r(0, 0, 45, 10));
        assert_eq!(at(&s, &[1]).outer, r(45, 0, 45, 10));
        assert_eq!(at(&s, &[2]).outer, r(90, 0, 10, 10));
        // `extend = 0` extends too.
        let t = "screen { direction = left_to_right panel { width = 10/1 height = 1/1 extend = 0 } }";
        assert_eq!(at(&laid(t, 101, 10).1, &[0]).outer, r(0, 0, 101, 10));
    }

    #[test]
    fn halign_and_valign_stop_the_stretch() {
        let t = "screen { panel { width = 10/1 height = 1/1 halign = center }
                   panel { width = 10/1 height = 1/1 halign = right } panel { width = 10/1 height = 1/1 halign = left }
                   panel { width = 1/1 height = 1/1 } panel { width = 1/1 height = 1/1 halign = top } }";
        let (_, s) = laid(t, 100, 100);
        assert_eq!(at(&s, &[0]).outer, r(45, 0, 10, 1));
        assert_eq!(at(&s, &[1]).outer, r(90, 1, 10, 1));
        assert_eq!(at(&s, &[2]).outer, r(0, 2, 10, 1));
        assert_eq!(at(&s, &[3]).outer, r(0, 3, 100, 1));
        // halign reads left, center and right only; anything else stretches.
        assert_eq!(at(&s, &[4]).outer, r(0, 4, 100, 1));
        let t = "screen { direction = left_to_right panel { width = 1/1 height = 1/1 valign = bottom } }";
        assert_eq!(at(&laid(t, 10, 10).1, &[0]).outer, r(0, 9, 1, 1));
    }

    #[test]
    fn a_fixed_cross_size_is_stretched_too() {
        let (_, s) = laid("screen { panel { width = 5/1 height = 1/1 } }", 100, 100);
        assert_eq!(at(&s, &[0]).outer, r(0, 0, 100, 1));
    }

    #[test]
    fn a_child_without_a_size_on_either_axis_is_not_stretched() {
        let (_, s) = laid("screen { panel { height = 1/1 } panel { width = 1/1 height = 1/1 } }", 100, 100);
        assert_eq!(at(&s, &[0]).outer, r(0, 0, 0, 1));
        assert_eq!(at(&s, &[1]).outer, r(0, 0, 100, 1));
    }

    /// As `adjust_layout`: on the main axis an extending child's `valign` (`halign` in a row) places it in its share
    /// of the spare space, and stretches it there when not given; a child that does not extend is not moved.
    #[test]
    fn an_extending_child_is_aligned_in_its_share_along_the_flow() {
        let t = "screen { panel { width = 1/1 height = 10/1 extend = 1 valign = center }
                   panel { width = 1/1 height = 10/1 valign = center } panel { width = 1/1 height = 10/1 extend = 1 } }";
        let (_, s) = laid(t, 100, 100);
        // 70 spare, 35 for each extending child.
        assert_eq!(at(&s, &[0]).outer, r(0, 17, 100, 10));
        assert_eq!(at(&s, &[1]).outer, r(0, 45, 100, 10));
        assert_eq!(at(&s, &[2]).outer, r(0, 55, 100, 45));
        let t = "screen { direction = left_to_right panel { width = 10/1 height = 1/1 extend = 1 halign = right }
                   panel { width = 10/1 height = 1/1 extend = 1 halign = left valign = top } }";
        let (_, s) = laid(t, 100, 20);
        assert_eq!(at(&s, &[0]).outer, r(40, 0, 10, 20));
        assert_eq!(at(&s, &[1]).outer, r(50, 0, 10, 1));
    }

    #[test]
    fn nothing_shrinks_and_content_overflows() {
        let (_, s) = laid("screen { panel { panel { width = 500/1 height = 1/1 halign = center } } }", 100, 100);
        assert_eq!(at(&s, &[0]).outer, r(0, 0, 100, 1));
        assert_eq!(at(&s, &[0, 0]).outer, r(0, 0, 500, 1));
    }

    #[test]
    fn attach_edges_and_centres() {
        let t = "screen { panel { width = 10/1 height = 10/1 attach_left = 5/1 attach_top = 1 }
                   panel { width = 10/1 height = 10/1 attach_right = 1 attach_bottom = 6/1 }
                   panel { width = 10/1 height = 10/1 attach_hcenter = 2/1 attach_vcenter = -1 }
                   panel { attach_left = 1/1 attach_right = 2/1 attach_top = 3/1 attach_bottom = 4/1 } }";
        let (_, s) = laid(t, 100, 100);
        assert_eq!(at(&s, &[0]).outer, r(5, 16, 10, 10));
        assert_eq!(at(&s, &[1]).outer, r(82, 84, 10, 10));
        assert_eq!(at(&s, &[2]).outer, r(47, 29, 10, 10));
        assert_eq!(at(&s, &[3]).outer, r(1, 3, 97, 93));
    }

    #[test]
    fn the_last_attach_init_size_reads_wins() {
        let t = "screen { panel { width = 10/1 height = 10/1 attach_left = 5/1 attach_hcenter = 0
                     attach_top = 1/1 attach_vcenter = 3/1 }
                   panel { width = 10/1 height = 10/1 attach_left = 5/1 attach_right = 7/1 valign = top } }";
        let (_, s) = laid(t, 100, 100);
        assert_eq!(at(&s, &[0]).outer, r(45, 48, 10, 10));
        // Left and right together fix the width, and the left edge stays.
        assert_eq!(at(&s, &[1]).outer, r(5, 0, 88, 10));
    }

    /// A dialog over a laid screen: at its own attachments against the screen's inner area, else at the area's
    /// corner, at its natural size, unstretched; the screen's children do not move.
    #[test]
    fn a_dialog_is_laid_out_over_the_screen() {
        let (dir, root) = setup(
            "screen { margin_size = 1/1 panel { height = 4/1 } }
             d { panel { attach_hcenter = 0 attach_bottom = 10/1 width = 50% text { text = ab } } }
             e { panel { text { text = abc } } }
             f { thing { } }",
        );
        let env = env(&root, &dir);
        let mut s = root.child("screen").unwrap().clone();
        layout(&mut s, &env, 202, 102);
        let before = s.clone();
        let mut d = root.child("d").unwrap().children[0].clone();
        layout_over(&s, &mut d, &env);
        assert_eq!(d.laid.outer, r(51, 75, 100, 16));
        assert_eq!(d.children[0].laid.outer, r(51, 75, 100, 16));
        assert_eq!(d.laid.clip, r(1, 1, 200, 100));
        let mut e = root.child("e").unwrap().children[0].clone();
        layout_over(&s, &mut e, &env);
        assert_eq!(e.laid.outer, r(1, 1, 24, 16));
        assert!(e.laid.visible);
        let mut f = root.child("f").unwrap().children[0].clone();
        layout_over(&s, &mut f, &env);
        assert!(!f.laid.visible);
        assert_eq!(s, before);
    }

    #[test]
    fn attach_takes_pixel_pairs_as_popups_write_them() {
        let (_, s) = laid("screen { panel { width = 1/1 height = 1/1 attach_left = 30/30 attach_top = 7/7 } }", 99, 99);
        assert_eq!(at(&s, &[0]).outer, r(30, 7, 1, 1));
    }

    #[test]
    fn a_child_fixed_in_both_axes_leaves_the_flow() {
        let t = "screen { panel { height = 1 attach_left = 0 attach_top = 0 } panel { height = 1 } }";
        let (_, s) = laid(t, 100, 100);
        assert_eq!(at(&s, &[1]).outer.y, 0);
    }

    #[test]
    fn a_child_fixed_on_one_axis_leaves_the_flow_and_is_aligned_on_the_other() {
        let t = "screen { panel { width = 1/1 height = 1 attach_bottom = 0 } panel { width = 1/1 height = 1 }
                   panel { width = 1/1 height = 1/1 attach_left = 3/1 valign = center }
                   panel { width = 1/1 height = 1/1 attach_right = 0 } }";
        let (_, s) = laid(t, 100, 100);
        assert_eq!(at(&s, &[0]).outer, r(0, 84, 100, 16));
        assert_eq!(at(&s, &[1]).outer.y, 0);
        assert_eq!(at(&s, &[2]).outer, r(3, 49, 1, 1));
        assert_eq!(at(&s, &[3]).outer, r(99, 0, 1, 100));
    }

    #[test]
    fn percent_sizes_resolve_against_the_parent_inner_area() {
        let (_, s) = laid("screen { margin_size = 5/1 panel { width = 50% height = 100% halign = left } }", 210, 110);
        assert_eq!(at(&s, &[0]).outer, r(5, 5, 100, 100));
    }

    #[test]
    fn min_and_max_resolve_percent_against_nothing() {
        let t = "screen { panel { halign = left min_width = 3 max_height = 1 text { text = abcdefghijk } }
                   panel { halign = left min_width = 50% text { text = ab } }
                   panel { halign = left max_width = 1 text { text = abcdefghijk } } }";
        let (_, s) = laid(t, 1000, 1000);
        assert_eq!(at(&s, &[0]).outer, r(0, 0, 88, 16));
        assert_eq!(at(&s, &[1]).outer.w, 16);
        assert_eq!(at(&s, &[2]).outer.w, 8);
    }

    #[test]
    fn min_and_max_are_clamped_to_the_screen() {
        let (_, s) = laid("screen { panel { halign = left min_width = 9999 } }", 300, 300);
        assert_eq!(at(&s, &[0]).outer.w, 300);
    }

    #[test]
    fn panel_decorations_from_outside_in() {
        let t = "screen { panel { halign = left valign = top padding_size = 1 border_size = 2/1
                   left = \"$$/3x1-l.png\" right = \"$$/4x1-r.png\" top = \"$$/1x5-t.png\" bottom = \"$$/1x6-b.png\"
                   margin_left = 1/1 text { text = ab } } }";
        let (_, s) = laid(t, 300, 300);
        let l = at(&s, &[0]);
        assert_eq!(l.padding, Sides { l: 8, r: 8, t: 8, b: 8 });
        assert_eq!(l.border, Sides { l: 2, r: 2, t: 2, b: 2 });
        assert_eq!(l.frame, Sides { l: 3, r: 4, t: 5, b: 6 });
        assert_eq!(l.margin, Sides { l: 1, r: 0, t: 0, b: 0 });
        assert_eq!(l.outer, r(0, 0, 16 + 4 + 7 + 1 + 16, 16 + 4 + 11 + 16));
        assert_eq!(l.border_rect(), r(8, 8, 28, 31));
        assert_eq!(l.frame_rect(), r(10, 10, 24, 27));
        assert_eq!(l.inner, r(14, 15, 16, 16));
        assert_eq!(at(&s, &[0, 0]).outer, r(14, 15, 16, 16));
    }

    #[test]
    fn frame_sizes_prefer_the_normal_image() {
        let t = "screen { panel { halign = left left = \"$$/3x1-a.png:$$/9x1-b.png\"
                   right = \"$$/missing.png:$$/7x1-b.png\" top = \",,,#0\" } }";
        let (_, s) = laid(t, 300, 300);
        assert_eq!(at(&s, &[0]).frame, Sides { l: 3, r: 7, t: 16, b: 0 });
    }

    #[test]
    fn a_fixed_panel_does_not_add_its_decorations() {
        let (_, s) = laid("screen { panel { width = 10/1 height = 10/1 padding_size = 1/1 halign = left } }", 300, 300);
        assert_eq!(at(&s, &[0]).outer, r(0, 0, 10, 10));
        assert_eq!(at(&s, &[0]).inner, r(1, 1, 8, 8));
    }

    #[test]
    fn styles_come_from_the_class_sheet() {
        let t = "class { box { width = 1/1 height = 2 } panel { space = 1 } }
                 screen { panel { class = box } panel { class = box } }";
        let (_, s) = laid(t, 50, 200);
        assert_eq!(at(&s, &[1]).outer, r(0, 32, 50, 32));
    }

    #[test]
    fn max_items_limits_the_natural_size() {
        let t = "screen { panel { halign = left max_items = 2 space = 1/1
                   text { text = a } text { text = b } text { text = c } } }";
        let (_, s) = laid(t, 50, 200);
        assert_eq!(at(&s, &[0]).outer.h, 33);
        assert_eq!(at(&s, &[0, 2]).outer.y, 34);
    }

    #[test]
    fn scrolling_brings_a_child_inside_its_parent() {
        let (dir, root) = setup(
            "screen { panel { halign = left max_items = 2
               text { text = a } text { text = b } text { text = c } text { text = d } } }",
        );
        let mut s = root.child("screen").unwrap().clone();
        let env = env(&root, &dir);
        layout(&mut s, &env, 100, 100);
        assert!(scroll_to(&mut s, &env, &[0, 3]));
        assert_eq!(at(&s, &[0, 3]).outer.y, 16);
        assert_eq!(at(&s, &[0, 0]).outer.y, -32);
        assert!(!scroll_to(&mut s, &env, &[0, 2]));
        assert!(scroll_to(&mut s, &env, &[0, 0]));
        assert_eq!(at(&s, &[0, 0]).outer.y, 0);
        // A new layout keeps the shift.
        s.children[0].scroll = -32;
        layout(&mut s, &env, 100, 100);
        assert_eq!(at(&s, &[0, 3]).outer.y, 16);
        assert_eq!(at(&s, &[0, 3]).clip, r(0, 0, 8, 32));
    }

    #[test]
    fn scrolling_brings_a_child_inside_the_part_of_a_wide_row_that_shows() {
        // A row of four 30 px boxes is wider than the 60 px box around it, which clips it. As BURG, centring does
        // not move what is larger than its room.
        let (dir, root) = setup(
            "screen { panel { halign = left width = 60/1 panel { halign = center direction = left_to_right
               image { image = \"$$/30x10-a.png\" } image { image = \"$$/30x10-b.png\" }
               image { image = \"$$/30x10-c.png\" } image { image = \"$$/30x10-d.png\" } } } }",
        );
        let mut s = root.child("screen").unwrap().clone();
        let env = env(&root, &dir);
        layout(&mut s, &env, 100, 100);
        assert_eq!(at(&s, &[0]).inner, r(0, 0, 60, 10));
        assert_eq!(at(&s, &[0, 0, 0]).outer.x, 0);
        assert!(!scroll_to(&mut s, &env, &[0, 0, 0]));
        assert!(scroll_to(&mut s, &env, &[0, 0, 3]));
        assert_eq!(at(&s, &[0, 0, 3]).outer.x, 30);
        assert!(!scroll_to(&mut s, &env, &[0, 0, 2]));
        assert!(scroll_to(&mut s, &env, &[0, 0, 0]));
        assert_eq!(at(&s, &[0, 0, 0]).outer.x, 0);
    }

    #[test]
    fn hidden_nodes_keep_their_place_but_are_not_shown() {
        let (dir, root) =
            setup("screen { panel { width = 1/1 height = 1 text { } } panel { width = 1/1 height = 1 } }");
        let mut s = root.child("screen").unwrap().clone();
        s.children[0].hidden = true;
        let env = env(&root, &dir);
        layout(&mut s, &env, 100, 100);
        assert!(!at(&s, &[0]).visible && !at(&s, &[0, 0]).visible);
        assert!(at(&s, &[1]).visible);
        assert_eq!(at(&s, &[1]).outer.y, 16);
    }

    #[test]
    fn a_node_that_is_no_widget_is_not_laid_out() {
        let (_, s) = laid("screen { thing { panel { height = 1 } } panel { height = 1 } }", 100, 100);
        assert!(!at(&s, &[0]).visible && !at(&s, &[0, 0]).visible);
        assert_eq!(at(&s, &[1]).outer.y, 0);
    }

    #[test]
    fn text_is_its_width_by_its_line_and_gfx_text_wins() {
        let t = "class { text { font = \"Helvetica Bold 27\" } }
                 screen { text { halign = left text = abc } text { halign = left text = abc gfx_text = ab } }";
        let (_, s) = laid(t, 300, 300);
        assert_eq!(at(&s, &[0]).outer, r(0, 0, 27, 27));
        assert_eq!(at(&s, &[1]).outer, r(0, 27, 18, 27));
    }

    #[test]
    fn an_image_is_its_file_size_for_its_selection() {
        let t = "screen { image { halign = left image = \"$$/4x5-g.png:$$/8x9-l.png\" }
                   image { halign = left image = \",,red,#0\" } image { halign = left image = \"$$/missing.png\" } }";
        let (_, s) = laid(t, 300, 300);
        assert_eq!(at(&s, &[0]).outer, r(0, 0, 4, 5));
        assert_eq!(at(&s, &[1]).outer, r(0, 5, 8, 16));
        assert_eq!(at(&s, &[2]).outer.h, 0);
    }

    #[test]
    fn a_progress_bar_is_its_bitmaps_size_and_a_circle_its_backgrounds() {
        let t = "screen { panel { width = 50/1 halign = left progressbar { width = 100% image = \"$$/6x18-fg.png:$$/7x4-bg.png\" } }
                   panel { halign = left progressbar { image = \"$$/missing.png:$$/7x4-bg.png\" } }
                   panel { halign = left progressbar { color = \"red:blue\" } }
                   panel { halign = left circular_progress { background = \"$$/30x31-b.png\" tick = \"$$/5x5-t.png\" } }
                   panel { halign = left circular_progress { tick = \"$$/5x5-t.png\" } }
                   panel { halign = left circular_progress { background = \"$$/30x31-b.png\" } } }";
        let (_, s) = laid(t, 300, 300);
        assert_eq!(at(&s, &[0, 0]).outer, r(0, 0, 50, 18));
        assert_eq!(at(&s, &[1, 0]).outer, r(0, 18, 7, 4));
        assert_eq!(at(&s, &[2]).outer.h, 0);
        assert_eq!(at(&s, &[3, 0]).outer, r(0, 22, 30, 31));
        assert_eq!(at(&s, &[4]).outer.h, 0);
        assert_eq!(at(&s, &[5]).outer.h, 0);
    }

    #[test]
    fn edit_and_password_are_columns_wide() {
        let (_, s) =
            laid("screen { edit { halign = left lines = 3 } password { halign = left columns = 4 } }", 900, 900);
        assert_eq!(at(&s, &[0]).outer, r(0, 0, 160, 48));
        assert_eq!(at(&s, &[1]).outer, r(0, 48, 32, 16));
    }

    #[test]
    fn a_mapped_command_makes_a_node_focusable() {
        let t = "screen { panel { width = 1/1 height = 1 command = halt anchor = 1 }
                   panel { width = 1/1 height = 1 command = \"set x=1\" }
                   panel { command = reboot } }";
        let (_, s) = laid(t, 100, 100);
        assert!(at(&s, &[0]).focusable && at(&s, &[0]).anchor);
        assert!(!at(&s, &[1]).focusable);
        assert!(!at(&s, &[2]).focusable);
    }

    #[test]
    fn huge_numbers_do_not_overflow() {
        let t = "screen { space = 99999999999 margin_size = -99999999999 direction = right_to_left
                   panel { width = 999999999999% attach_hcenter = 99999999999 extend = 99999999999 }
                   panel { width = 99999999999 padding_size = 99999999999 extend = 9 }
                   panel { min_width = 99999999999 max_height = -99999999999 } }";
        let (_, s) = laid(t, i32::MAX, i32::MAX);
        assert_eq!(s.count(), 4);
    }

    #[test]
    fn a_deep_tree_is_laid_out_without_overflowing_the_stack() {
        let deep = format!("screen {{ {} }}", "panel { ".repeat(200));
        let (_, s) = laid(&deep, 100, 100);
        assert!(s.depth() <= TREE_DEPTH + 1);
    }

    /// A grid that says what psboot's own rows do at icon size 150 on a 1920 wide screen, its cells between 80 and
    /// `bottom`, `n` of them, `sel` selected.
    fn grid(n: usize, bottom: i32, sel: usize) -> Node {
        let cells = "panel { width = 10 height = 10 text { text = x attach_top = 100 attach_left = 0 width = 50 height = 20 } } ";
        let text = format!(
            "screen {{ grid {{ attach_left = 4% attach_right = 4% attach_top = 80 height = {}
               cell_width = 237 cell_height = 339 space = 18 shrink = \"1 0.85 0.7 0.6 0.5\" place = 0.42 {} }} }}",
            bottom - 80,
            cells.repeat(n)
        );
        let dir = crate::tree::node::tests::scratch("grid");
        let root = parse_str(&dir, &text).0;
        let mut screen = root.child("screen").cloned().unwrap();
        crate::tree::menu::select_path(&mut screen, &[0, sel]);
        let env = Env { sheet: Sheet::of(&root, Dialect::Native), ..env(&root, &dir) };
        layout(&mut screen, &env, 1920, 1080);
        assert!(!scroll_to(&mut screen, &env, &[0, sel]), "a grid scrolls itself");
        screen
    }

    fn cells(g: &Node) -> Vec<Option<crate::gfx::Rect>> {
        let r = |l: &Laid| crate::gfx::Rect {
            x: l.outer.x as f32,
            y: l.outer.y as f32,
            w: l.outer.w as f32,
            h: l.outer.h as f32,
        };
        g.children[0].children.iter().map(|c| c.laid.visible.then(|| r(&c.laid))).collect()
    }

    /// psboot's first look's rows, which a grid copies: cells 1.7 by 2.26 icons centred between `top` and
    /// `bottom`, smaller when many; when even the smallest do not fit, the rows around `sel`.
    fn own_rows(width: f32, icon: f32, n: usize, top: f32, bottom: f32, sel: usize) -> crate::look::Layout {
        const CELL: (f32, f32) = (1.7, 2.26);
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
                Some(crate::gfx::Rect {
                    x: x0 + col as f32 * cw + gap,
                    y: y0 + (r - first) as f32 * ch,
                    w: cw - 2.0 * gap,
                    h: ch,
                })
            })
            .collect();
        let mut l = crate::look::Layout::listed(cells, None, None, vec![]);
        l.by_place();
        l
    }

    #[test]
    fn a_grid_places_its_cells_as_psboots_own_rows_and_steps_alike() {
        for bottom in [900, 700, 520, 300] {
            for n in (0..31).chain([80]) {
                for sel in 0..n.max(1) {
                    let own = own_rows(1920.0, 150.0, n, 80.0, bottom as f32, sel);
                    let g = cells(&grid(n, bottom, sel));
                    assert_eq!(g.len(), own.cells.len());
                    for (a, b) in g.iter().zip(&own.cells) {
                        match (a, b) {
                            (Some(a), Some(b)) => assert!(
                                [a.x - b.x, a.y - b.y, a.w - b.w, a.h - b.h].iter().all(|d| d.abs() <= 1.0),
                                "{n} {sel} {bottom}: {a:?} {b:?}"
                            ),
                            (a, b) => assert_eq!(a.is_some(), b.is_some(), "{n} {sel} {bottom}"),
                        }
                    }
                    let mut placed = crate::look::Layout::listed(g, None, None, vec![]);
                    placed.by_place();
                    for down in [false, true] {
                        assert_eq!(placed.step(sel, down), own.step(sel, down), "{n} {sel} {bottom} {down}");
                    }
                }
            }
        }
        // As psboot's own: twelve in rows, Down from the first goes to the row under it; of eighty, the rows
        // round the last are shown.
        let g = cells(&grid(12, 900, 11));
        let ys: Vec<f32> = g.iter().flatten().map(|c| c.y).collect();
        assert!(ys.len() == 12 && ys.windows(2).all(|w| w[0] <= w[1]));
        let many = cells(&grid(80, 900, 79));
        assert!(many[79].is_some() && many[0].is_none());
    }

    #[test]
    fn a_grid_shrinks_its_cells_and_what_is_in_them() {
        let g = grid(30, 900, 0);
        let first = &g.children[0].children[0];
        let k = first.laid.shrink;
        assert!(k > 0.0 && k < 1.0, "{k}");
        let text = &first.children[0].laid;
        assert_eq!(text.shrink, k);
        assert_eq!(text.outer.y - first.laid.outer.y, (100.0 * k).round() as i32);
        assert_eq!((text.outer.w, text.outer.h), ((50.0 * k).round() as i32, (20.0 * k).round() as i32));
        // Not in a BURG tree: there a grid is no widget.
        let (_, s) = laid("screen { grid { panel { width = 10 height = 10 } } }", 100, 100);
        assert!(s.children[0].laid.kind.is_none() && !s.children[0].children[0].laid.visible);
    }
}
