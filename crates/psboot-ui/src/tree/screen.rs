//! psboot's boot menu in a BURG theme: the theme loaded once, its tree with psboot's entries and corner tools as
//! items, drawn with psboot's own extras (warning badges, notes, a bar, a title), and the countdown drawn again
//! alone between the seconds.
use super::dialog::{Ask, Dialog, ROWS_MAX, build, wrap};
use super::draw::Typed;
use super::draw::{Draw, Images, Pics, Px, pf2_size, px, shown};
use super::keys::{Action, KeyName, bindings};
use super::layout::layout_over;
use super::layout::{self, Env};
use super::menu::{Entry, Menu, choose_class, select_path, set_position};
use super::node::{self, Node};
use super::pf2::{self, Faces};
use super::places;
use super::source;
use super::theme_files;
use super::value::{Bitmap, Dialect, Kind, Sheet, font, int, native_font, pick};
use crate::bind;
use crate::gfx::{Area, Canvas, Fonts, Rect};
use crate::look::{self, BarPlace, Cache, Layout};
use crate::menu::{BarAt, Item};
use crate::osk::Osk;
use crate::theme::Theme;
use psboot_core::log;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

/// A logged theme string is cut to this many characters.
const LOGGED: usize = 200;
/// The most warnings of a theme logged.
const WARNINGS: usize = 20;
/// The size, in theme pixels, of psboot's icon in an item whose template has no picture of its own for it.
const ICON: &str = "64/1";

/// A theme tree loaded, with what psboot takes from it.
pub struct Loaded {
    pub name: String,
    pub themes_root: PathBuf,
    pub root: Node,
    /// The keys the theme binds to fixed actions.
    pub keys: Vec<(KeyName, Action)>,
    /// Its text colour and its background's colour, for psboot's other screens.
    pub text: Option<u32>,
    pub back: u32,
    /// The PF2 fonts it may name.
    pub faces: Faces,
    /// BURG's format, or psboot's native one.
    pub dialect: Dialect,
}

/// `s` cut to [`LOGGED`] characters, for the log.
fn cut(s: &str) -> String {
    match s.char_indices().nth(LOGGED) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

impl Loaded {
    /// Theme `name` of the tree at `themes_root`, read once a process; `None`, logged once, when it has no boot
    /// menu.
    pub fn get(themes_root: &Path, name: &str) -> Option<Arc<Loaded>> {
        type Kept = (PathBuf, String, Option<Arc<Loaded>>);
        static LAST: Mutex<Vec<Kept>> = Mutex::new(Vec::new());
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(k) = last.iter().find(|k| k.0 == themes_root && k.1 == name) {
            return k.2.clone();
        }
        let l = Loaded::read(themes_root, name).map(Arc::new);
        if last.len() >= 4 {
            last.remove(0);
        }
        last.push((themes_root.to_path_buf(), name.to_string(), l.clone()));
        l
    }

    /// Native theme `name` of the tree at `themes_root`: the built-in files, then its tree file `tree` (relative
    /// to `themes_root`), with theme.toml's variables `vars`; read once a process, `None`, logged once, when it
    /// has no boot menu.
    pub fn native(themes_root: &Path, name: &str, tree: &Path, vars: &[(String, String)]) -> Option<Arc<Loaded>> {
        type Kept = (PathBuf, String, PathBuf, Vec<(String, String)>, Option<Arc<Loaded>>);
        static LAST: Mutex<Vec<Kept>> = Mutex::new(Vec::new());
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(k) = last.iter().find(|k| k.0 == themes_root && k.1 == name && k.2 == tree && k.3 == vars) {
            return k.4.clone();
        }
        let (mut root, mut warnings) = super::native::load(themes_root, Some(tree), vars);
        // What its screen has no place for comes from the built-in tree.
        let (base, _) = super::native::load(themes_root, None, vars);
        warnings.extend(places::graft(&mut root, &base));
        let l = Loaded::made(themes_root, name, root, &warnings, Dialect::Native).map(Arc::new);
        if last.len() >= 4 {
            last.remove(0);
        }
        last.push((themes_root.to_path_buf(), name.to_string(), tree.to_path_buf(), vars.to_vec(), l.clone()));
        l
    }

    /// The built-in tree alone with theme.toml's variables `vars`, for theme `name` of the tree at `themes_root`
    /// (empty: psboot's own look); read once a process.
    pub fn builtin(themes_root: &Path, name: &str, vars: &[(String, String)]) -> Option<Arc<Loaded>> {
        type Kept = (PathBuf, String, Vec<(String, String)>, Option<Arc<Loaded>>);
        static LAST: Mutex<Vec<Kept>> = Mutex::new(Vec::new());
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(k) = last.iter().find(|k| k.0 == themes_root && k.1 == name && k.2 == vars) {
            return k.3.clone();
        }
        let (root, warnings) = super::native::load(themes_root, None, vars);
        let l = Loaded::made(themes_root, name, root, &warnings, Dialect::Native).map(Arc::new);
        if last.len() >= 4 {
            last.remove(0);
        }
        last.push((themes_root.to_path_buf(), name.to_string(), vars.to_vec(), l.clone()));
        l
    }

    /// The style sheet of its tree, in its dialect.
    pub fn sheet(&self) -> Sheet<'_> {
        Sheet::of(&self.root, self.dialect)
    }

    fn read(themes_root: &Path, name: &str) -> Option<Loaded> {
        let (root, warnings) = node::load(themes_root, &theme_files(themes_root, name));
        Loaded::made(themes_root, name, root, &warnings, Dialect::Burg)
    }

    fn made(themes_root: &Path, name: &str, root: Node, warnings: &[String], dialect: Dialect) -> Option<Loaded> {
        let named = cut(name);
        for w in warnings.iter().take(WARNINGS) {
            log!("theme {named}: {}", cut(w));
        }
        if warnings.len() > WARNINGS {
            log!("theme {named}: {} more warnings", warnings.len() - WARNINGS);
        }
        if let Err(e) = Menu::build(&root, &[]) {
            match dialect {
                Dialect::Burg => log!("theme {named}: {e}; psboot's own look instead"),
                Dialect::Native => log!("theme {named}: {e}; its theme.toml alone instead"),
            }
            return None;
        }
        let sheet = Sheet::of(&root, dialect);
        let text = text_color(&root, sheet);
        let screen = root.child("screen");
        let back =
            screen.and_then(|s| sheet.get(s, "background")).map(|v| sheet.bitmap(pick(v, false), Some(0), themes_root));
        let back = back.and_then(|b| b.color).unwrap_or(0);
        Some(Loaded {
            name: name.to_string(),
            themes_root: themes_root.to_path_buf(),
            keys: bindings(&root),
            text,
            back,
            root,
            faces: Faces::load(themes_root, name),
            dialect,
        })
    }

    /// The fixed action the theme binds to `key`.
    pub fn key(&self, key: KeyName) -> Option<&Action> {
        self.keys.iter().find(|k| k.0 == key).map(|k| &k.1)
    }

    /// The screen's background at `w`×`h`.
    pub fn background(&self, w: usize, h: usize) -> Canvas {
        match self.root.child("screen") {
            Some(s) => super::draw::background(s, self.sheet(), &self.themes_root, Some(&self.faces), w, h),
            None => Canvas::new(w, h),
        }
    }
}

