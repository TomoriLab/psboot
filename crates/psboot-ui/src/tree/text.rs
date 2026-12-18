//! psboot's boot menu in a BURG theme on a terminal, as BURG's text mode draws it (menu/ext/text_region.c): the
//! same tree laid out in character cells, bitmaps as their colour and fill character, colours from the `fg/bg`
//! parts, with psboot's extras in text.
use super::cells::{BG, Cells, FG, Pair, SIDE_MAX, fill_pair, glyph, nearest, pair};
use super::keys::Action;
use super::layout::{Env, Laid, Rect};
use super::menu::{Entry, Menu};
use super::node::Node;
use super::screen::Loaded;
use super::value::{Bitmap, Kind, Mode, Sheet, int, pick};
use crate::bind;
use crate::menu::{BarAt, Item};
use psboot_core::log;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// A bitmap half in text mode, whose file is never read: its fill, and its colour's text.
fn bitmap(part: &str, default_fill: Option<u32>) -> (Option<u32>, &str) {
    let from = if part.starts_with('(') { part.find(')').unwrap_or(0) } else { 0 };
    let rest = part[from..].find(',').map_or("", |i| &part[from + i + 1..]);
    let fill = Bitmap::parse(&format!(",{rest}"), default_fill, Path::new("")).fill;
    (fill, rest.split(',').nth(1).unwrap_or(""))
}

/// A laid tree drawn in cells; `done` of the countdown has gone (0 to 1).
struct Paint<'a> {
    c: &'a mut Cells,
    sheet: Sheet<'a>,
    done: f32,
    /// The items' paths, and whether a text in one of them showed a character.
    items: &'a [Vec<usize>],
    titled: bool,
}

