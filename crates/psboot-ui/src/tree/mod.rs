//! The theme trees that draw psboot's graphical screens: psboot's built-in and native themes, and BURG themes read
//! natively in the format of BURG's lib/uitree.c and menu/ext/*.c from a copied `themes/` tree. A tree is laid out
//! in theme pixels (a 1080-line screen's pixels; the caller scales).
//!
//! - `node`: `load(themes_root, files) -> (Node, warnings)` reads files into one root as `load_config` does,
//!   with includes confined below `themes_root` (no `..` out, no absolute names outside it, no links) and caps
//!   (1 MB a file, 16 includes deep, 20,000 nodes, 64 nodes deep). `parse_str` parses one text. `confine` checks
//!   a file name the same way. `Node` carries the run-time flags `selected`, `hidden`, `scroll` and the layout
//!   result `laid`.
//! - `value`: `Sheet::get` looks a property up through `class`; `pick` takes the `normal:selected` half;
//!   `size`, `color`, `Bitmap::parse`, `font` read the value kinds; `color_of`, `bitmap_of`, `font_of` do the
//!   lookup and the half for a node; `set_parm` applies a template's `parameters`.
//! - `layout`: `layout(screen, env, w, h)` fills every node's `laid` (`kind`, `outer`, `inner`, `clip`,
//!   `visible`, panel `padding`/`border`/`frame`/`margin`, `focusable`, `anchor`); `scroll_to` is
//!   `grub_widget_scroll`. `Env` brings the style sheet, the themes root and the image and text measures.
//! - `menu`: `Menu::build(root, entries)` clones `screen` and fills `__menu__` from `template_menuitem`;
//!   `select`, `layout`, `hide_timeout`, `timeout_node`, `item_rects`, `buttons`.
//! - `keys`: `action(command)` maps a theme command to a fixed `Action` or nothing; `KeyName::parse`;
//!   `bindings(root)` reads the root `mapkey` and `onkey`.
//! - `tga`: `decode` and `size` read a TGA picture, which draw takes for a `.tga` file.
//! - `pf2`: `Faces::load` finds the PF2 fonts of a theme, `Faces::find` picks and reads the one a `font` value names.
//! - `cells`: a terminal's screen as character cells in the VGA colours, and colour values as text mode reads them.
//! - `text`: the boot menu on a terminal, as BURG's text mode draws it: the same layout with a `Sheet` in
//!   `Mode::Text` (cells, `A/B` takes `B`), widgets as characters, psboot's extras in text.
//! - `native`: psboot's own dialect, for a theme directory with `theme.toml`: `load` reads the built-in files
//!   (`@default/`) and the theme's `theme.ui`, then puts the variables in. Its tree is read with
//!   `Sheet::of(root, Dialect::Native)`: plain integers are pixels, colours are CSS-like, the scale is `h/1080`.
//!
//! From a theme's name to rectangles:
//!
//! ```ignore
//! let (root, warnings) = node::load(themes_root, &theme_files(themes_root, "radiance"));
//! let entries = vec![Entry { title: "Fedora".into(), classes: vec!["fedora".into()], command: Action::Choose }];
//! let mut menu = Menu::build(&root, &entries)?;
//! let env = Env { sheet: Sheet::new(&root), themes_root, image_size: &png_size, text_size: &measure };
//! let s = (screen_h / 1080).max(1);
//! menu.select(default);
//! menu.layout(&env, screen_w / s, screen_h / s);
//! for (outer, shown) in menu.item_rects() { /* draw or hit-test, times s */ }
//! // Walk menu.screen in pre-order and draw each node with laid.visible by laid.kind.
//! let keys = keys::bindings(&root);
//! ```

pub mod ask;
pub mod cells;
pub mod dialog;
pub mod draw;
pub mod keys;
pub mod layout;
pub mod menu;
pub mod native;
pub mod node;
pub mod paint;
pub mod pf2;
pub mod places;
pub mod prompt;
pub mod screen;
#[cfg(test)]
mod shots;
pub mod source;
pub mod state;
pub mod text;
pub mod tga;
pub mod value;

use std::fs;
use std::path::{Path, PathBuf};