/// The `text` class's colour, else the colour of the text an item's title goes to.
fn text_color(root: &Node, sheet: Sheet) -> Option<u32> {
    let own = sheet.classes.and_then(|c| c.child("text")).and_then(|t| t.prop("color"));
    if let Some(c) = own.and_then(|v| sheet.color(pick(v, false))) {
        return Some(c);
    }
    let mut item = root.child("template_menuitem")?.children.first()?.clone();
    super::value::set_parm(&mut item, "title", "\u{1}");
    let mut stack = vec![&item];
    while let Some(n) = stack.pop() {
        if n.prop("text") == Some("\u{1}") {
            return sheet.get(n, "color").and_then(|v| sheet.color(pick(v, false)));
        }
        stack.extend(n.children.iter().rev());
    }
    None
}

/// The countdown's part of the picture: where it is, the pixels under it, and the tree to draw it from.
pub struct Countdown {
    pub(crate) menu: Rc<Menu>,
    pub(crate) path: Vec<usize>,
    pub(crate) area: Area,
    under: Vec<u32>,
    s: f32,
    /// The pictures of its sources.
    own: Vec<(Vec<usize>, Rc<crate::icons::Sprite>)>,
}

/// A native tree's installer bar as drawn: where it is, the pixels under it, the tree to draw it again from at the
/// same size, and whether it moved.
pub struct BarDrawn {
    menu: Rc<Menu>,
    path: Vec<usize>,
    area: Area,
    under: Vec<u32>,
    s: f32,
    own: Vec<(Vec<usize>, Rc<crate::icons::Sprite>)>,
    size: (i32, i32),
    moving: bool,
}

/// The tree a menu was drawn from, for the focus to move in.
pub struct Drawn {
    pub(crate) menu: Rc<Menu>,
}

/// Where the focus goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Stop {
    /// To this item.
    Item(usize),
    /// To this node, from the screen (or the popup).
    Node(Vec<usize>),
}

impl Drawn {
    /// Where `ui_next_anchor` (`forward`) or `ui_prev_anchor` takes the focus from the node at `focus`, else from
    /// the item `sel`; without `anchors`, where `ui_next_node` or `ui_prev_node` does.
    pub(crate) fn step(&self, focus: Option<&[usize]>, sel: usize, forward: bool, anchors: bool) -> Option<Stop> {
        let m = &self.menu;
        let from = match focus {
            Some(p) => p.to_vec(),
            None => m.items.get(sel)?.path.clone(),
        };
        let to = if anchors { m.anchor_step(&from, forward)? } else { m.node_step(&from, forward)? };
        Some(match m.items.iter().position(|it| it.path == to) {
            Some(i) => Stop::Item(i),
            None => Stop::Node(to),
        })
    }

    /// The fixed action of the node at `at`, from its `command`.
    pub(crate) fn action(&self, b: &Loaded, at: &[usize]) -> Option<Action> {
        let n = self.menu.screen.at(at)?;
        b.sheet().get(n, "command").and_then(super::keys::action)
    }
}

/// Where the first `image` node below `n` is, from `n`; in a `native` tree not the warning mark's `__warn__`.
fn first_image(n: &Node, native: bool) -> Option<Vec<usize>> {
    for (i, c) in n.children.iter().enumerate() {
        if c.name == "image" && !(native && c.prop("id") == Some("__warn__")) {
            return Some(vec![i]);
        }
        if let Some(mut p) = first_image(c, native) {
            p.insert(0, i);
            return Some(p);
        }
    }
    None
}

/// A picture of a theme's screen as drawn last, for what comes up over it.
#[derive(Clone)]
struct Under {
    theme: (PathBuf, String),
    size: (usize, usize),
    px: Rc<Vec<u32>>,
    /// The picked item's box in theme pixels, and its parent's own `popup` and `direction`.
    at: Option<(layout::Rect, Option<String>, Option<String>)>,
    /// Where the theme drew something, in screen pixels.
    taken: Rc<Vec<Px>>,
}

thread_local! {
    /// The boot menu as drawn last, for a submenu to pop up over it; and the last menu or popup, for a dialog.
    static UNDER: RefCell<[Option<Under>; 2]> = const { RefCell::new([None, None]) };
}

/// What `UNDER` keeps at `i` for theme `b` at the size of `c`.
fn under(i: usize, b: &Loaded, c: &Canvas) -> Option<Under> {
    let u = UNDER.with(|u| u.borrow()[i].clone())?;
    (u.theme.0 == b.themes_root && u.theme.1 == b.name && u.size == (c.w, c.h)).then_some(u)
}