impl Paint<'_> {
    /// The tree from `n` (at `path`) in pre-order, but the subtrees at `skip`.
    fn tree(&mut self, n: &Node, path: &mut Vec<usize>, skip: &[Vec<usize>]) {
        if !n.laid.visible || skip.iter().any(|p| p == path) {
            return;
        }
        self.node(n, path);
        for (i, c) in n.children.iter().enumerate() {
            path.push(i);
            self.tree(c, path, skip);
            path.pop();
        }
    }

    fn node(&mut self, n: &Node, path: &[usize]) {
        let l = &n.laid;
        let clip = l.clip.intersect(l.outer);
        if clip.is_empty() && l.kind != Some(Kind::Screen) {
            return;
        }
        match l.kind {
            Some(Kind::Screen) => self.bitmap(n, "background", Some(0), l.outer, l.outer),
            Some(Kind::Panel) => self.panel(n, l, clip),
            Some(Kind::Image) => self.bitmap(n, "image", None, l.outer, clip),
            Some(Kind::Text) => {
                let p = self.sheet.get(n, "color").and_then(|v| pair(pick(v, n.selected)));
                let p = p.unwrap_or(Pair { fg: Some(FG), bg: None });
                let shown = self.c.text(l.outer.x, l.outer.y, self.sheet.text(n), p, clip);
                if shown > 0 && self.items.iter().any(|i| path.starts_with(i)) {
                    self.titled = true;
                }
            }
            Some(Kind::Progressbar) => self.progressbar(n, l.outer, clip),
            Some(Kind::CircularProgress) => self.circle(n, l.outer, clip),
            Some(Kind::Edit | Kind::Password | Kind::Term) | None => {}
        }
    }

    fn bitmap(&mut self, n: &Node, key: &str, default_fill: Option<u32>, to: Rect, clip: Rect) {
        let s = self.sheet;
        if let Some(v) = s.get(n, key) {
            self.fill(pick(v, n.selected), default_fill, to, clip);
        }
    }

    /// A bitmap half's fallback: nothing without a fill, else its character (a space for a solid fill) in its
    /// colours.
    fn fill(&mut self, half: &str, default_fill: Option<u32>, to: Rect, clip: Rect) {
        let (fill, colour) = bitmap(half, default_fill);
        let p = fill_pair(colour);
        match fill {
            None => {}
            Some(0) => self.c.fill(to, clip, Some(' '), p.unwrap_or(Pair { fg: None, bg: Some(BG) })),
            Some(cp) => self.c.fill(to, clip, Some(glyph(cp)), p.unwrap_or(Pair { fg: Some(FG), bg: None })),
        }
    }

    fn panel(&mut self, n: &Node, l: &Laid, clip: Rect) {
        let (b, f) = (l.border_rect(), l.frame_rect());
        if let Some(p) = self.sheet.get(n, "border_color").and_then(|v| fill_pair(pick(v, n.selected)))
            && b != f
        {
            let strip =
                |x: i32, y: i32, r: i32, bt: i32| Rect { x, y, w: r.saturating_sub(x), h: bt.saturating_sub(y) };
            for s in [
                strip(b.x, b.y, b.right(), f.y),
                strip(b.x, f.bottom(), b.right(), b.bottom()),
                strip(b.x, f.y, f.x, f.bottom()),
                strip(f.right(), f.y, b.right(), f.bottom()),
            ] {
                self.c.fill(s, clip, Some(' '), p);
            }
        }
        let d = l.frame;
        let r = |x: i32, y: i32, w: i32, h: i32| Rect { x, y, w: w.max(0), h: h.max(0) };
        let (x0, y0, xr, yb) = (f.x, f.y, f.right().saturating_sub(d.r), f.bottom().saturating_sub(d.b));
        let (xl, yt) = (f.x.saturating_add(d.l), f.y.saturating_add(d.t));
        let (mw, mh) = (xr.saturating_sub(xl), yb.saturating_sub(yt));
        let pieces = [
            ("background", r(xl, yt, mw, mh)),
            ("top_left", r(x0, y0, d.l, d.t)),
            ("top", r(xl, y0, mw, d.t)),
            ("top_right", r(xr, y0, d.r, d.t)),
            ("left", r(x0, yt, d.l, mh)),
            ("right", r(xr, yt, d.r, mh)),
            ("bottom_left", r(x0, yb, d.l, d.b)),
            ("bottom", r(xl, yb, mw, d.b)),
            ("bottom_right", r(xr, yb, d.r, d.b)),
        ];
        for (key, to) in pieces {
            self.bitmap(n, key, None, to, clip);
        }
    }

    /// Bitmaps `fg:bg` as their fills; colours `fg:bg` as a bar of `#` in the first over spaces in the second.
    fn progressbar(&mut self, n: &Node, outer: Rect, clip: Rect) {
        let full = Rect { w: (f64::from(outer.w) * f64::from(self.done.clamp(0.0, 1.0))).round() as i32, ..outer };
        let s = self.sheet;
        if let Some(v) = s.get(n, "image") {
            self.fill(pick(v, true), None, outer, clip);
            self.fill(pick(v, false), None, full, clip);
        } else if let Some(v) = s.get(n, "color") {
            if let Some(p) = fill_pair(pick(v, true)) {
                self.c.fill(outer, clip, Some(' '), p);
            }
            if let Some(p) = fill_pair(pick(v, false)) {
                self.c.fill(full, clip, Some('#'), Pair { fg: p.fg.or(p.bg), bg: p.bg.or(p.fg) });
            }
        }
    }

    /// The background's fill in the middle cell, the ticks' around it, one cell each.
    fn circle(&mut self, n: &Node, outer: Rect, clip: Rect) {
        let s = self.sheet;
        let (cx, cy) = (outer.x.saturating_add(outer.w / 2), outer.y.saturating_add(outer.h / 2));
        let one = |x: i32, y: i32| Rect { x, y, w: 1, h: 1 };
        if let Some(v) = s.get(n, "background") {
            self.fill(pick(v, n.selected), None, one(cx, cy), clip);
        }
        let Some(tick) = s.get(n, "tick").map(|v| pick(v, n.selected)) else { return };
        let count = s.get(n, "num_ticks").map_or(24, int).clamp(1, 100);
        let start = s.get(n, "start_angle").map_or(0, int).clamp(-3600, 3600) as f64;
        let dir = if s.get(n, "clockwise").is_some() { -1.0 } else { 1.0 };
        let r = (outer.w.saturating_sub(1) / 2).min(outer.h.saturating_sub(1) / 2).max(0) as f64;
        let shown = (f64::from(self.done.clamp(0.0, 1.0)) * count as f64).floor() as i64;
        for i in 0..shown {
            let a = (start + dir * i as f64 * 360.0 / count as f64).to_radians();
            let (x, y) = (f64::from(cx) + r * a.cos(), f64::from(cy) - r * a.sin());
            self.fill(tick, None, one(x.round() as i32, y.round() as i32), clip);
        }
    }
}

/// `s` in the middle of row `y`.
fn centred(c: &mut Cells, y: usize, s: &str, p: Pair) {
    let n = s.chars().count().min(c.w);
    let all = c.all();
    c.text(((c.w - n) / 2) as i32, y as i32, &s.chars().take(n).collect::<String>(), p, all);
}

/// The rows the theme leaves as its screen's background, for psboot's own text; a row is taken once given.
struct Rows(Vec<bool>);

impl Rows {
    /// The rows of `c` that are as `plain`, the screen's background alone, shows them.
    fn free(c: &Cells, plain: &Cells) -> Rows {
        Rows((0..c.h).map(|y| c.same_row(plain, y)).collect())
    }

