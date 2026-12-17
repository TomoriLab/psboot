//! BURG themes read natively: the format of BURG's lib/uitree.c and menu/ext/*.c, read from a copied `themes/`
//! tree, laid out in theme pixels (a 1080-line screen's pixels; the caller scales).
//!
//! - `tree`: `load(themes_root, files) -> (Node, warnings)` reads files into one root as `load_config` does,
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
//!
//! From a theme's name to rectangles:
//!
//! ```ignore
//! let (root, warnings) = tree::load(themes_root, &theme_files(themes_root, "radiance"));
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

pub mod cells;
pub mod dialog;
pub mod draw;
pub mod keys;
pub mod layout;
pub mod menu;
pub mod pf2;
pub mod screen;
#[cfg(test)]
mod shots;
pub mod text;
pub mod tga;
pub mod tree;
pub mod value;

use std::fs;
use std::path::{Path, PathBuf};

/// The files BURG's gui.cfg loads for theme `name`, in order: `conf.d/*` by name, `<name>/theme`,
/// `custom/theme_<name>`. Relative to the themes root; missing ones are skipped by `tree::load`.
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
    use tree::tests::{put, scratch};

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
    use super::pf2::Faces;
    use super::tree::tests::{put, scratch};
    use super::tree::{self, NODES_MAX, Node, TREE_DEPTH};
    use super::value::Sheet;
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
        let (root, w) = tree::load(&r, &super::theme_files(&r, "mine"));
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
        assert!(root.count() <= NODES_MAX + 1);
        assert!(root.depth() <= TREE_DEPTH + 1);
        let _ = bindings(root);
        let env = Env { sheet: Sheet::new(root), themes_root: dir, image_size: &fake_image, text_size: &fake_text };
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
        super::text::tests::exercise(root, dir, g.below(8), g.below(8));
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
            let (root, _) = tree::parse_str(Path::new("/nowhere"), &text);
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
            let (root, _) = tree::load(&themes, &files);
            exercise(&root, &themes, &mut g);
        }
    }
}