/// `px` copied into the room of the picture `UNDER` keeps last (and of the boot menu's with `both`), when nothing
/// else holds it: at 4K a new one is most of what keeping it takes.
fn kept_px(px: &[u32], both: bool) -> Vec<u32> {
    let old = UNDER.with(|u| {
        let mut u = u.borrow_mut();
        [if both { u[0].take() } else { None }, u[1].take()]
    });
    let room = old.into_iter().flatten().find_map(|o| Rc::try_unwrap(o.px).ok()).filter(|v| v.len() == px.len());
    match room {
        Some(mut v) => {
            v.copy_from_slice(px);
            v
        }
        None => px.to_vec(),
    }
}

/// The layout's surroundings for theme `b`: its style sheet, its pictures' and texts' sizes.
pub(super) fn with_env<R>(f: &mut Fonts, images: &Images, b: &Loaded, go: impl FnOnce(&Env) -> R) -> R {
    let fonts = RefCell::new(f);
    let text_size = |t: &str, name: &str| {
        let mut f = fonts.borrow_mut();
        if let Some(face) = b.faces.find(name) {
            return pf2_size(face, &mut f, shown(t));
        }
        if b.dialect == Dialect::Native {
            let font = native_font(name);
            let wide = f.width(font.bold, font.px, shown(t)).ceil();
            return (wide as u32, f.line(font.bold, font.px).1.ceil() as u32);
        }
        let font = font(name);
        let (bold, px) = (font.bold, font.px);
        let wide = f.width(bold, px as f32, shown(t)).ceil();
        (wide as u32, f.line(bold, px as f32).1.ceil() as u32)
    };
    images.vector.set(b.dialect == Dialect::Native);
    let env = Env {
        sheet: b.sheet(),
        themes_root: b.themes_root.as_path(),
        image_size: &|p| images.size(p),
        text_size: &text_size,
    };
    go(&env)
}

/// The screen with no items, laid out at the size of `c`.
fn bare_screen(f: &mut Fonts, cache: &Cache, b: &Loaded, c: &Canvas) -> Option<Menu> {
    let mut m = Menu::build(&b.root, &[]).ok()?;
    m.hide_timeout();
    let s = b.sheet().scale(c.h);
    with_env(f, &cache.images, b, |env| m.layout(env, (c.w as f32 / s) as i32, (c.h as f32 / s) as i32));
    Some(m)
}

/// What a popup or a dialog is drawn over: the picture `UNDER` keeps at `i`, else the theme's screen with no items.
fn draw_under(c: &mut Canvas, f: &mut Fonts, cache: &mut Cache, t: &Theme, b: &Loaded, i: usize, screen: &Menu) {
    if let Some(u) = under(i, b, c) {
        c.px.copy_from_slice(&u.px);
        return;
    }
    cache.background(c, t);
    let s = b.sheet().scale(c.h);
    let faces = Some(&b.faces);
    let mut own = std::mem::take(&mut cache.images.own);
    own.clear();
    source::resolve(f, cache, t, &screen.screen, b.sheet(), s, &[], &mut own);
    cache.images.own = own;
    let mut d = Draw {
        p: Pics { c, images: &mut cache.images, s, faces },
        f,
        faces: &b.faces,
        sheet: b.sheet(),
        themes_root: &b.themes_root,
        done: 0.0,
    };
    d.tree(&screen.screen, &mut vec![], &[], true);
}

/// Adds to `out` the boxes, in screen pixels at scale `s`, where the laid tree from `n` draws something: its texts,
/// pictures, progress bars, and panels with a background, border or frame.
fn taken(n: &Node, sheet: Sheet, s: f32, out: &mut Vec<Px>) {
    let l = &n.laid;
    if !l.visible {
        return;
    }
    let draws = match l.kind {
        Some(Kind::Text) => !sheet.text(n).trim().is_empty(),
        Some(Kind::Image | Kind::Progressbar | Kind::CircularProgress) => true,
        Some(Kind::Panel) => {
            sheet.get(n, "background").is_some() || l.frame != Default::default() || l.border != Default::default()
        }
        _ => false,
    };
    let at = px(l.outer.intersect(l.clip), s);
    if draws && !at.empty() {
        out.push(at);
    }
    for c in &n.children {
        taken(c, sheet, s, out);
    }
}

/// The top nearest to `want` of a box `w`×`h` at `x`, in steps of `step` down and up, that meets none of `taken`
/// and lies between 0 and `bottom`.
fn free_top(taken: &[Px], x: i64, w: i64, h: i64, want: i64, step: i64, bottom: i64) -> Option<i64> {
    let fits = |y: i64| {
        let b = Px { x0: x, y0: y, x1: x + w, y1: y + h };
        y >= 0 && y + h <= bottom && taken.iter().all(|t| t.and(b).empty())
    };
    let step = step.max(1);
    (0..=bottom / step).flat_map(|k| [want + k * step, want - k * step]).find(|&y| fits(y))
}

/// The baseline of a title over a theme's laid `screen`: under the lowest of the strips across its top, else where
/// psboot's own look has it.
fn heading(screen: &Node, s: f32, gs: f32) -> f32 {
    let inner = screen.laid.inner;
    let top = |n: &&Node| n.laid.visible && n.laid.outer.y <= inner.y && n.laid.outer.w.saturating_mul(2) >= inner.w;
    let low = screen.children.iter().filter(top).map(|n| n.laid.outer.bottom()).max();
    low.map_or(90.0 * gs, |b| (b as f32 * s + 44.0 * gs).max(90.0 * gs))
}