    /// The free row nearest to `want`, looking down first, taken.
    fn take(&mut self, want: usize) -> Option<usize> {
        let n = self.0.len();
        let y =
            (0..n).flat_map(|k| [want.checked_add(k), want.checked_sub(k)]).flatten().find(|&y| y < n && self.0[y])?;
        self.0[y] = false;
        Some(y)
    }
}

/// The boot menu in the theme `b` on a terminal `rows` by `cols`, and whether an item's text shows; `None` when the
/// theme makes no menu. `scroll` is the list's scroll for so many items, kept between frames. Like
/// [`crate::out`]'s text menu: `left` is the countdown's seconds and how much of it is left, `keys` [`bind::MENU`]'s
/// state.
pub(crate) fn screen(
    b: &Loaded,
    (rows, cols): (usize, usize),
    title: &str,
    items: &[Item],
    sel: usize,
    left: Option<(u64, f32)>,
    notes: &[String],
    bar: Option<&BarAt>,
    keys: u8,
    scroll: &mut (usize, i32),
) -> Option<(Cells, bool)> {
    // As BURG: the last column stays free.
    let (w, h) = (cols.saturating_sub(1).min(SIDE_MAX), rows.min(SIDE_MAX));
    if w == 0 || h == 0 {
        return None;
    }
    let entries: Vec<Entry> = items
        .iter()
        .map(|it| Entry {
            title: if it.warn { format!("! {}", it.title) } else { it.title.clone() },
            classes: it.look.ids.clone(),
            command: Action::Choose,
        })
        .collect();
    let mut menu = Menu::build(&b.root, &entries).ok()?;
    let sheet = Sheet::new(&b.root).in_mode(Mode::Text);
    if let Some(m) = menu.screen.at_mut(&menu.menu)
        && scroll.0 == items.len()
    {
        m.scroll = scroll.1;
    }
    if left.is_none() {
        menu.hide_timeout();
    }
    menu.select(sel);
    let env = Env { sheet, themes_root: &b.themes_root, image_size: &|_| None, text_size: &|_, _| (0, 0) };
    menu.layout(&env, w as i32, h as i32);
    *scroll = (items.len(), menu.screen.at(&menu.menu).map_or(0, |m| m.scroll));

    let mut c = Cells::new(w, h);
    let paths: Vec<Vec<usize>> = menu.items.iter().map(|i| i.path.clone()).collect();
    let timeout: Vec<Vec<usize>> = menu.timeout.iter().cloned().collect();
    let done = 1.0 - left.map_or(0.0, |l| l.1);
    let mut p = Paint { c: &mut c, sheet, done, items: &paths, titled: false };
    p.tree(&menu.screen, &mut vec![], &timeout);
    // The countdown last, over what is under it, as on a picture.
    for t in &timeout {
        if let Some(n) = menu.screen.at(t) {
            p.tree(n, &mut t.clone(), &[]);
        }
    }
    let titled = p.titled;
    let mut plain = Cells::new(w, h);
    Paint { c: &mut plain, sheet, done, items: &[], titled: false }.node(&menu.screen, &[]);
    let mut rows = Rows::free(&c, &plain);

    // psboot's own, each on a row the theme leaves free, as near as can be to where psboot's own text menu has it,
    // else left out: the title of a menu to go back from, a bar, the notes, the countdown's seconds where the theme
    // shows no countdown of its own.
    let ink = Pair { fg: Some(b.text.map_or(FG, nearest)), bg: None };
    let all = c.all();
    // An install's progress always shows: over the last row when the theme leaves none free.
    let bar_row = bar.and_then(|_| rows.take(3).or(c.h.checked_sub(1)));
    if (keys & bind::BACK != 0 || bar.is_some())
        && let Some(y) = rows.take(1)
    {
        centred(&mut c, y, title, ink);
    }
    if let Some(b) = bar {
        if let Some(y) = rows.take(2) {
            c.text(2, y as i32, &b.bar.step, ink, all);
        }
        if let Some(y) = bar_row {
            let line = crate::out::text_bar(b, w.saturating_sub(4));
            c.text(0, y as i32, &format!("  {line:<0$}", w.saturating_sub(2)), ink, all);
        }
    }
    for (i, n) in notes.iter().enumerate() {
        let n: String = n.chars().take(w * 45 / 100).collect();
        if let Some(y) = rows.take(i) {
            c.text(w.saturating_sub(1 + n.chars().count()) as i32, y as i32, &n, ink, all);
        }
    }
    let own = timeout.iter().any(|t| menu.screen.at(t).is_some_and(|n| n.laid.visible));
    if let Some((s, _)) = left.filter(|_| !own)
        && let Some(y) = rows.take(notes.len())
    {
        let s = format!("Booting the highlighted entry in {s} s.");
        c.text(w.saturating_sub(1 + s.len()) as i32, y as i32, &s, ink, all);
    }
    Some((c, titled))
}