/// The files BURG's gui.cfg loads for theme `name`, in order: `conf.d/*` by name, `<name>/theme`,
/// `custom/theme_<name>`. Relative to the themes root; missing ones are skipped by `node::load`.
pub fn theme_files(themes_root: &Path, name: &str) -> Vec<PathBuf> {
    if name.is_empty() || name.contains('/') || name == "." || name == ".." {
        return vec![];
    }
    let mut conf: Vec<PathBuf> = fs::read_dir(themes_root.join("conf.d"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| Path::new("conf.d").join(e.file_name()))
        .collect();
    conf.sort();
    conf.push(Path::new(name).join("theme"));
    conf.push(Path::new("custom").join(format!("theme_{name}")));
    conf
}

#[cfg(test)]
mod tests {
    use super::*;
    use node::tests::{put, scratch};

    #[test]
    fn theme_files_come_in_gui_cfg_order() {
        let r = scratch("files");
        put(&r, "conf.d/20_b", "");
        put(&r, "conf.d/10_a", "");
        fs::create_dir_all(r.join("conf.d/sub")).unwrap();
        let f = theme_files(&r, "t");
        let want: Vec<PathBuf> =
            ["conf.d/10_a", "conf.d/20_b", "t/theme", "custom/theme_t"].iter().map(PathBuf::from).collect();
        assert_eq!(f, want);
        assert!(theme_files(&r, "../x").is_empty());
        assert!(theme_files(&r, "..").is_empty());
    }
}

#[cfg(test)]
mod whole {
    use super::dialog::{Ask, build};
    use super::draw::{Draw, Images, Pics, Typed};
    use super::keys::{Action, bindings};
    use super::layout::layout_over;
    use super::layout::tests::{env, fake_image, fake_text};
    use super::layout::{Env, Rect};
    use super::menu::{Entry, Menu, select_path, set_position};
    use super::node::tests::{put, scratch};
    use super::node::{self, NODES_MAX, Node, TREE_DEPTH};
    use super::pf2::Faces;
    use super::value::{Dialect, Sheet};
    use crate::gfx::{Canvas, Fonts};
    use std::path::{Path, PathBuf};

    /// A theme written for these tests in BURG's format, with the constructs the stock themes use.
    const THEME: &str = r##"
include "style"
include "../icons/hover"

screen {
  background = "$$/1920x1080-background.png"
  panel {
    halign = center
    attach_vcenter = 0
    height = 19
    # The first child is at the bottom, so the menu comes first.
    direction = bottom_to_top
    panel {
      class = body
      min_width = 36
      max_width = 128
      height = 14
      panel { halign = center direction = left_to_right id = __menu__ max_items = 3 }
    }
    panel {
      halign = center
      height = 4
      image { image = "$$/200x40-title.png" attach_top = 0 attach_left = 5 }
    }
  }
  panel {
    halign = center attach_bottom = 4 width = 70 class = bar id = __timeout__
    progressbar { }
  }
  panel {
    attach_right = 0 attach_top = 0 direction = left_to_right
    text { text = "Shutdown" command = halt extend = 1 }
  }
}

template_menuitem {
  panel {
    width = 24
    height = 10
    parameters = "class=image.class:title=label.text"
    image { attach_vcenter = 0 attach_hcenter = 0 }
    text { id = label attach_bottom = 0 halign = center }
  }
}
"##;

    const STYLE: &str = r##"
+class {
  text { color = "light-gray:white" font = "Helvetica Bold 27" }
  progressbar { width = 80% height = 20/1 color = "#ffffff:#834668" }
  body {
    top_left = "$$/16x16-tl.png" top = "$$/16x16-t.png" top_right = "$$/16x16-tr.png"
    left = "$$/16x16-l.png" background = "$$/16x16-bg.png" right = "$$/16x16-r.png"
    bottom_left = "$$/16x16-bl.png" bottom = "$$/16x16-b.png" bottom_right = "$$/16x16-br.png"
  }
  bar { left = "$$/8x8-l.png" right = "$$/8x8-r.png" top = "$$/8x8-t.png" bottom = "$$/8x8-b.png" }
}
"##;

    const HOVER: &str = r##"
+class {
  -ubuntu { image = "$$/64x64-grey_ubuntu.png:$$/128x128-large_ubuntu.png" }
  -image { image = "$$/64x64-grey_unknown.png:$$/128x128-large_unknown.png" }
}
-include "../custom/icon_hover"
"##;

    fn files(r: &Path) {
        put(r, "mine/theme", THEME);
        put(r, "mine/style", STYLE);
        put(r, "icons/hover", HOVER);
        for t in [THEME, STYLE, HOVER] {
            for part in t.split("$$/").skip(1) {
                let name: String = part.chars().take_while(|c| !matches!(c, '"' | ':' | ',')).collect();
                for d in ["mine", "icons"] {
                    put(r, &format!("{d}/{name}"), "");
                }
            }
        }
    }

    fn entries(n: usize) -> Vec<Entry> {
        let classes = [vec!["ubuntu".to_string()], vec!["fedora".into()]];
        (0..n)
            .map(|i| Entry { title: format!("E{i}"), classes: classes[i % 2].clone(), command: Action::Choose })
            .collect()
    }

    #[test]
    fn a_whole_theme_loads_and_lays_out() {
        let r = scratch("whole");
        files(&r);
        let (root, w) = node::load(&r, &super::theme_files(&r, "mine"));
        assert!(w.is_empty(), "{w:?}");
        let mut m = Menu::build(&root, &entries(4)).unwrap();
        let env = env(&root, &r);
        m.select(0);
        m.layout(&env, 1920, 1080);
        let rects: Vec<Rect> = m.item_rects().iter().map(|r| r.0).collect();
        // Items of 192 x 160 in a row, the menu centred in the body panel, which is centred on the screen.
        assert_eq!(rects[0], Rect { x: 672, y: 468, w: 192, h: 160 });
        assert_eq!(rects[3].x, rects[0].x + 3 * 192);
        let menu = m.screen.at(&m.menu).unwrap().laid.clone();
        // max_items = 3: the natural width counts three items.
        assert_eq!(menu.outer.w, 3 * 192);
        // The item's picked icon is the large one, centred in the item.
        let icon = m.screen.at(&m.items[0].path).unwrap().children[0].laid.outer;
        assert_eq!(icon, Rect { x: 704, y: 484, w: 128, h: 128 });
        assert_eq!(m.items[1].class, None);
        let t = m.timeout_node().unwrap();
        assert_eq!(t.laid.outer, Rect { x: 680, y: 980, w: 560, h: 36 });
        // Its bar's `width = 80%` with no `halign` is stretched across, as BURG's align_x does.
        assert_eq!(t.children[0].laid.outer, Rect { x: 688, y: 988, w: 544, h: 20 });
        assert_eq!(m.buttons(&env).len(), 1);
        // Picking the fourth item scrolls the row.
        m.select(3);
        m.layout(&env, 1920, 1080);
        let r3 = m.item_rects()[3];
        assert_eq!(r3.0.x + r3.0.w, menu.outer.x + menu.outer.w);
        assert_eq!(r3.1, r3.0);
        assert!(m.item_rects()[0].1.is_empty());
    }

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n.max(1) as u64) as usize
        }
    }

    const WORDS: &[&str] = &[
        "screen",
        "panel",
        "image",
        "text",
        "progressbar",
        "circular_progress",
        "edit",
        "term",
        "password",
        "thing",
        "template_menuitem",
        "class",
        "+class",
        "-class",
        "+panel",
        "-image",
        "id",
        "__menu__",
        "__timeout__",
        "=",
        "{",
        "}",
        "{",
        "}",
        "\"",
        "#",
        "include",
        "-include",
        "\"theme\"",
        "\"../t/a\"",
        "\"../../x\"",
        "\"/etc/x\"",
        "\"$$/a.png\"",
        "\"$$/../../a.png:x\"",
        "width",
        "height",
        "attach_left",
        "attach_right",
        "attach_top",
        "attach_bottom",
        "attach_hcenter",
        "attach_vcenter",
        "direction",
        "left_to_right",
        "bottom_to_top",
        "right_to_left",
        "space",
        "extend",
        "max_items",
        "halign",
        "valign",
        "center",
        "right",
        "min_width",
        "max_height",
        "margin_size",
        "padding_left",
        "border_size",
        "left",
        "top",
        "background",
        "command",
        "halt",
        "\"menu_popup help\"",
        "99999999999999999999",
        "-99999999999",
        "-5",
        "0",
        "1",
        "50%",
        "%",
        "/",
        "3/",
        "/7",
        "1%/2",
        "999999999%",
        "parameters",
        "\"class=image.class:title=text.text:x=a.b.c\"",
        "\\",
        "\n",
        "x:y",
        ",",
        "\"#fff\"",
        "font",
        "\"Bold 99999\"",
        "anchor",
        "image",
        "\",,blue,#0x2554\"",
        "gfx_text",
        "columns",
        "lines",
        "num_ticks",
        "onkey",
        "mapkey",
        "f5",
        "ctrl-x",
        "e",
        "dialog_message",
        "dialog_line",
        "dialog_password",
        "dialog_edit",
        "template_submenu",
        "template_subitem",
        "__child__",
        "__pass__",
        "__user__",
        "\"text=say.text:password=__pass__.text:x=..\"",
        "popup",
        "abs",
        "max_lines",
        "true",
        "ui_next_anchor",
        "ui_prev_node",
    ];

    const SEED: &str = "screen { panel { id = __menu__ direction = left_to_right max_items = 2 }
        panel { id = __timeout__ attach_bottom = 1 progressbar { } } }
        template_menuitem { panel { width = 10 height = 50% parameters = \"class=image.class:title=text.text\"
        image { attach_hcenter = 0 attach_vcenter = 0 } text { extend = 1 } } }
        class { image { image = \"$$/a.png:$$/b.png\" } panel { left = \"$$/l.png\" margin_size = 1 } }
        template_submenu { panel { panel { id = __child__ } } } template_subitem { panel { text { } } }
        dialog_message { panel { parameters = \"text=t.text\" text { id = t } panel { command = true } } }
        dialog_line { panel { text { } edit { } } } dialog_password { panel { text { } password { } } }
        dialog_edit { panel { text { } edit { lines = 3 } } }";

    fn random_text(g: &mut Rng) -> String {
        let seeded = g.below(4) > 0;
        let mut toks: Vec<String> = if seeded { SEED.split_whitespace().map(String::from).collect() } else { vec![] };
        for _ in 0..g.below(if seeded { 6 } else { 300 }) {
            let w = WORDS[g.below(WORDS.len())].to_string();
            match (g.below(4), toks.len()) {
                (0, n) if n > 0 => {
                    toks.remove(g.below(n));
                }
                (1, n) if n > 0 => {
                    let i = g.below(n);
                    toks[i] = w;
                }
                (_, n) => toks.insert(g.below(n + 1), w),
            }
        }
        if g.below(8) == 0 {
            let d = g.below(150);
            toks.insert(0, "screen { ".to_string() + &"panel { direction = right_to_left ".repeat(d));
        }
        let sep = if g.below(4) == 0 { "" } else { " " };
        toks.join(sep)
    }

    fn exercise(root: &Node, dir: &Path, g: &mut Rng) {
        exercise_in(root, dir, g, Dialect::Burg);
    }

    fn exercise_in(root: &Node, dir: &Path, g: &mut Rng, dialect: Dialect) {
        assert!(root.count() <= NODES_MAX + 1);
        assert!(root.depth() <= TREE_DEPTH + 1);
        let _ = bindings(root);
        let env =
            Env { sheet: Sheet::of(root, dialect), themes_root: dir, image_size: &fake_image, text_size: &fake_text };
        let mut m = match Menu::build(root, &entries(g.below(6))) {
            Ok(m) => m,
            Err(_) => Menu {
                screen: root.child("screen").cloned().unwrap_or_default(),
                menu: vec![],
                timeout: None,
                items: vec![],
                picked: 0,
            },
        };
        let sizes = [(1920, 1080), (0, 0), (1, 1), (i32::MAX, i32::MAX), (-5, 7)];
        let (w, h) = sizes[g.below(sizes.len())];
        m.select(g.below(6));
        m.layout(&env, w, h);
        m.hide_timeout();
        m.select(g.below(6));
        m.layout(&env, w, h);
        let _ = (m.item_rects(), m.hit(10, 10), m.buttons(&env));
        for (from, fwd) in [(vec![], true), (vec![0], false), (vec![0, 0, 0], true), (vec![usize::MAX], false)] {
            let _ = (m.anchor_step(&from, fwd), m.node_step(&from, fwd));
        }
        if let Some(it) = m.items.first() {
            let _ = (m.anchor_step(&it.path.clone(), true), m.anchor_step(&it.path.clone(), false));
        }
        // A submenu popped up over it, and each dialog over it with what is typed drawn.
        if let Ok(mut p) = Menu::popup(root, &entries(g.below(6))) {
            let at = [Rect { x: 10, y: 10, w: 20, h: 20 }, Rect { x: i32::MAX, y: -5, w: i32::MAX, h: 0 }][g.below(2)];
            let pos = [None, Some("abs"), Some("left"), Some("bottom")][g.below(4)];
            let dir = [None, Some("left_to_right"), Some("x")][g.below(3)];
            set_position(&mut p.screen, at, pos, dir, (w, h));
            p.select(g.below(6));
            p.layout_over(&m.screen, &env);
            let _ = (p.item_rects(), p.anchor_step(&[0], true));
        }
        thread_local! {
            static FONTS: std::cell::RefCell<Fonts> = std::cell::RefCell::new(Fonts::new());
        }
        let lines: Vec<String> = (0..g.below(4)).map(|i| "é x".repeat(i * 40)).collect();
        for ask in [Ask::Message { answer: g.below(2) == 0 }, Ask::Line, Ask::Secret, Ask::Lines] {
            let rows: Vec<String> = (0..g.below(30)).map(|i| "row ".repeat(i)).collect();
            let Ok(mut d) = build(root, &env.sheet, ask, &rows) else { continue };
            if let Some(p) = d.focus.clone() {
                select_path(&mut d.node, &p);
            }
            layout_over(&m.screen, &mut d.node, &env);
            let (mut c, mut images) = (Canvas::new(48, 32), Images::default());
            let faces = Faces::default();
            FONTS.with_borrow_mut(|f| {
                let mut dr = Draw {
                    p: Pics { c: &mut c, images: &mut images, s: 1.0, faces: None },
                    f,
                    faces: &faces,
                    sheet: env.sheet,
                    themes_root: dir,
                    done: 0.5,
                };
                dr.tree(&d.node, &mut vec![], &[], false);
                if let Some(n) = d.input.as_ref().and_then(|p| d.node.at(p)) {
                    let typed = match ask {
                        Ask::Lines => Typed::Lines(&lines, (g.below(5), g.below(200))),
                        Ask::Secret => Typed::Stars(g.below(5000)),
                        _ => Typed::Line("a long line typed é", g.below(30)),
                    };
                    dr.typed(n, typed);
                }
            });
        }
        if dialect == Dialect::Burg {
            super::text::tests::exercise(root, dir, g.below(8), g.below(8));
        } else {
            // The menu drawn with its pictures, as a frame draws it.
            let mut cache = crate::look::Cache::default();
            let it = crate::menu::Item { title: "A b".into(), ..Default::default() };
            let items: Vec<(&[usize], &crate::menu::Item)> = m.items.iter().map(|m| (&m.path[..], &it)).collect();
            let t = crate::theme::Theme::default();
            let (cw, ch) = [(96, 64), (1, 1), (300, 200)][g.below(3)];
            let mut c = Canvas::new(cw, ch);
            FONTS.with_borrow_mut(|f| {
                let mut own = vec![];
                super::source::resolve(f, &mut cache, &t, &m.screen, env.sheet, 1.0, &items, &mut own);
                cache.images.own = own;
                let faces = Faces::default();
                let mut dr = Draw {
                    p: Pics { c: &mut c, images: &mut cache.images, s: 1.0, faces: None },
                    f,
                    faces: &faces,
                    sheet: env.sheet,
                    themes_root: dir,
                    done: 0.4,
                };
                dr.tree(&m.screen, &mut vec![], &[], g.below(2) == 0);
            });
            exercise_places(root, dir, g);
        }
    }

    thread_local! {
        /// How many native trees made a menu with psboot's places.
        static BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        /// How many grids showed cells, and how many bars were drawn again.
        static GRIDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        static BARS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        /// How many boot menus the built-in tree drew.
        static FRAMES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    /// psboot's places, binds, states and conditions in a native tree with the built-in's places grafted, filled
    /// with random data, laid out and drawn.
    fn exercise_places(root: &Node, dir: &Path, g: &mut Rng) {
        use super::places::{self, HINTS_MAX, NOTES_MAX, Now};
        use crate::menu::{Bar, BarAt, Item};
        thread_local! {
            static FONTS: std::cell::RefCell<Fonts> = std::cell::RefCell::new(Fonts::new());
        }
        let mut root = root.clone();
        let (base, _) = super::native::load(dir, None, &[]);
        let _ = places::graft(&mut root, &base);
        if root.child("template_menuitem").is_none()
            && let Some(t) = base.child("template_menuitem")
        {
            root.children.push(t.clone());
        }
        if root.child("screen").is_none() {
            root.children.push(Node::named("screen"));
        }
        // Templates of any shape, and places on any node.
        for name in ["template_toolitem", "template_note", "template_hint"] {
            if g.below(2) == 0 && !root.children.is_empty() {
                let mut t = root.children[g.below(root.children.len())].clone();
                t.name = name.into();
                root.children.push(t);
            }
        }
        if let Some(s) = root.children.iter_mut().find(|c| c.name == "screen") {
            for id in ["__menu__", "__tools__", "__notes__", "__hints__", "__timeout__", "__bar__"] {
                let mut n = &mut *s;
                while !n.children.is_empty() && g.below(3) != 0 {
                    let k = g.below(n.children.len());
                    n = &mut n.children[k];
                }
                n.set("id", id);
                // The entries in a grid, of any cells, steps and rows.
                if id == "__menu__" && g.below(2) == 0 {
                    n.name = "grid".into();
                    for _ in 0..g.below(8) {
                        n.set(GRID[g.below(GRID.len())], GRID_VALUES[g.below(GRID_VALUES.len())]);
                    }
                }
            }
        }
        assert!(root.count() <= NODES_MAX + 1 + base.count());
        let n = g.below(8);
        let items: Vec<Item> = (0..n)
            .map(|i| Item {
                title: "é".repeat(i * 30),
                root: "r".into(),
                tool: i >= n / 2,
                off: g.below(2) == 0,
                warn: g.below(2) == 0,
                ..Default::default()
            })
            .collect();
        let notes: Vec<String> = (0..g.below(40)).map(|i| "note ".repeat(i)).collect();
        let part = [None, Some(0.5), Some(f32::NAN), Some(-3.0)][g.below(4)];
        let at = [0.0, 0.7, -1.0, f32::INFINITY, f32::NAN][g.below(5)];
        let bar = BarAt { bar: Bar { step: "s".into(), part, detail: "d".into() }, at };
        let now = Now {
            title: "t",
            items: &items,
            sel: g.below(10),
            seconds: Some(g.next()),
            counting: g.below(2) == 0,
            notes: &notes,
            bar: (g.below(2) == 0).then_some(&bar),
            back: g.below(2) == 0,
            hints: (0..g.below(30)).map(|i| (i, ["", "cross", "a b"][g.below(3)].to_string(), "K", "what")).collect(),
            pad: g.below(2) == 0,
            rows: g.below(2) == 0,
            rows_most: g.below(5),
        };
        let entries: Vec<Entry> = items
            .iter()
            .map(|it| Entry { title: it.title.clone(), classes: vec![], command: Action::Choose })
            .collect();
        let Ok(mut m) = places::build(&root, &entries, Some(n / 2)) else { return };
        BUILT.with(|b| b.set(b.get() + 1));
        assert!(m.items.len() <= n);
        let sheet = Sheet::of(&root, Dialect::Native);
        let hints = places::fill(&mut m, &root, sheet, &now, "fuzz");
        assert!(hints.len() <= HINTS_MAX);
        if let Some(t) = m.screen.find_id("__notes__").and_then(|p| m.screen.at(&p)) {
            let each = root.child("template_note").map_or(0, |t| t.children.len());
            assert!(t.children.len() <= NOTES_MAX * each + t.children.len().min(NODES_MAX));
        }
        m.select(now.sel);
        places::focus(&mut m, &[0, usize::MAX]);
        places::focus(&mut m, &[0]);
        let env = Env { sheet, themes_root: dir, image_size: &fake_image, text_size: &fake_text };
        let sizes = [(1920, 1080), (0, 0), (i32::MAX, i32::MAX)];
        let (w, h) = sizes[g.below(sizes.len())];
        m.layout(&env, w, h);
        grid_capped(&m.screen, sheet);
        let spots = places::spots(&m, &sheet, &hints);
        if let Some((p, _)) = spots.get(g.below(spots.len() + 1)) {
            places::hover(&mut m, &p.clone());
            m.layout(&env, w, h);
        }
        let _ = (m.item_rects(), m.buttons(&env));
        let (mut c, mut cache, faces) = (Canvas::new(48, 32), crate::look::Cache::default(), Faces::default());
        let t = crate::theme::Theme::default();
        let shown: Vec<(&[usize], &Item)> = m.items.iter().zip(&items).map(|(m, it)| (&m.path[..], it)).collect();
        FONTS.with_borrow_mut(|f| {
            let mut own = vec![];
            super::source::resolve(f, &mut cache, &t, &m.screen, sheet, 0.02, &shown, &mut own);
            cache.images.own = own;
            let p = Pics { c: &mut c, images: &mut cache.images, s: 0.02, faces: None };
            let mut d = Draw { p, f, faces: &faces, sheet, themes_root: dir, done: 0.5 };
            d.tree(&m.screen, &mut vec![], &[], true);
        });
        // The bar moved on, or stopped moving, and its place laid out and drawn again alone.
        if let Some(p) = m.screen.find_id("__bar__") {
            let part = [None, Some(f32::NAN), Some(f32::INFINITY)][g.below(3)];
            let at = [f32::NAN, f32::INFINITY, -f32::INFINITY, 1e30][g.below(4)];
            let bar = BarAt { bar: Bar { step: "é".repeat(g.below(500)), part, detail: "d".into() }, at };
            if let Some(n) = m.screen.at_mut(&p) {
                places::rebind_bar(n, sheet, &bar);
            }
            m.layout(&env, w, h);
            let Some(n) = m.screen.at(&p) else { return };
            BARS.with(|k| k.set(k.get() + 1));
            FONTS.with_borrow_mut(|f| {
                let p = Pics { c: &mut c, images: &mut cache.images, s: 1.0, faces: None };
                let mut d = Draw { p, f, faces: &faces, sheet, themes_root: dir, done: 0.5 };
                d.tree(n, &mut vec![], &[], true);
            });
        }
    }

    /// Grid properties, and values for them in and out of their ranges.
    const GRID: [&str; 8] =
        ["cell_width", "cell_height", "space", "shrink", "place", "rows_align", "max_rows", "width"];
    const GRID_VALUES: [&str; 14] = [
        "0",
        "-5",
        "1",
        "40",
        "99999999",
        "50%",
        "nan",
        "1 0.5 0.1",
        "0 -1 nan inf 1e9 2 3 4 5 6 7 8 9 10",
        "1e-30",
        "right",
        "left",
        "9999999999999",
        "${a}*3",
    ];

    /// A laid grid shows its cells in no more than its rows at most.
    fn grid_capped(n: &Node, sheet: Sheet) {
        use super::layout::{GRID_CELLS, GRID_ROWS, is_grid};
        if is_grid(&sheet, n) && n.laid.visible {
            let shown: Vec<&Node> = n.children.iter().filter(|c| c.laid.visible && c.laid.kind.is_some()).collect();
            assert!(shown.len() <= GRID_CELLS);
            let mut rows: Vec<i32> = shown.iter().map(|c| c.laid.outer.y).collect();
            rows.sort_unstable();
            rows.dedup();
            assert!(rows.len() <= GRID_ROWS);
            assert!(n.scroll >= 0 && n.scroll as usize <= GRID_CELLS);
            if !shown.is_empty() {
                GRIDS.with(|k| k.set(k.get() + 1));
            }
        }
        for c in &n.children {
            grid_capped(c, sheet);
        }
    }

    /// `b` changed a few times: bytes set, often to 0 or 0xff, cut short, or bytes put in.
    fn mutated(g: &mut Rng, b: &[u8]) -> Vec<u8> {
        let mut b = b.to_vec();
        for _ in 0..g.below(6) + 1 {
            let at = g.below(b.len() + 1);
            match g.below(6) {
                0 => b.truncate(at),
                1 => b.insert(at, g.next() as u8),
                2 if at < b.len() => b[at] = [0, 0xff, 0x7f, 0x80][g.below(4)],
                _ if at < b.len() => b[at] = g.next() as u8,
                _ => {}
            }
        }
        b
    }

    #[test]
    fn no_font_or_tga_bytes_panic() {
        use super::draw::{pf2_size, pf2_text};
        use super::pf2::Face;
        use crate::gfx::{Canvas, Fonts};
        let mut g = Rng(0x2545_f491_4f6c_dd1d);
        let fonts = [super::pf2::tests::small("T Regular 3", "T", false, 3), super::shots::test_fonts().0];
        let tgas = [
            super::tga::tests::rgba_2x2(0x20),
            std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/burg/themes/plain/tick.tga")).unwrap(),
        ];
        let mut f = Fonts::new();
        let mut c = Canvas::new(64, 32);
        let all = c.all();
        for _ in 0..2000 {
            let i = g.below(2);
            let b = mutated(&mut g, &fonts[i]);
            if let Some(face) = Face::parse(b) {
                let t: String = (0..g.below(12)).map(|_| char::from(b' ' + g.below(95) as u8)).collect();
                let (w, h) = pf2_size(&face, &mut f, &t);
                assert!(w < 1 << 24 && h < 1 << 16);
                pf2_text(&mut c, &mut f, &face, 1 + g.below(3) as i64, all, g.below(64) as i64 - 8, 20, 0xffffff, &t);
            }
            let i = g.below(2);
            let b = mutated(&mut g, &tgas[i]);
            let size = super::tga::size(&b);
            if let Some(p) = super::tga::decode(&b) {
                assert_eq!((Some((p.w as u32, p.h as u32)), p.px.len()), (size, p.w * p.h));
            }
        }
    }

    #[test]
    fn no_input_panics_or_breaks_a_cap() {
        let mut g = Rng(0x9e37_79b9_7f4a_7c15);
        for _ in 0..3000 {
            let text = random_text(&mut g);
            let (root, _) = node::parse_str(Path::new("/nowhere"), &text);
            exercise(&root, Path::new("/nowhere"), &mut g);
        }
        let r = scratch("fuzz");
        put(&r, "outside", "screen { }");
        let themes = r.join("themes");
        let files: Vec<PathBuf> = vec!["t/theme".into()];
        for _ in 0..300 {
            for f in ["t/theme", "t/a", "icons/b"] {
                let mut text = random_text(&mut g);
                if g.below(3) == 0 {
                    text.push_str(
                        " include \"theme\" include \"../t/a\" include \"../icons/b\" include \"../../outside\"",
                    );
                }
                put(&themes, f, &text);
            }
            let (root, _) = node::load(&themes, &files);
            exercise(&root, &themes, &mut g);
        }
    }

    /// What a native tree adds: variables, their uses, colours, sizes and the built-in files.
    const NATIVE: &[&str] = &[
        "vars",
        "+vars",
        "-vars",
        "a",
        "b",
        "\"${a}\"",
        "\"${b}${a}${a}${a}\"",
        "\"${a\"",
        "\"${}\"",
        "\"${none}\"",
        "\"$${a}\"",
        "\"#fff\"",
        "\"#ffffff80\"",
        "\"#1234567890\"",
        "\"none\"",
        "\"alpha(#fff, 0.5)\"",
        "\"alpha(alpha(alpha(alpha(alpha(red, 1), 1), 1), 1), 1)\"",
        "\"alpha(${a}, ${b})\"",
        "\"alpha(#fff, 0.5*1e30)\"",
        "\"alpha(#fff, nan*2)\"",
        "\"alpha(#fff, ${a}*${b})\"",
        "\"Inter 600 1e30*1e30\"",
        "\"${a} 400 ${b}*0.17\"",
        "\"Inter -3*-9\"",
        "\"detail.rows=2|tools\"",
        "\"!detail.rows=\"",
        "\"detail.rows=${a}\"",
        "tools",
        "places",
        "rows",
        "\"3c\"",
        "\"-2c\"",
        "\"${a}*1.7\"",
        "\"50%*1e9\"",
        "\"9999999999*999\"",
        "\"1.5.5\"",
        "justify",
        "start",
        "end",
        "scale",
        "auto",
        "\"0.0001\"",
        "\"@default/theme.ui\"",
        "\"@default/../t/theme.ui\"",
        "\"@default/none\"",
        "\"../@default/theme.ui\"",
        "fill",
        "vignette",
        "radius",
        "stroke",
        "stroke_width",
        "shadow",
        "opacity",
        "align",
        "wrap",
        "ellipsis",
        "tracking",
        "transform",
        "style",
        "track",
        "moving",
        "cell_width",
        "cell_height",
        "space",
        "shrink",
        "place",
        "rows_align",
        "max_rows",
        "\"1 0.85 nan -2 1e9 0 0.5 0.5 0.5 0.5 0.5\"",
        "\"1e-9\"",
        "\"99999\"",
        "grid",
        "tint",
        "filter",
        "font",
        "image",
        "\"linear(180, #fff, #0008)\"",
        "\"linear(-99999, ${a}, red, #0000, blue)\"",
        "\"linear(90 , linear(1, #f00, #0f0))\"",
        "\"radial(#fff)\"",
        "\"radial(alpha(#fff, 0.2), #000)\"",
        "\"linear((((((((((\"",
        "\"0 18 40 0 #0000\"",
        "\"99999 -99999 99999 99999 #fff\"",
        "\"0 0 1e9 nan red\"",
        "\"0:1\"",
        "\"-1\"",
        "\"full\"",
        "\"3:full\"",
        "center",
        "right",
        "upper",
        "none",
        "arc",
        "yes",
        "grey",
        "\"9999\"",
        "\"Inter 600 25.5\"",
        "\"Inter Bold 99999:Inter 1e9 0.001\"",
        "\"Inter SemiBold\"",
        "\"@entry\"",
        "\"@entry:@letter\"",
        "\"@letter\"",
        "\"@warning\"",
        "\"@icon/locked\"",
        "\"@icon/../../x\"",
        "\"@pad/cross\"",
        "\"@pad/Menu\"",
        "\"@pad/a-long-button-name-of-many-letters\"",
        "\"x.svg\"",
        "\"x.icns,center\"",
        "when",
        "bind",
        "\"item.warn\"",
        "\"item.selected\"",
        "\"!countdown|bar\"",
        "\"bar.moving\"",
        "\"!bar.moving|bar\"",
        "\"show_title=yes|menu.back\"",
        "\"a=${b}|!pad|notes|picked.rows\"",
        "\"||!|=\"",
        "\"rm -rf /\"",
        "menu.title",
        "picked.title",
        "picked.root",
        "countdown.text",
        "countdown.seconds",
        "countdown.part",
        "bar.step",
        "bar.says",
        "bar.part",
        "prompt.secret",
        "__menu__",
        "__tools__",
        "__notes__",
        "__hints__",
        "__title__",
        "__detail__",
        "__warn__",
        "__timeout__",
        "__bar__",
        "template_menuitem",
        "template_toolitem",
        "template_note",
        "template_hint",
        "parameters",
        "\"button=b.image:key=k.text:what=w.text:text=t.text:root=r.text\"",
        "color@hover",
        "color@warn",
        "background@selected",
        "background@focus",
        "image@off",
        "image@",
        "@@",
        "id",
        "ask",
        "template_choice",
        "__choices__",
        "ask.title",
        "ask.text",
        "\"ask.warn|!ask.text|answer\"",
        "width@warn",
        "dialog_line",
        "dialog_password",
        "template_key",
        "prompt.title",
        "prompt.label",
        "prompt.note",
        "field.before",
        "field.after",
        "__field__",
        "__caps__",
        "__osk__",
        "cell",
        "\"secret|!osk|caps\"",
        "\"label=l.text:button=b.image\"",
        "fill@pressed",
        "fill@focus",
    ];

    /// `text` with native words put in between its words.
    fn sprinkled(g: &mut Rng, text: &str) -> String {
        let mut toks: Vec<String> = text.split(' ').map(String::from).collect();
        for _ in 0..g.below(40) {
            let w = NATIVE[g.below(NATIVE.len())].to_string();
            let at = g.below(toks.len() + 1);
            match g.below(3) {
                0 => toks.insert(at, format!("{w} = {}", NATIVE[g.below(NATIVE.len())])),
                1 => toks.insert(at, format!("vars {{ {w} = {} }}", NATIVE[g.below(NATIVE.len())])),
                _ => toks.insert(at, w),
            }
        }
        toks.join(" ")
    }

    fn overrides(g: &mut Rng) -> Vec<(String, String)> {
        let names = ["a", "b", "text", "icon_size", "bad name", "${a}", ""];
        (0..g.below(8))
            .map(|_| (names[g.below(names.len())].to_string(), NATIVE[g.below(NATIVE.len())].to_string()))
            .collect()
    }

    fn check_vars(root: &Node) {
        if let Some(v) = root.child("vars") {
            assert!(v.props.len() <= super::native::VARS_MAX);
            assert!(v.props.iter().all(|p| p.1.len() <= super::native::VALUE_MAX));
        }
    }

    /// The boot menu drawn by the built-in tree with variables `over`, at a small size, with random entries,
    /// tools, notes, roots of many rows, a countdown, a bar and keys; and its countdown and bar drawn again alone.
    fn built_in_frame(themes: &Path, over: &[(String, String)], g: &mut Rng) {
        use crate::menu::{Bar, BarAt, Item};
        let mut t = crate::theme::Theme::default();
        t.builtin = super::screen::Loaded::builtin(themes, "", over);
        let words = ["", "SSD", &"a long root of many words ".repeat(40), "é\n\tx"];
        let items: Vec<Item> = (0..g.below(20))
            .map(|i| Item {
                title: words[g.below(words.len())].repeat(1 + i % 3),
                root: words[g.below(words.len())].to_string(),
                tool: g.below(4) == 0,
                warn: g.below(4) == 0,
                off: g.below(4) == 0,
                ..Default::default()
            })
            .collect();
        let notes: Vec<String> = (0..g.below(12)).map(|i| words[i % words.len()].to_string()).collect();
        let part = [None, Some(0.5), Some(f32::NAN), Some(-3.0)][g.below(4)];
        let bar = BarAt { bar: Bar { step: words[g.below(4)].into(), part, detail: "d".into() }, at: 0.7 };
        let bar = (g.below(3) == 0).then_some(&bar);
        let left = [None, Some(0.4), Some(f32::NAN), Some(-1.0), Some(f32::INFINITY)][g.below(5)];
        let (w, h) = [(1, 1), (64, 48), (320, 240), (200, 900)][g.below(4)];
        let (mut c, mut cache) = (Canvas::new(w, h), crate::look::Cache::default());
        cache.pointer = (g.below(2) == 0).then(|| (g.below(400) as f32, g.below(1000) as f32));
        FONTS.with_borrow_mut(|f| {
            let title = words[g.below(words.len())];
            let (sel, keys) = (g.below(25), g.below(256) as u8);
            let l = crate::look::frame(&mut c, f, &mut cache, &t, title, &items, sel, left, &notes, bar, keys);
            if l.drawn.is_some() {
                FRAMES.with(|k| k.set(k.get() + 1));
            }
            if let Some(cd) = &l.countdown {
                let _ = super::screen::tick(&mut c, f, &mut cache, &t, cd, 0.1);
            }
            if let (Some(bd), Some(b)) = (&l.tree_bar, bar) {
                let _ = super::screen::bar_tick(&mut c, f, &mut cache, &t, bd, b);
            }
        });
    }

    thread_local! {
        static FONTS: std::cell::RefCell<Fonts> = std::cell::RefCell::new(Fonts::new());
    }

    #[test]
    fn no_native_input_panics_or_breaks_a_cap() {
        let mut g = Rng(0x2545_f491_4f6c_dd1d);
        for _ in 0..2000 {
            let raw = random_text(&mut g);
            let text = sprinkled(&mut g, &raw);
            let (mut root, mut w) = node::parse_str_in(Path::new("/nowhere"), &text, true);
            super::native::resolve(&mut root, &overrides(&mut g), &mut w);
            check_vars(&root);
            let s = Sheet::of(&root, Dialect::Native);
            assert!([0, 1, 720, 1080, usize::MAX].iter().all(|&h| s.scale(h).is_finite() && s.scale(h) > 0.0));
            exercise_in(&root, Path::new("/nowhere"), &mut g, Dialect::Native);
        }
        // Whole trees of the drawn kinds, each with paint, text and picture properties set to native words.
        let kinds = ["panel", "text", "image", "progressbar", "circular_progress", "grid"];
        let keys = &NATIVE[NATIVE.iter().position(|w| *w == "fill").unwrap()..];
        for _ in 0..1500 {
            let mut text = String::from("screen { ");
            for _ in 0..g.below(12) {
                text.push_str(kinds[g.below(kinds.len())]);
                text.push_str(
                    " { text = \"Wörds of a name\" width = 90 height = 40 fill = \"#808080\" color = \"#fff\" ",
                );
                for _ in 0..g.below(10) {
                    text.push_str(&format!("{} = {} ", keys[g.below(keys.len())], NATIVE[g.below(NATIVE.len())]));
                }
                text.push_str(["} ", "", "id = __menu__ } ", "} } "][g.below(4)]);
            }
            text.push_str(" } template_menuitem { panel { width = 30 height = 30 image { image = \"@entry\" } } }");
            let (mut root, mut w) = node::parse_str_in(Path::new("/nowhere"), &text, true);
            super::native::resolve(&mut root, &overrides(&mut g), &mut w);
            exercise_in(&root, Path::new("/nowhere"), &mut g, Dialect::Native);
        }
        let r = scratch("fuzz-native");
        put(&r, "outside", "screen { }");
        let themes = r.join("themes");
        for _ in 0..200 {
            for f in ["t/theme.ui", "t/a.ui"] {
                let raw = random_text(&mut g);
                let mut text = sprinkled(&mut g, &raw);
                if g.below(3) == 0 {
                    text.push_str(" include \"a.ui\" include \"@default/theme.ui\" include \"../../outside\"");
                }
                put(&themes, f, &text);
            }
            let (root, _) = super::native::load(&themes, Some(Path::new("t/theme.ui")), &overrides(&mut g));
            check_vars(&root);
            exercise_in(&root, &themes, &mut g, Dialect::Native);
        }
        // The built-in tree with any of theme.toml's variables, and drawn as the boot menu with any of psboot's data.
        let keys = [
            "bg_top",
            "bg_bottom",
            "bg_vignette",
            "text",
            "dim",
            "selection",
            "selection_alpha",
            "selection_style",
            "icon_size",
            "show_title",
            "font",
            "accent",
            "tile_top",
            "tile_bottom",
            "tile_stroke",
            "tile_shadow",
            "hover",
            "button",
            "ring",
            "ring_track",
            "tool_pick",
        ];
        for i in 0..150 {
            let over: Vec<(String, String)> = (0..g.below(10))
                .map(|_| (keys[g.below(keys.len())].to_string(), NATIVE[g.below(NATIVE.len())].to_string()))
                .collect();
            let (root, _) = super::native::load(&themes, None, &over);
            check_vars(&root);
            exercise_in(&root, &themes, &mut g, Dialect::Native);
            if i % 3 == 0 {
                built_in_frame(&themes, &over, &mut g);
            }
        }
        // Many of them had psboot's places filled.
        assert!(BUILT.with(|b| b.get()) > 500);
        assert!(GRIDS.with(|k| k.get()) > 100 && BARS.with(|k| k.get()) > 100);
        assert!(FRAMES.with(|k| k.get()) > 30);
        // psboot's questions as cards of native trees.
        exercise_ask(&themes, &mut g);
        assert!(ASKED.with(|k| k.get()) > 100);
        // psboot's typed line and passphrase in random dialogs and keys, and in the built-in one with any variables.
        let mut drew = [0; 2];
        for i in 0..400 {
            let paint = &NATIVE[NATIVE.iter().position(|w| *w == "fill").unwrap()..];
            let mut p = || -> String {
                (0..g.below(8))
                    .map(|_| format!("{} = {} ", paint[g.below(paint.len())], NATIVE[g.below(NATIVE.len())]))
                    .collect()
            };
            let shape = "dialog_line { panel { @ panel { id = __field__ @ text { bind = field.before @ } panel { @ } \
                 text { bind = field.after @ } panel { id = __caps__ @ } } text { bind = prompt.label @ } \
                 panel { id = __osk__ @ } panel { id = __hints__ @ } } } template_key { panel { \
                 parameters = \"label=l.text:button=b.image\" @ text { id = l @ } image { id = b @ } } }";
            let mut text: String = shape.split('@').map(|part| format!("{part} {}", p())).collect();
            if g.below(3) == 0 {
                let raw = random_text(&mut g);
                text.push_str(&sprinkled(&mut g, &raw));
            }
            let (root, _) = if i % 4 == 0 {
                let over: Vec<(String, String)> = (0..g.below(10))
                    .map(|_| (keys[g.below(keys.len())].to_string(), NATIVE[g.below(NATIVE.len())].to_string()))
                    .collect();
                super::native::load(&themes, None, &over)
            } else {
                put(&themes, "t/theme.ui", &text);
                super::native::load(&themes, Some(Path::new("t/theme.ui")), &overrides(&mut g))
            };
            let drawn = FONTS.with_borrow_mut(|f| super::prompt::tests::hostile(root, &themes, f, &mut |n| g.below(n)));
            drew[usize::from(i % 4 == 0)] += usize::from(drawn);
        }
        assert!(drew[0] > 100 && drew[1] > 90, "{drew:?} prompts drawn");
        // psboot's console, pages and entry editor styled by the built-in tree with any of their variables, or by
        // any tree's vars and template_hint.
        let sheet = [
            "text",
            "dim",
            "accent",
            "font",
            "tile_shadow",
            "sheet_fill",
            "sheet_stroke",
            "sheet_stroke_width",
            "sheet_shadow",
            "sheet_radius",
            "sheet_padding",
            "sheet_title_font",
            "sheet_head_font",
            "sheet_text_font",
            "sheet_line",
            "sheet_field_font",
            "sheet_field",
            "sheet_field_stroke",
            "sheet_focus",
            "sheet_caret",
            "sheet_rule",
            "sheet_track",
            "sheet_mark",
        ];
        let more = ["\"-1e30\"", "\"1e38\"", "\"nan\"", "\"inf\"", "\"0 -9e9 1e30 1e30 #000\"", "\"Inter 900 1e9\""];
        let word = |g: &mut Rng| match g.below(4) {
            0 => more[g.below(more.len())],
            _ => NATIVE[g.below(NATIVE.len())],
        };
        for i in 0..120 {
            let over: Vec<(String, String)> = (0..g.below(12))
                .map(|_| (sheet[g.below(sheet.len())].to_string(), word(&mut g).trim_matches('"').to_string()))
                .collect();
            crate::styled::tests::exercise(&themes, &over, i);
            let mut text = String::from("vars { ");
            for _ in 0..g.below(12) {
                text += &format!("{} = {} ", sheet[g.below(sheet.len())], word(&mut g));
            }
            let (a, b, c, d) = (word(&mut g), word(&mut g), word(&mut g), word(&mut g));
            text += &format!(
                "}} template_hint {{ panel {{ space = {a} image {{ id = b height = {b} tint = {c} }} text {{ id = k font = {d} \
                 color = {a} }} text {{ id = w font = {b} color = {c} }} }} }} screen {{ panel {{ id = __hints__ space = {d} \
                 attach_bottom = {a} }} }}"
            );
            let (root, _) = node::parse_str_in(Path::new("/nowhere"), &text, true);
            crate::styled::tests::exercise_tree(&root, i);
        }
    }

    thread_local! {
        /// How many questions a native tree drew as cards.
        static ASKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    /// psboot's questions drawn by native trees: random trees with `ask`, `template_choice` and `template_hint` of
    /// any shape and the places of the answers and hints anywhere in `ask`, and the built-in tree with hostile
    /// variables; titles and texts of any length and letters, any answers, defaults and pointers, at any size.
    fn exercise_ask(themes: &Path, g: &mut Rng) {
        use super::ask::{Asked, CHOICES_MAX, HINTS_MAX, draw};
        let long = "é\n\t\u{202e}\0a ".repeat(3000);
        let longer = "word ".repeat(5000);
        let words = ["", "x", long.as_str(), longer.as_str(), "\n\n\n", "Boot Network boot?"];
        let vars =
            ["ask_card", "ask_stroke", "ask_choice", "ask_choice_hover", "ask_pick", "ask_pick_text", "text", "font"];
        let buttons = ["", "cross", "a b", "../../x", "Create"];
        let keys = ["Enter", "", "Esc", "Del"];
        for i in 0..400 {
            let mut root = if i % 2 == 0 {
                let over: Vec<(String, String)> = (0..g.below(8))
                    .map(|_| (vars[g.below(vars.len())].to_string(), NATIVE[g.below(NATIVE.len())].to_string()))
                    .collect();
                super::native::load(themes, None, &over).0
            } else {
                let raw = random_text(g);
                let text = sprinkled(g, &raw);
                let (mut root, mut w) = node::parse_str_in(Path::new("/nowhere"), &text, true);
                super::native::resolve(&mut root, &overrides(g), &mut w);
                root
            };
            for name in ["ask", "template_choice", "template_hint"] {
                if g.below(3) == 0 && !root.children.is_empty() {
                    let mut t = root.children[g.below(root.children.len())].clone();
                    t.name = name.into();
                    root.children.push(t);
                }
            }
            if let Some(a) = root.children.iter_mut().find(|c| c.name == "ask") {
                for id in ["__choices__", "__hints__"] {
                    if g.below(2) == 0 {
                        continue;
                    }
                    let mut n = &mut *a;
                    while !n.children.is_empty() && g.below(3) != 0 {
                        let k = g.below(n.children.len());
                        n = &mut n.children[k];
                    }
                    n.set("id", id);
                }
            }
            let b = super::screen::Loaded {
                name: "fuzz".into(),
                themes_root: themes.to_path_buf(),
                root,
                keys: vec![],
                text: None,
                back: 0,
                faces: Faces::default(),
                dialect: Dialect::Native,
            };
            let lines = |n: usize, g: &mut Rng| -> Vec<(usize, String, &'static str, &'static str)> {
                (0..n)
                    .map(|i| {
                        let what = ["", "boot", "a very long thing to do with it all ", "é"][g.below(4)];
                        (i * g.below(3), buttons[g.below(buttons.len())].to_string(), keys[g.below(keys.len())], what)
                    })
                    .collect()
            };
            let choices = lines(g.below(20), g);
            let hints = lines(g.below(20), g);
            let pointers = [None, Some((10.0, 10.0)), Some((f32::NAN, f32::INFINITY)), Some((-5.0, 1e30))];
            let a = Asked {
                title: words[g.below(words.len())],
                text: words[g.below(words.len())],
                warn: g.below(2) == 0,
                choices,
                default: [None, Some(0), Some(1), Some(usize::MAX)][g.below(4)],
                hints,
                pad: g.below(2) == 0,
                pointer: pointers[g.below(pointers.len())],
            };
            let (w, h) = [(1, 1), (64, 48), (320, 240), (200, 900)][g.below(4)];
            let (mut c, mut cache) = (Canvas::new(w, h), crate::look::Cache::default());
            let t = crate::theme::Theme::default();
            FONTS.with_borrow_mut(|f| {
                if let Some(shown) = draw(&mut c, f, &mut cache, &t, &b, &a) {
                    ASKED.with(|k| k.set(k.get() + 1));
                    assert!(cache.hints.len() <= CHOICES_MAX + HINTS_MAX);
                    assert_eq!(shown.hover.len(), cache.hints.len());
                    assert!(shown.hovered.is_none_or(|k| k < shown.hover.len()));
                    let fine = |r: &crate::gfx::Rect| [r.x, r.y, r.w, r.h].iter().all(|v| v.is_finite() && *v >= 0.0);
                    assert!(cache.hints.iter().all(|h| fine(&h.1)));
                }
            });
        }
    }
}