/// The boot menu in the theme `b`; `None` when the theme cannot make one. Like [`look::frame`]: `left` is how much
/// of the countdown is left (none once a key was pressed), `keys` [`bind::MENU`]'s state. A menu to go back from
/// is the theme's popup over the boot menu when it has `template_submenu` and `template_subitem`.
pub(crate) fn frame(
    c: &mut Canvas,
    f: &mut Fonts,
    cache: &mut Cache,
    t: &Theme,
    b: &Loaded,
    title: &str,
    items: &[Item],
    sel: usize,
    left: Option<f32>,
    notes: &[String],
    bar: Option<&BarAt>,
    keys: u8,
) -> Option<Layout> {
    let entries: Vec<Entry> = items
        .iter()
        .map(|it| Entry { title: it.title.clone(), classes: it.look.ids.clone(), command: Action::Choose })
        .collect();
    let back = keys & bind::BACK != 0 && bar.is_none();
    let popup = if back { Menu::popup(&b.root, &entries).ok() } else { None };
    let native = b.dialect == Dialect::Native;
    // In a native tree the corner tools, the last items, may have their own place.
    let tools = items.iter().position(|it| it.tool).filter(|&n| native && items[n..].iter().all(|it| it.tool));
    let (mut menu, base) = match popup {
        Some(p) => (p, Some(bare_screen(f, cache, b, c)?)),
        None => (places::build(&b.root, &entries, tools).ok()?, None),
    };
    let sheet = b.sheet();
    let root = b.themes_root.as_path();
    cache.images.vector.set(b.dialect == Dialect::Native);
    let hints = match native {
        true => {
            let edit = items.get(sel).is_some_and(|i| i.edit);
            let asked = bind::MENU.hints(keys | if edit { bind::EDIT } else { 0 });
            let pad = cache.pad.as_ref();
            let line = |(i, h): (usize, &bind::Shown<'static>)| {
                let (button, key, what) = bind::lines(std::slice::from_ref(h), pad).pop()?;
                Some((i, button, key, what))
            };
            let said: Vec<usize> = items.iter().map(|it| look::said(f, c.scale(), c.w as f32, it).len()).collect();
            let rows = said.get(sel).is_some_and(|&n| n > 0);
            let now = places::Now {
                title,
                items,
                sel,
                seconds: cache.seconds,
                counting: left.is_some(),
                notes,
                bar,
                back,
                hints: asked.iter().enumerate().filter_map(line).collect(),
                pad: pad.is_some(),
                rows,
                rows_most: said.into_iter().max().unwrap_or(0),
            };
            places::fill(&mut menu, &b.root, sheet, &now, &cut(&b.name))
        }
        false => vec![],
    };
    // The images that show psboot's icon: those of items without a class. One that has no picture of its own gets
    // a size.
    let mut own: Vec<(usize, Vec<usize>)> = vec![];
    for (i, it) in menu.items.iter().enumerate() {
        if it.class.is_some() {
            continue;
        }
        let Some(mut path) = menu.screen.at(&it.path).and_then(|n| first_image(n, native)) else { continue };
        path.splice(0..0, it.path.iter().copied());
        own.push((i, path));
    }
    own.retain(|(_, p)| menu.screen.at(p).is_none_or(|n| source::of(&sheet, n).is_none()));
    for (_, path) in &own {
        let Some(n) = menu.screen.at(path) else { continue };
        let pic = sheet.get(n, "image").map(|v| Bitmap::parse(pick(v, false), None, root));
        let sized = pic.as_ref().and_then(|p| p.path()).and_then(|p| cache.images.size(p)).is_some();
        let sized = sized || pic.is_some_and(|p| p.fill.is_some());
        let set = |n: &mut Node, k: &str| {
            if sheet.get(n, k).is_none() {
                n.set(k, ICON);
            }
        };
        if !sized && let Some(n) = menu.screen.at_mut(path) {
            set(n, "width");
            set(n, "height");
        }
    }
    let s = b.sheet().scale(c.h);
    let (w, h) = ((c.w as f32 / s) as i32, (c.h as f32 / s) as i32);
    let faces = Some(&b.faces);
    let scroll = if base.is_some() { cache.popup_scroll } else { cache.scroll };
    if let Some(m) = menu.screen.at_mut(&menu.menu)
        && scroll.0 == items.len()
    {
        m.scroll = scroll.1;
    }
    if left.is_none() {
        menu.hide_timeout();
    }
    menu.select(sel);
    let focus = cache.focus.clone().filter(|p| base.is_none() && !p.is_empty() && menu.screen.at(p).is_some());
    if let Some(p) = &focus {
        menu.select_node(p);
        if native {
            places::focus(&mut menu, p);
        }
    }
    let kept_under = base.as_ref().and(under(0, b, c));
    let opened = kept_under.as_ref().and_then(|u| u.at.clone());
    let lay = |menu: &mut Menu, f: &mut Fonts| {
        with_env(f, &cache.images, b, |env| {
            match &base {
                Some(base) => {
                    let keys = [
                        "attach_left",
                        "attach_right",
                        "attach_top",
                        "attach_bottom",
                        "attach_hcenter",
                        "attach_vcenter",
                    ];
                    match &opened {
                        Some((at, pos, dir)) => {
                            set_position(&mut menu.screen, *at, pos.as_deref(), dir.as_deref(), (w, h));
                        }
                        // No boot menu under it: in the middle, unless the theme places it.
                        None if keys.iter().all(|k| env.sheet.get(&menu.screen, k).is_none()) => {
                            menu.screen.set("attach_hcenter", "0");
                            menu.screen.set("attach_vcenter", "0");
                        }
                        None => {}
                    }
                    menu.layout_over(&base.screen, env);
                }
                None => menu.layout(env, w, h),
            }
            menu.buttons(env)
        })
    };
    let mut buttons = lay(&mut menu, f);
    // In a native tree what the pointer is over is in its hover state, laid out again with it.
    let (mut spots, mut hovered) = (vec![], None);
    if native {
        let at = cache.pointer.map(|(x, y)| ((x / s) as i32, (y / s) as i32));
        spots = places::spots(&menu, &sheet, &hints);
        hovered = at
            .and_then(|(x, y)| spots.iter().position(|(_, r)| x >= r.x && y >= r.y && x < r.right() && y < r.bottom()));
        if let Some(i) = hovered {
            places::hover(&mut menu, &spots[i].0);
            buttons = lay(&mut menu, f);
            spots = places::spots(&menu, &sheet, &hints);
        }
    }
    let scroll = (items.len(), menu.screen.at(&menu.menu).map_or(0, |m| m.scroll));
    match base {
        Some(_) => cache.popup_scroll = scroll,
        None => cache.scroll = scroll,
    }

    match &base {
        Some(base) => draw_under(c, f, cache, t, b, 0, base),
        None => cache.background(c, t),
    }
    let timeout = menu.timeout.clone().filter(|_| left.is_some());
    // A native tree's installer bar, drawn last but the countdown and kept to draw it again alone.
    let bar_at = (menu.screen.find_id("__bar__"))
        .filter(|p| native && bar.is_some() && menu.screen.at(p).is_some_and(|n| n.laid.visible));
    let moving = bar.is_some_and(|b| b.bar.part.is_none());
    // psboot's icons, where they are drawn, by item.
    let mut icons = vec![];
    for (i, path) in &own {
        let (Some(it), Some(n)) = (items.get(*i), menu.screen.at(path)) else { continue };
        let (outer, clip) = (px(n.laid.outer, s), px(n.laid.clip, s));
        let side = outer.w().min(outer.h()).max(1) as usize;
        if n.laid.visible
            && let Some(sp) = cache.icon(*i, it, t, side)
        {
            let at = (outer.x0 + (outer.w() - sp.w as i64) / 2, outer.y0 + (outer.h() - sp.h as i64) / 2);
            icons.push((path.clone(), at, clip, sp.clone()));
        }
    }
    let skip: Vec<Vec<usize>> =
        timeout.iter().chain(&bar_at).cloned().chain(icons.iter().map(|i| i.0.clone())).collect();
    let mut pictures = std::mem::take(&mut cache.images.own);
    pictures.clear();
    let entries: Vec<(&[usize], &Item)> = menu.items.iter().zip(items).map(|(m, it)| (&m.path[..], it)).collect();
    source::resolve(f, cache, t, &menu.screen, sheet, s, &entries, &mut pictures);
    cache.images.own = pictures;
    let mut d = Draw {
        p: Pics { c: &mut *c, images: &mut cache.images, s, faces },
        f: &mut *f,
        faces: &b.faces,
        sheet,
        themes_root: root,
        done: 1.0 - left.unwrap_or(0.0),
    };
    d.tree(&menu.screen, &mut vec![], &skip, true);
    for (_, at, clip, sp) in &icons {
        d.p.sprite(sp, at.0, at.1, *clip);
    }

    // psboot's own: a warning on an item's corner, the title of a menu to go back from, the notes, a bar.
    let rects = menu.item_rects();
    for (it, (outer, shown)) in items.iter().zip(&rects) {
        if !it.warn || shown.is_empty() || native {
            continue;
        }
        let (o, clip) = (px(*outer, s), px(*shown, s));
        let mark = ((o.w().min(o.h()) as f32 * 0.25).clamp(16.0 * s, 48.0 * s)) as usize;
        let inset = (4.0 * s) as i64;
        if let Some(sp) = cache.warning(t, mark) {
            let sp = sp.clone();
            Pics { c: &mut *c, images: &mut cache.images, s, faces }.sprite(
                &sp,
                o.x1 - inset - sp.w as i64,
                o.y0 + inset,
                clip,
            );
        }
    }
    // A native tree's hints' boxes, for a click.
    if native {
        let shown = |p: &Vec<usize>| {
            let l = &menu.screen.at(p)?.laid;
            let r = px(l.outer.intersect(l.clip), s);
            (l.visible && !r.empty()).then(|| Rect { x: r.x0 as f32, y: r.y0 as f32, w: r.w() as f32, h: r.h() as f32 })
        };
        cache.hints = hints.iter().filter_map(|(i, p)| Some((*i, shown(p)?))).collect();
    }
    // Where the theme draws: what it drew under a popup, and this tree.
    let mut busy: Vec<Px> = match (&base, &kept_under) {
        (Some(_), Some(u)) => u.taken.to_vec(),
        (Some(base), None) => {
            let mut v = vec![];
            taken(&base.screen, sheet, s, &mut v);
            v
        }
        (None, _) => vec![],
    };
    taken(&menu.screen, sheet, s, &mut busy);
    busy.extend(rects.iter().map(|r| px(r.1, s)).filter(|p| !p.empty()));
    let drawn_by_theme = busy.clone();
    // psboot's title and notes go where the theme leaves room, as near as can be to where psboot's own look has
    // them; a title with no room is left out, notes with none stay in their corner.
    let gs = c.scale();
    let (cw, mid) = (c.w as f32, c.w as f32 / 2.0);
    let pad = (8.0 * gs) as i64;
    let grow = |p: Px| Px { x0: p.x0 - pad, y0: p.y0 - pad, x1: p.x1 + pad, y1: p.y1 + pad };
    let step = (8.0 * gs) as i64;
    if back && !native {
        let y = heading(base.as_ref().map_or(&menu.screen, |m| &m.screen), s, gs);
        let (size, line) = (look::TITLE * gs, 44.0 * gs);
        let rows = look::words(f, true, size, title, cw * 0.6, 2);
        let tw = rows.iter().map(|r| f.width(true, size, r)).fold(0.0f32, f32::max).ceil() as i64;
        let (ascent, height) = f.line(true, size);
        let th = (height + line * rows.len().saturating_sub(1) as f32).ceil() as i64;
        let x = (mid - tw as f32 / 2.0) as i64;
        let want = (y - ascent) as i64;
        if let Some(top) =
            free_top(&busy.iter().map(|&p| grow(p)).collect::<Vec<_>>(), x, tw, th, want, step, c.h as i64)
        {
            look::centred(c, f, true, size, mid, top as f32 + ascent, line, t.text, title, cw * 0.6, 2);
            busy.push(Px { x0: x, y0: top, x1: x + tw, y1: top + th });
        }
    }
    if !notes.is_empty() && !native {
        let size = 22.0 * gs;
        let fitted: Vec<(String, f32)> = notes
            .iter()
            .map(|n| {
                let n = f.fit(false, size, n, cw * 0.45);
                let nw = f.width(false, size, &n);
                (n, nw)
            })
            .collect();
        let widest = fitted.iter().map(|n| n.1).fold(0.0f32, f32::max).ceil() as i64;
        let (ascent, height) = f.line(false, size);
        let bh = (height + 32.0 * gs * (notes.len() - 1) as f32).ceil() as i64;
        let right = cw - 48.0 * gs;
        let want = (52.0 * gs - ascent) as i64;
        let grown: Vec<Px> = busy.iter().map(|&p| grow(p)).collect();
        let top = free_top(&grown, right as i64 - widest, widest, bh, want, step, c.h as i64).unwrap_or(want);
        for (i, (n, nw)) in fitted.iter().enumerate() {
            f.text(c, false, size, right - nw, top as f32 + ascent + 32.0 * gs * i as f32, t.text, n);
        }
    }
    let bar: Option<BarPlace> = bar.filter(|_| !native).map(|b| look::bar(c, f, t, Some(title), b, 80.0 * gs));
    let bar_drawn = bar_at.and_then(|path| {
        let n = menu.screen.at(&path)?;
        let mut d = Draw {
            p: Pics { c: &mut *c, images: &mut cache.images, s, faces },
            f: &mut *f,
            faces: &b.faces,
            sheet,
            themes_root: root,
            done: 1.0 - left.unwrap_or(0.0),
        };
        let area = d.area(n).area(d.p.c.w, d.p.c.h);
        let under = d.p.c.grab(area);
        d.tree(n, &mut path.clone(), &[], true);
        Some((path, area, under, d.p.images.own.clone()))
    });

    // The countdown last, over what is under it, kept to draw it again alone.
    let countdown = match (timeout, left) {
        (Some(path), Some(left)) => menu.screen.at(&path).map(|n| {
            let mut d = Draw {
                p: Pics { c: &mut *c, images: &mut cache.images, s, faces },
                f: &mut *f,
                faces: &b.faces,
                sheet,
                themes_root: root,
                done: 1.0 - left,
            };
            let area = d.area(n).area(d.p.c.w, d.p.c.h);
            let under = d.p.c.grab(area);
            d.tree(n, &mut path.clone(), &[], true);
            (path, area, under, d.p.images.own.clone())
        }),
        _ => None,
    };
    let cells = rects
        .iter()
        .map(|(_, shown)| {
            let p = px(*shown, s);
            (!p.empty()).then(|| Rect { x: p.x0 as f32, y: p.y0 as f32, w: p.w() as f32, h: p.h() as f32 })
        })
        .collect();
    // What a popup or a dialog comes up over: this picture, and for a boot menu where its picked item is.
    let at = menu.items.get(sel).and_then(|it| {
        let (_, up) = it.path.split_last()?;
        let parent = menu.screen.at(up)?;
        let raw = |k: &str| parent.prop(k).map(String::from);
        Some((menu.screen.at(&it.path)?.laid.outer, raw("popup"), raw("direction")))
    });
    // Only a theme's own tree with a submenu or a dialog has something to come up over this picture.
    // A native tree's typed line and passphrase are drawn over the background only (tree::prompt).
    let typed = |n: &Node| b.dialect == Dialect::Native && matches!(n.name.as_str(), "dialog_line" | "dialog_password");
    let over = |n: &Node| n.name == "template_submenu" || (n.name.starts_with("dialog_") && !typed(n));
    if t.own.is_some() && b.root.children.iter().any(over) {
        let kept = Under {
            theme: (b.themes_root.clone(), b.name.clone()),
            size: (c.w, c.h),
            px: Rc::new(kept_px(&c.px, keys & bind::BACK == 0)),
            at,
            taken: Rc::new(drawn_by_theme),
        };
        UNDER.with(|u| {
            let mut u = u.borrow_mut();
            if keys & bind::BACK == 0 {
                u[0] = Some(kept.clone());
            }
            u[1] = Some(kept);
        });
    }
    let menu = Rc::new(menu);
    let countdown =
        countdown.map(|(path, area, under, own)| Countdown { menu: menu.clone(), path, area, under, s, own });
    let bar_drawn = bar_drawn.map(|(path, area, under, own)| BarDrawn {
        menu: menu.clone(),
        path,
        area,
        under,
        s,
        own,
        size: (w, h),
        moving,
    });
    let buttons = buttons
        .into_iter()
        .map(|(r, a)| {
            let p = px(r, s);
            (Rect { x: p.x0 as f32, y: p.y0 as f32, w: p.w() as f32, h: p.h() as f32 }, a)
        })
        .collect();
    let mut l = Layout::listed(cells, bar, countdown, buttons);
    if menu.screen.at(&menu.menu).is_some_and(|m| layout::is_grid(&sheet, m)) {
        l.by_place();
    }
    l.drawn = Some(Drawn { menu });
    l.hover = spots
        .iter()
        .map(|(_, r)| px(*r, s))
        .map(|p| Rect { x: p.x0 as f32, y: p.y0 as f32, w: p.w() as f32, h: p.h() as f32 })
        .collect();
    l.hovered = hovered;
    l.tree_bar = bar_drawn;
    Some(l)
}