/// What the text menu keeps between frames: the theme, read at the first, its list's scroll, and whether it showed
/// a menu.
#[derive(Default)]
pub struct Kept {
    theme: Option<Option<Arc<Loaded>>>,
    scroll: (usize, i32),
    usable: Option<bool>,
}

impl Kept {
    /// The theme from `load`, once.
    pub fn load(&mut self, load: impl FnOnce() -> Option<Arc<Loaded>>) {
        if self.theme.is_none() {
            self.theme = Some(load());
        }
    }

    /// The theme that draws the text menu.
    pub fn theme(&self) -> Option<&Loaded> {
        self.theme.as_ref()?.as_deref().filter(|_| self.usable != Some(false))
    }

    /// The menu for the terminal; `None`: psboot's own text menu. A theme that shows no item's text at the first
    /// frame is not used again, which is logged once.
    pub(crate) fn frame(
        &mut self,
        size: (usize, usize),
        title: &str,
        items: &[Item],
        sel: usize,
        left: Option<(u64, f32)>,
        notes: &[String],
        bar: Option<&BarAt>,
        keys: u8,
    ) -> Option<String> {
        let b = self.theme.clone().flatten().filter(|_| self.usable != Some(false))?;
        let drawn = screen(&b, size, title, items, sel, left, notes, bar, keys, &mut self.scroll);
        if self.usable.is_none() {
            let ok = drawn.as_ref().is_some_and(|d| d.1);
            static LOGGED: AtomicBool = AtomicBool::new(false);
            if !ok && !LOGGED.swap(true, Ordering::Relaxed) {
                let name: String = b.name.chars().take(200).collect();
                log!("theme {name}: no entry shows in text mode; psboot's own text menu instead");
            }
            self.usable = Some(ok);
        }
        drawn.filter(|_| self.usable == Some(true)).map(|d| d.0.ansi())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::tree::cells::Cell;
    use crate::tree::layout::layout;
    use crate::tree::layout::tests::{env as gfx_env, setup};
    use psboot_core::icon::Look;
    use std::path::PathBuf;

    pub(crate) fn themes() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/burg/themes")
    }

    /// Five systems, the last to be warned of, and two tools.
    pub(crate) fn items() -> Vec<Item> {
        let entry = |title: &str, id: &str| Item {
            title: title.into(),
            root: "SSD".into(),
            look: Look { name: title.into(), ids: vec![id.into()], ..Default::default() },
            edit: true,
            ..Default::default()
        };
        let mut v = vec![
            entry("Fedora Linux 43", "fedora"),
            entry("Ubuntu 24.04", "ubuntu"),
            entry("Debian 13", "debian"),
            entry("Arch Linux", "arch"),
            Item { warn: true, ..entry("Network boot", "network") },
        ];
        for (t, id) in [("Wi-Fi", "wifi"), ("Power", "power")] {
            v.push(Item { title: t.into(), look: Look::system(id, t, 0), tool: true, ..Default::default() });
        }
        v
    }

    fn render(size: (usize, usize), sel: usize, left: Option<(u64, f32)>) -> (Cells, bool) {
        let b = Loaded::get(&themes(), "plain").expect("the test theme");
        let notes = ["Network: eth0: 192.168.7.20".to_string()];
        let mut scroll = (0, 0);
        screen(&b, size, "psboot", &items(), sel, left, &notes, None, bind::COMMANDS, &mut scroll).unwrap()
    }

    /// The fixture at 80 by 25, the first entry picked, 40% of the countdown gone.
    const AT_80X25: &str = r#"
  CHOOSE A SYSTEM
                                                   Network: eth0: 192.168.7.20





  ┌─────────────────────────────────────────────────────────────────────────┐
  │ ╔═══════════════╗                                                       │
  │ ║               ║                                                       │
  │ ║               ║                                                       │
  │ ║Fedora Linux 43║   Ubuntu 24.04        Debian 13        Arch Linux     │
  │ ║               ║                                                       │
  │ ╚═══════════════╝                                                       │
  └─────────────────────────────────────────────────────────────────────────┘




                         ░**░░░░░░░░░░░░░░░░░░░░░░░░░░
                         ░░*░##########...............
                         ░░░░░░░░░░░░░░░░░░░░░░░░░░░░░


  psboot's BURG test theme                       Help   Restart    Power off
"#;

    /// At 132 by 43, the third picked.
    const AT_132X43: &str = r#"
  CHOOSE A SYSTEM
                                                                                                       Network: eth0: 192.168.7.20














                            ┌─────────────────────────────────────────────────────────────────────────┐
                            │                                     ╔═══════════════╗                   │
                            │                                     ║               ║                   │
                            │                                     ║               ║                   │
                            │  Fedora Linux 43    Ubuntu 24.04    ║   Debian 13   ║    Arch Linux     │
                            │                                     ║               ║                   │
                            │                                     ╚═══════════════╝                   │
                            └─────────────────────────────────────────────────────────────────────────┘













                                        ░**░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░
                                        ░░*░##################............................
                                        ░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░


  psboot's BURG test theme                                                                           Help   Restart    Power off
"#;

    fn block(s: &str) -> &str {
        &s[1..s.len() - 1]
    }

    /// Where `pat` starts in row `y`, in cells.
    fn col(c: &Cells, y: usize, pat: &str) -> i32 {
        let plain = c.plain();
        let row = plain.lines().nth(y).unwrap();
        row[..row.find(pat).unwrap_or_else(|| panic!("{pat} in {row}"))].chars().count() as i32
    }

    /// With `PSBOOT_UI_PPM=<file>`, the screen's text beside the pictures, as `<file>.burg-text-<name>.txt`, and as
    /// the terminal gets it in `.txt.ansi`.
    fn keep(c: &Cells, name: &str) {
        if let Some(mut p) = std::env::var_os("PSBOOT_UI_PPM") {
            p.push(format!(".burg-text-{name}.txt"));
            std::fs::write(&p, c.plain() + "\n").unwrap();
            p.push(".ansi");
            std::fs::write(p, c.ansi()).unwrap();
        }
    }

    #[test]
    fn the_test_theme_in_80_by_25() {
        let (c, titled) = render((25, 80), 0, Some((5, 0.6)));
        println!("{}", c.plain());
        keep(&c, "80x25");
        assert!(titled);
        assert_eq!(c.plain(), block(AT_80X25));
        let at = |x: i32, y: usize| c.get(x as usize, y).unwrap();
        // The screen's background is blue, the strips cyan with a white heading.
        assert_eq!(at(0, 4).bg, 1);
        assert_eq!(at(col(&c, 0, "CHOOSE"), 0), Cell { ch: 'C', fg: 15, bg: 3 });
        assert_eq!(at(0, 24).bg, 3);
        // The picked item: a yellow frame on blue, its title white on cyan; the next one light gray on blue.
        assert_eq!(at(col(&c, 8, "╔"), 8), Cell { ch: '╔', fg: 14, bg: 1 });
        assert_eq!(at(col(&c, 11, "Fedora"), 11), Cell { ch: 'F', fg: 15, bg: 3 });
        assert_eq!(at(col(&c, 11, "Ubuntu"), 11), Cell { ch: 'U', fg: 7, bg: 1 });
        assert_eq!(at(col(&c, 7, "┌"), 7), Cell { ch: '┌', fg: 15, bg: 1 });
        // The countdown: its ticks and its bar's two fills, on the bar's blue.
        assert_eq!(at(col(&c, 19, "*"), 19), Cell { ch: '*', fg: 11, bg: 1 });
        assert_eq!(at(col(&c, 20, "#"), 20), Cell { ch: '#', fg: 10, bg: 1 });
        assert_eq!(at(col(&c, 20, "."), 20), Cell { ch: '.', fg: 8, bg: 1 });
        // psboot's notes in the theme's text colour, on the first row the theme leaves free; no seconds beside the
        // theme's own countdown.
        assert_eq!(at(col(&c, 1, "Network"), 1), Cell { ch: 'N', fg: 15, bg: 1 });
        assert!(!c.plain().contains("Booting"));
        // The last column is left free.
        assert_eq!(c.w, 79);
    }

    #[test]
    fn the_test_theme_on_a_larger_terminal() {
        let (c, titled) = render((43, 132), 2, Some((5, 0.6)));
        println!("{}", c.plain());
        keep(&c, "large");
        assert!(titled);
        assert_eq!(c.plain(), block(AT_132X43));
    }

    #[test]
    fn the_list_scrolls_and_a_warned_entry_says_so() {
        let (c, _) = render((25, 80), 6, None);
        let plain = c.plain();
        assert!(plain.contains("! Network boot") && plain.contains("Power"), "{plain}");
        assert!(!plain.contains("Fedora"));
        // No countdown after a key: no ticks, no bar, no seconds.
        assert!(!plain.contains('*') && !plain.contains('#') && !plain.contains("Booting"));
    }

    #[test]
    fn a_menu_to_go_back_from_has_its_title() {
        let b = Loaded::get(&themes(), "plain").unwrap();
        let (c, _) = screen(&b, (25, 80), "Advanced", &items(), 0, None, &[], None, bind::BACK, &mut (0, 0)).unwrap();
        assert_eq!(col(&c, 1, "Advanced"), (79 - 8) / 2);
    }