/// The countdown alone again with `left` of it, over what was under it; where that is.
pub(crate) fn tick(
    c: &mut Canvas,
    f: &mut Fonts,
    cache: &mut Cache,
    t: &Theme,
    cd: &Countdown,
    left: f32,
) -> Option<Area> {
    let b = t.menu_tree()?;
    let n = cd.menu.screen.at(&cd.path)?;
    c.restore(cd.area, &cd.under);
    cache.images.own.clone_from(&cd.own);
    let mut d = Draw {
        p: Pics { c, images: &mut cache.images, s: cd.s, faces: Some(&b.faces) },
        f,
        faces: &b.faces,
        sheet: b.sheet(),
        themes_root: &b.themes_root,
        done: 1.0 - left,
    };
    d.tree(n, &mut cd.path.clone(), &[], true);
    Some(cd.area)
}

/// A native tree's installer bar alone again for `bar`, over what was under it, laid out again for what it says
/// now; `None` when its place or what is shown of it changed, for a whole frame instead.
pub(crate) fn bar_tick(
    c: &mut Canvas,
    f: &mut Fonts,
    cache: &mut Cache,
    t: &Theme,
    bd: &BarDrawn,
    bar: &BarAt,
) -> Option<Area> {
    let b = t.menu_tree()?;
    if bar.bar.part.is_none() != bd.moving {
        return None;
    }
    let mut menu = (*bd.menu).clone();
    places::rebind_bar(menu.screen.at_mut(&bd.path)?, b.sheet(), bar);
    with_env(f, &cache.images, b, |env| menu.layout(env, bd.size.0, bd.size.1));
    let n = menu.screen.at(&bd.path)?;
    cache.images.own.clone_from(&bd.own);
    let mut d = Draw {
        p: Pics { c, images: &mut cache.images, s: bd.s, faces: Some(&b.faces) },
        f,
        faces: &b.faces,
        sheet: b.sheet(),
        themes_root: &b.themes_root,
        done: 0.0,
    };
    if d.area(n).area(d.p.c.w, d.p.c.h) != bd.area {
        return None;
    }
    d.p.c.restore(bd.area, &bd.under);
    d.tree(n, &mut bd.path.clone(), &[], true);
    Some(bd.area)
}