    fn loaded(text: &str) -> Arc<Loaded> {
        let (dir, root) = setup(text);
        Arc::new(Loaded {
            name: "t".into(),
            themes_root: dir,
            root,
            keys: vec![],
            text: None,
            back: 0,
            faces: Default::default(),
            dialect: Default::default(),
        })
    }

    #[test]
    fn a_theme_whose_items_show_nothing_leaves_the_menu_to_psboot() {
        let t = "screen { panel { id = __menu__ } } template_menuitem { panel { height = 1 image { } } }";
        let mut k = Kept::default();
        k.load(|| Some(loaded(t)));
        assert!(k.theme().is_some());
        assert_eq!(k.frame((25, 80), "psboot", &items(), 0, None, &[], None, 0), None);
        assert!(k.theme().is_none());
        // A theme that shows them is used.
        let t = "screen { panel { id = __menu__ } } template_menuitem { text { parameters = \"title=text\" } }";
        let mut k = Kept::default();
        k.load(|| Some(loaded(t)));
        let s = k.frame((25, 80), "psboot", &items(), 0, None, &[], None, 0).unwrap();
        assert!(s.starts_with("\x1b[H\x1b[?25l") && s.contains("Fedora Linux 43"));
        assert!(k.theme().is_some());
        // Too small a terminal: psboot's own, this time.
        assert_eq!(k.frame((0, 1), "psboot", &items(), 0, None, &[], None, 0), None);
    }

    #[test]
    fn the_themes_keys_work_in_text() {
        let mut k = Kept::default();
        k.load(|| Loaded::get(&themes(), "plain"));
        assert!(k.frame((25, 80), "psboot", &items(), 0, None, &[], None, 0).is_some());
        let b = k.theme().unwrap();
        assert_eq!(b.key(crate::tree::keys::KeyName::F(9)), Some(&Action::Off));
    }

    /// Laid out in text mode on a terminal 80 by 25.
    fn cells_of(text: &str) -> Node {
        let (dir, root) = setup(text);
        let mut screen = root.child("screen").cloned().unwrap_or_default();
        let mut env = gfx_env(&root, &dir);
        env.sheet = env.sheet.in_mode(Mode::Text);
        layout(&mut screen, &env, 79, 25);
        screen
    }

    fn outer(n: &Node, path: &[usize]) -> Rect {
        n.at(path).unwrap().laid.outer
    }

    fn r(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn a_plain_number_is_cells_and_a_slash_value_its_second_half() {
        let s = cells_of(
            "screen { space = 1 panel { width = 1 height = 2 } panel { height = 32/3 width = 50/4 halign = left } }",
        );
        assert_eq!(outer(&s, &[0]), r(0, 0, 79, 2));
        assert_eq!(outer(&s, &[1]), r(0, 3, 4, 3));
    }

    #[test]
    fn a_percent_is_of_the_terminal() {
        let s = cells_of("screen { panel { width = 50% height = 300/40% halign = right } }");
        assert_eq!(outer(&s, &[0]), r(40, 0, 39, 10));
    }

    #[test]
    fn margins_are_cells_on_every_side() {
        let s = cells_of("screen { margin_size = 1 margin_left = 16/2 panel { } }");
        assert_eq!(s.laid.inner, r(2, 1, 76, 23));
    }

    #[test]
    fn text_is_a_cell_a_character_and_gfx_text_is_not_read() {
        let t = "class { text { font = \"Helvetica Bold 27\" } }
                 screen { text { halign = left text = abc gfx_text = abcdefgh } text { halign = left text = \"a\nb\" } }";
        let s = cells_of(t);
        assert_eq!(outer(&s, &[0]), r(0, 0, 3, 1));
        assert_eq!(outer(&s, &[1]), r(0, 1, 2, 1));
    }

    #[test]
    fn bitmaps_never_load_and_a_fill_is_one_cell() {
        let t = "screen { image { halign = left image = \"$$/8x9-l.png\" } image { halign = left image = \",,red,#0\" }
                   panel { halign = left left = \"$$/3x1-l.png\" top = \",,blue,#0x2550\" margin_size = 1 } }";
        let s = cells_of(t);
        assert_eq!(outer(&s, &[0]), r(0, 0, 0, 0));
        assert_eq!(outer(&s, &[1]), r(0, 0, 1, 1));
        let p = &s.at(&[2]).unwrap().laid;
        assert_eq!((p.frame.l, p.frame.t), (0, 1));
        assert_eq!(p.outer, r(0, 1, 2, 3));
    }

    #[test]
    fn fields_are_columns_and_lines_of_cells() {
        let s = cells_of("screen { edit { halign = left lines = 3 } password { halign = left columns = 4 } }");
        assert_eq!(outer(&s, &[0]), r(0, 0, 20, 3));
        assert_eq!(outer(&s, &[1]), r(0, 3, 4, 1));
    }

    /// Drawn in cells on a terminal 20 by 6.
    fn painted(text: &str, done: f32) -> Cells {
        let (dir, root) = setup(text);
        let mut screen = root.child("screen").cloned().unwrap_or_default();
        let sheet = Sheet::new(&root).in_mode(Mode::Text);
        let env = Env { sheet, themes_root: &dir, image_size: &|_| None, text_size: &|_, _| (0, 0) };
        layout(&mut screen, &env, 20, 6);
        let mut c = Cells::new(20, 6);
        Paint { c: &mut c, sheet, done, items: &[], titled: false }.tree(&screen, &mut vec![], &[]);
        c
    }

    #[test]
    fn a_screen_background_is_its_colour() {
        let c = painted("screen { background = \",,blue\" }", 0.0);
        assert_eq!(c.get(19, 5), Some(Cell { ch: ' ', fg: FG, bg: 1 }));
        let c = painted("screen { background = \"$$/back.png\" }", 0.0);
        assert_eq!(c.get(0, 0), Some(Cell { ch: ' ', fg: FG, bg: BG }));
    }

    #[test]
    fn panel_pieces_are_their_fills() {
        let t = "screen { panel { width = 6 height = 3 halign = left
                   top_left = \",,white/blue,#0x250c\" top = \",,white/blue,#0x2500\" top_right = \",,white/blue,#0x2510\"
                   left = \"$$/a.png,,red,#0x2502\" right = \"$$/a.png\" background = \",,green,#0\"
                   bottom = \",,,#0x2d\" } }";
        let c = painted(t, 0.0);
        assert_eq!(c.plain(), "┌─────\n│\n -----\n\n\n");
        assert_eq!(c.get(0, 0), Some(Cell { ch: '┌', fg: 15, bg: 1 }));
        // A colour alone is the background; a fill without one keeps the colours under it.
        assert_eq!(c.get(0, 1), Some(Cell { ch: '│', fg: FG, bg: 4 }));
        assert_eq!(c.get(2, 1), Some(Cell { ch: ' ', fg: FG, bg: 2 }));
        assert_eq!(c.get(1, 2), Some(Cell { ch: '-', fg: FG, bg: BG }));
    }

    #[test]
    fn a_border_is_its_colour() {
        let c =
            painted("screen { panel { width = 4 height = 3 halign = left border_size = 1 border_color = cyan } }", 0.0);
        assert_eq!(c.get(0, 0).unwrap().bg, 3);
        assert_eq!(c.get(3, 2).unwrap().bg, 3);
        assert_eq!(c.get(1, 1).unwrap().bg, BG);
    }

    #[test]
    fn an_image_without_a_fill_draws_nothing() {
        let c = painted("screen { image { width = 3 height = 2 image = \"$$/a.png,center,red\" } }", 0.0);
        assert!((0..20).all(|x| c.get(x, 0) == Some(Cell { ch: ' ', fg: FG, bg: BG })));
        let c = painted(
            "screen { image { width = 3 height = 2 halign = left image = \"$$/a.png,,red/black,#0x40\" } }",
            0.0,
        );
        assert_eq!(c.plain(), "@@@\n@@@\n\n\n\n");
    }

    #[test]
    fn text_is_clipped_to_its_box_in_its_colour() {
        let c =
            painted("screen { text { width = 4 halign = left text = \"a long title\" color = \"yellow/red\" } }", 0.0);
        assert_eq!(c.plain().lines().next(), Some("a lo"));
        assert_eq!(c.get(0, 0), Some(Cell { ch: 'a', fg: 14, bg: 4 }));
        // No colour: the terminal's own on what is under it.
        let c = painted("screen { background = \",,blue\" text { text = x } }", 0.0);
        assert_eq!(c.get(0, 0), Some(Cell { ch: 'x', fg: FG, bg: 1 }));
    }

    #[test]
    fn progress_bars_as_characters() {
        let c = painted(
            "screen { progressbar { width = 10 height = 1 halign = left color = \"light-green:dark-gray\" } }",
            0.3,
        );
        assert_eq!(c.plain().lines().next(), Some("###"));
        assert_eq!(c.get(0, 0), Some(Cell { ch: '#', fg: 10, bg: 10 }));
        assert_eq!(c.get(5, 0), Some(Cell { ch: ' ', fg: FG, bg: 8 }));
        let t = "screen { progressbar { width = 10 height = 1 halign = left image = \"$$/f.png,,,#0x3d:$$/b.png,,,#0x2d\" } }";
        assert_eq!(painted(t, 0.5).plain().lines().next(), Some("=====-----"));
        // Pictures without fills: nothing.
        let t = "screen { progressbar { width = 10 height = 1 halign = left image = \"$$/f.png:$$/b.png\" } }";
        assert_eq!(painted(t, 0.5).plain(), "\n\n\n\n\n");
    }

    #[test]
    fn a_circular_progress_has_a_cell_a_tick() {
        let t = "screen { circular_progress { width = 5 height = 5 halign = left num_ticks = 4 tick = \",,,#0x6f\"
                   background = \",,,#0x2b\" } }";
        assert_eq!(painted(t, 0.0).plain(), "\n\n  +\n\n\n");
        assert_eq!(painted(t, 1.0).plain(), "  o\n\no + o\n\n  o\n");
        assert_eq!(painted(t, 0.5).plain(), "  o\n\n  + o\n\n\n");
    }

    /// A framed list from the top row, as some themes have: psboot's title, notes and seconds go on the rows it
    /// leaves free, nearest to their own, or are left out; none lands on the frame or a title.
    #[test]
    fn psboot_text_takes_free_rows_only() {
        let (dir, root) = setup(
            "screen { panel { id = __menu__ top = \",,white/black,#0x2d\" bottom = \",,white/black,#0x2d\" } }
             template_menuitem { panel { parameters = \"title=text.text\" text { } } }",
        );
        let b = Loaded {
            name: "t".into(),
            themes_root: dir.to_path_buf(),
            root,
            keys: vec![],
            text: None,
            back: 0,
            faces: Default::default(),
            dialect: Default::default(),
        };
        let items: Vec<Item> = ["Alpha", "Beta", "Gamma"]
            .iter()
            .map(|t| Item {
                title: t.to_string(),
                look: Look { ids: vec!["x".into()], ..Default::default() },
                ..Default::default()
            })
            .collect();
        let notes = ["Note".to_string()];
        let keys = bind::COMMANDS | bind::BACK;
        let draw = |rows: usize| {
            let (c, _) =
                screen(&b, (rows, 41), "Title", &items, 0, Some((7, 0.5)), &notes, None, keys, &mut (0, 0)).unwrap();
            c.plain()
        };
        let list = [&"-".repeat(40)[..], "Alpha", "Beta", "Gamma", &"-".repeat(40)];
        // Room for all three under the list.
        let all: Vec<String> = draw(8).lines().map(str::to_string).collect();
        assert_eq!(all[..5].iter().map(|l| l.trim_end()).collect::<Vec<_>>(), list);
        assert_eq!(all[5].trim(), "Title");
        assert_eq!(all[6].trim(), "Note");
        assert_eq!(all[7].trim(), "Booting the highlighted entry in 7 s.");
        // Room for one: the title; the note and the seconds are left out.
        let one: Vec<String> = draw(6).lines().map(str::to_string).collect();
        assert_eq!(one[..5].iter().map(|l| l.trim_end()).collect::<Vec<_>>(), list);
        assert_eq!(one[5].trim(), "Title");
        // No room: nothing of psboot's.
        let none = draw(5);
        assert_eq!(none.lines().map(str::trim_end).collect::<Vec<_>>(), list);
        // An install's bar still shows there, over the last row.
        let at = BarAt { bar: crate::Bar { step: "Copying".into(), part: Some(0.5), detail: String::new() }, at: 0.5 };
        let (c, _) = screen(&b, (5, 41), "Title", &items, 0, None, &[], Some(&at), keys, &mut (0, 0)).unwrap();
        let with: Vec<String> = c.plain().lines().map(str::to_string).collect();
        assert_eq!(with[..4].iter().map(|l| l.trim_end()).collect::<Vec<_>>(), list[..4]);
        assert!(with[4].starts_with("  [####") && with[4].trim_end().ends_with(".]"));
    }

    /// `root` as a theme on terminals of many sizes: no panic, nothing larger than [`SIDE_MAX`].
    pub(crate) fn exercise(root: &Node, dir: &Path, n: usize, sel: usize) {
        let b = Loaded {
            name: "t".into(),
            themes_root: dir.to_path_buf(),
            root: root.clone(),
            keys: vec![],
            text: None,
            back: 0,
            faces: Default::default(),
            dialect: Default::default(),
        };
        let mut its = items();
        its.truncate(n);
        let sizes = [(25, 80), (0, 0), (1, 1), (2, 2), (usize::MAX, usize::MAX), (70000, 3)];
        let mut scroll = (0, 0);
        for (i, size) in sizes.into_iter().enumerate() {
            let left = (i % 2 == 0).then_some((3, 0.5));
            if let Some((c, _)) = screen(&b, size, "t", &its, sel, left, &["n".into()], None, bind::BACK, &mut scroll) {
                assert!(c.w <= SIDE_MAX && c.h <= SIDE_MAX);
                let _ = c.ansi();
            }
        }
    }
}