/// What a dialog shows of what is typed.
pub(crate) enum Shown<'a> {
    /// A message; with `answer` it waits for a key.
    Message { answer: bool },
    /// A line and its caret, or with `secret` only how many characters a passphrase has (the line is dots).
    Line { text: &'a str, at: usize, secret: bool },
    /// An entry's lines and its caret.
    Lines { lines: &'a [String], at: (usize, usize) },
}

/// Why a theme's dialog was not used, logged once each.
fn refused(b: &Loaded, ask: Ask, why: &'static str) {
    static SAID: Mutex<Vec<(&'static str, &'static str)>> = Mutex::new(Vec::new());
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if !said.contains(&(ask.template(), why)) && said.len() < 16 {
        said.push((ask.template(), why));
        log!("theme {}: {}: {why}; psboot's own screen instead", cut(&b.name), ask.template());
    }
}

/// psboot's message, question, typed line, passphrase or entry in the theme's `dialog_*` over the screen as it was
/// drawn last: `title` over it, `label` and `note` in it, what is typed in its edit or password widget; psboot's
/// hints, Caps Lock and the keyboard on the screen (with `osk`) over it all. Returns the keyboard's keys' boxes;
/// `None`, logged, when the theme has no such dialog or it cannot hold what psboot shows.
pub(crate) fn dialog(
    c: &mut Canvas,
    f: &mut Fonts,
    cache: &mut Cache,
    t: &Theme,
    b: &Loaded,
    title: &str,
    label: &str,
    note: &str,
    typed: Shown,
    osk: Option<&Osk>,
    keys: &[bind::Shown],
) -> Option<Vec<Rect>> {
    let ask = match typed {
        Shown::Message { answer } => Ask::Message { answer },
        Shown::Line { secret: true, .. } => Ask::Secret,
        Shown::Line { .. } => Ask::Line,
        Shown::Lines { .. } => Ask::Lines,
    };
    let sheet = b.sheet();
    let screen = bare_screen(f, cache, b, c)?;
    let laid = with_env(f, &cache.images, b, |env| -> Result<Dialog, &'static str> {
        // Once to see how wide its text may be, again with the text in rows that wide.
        let raw: Vec<String> = label.lines().chain(note.lines()).map(String::from).collect();
        let mut d = build(&b.root, &sheet, ask, &raw)?;
        layout_over(&screen.screen, &mut d.node, env);
        let inner = screen.screen.laid.inner;
        let most = inner.w.saturating_mul(3) / 5;
        let mut rows = vec![];
        if let Some(first) = d.rows.first().and_then(|p| d.node.at(p)) {
            let room = first.laid.clip.intersect(inner).right().saturating_sub(first.laid.outer.x);
            let max = if room > 0 { room.min(most) } else { most };
            let font = sheet.get(first, "font").unwrap_or(pf2::DEFAULT).to_string();
            let width = |t: &str| (env.text_size)(t, &font).0;
            rows = wrap(label, max.max(1) as u32, ROWS_MAX, &width);
            if !note.trim().is_empty() {
                rows.push(String::new());
                let left = ROWS_MAX.saturating_sub(rows.len()).max(1);
                rows.extend(wrap(note, max.max(1) as u32, left, &width));
            }
        }
        let mut d = build(&b.root, &sheet, ask, &rows)?;
        if let Some(p) = d.focus.clone() {
            select_path(&mut d.node, &p);
        }
        layout_over(&screen.screen, &mut d.node, env);
        if !d.node.laid.visible {
            return Err("it is not shown");
        }
        let fits = |p: &Vec<usize>| {
            d.node.at(p).is_some_and(|n| {
                let (o, c) = (n.laid.outer, n.laid.clip.intersect(inner));
                n.laid.visible && o.y >= c.y && o.bottom() <= c.bottom()
            })
        };
        if !d.rows.iter().all(fits) {
            return Err("its text does not fit");
        }
        if let Some(n) = d.input.as_ref().and_then(|p| d.node.at(p)) {
            let o = n.laid.outer.intersect(n.laid.clip);
            if !n.laid.visible || o.w <= 0 || o.h <= 0 {
                return Err("what is typed would not show");
            }
            let most = sheet.get(n, "max_lines").map_or(100, int).clamp(1, 1000) as usize;
            if let Shown::Lines { lines, .. } = typed
                && lines.len() > most
            {
                return Err("the entry has more lines than it takes");
            }
        }
        Ok(d)
    });
    let d = match laid {
        Ok(d) => d,
        Err(why) => {
            refused(b, ask, why);
            return None;
        }
    };

    draw_under(c, f, cache, t, b, 1, &screen);
    let s = b.sheet().scale(c.h);
    let faces = Some(&b.faces);
    let mut own = std::mem::take(&mut cache.images.own);
    own.clear();
    source::resolve(f, cache, t, &d.node, sheet, s, &[], &mut own);
    cache.images.own = own;
    let mut dr = Draw {
        p: Pics { c: &mut *c, images: &mut cache.images, s, faces },
        f: &mut *f,
        faces: &b.faces,
        sheet,
        themes_root: &b.themes_root,
        done: 0.0,
    };
    let skip: Vec<Vec<usize>> = d.input.iter().cloned().collect();
    dr.tree(&d.node, &mut vec![], &skip, false);
    let input = d.input.as_ref().and_then(|p| d.node.at(p));
    if let Some(n) = input {
        // The input's own background, then what is typed in it.
        dr.node(n);
        match typed {
            Shown::Line { text, at, secret: false } => dr.typed(n, Typed::Line(text, at)),
            Shown::Line { text, secret: true, .. } => dr.typed(n, Typed::Stars(text.chars().count())),
            Shown::Lines { lines, at } => dr.typed(n, Typed::Lines(lines, at)),
            Shown::Message { .. } => {}
        }
    }

    // psboot's own over it: its text just above the dialog's box where the dialog has no place for it, the title,
    // the hints, Caps Lock, the keyboard.
    let gs = c.scale();
    let (cw, mid) = (c.w as f32, c.w as f32 / 2.0);
    if d.rows.is_empty() {
        let o = px(d.node.laid.outer.intersect(d.node.laid.clip), s);
        let (size, step, gap) = (28.0 * gs, 40.0 * gs, 16.0 * gs);
        let text = if note.trim().is_empty() { label.to_string() } else { format!("{label}\n\n{note}") };
        let max = (o.w() as f32).max(cw * 0.4).min(cw * 0.9);
        let (ascent, height) = f.line(false, size);
        let above = ((o.y0 as f32 - gap - height) / step).floor() + 1.0;
        let cx = ((o.x0 + o.x1) as f32 / 2.0).clamp(max / 2.0, cw - max / 2.0);
        if above >= 1.0 {
            let rows = look::words(f, false, size, &text, max, (above as usize).min(ROWS_MAX));
            let top = o.y0 as f32 - gap - height - step * rows.len().saturating_sub(1) as f32;
            look::centred(c, f, false, size, cx, top + ascent, step, t.text, &text, max, rows.len());
        } else {
            look::centred(c, f, false, size, cx, o.y1 as f32 + gap + ascent, step, t.text, &text, max, ROWS_MAX);
        }
    }
    let y = heading(&screen.screen, s, gs);
    look::centred(c, f, true, look::TITLE * gs, mid, y, 44.0 * gs, t.text, title, cw * 0.6, 2);
    let foot = look::foot(c);
    look::hints(c, f, cache, t, mid, foot, gs, keys);
    if let (Shown::Message { answer: true }, Some(n)) = (&typed, d.focus.as_ref().and_then(|p| d.node.at(p)))
        && !cache.hints.is_empty()
    {
        let p = px(n.laid.outer.intersect(n.laid.clip), s);
        cache.hints.push((0, Rect { x: p.x0 as f32, y: p.y0 as f32, w: p.w() as f32, h: p.h() as f32 }));
    }
    if let Some(n) = input.filter(|_| cache.caps) {
        // At the end of its first line, as psboot's own field has it.
        let o = px(n.laid.outer, s);
        let line = (o.h() as f32).min(44.0 * gs);
        look::caps_lock(c, f, t, o.x1 as f32 - 8.0 * gs, o.y0 as f32 + line / 2.0, line / 44.0);
    }
    let Some(osk) = osk else { return Some(vec![]) };
    let bw = (900.0 * gs).min(cw * 0.9);
    let unit = (bw / crate::osk::WIDTH).min(64.0 * gs);
    let top = foot - 56.0 * gs - crate::osk::HEIGHT as f32 * unit;
    Some(look::keyboard(c, f, cache, t, osk, top, unit))
}

/// The next of `items` after `from`, cyclic, whose class in the theme is `class`, or that of `from`.
pub(crate) fn next_class(b: &Loaded, items: &[Item], from: usize, class: Option<&str>) -> Option<usize> {
    let classes = b.root.child("class");
    let of = |i: usize| items.get(i).and_then(|it| choose_class(classes, &it.look.ids));
    let want = class.map(String::from).or_else(|| of(from))?;
    let n = items.len();
    (1..=n).map(|k| (from + k) % n).find(|&i| of(i).as_deref() == Some(want.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::layout::tests::laid;

    #[test]
    fn the_theme_takes_what_it_draws_and_psboot_text_goes_beside_it() {
        // A container that draws nothing, a heading, a panel with a background and one with a border.
        let (root, s) = laid(
            "screen { panel { direction = left_to_right text { text = ab }
                        panel { width = 2/1 height = 3/1 background = \",,red,#0\" }
                        panel { width = 1/1 height = 1/1 } panel { border_size = 1/1 } } }",
            100,
            100,
        );
        let mut v = vec![];
        taken(&s, Sheet::new(&root), 2.0, &mut v);
        let r = |x0, y0, x1, y1| Px { x0, y0, x1, y1 };
        assert_eq!(v, [r(0, 0, 32, 32), r(32, 0, 36, 32), r(38, 0, 42, 32)]);
        // Nearest below first, then above; none where nothing fits.
        let busy = [r(0, 10, 100, 20), r(0, 30, 100, 40)];
        assert_eq!(free_top(&busy, 0, 10, 5, 12, 2, 100), Some(20));
        assert_eq!(free_top(&busy, 0, 10, 5, 34, 2, 100), Some(40));
        assert_eq!(free_top(&busy, 0, 10, 5, 22, 2, 100), Some(22));
        assert_eq!(free_top(&busy, 0, 10, 5, 34, 2, 44), Some(24));
        assert_eq!(free_top(&busy, 0, 10, 15, 12, 2, 40), None);
    }
}
