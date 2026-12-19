//! psboot's questions, confirmations and messages in a native tree: the children of the root `ask` node laid out
//! over the screen's background, its texts bound to what psboot asks, its `__choices__` holding a clone of
//! `template_choice` for each answer and its `__hints__` a clone of `template_hint` for each hint.
use super::dialog::wrap;
use super::draw::{Draw, Pics, TextStyle, px};
use super::layout::{self, Direction, Rect as At};
use super::node::Node;
use super::screen::{Loaded, with_env};
use super::source;
use super::state::{self, HOVER, WARN};
use super::value::{Dialect, Kind, Sheet, set_parm};
use crate::gfx::{Canvas, Fonts, Rect};
use crate::look::Cache;
use crate::theme::Theme;
use psboot_core::log;
use std::sync::Mutex;

/// The most answers shown as choices, and hints along the bottom.
pub const CHOICES_MAX: usize = 8;
pub const HINTS_MAX: usize = 12;
/// The most characters of a question's title or text read; the rows they are wrapped in are cut further.
pub const CHARS_MAX: usize = 2048;
/// The most rows a bound text is wrapped in, whatever its `wrap`.
pub const ROWS_MAX: usize = 12;

/// What a node of `ask` may `bind`: the question or message, and the text under it.
pub const BINDS: [&str; 2] = ["ask.title", "ask.text"];

/// What psboot asks: `title` (the question or the message) and `text` under it, a warning when `warn`; each
/// answer as a hint is drawn (its place among the screen's hints, the pad's buttons, the keys, what it does), the
/// default one by its place; the hints the same way; whether a pad is there; where the pointer is, in screen
/// pixels.
pub(crate) struct Asked<'a> {
    pub title: &'a str,
    pub text: &'a str,
    pub warn: bool,
    pub choices: Vec<(usize, String, &'static str, &'a str)>,
    pub default: Option<usize>,
    pub hints: Vec<(usize, String, &'static str, &'a str)>,
    pub pad: bool,
    pub pointer: Option<(f32, f32)>,
}

/// A question as drawn: the boxes the pointer can be over, in screen pixels, and the one it is over.
#[derive(Debug, Default)]
pub(crate) struct Shown {
    pub hover: Vec<Rect>,
    pub hovered: Option<usize>,
}

/// Each of `keys` as drawn with `pad`, by its place among them: the pad's buttons, the keys, what they do. One
/// for a pad that is not there is left out.
pub(crate) fn lines<'a>(
    keys: &[crate::bind::Shown<'a>],
    pad: Option<&crate::pad::Profile>,
) -> Vec<(usize, String, &'static str, &'a str)> {
    let one = |(i, h): (usize, &crate::bind::Shown<'a>)| {
        let (button, key, what) = crate::bind::lines(std::slice::from_ref(h), pad).pop()?;
        Some((i, button, key, what))
    };
    keys.iter().enumerate().filter_map(one).collect()
}

/// What was said of themes' questions.
static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Says `what` of theme `theme` once a process; at most 16 such lines.
fn tell(theme: &str, what: String) {
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    let line: String = format!("theme {theme}: {what}").chars().take(240).collect();
    if said.len() < 16 && !said.contains(&line) {
        log!("{line}");
        said.push(line);
    }
}

/// `t` cut to [`CHARS_MAX`] characters.
fn cut(t: &str) -> &str {
    t.char_indices().nth(CHARS_MAX).map_or(t, |(i, _)| &t[..i])
}

/// `what` as a button says it: its first letter a capital.
fn capital(what: &str) -> String {
    let mut c = what.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

/// The `when`s and binds of `n` and its subtree for `a`; unknown names go to `unknown`.
fn walk(n: &mut Node, sheet: Sheet, vars: Option<&Node>, a: &Asked, unknown: &mut Vec<String>) {
    let mut said = |what: String| {
        if unknown.len() < 16 && !unknown.contains(&what) {
            unknown.push(what);
        }
    };
    if let Some(w) = sheet.get(n, "when") {
        let flag = |f: &str| match f {
            "ask.warn" => a.warn,
            "ask.text" => !a.text.trim().is_empty(),
            "answer" => !a.choices.is_empty(),
            "pad" => a.pad,
            _ => false,
        };
        let ok = state::holds(w, &flag, &|_| String::new(), vars, &mut |u| {
            said(format!("when: {u} is no flag or variable; false"))
        });
        if !ok {
            n.run.dropped = true;
            return;
        }
    }
    if let Some(name) = sheet.get(n, "bind").map(str::trim) {
        match (BINDS.iter().position(|b| *b == name), Kind::of(&n.name)) {
            (Some(i), Some(Kind::Text)) => n.set("text", cut([a.title, a.text][i])),
            // The boot menu's binds show nothing here.
            (None, _) if super::places::BINDS.iter().any(|b| b.0 == name) => {}
            (Some(_), _) => said(format!("bind: {name} is not for a {}; left as it is", n.name)),
            (None, _) => said(format!("bind: {name} is not known; left as it is")),
        }
    }
    for c in &mut n.children {
        walk(c, sheet, vars, a, unknown);
    }
}

/// A clone of each of `template` in `target` for each of `lines`, the one in place `pick` selected; returns the
/// place of each line that got any, and where its first clone is.
fn clones(
    target: &mut Node,
    template: &[Node],
    lines: &[(usize, String, &'static str, &str)],
    pick: Option<usize>,
    capitals: bool,
) -> Vec<(usize, usize)> {
    let mut at = vec![];
    for (place, button, key, what) in lines {
        let first = target.children.len();
        for c in template {
            let mut c = c.clone();
            let button = button.split(' ').next().filter(|b| !b.is_empty());
            set_parm(&mut c, "button", &button.map(|b| format!("@pad/{b}")).unwrap_or_default());
            set_parm(&mut c, "key", key);
            set_parm(&mut c, "what", &if capitals { capital(what) } else { what.to_string() });
            if pick == Some(*place) {
                c.flag_all(true);
            }
            target.children.push(c);
        }
        if target.children.len() > first {
            at.push((*place, first));
        }
    }
    at
}

/// The paths below `n` (at `path`) of the texts bound to [`BINDS`], deepest and last first.
fn bound(n: &Node, sheet: Sheet, path: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
    if n.run.dropped {
        return;
    }
    let is = |b: &str| BINDS.contains(&b.trim());
    if Kind::of(&n.name) == Some(Kind::Text) && sheet.get(n, "bind").is_some_and(is) && !path.is_empty() {
        out.push(path.clone());
    }
    for (i, c) in n.children.iter().enumerate() {
        path.push(i);
        bound(c, sheet, path, out);
        path.pop();
    }
}

/// Each bound text that wraps in a column puts each of its rows in a copy of itself, one under the other, as wide as
/// it was laid out: a row is one line, so its length is no matter. One with nothing to say takes no room.
fn rows(screen: &mut Node, sheet: Sheet, measure: &dyn Fn(&str, &str) -> u32) {
    let mut texts = vec![];
    bound(screen, sheet, &mut vec![], &mut texts);
    texts.sort();
    for path in texts.into_iter().rev() {
        let Some((&at, up)) = path.split_last() else { continue };
        let Some(parent) = screen.at_mut(up) else { continue };
        if Direction::of(&sheet, parent).horizontal() {
            continue;
        }
        let n = &parent.children[at];
        let st = TextStyle::of(&sheet, n);
        if st.wrap < 2 || !n.laid.visible || n.laid.outer.w <= 0 {
            continue;
        }
        let font = sheet.get_state(n, "font").unwrap_or(super::pf2::DEFAULT).to_string();
        let width = |r: &str| {
            let gaps = st.tracking * r.chars().count() as f32;
            (measure(r, &font) as f32 + gaps).ceil().max(0.0) as u32
        };
        let text = st.shown(sheet.text(n)).into_owned();
        let lines = wrap(&text, n.laid.outer.w as u32, st.wrap.min(ROWS_MAX), &width);
        if lines.is_empty() {
            parent.children[at].run.dropped = true;
            continue;
        }
        let mut copy = parent.children[at].clone();
        copy.props.retain(|p| !matches!(p.0.as_str(), "id" | "bind" | "wrap" | "transform"));
        copy.set("wrap", "1");
        let copies: Vec<Node> = lines
            .iter()
            .map(|l| {
                let mut c = copy.clone();
                c.set("text", if l.is_empty() { " " } else { l });
                c
            })
            .collect();
        let up = if Direction::of(&sheet, parent).reverse() { copies.into_iter().rev().collect() } else { copies };
        parent.children.splice(at..=at, up);
    }
}

/// The choices of the one row in `__choices__` (at `path`) split into rows no wider than the least room inside
/// the nodes that hold `__choices__`, the last ones (the default among them) in the bottom row; each row a copy of the
/// first. Returns where each choice is now, in the order they were in.
fn split(screen: &mut Node, path: &[usize]) -> Vec<Vec<usize>> {
    let row_path = [path, &[0]].concat();
    let in_row = |screen: &Node| -> Vec<Vec<usize>> {
        let n = screen.at(&row_path).map_or(0, |r| r.children.len());
        (0..n).map(|k| [&row_path[..], &[k]].concat()).collect()
    };
    let room = (0..path.len()).filter_map(|k| screen.at(&path[..k])).map(|n| n.laid.inner.w).min().unwrap_or(0);
    let Some(row) = screen.at(&row_path) else { return vec![] };
    let wide = |c: &Node| if c.laid.kind.is_some() { c.laid.outer.w } else { 0 };
    let shown: Vec<&Node> = row.children.iter().filter(|c| wide(c) > 0).collect();
    let space = match shown.as_slice() {
        [a, b, ..] => b.laid.outer.x.saturating_sub(a.laid.outer.right()).max(0),
        _ => return in_row(screen),
    };
    let need = shown.iter().fold(0i32, |s, c| s.saturating_add(wide(c)).saturating_add(space)).saturating_sub(space);
    if room <= 0 || need <= room {
        return in_row(screen);
    }
    let mut groups: Vec<Vec<Node>> = vec![];
    let (mut now, mut used) = (vec![], 0i32);
    for c in row.children.iter().rev() {
        let w = wide(c);
        let more = if now.is_empty() { w } else { used.saturating_add(space).saturating_add(w) };
        if !now.is_empty() && w > 0 && more > room {
            groups.push(std::mem::take(&mut now));
            used = w;
        } else {
            used = more;
        }
        now.insert(0, c.clone());
    }
    groups.push(now);
    let mut proto = row.clone();
    proto.children.clear();
    let made: Vec<Node> = groups
        .into_iter()
        .rev()
        .map(|g| {
            let mut r = proto.clone();
            r.children = g;
            r
        })
        .collect();
    let Some(choices) = screen.at_mut(path) else { return vec![] };
    choices.children = made;
    let mut out = vec![];
    for (r, row) in choices.children.iter().enumerate() {
        out.extend((0..row.children.len()).map(|k| [path, &[r, k]].concat()));
    }
    out
}

/// psboot's question or message `a` drawn by theme `b`'s `ask` node over the theme's background: `None`, with
/// nothing drawn, when its tree is no native one or has no `ask` (or one with its own `dialog_message`, which
/// psboot shows as a BURG theme's). Sets the hints' and the choices' boxes for a click.
pub(crate) fn draw(
    c: &mut Canvas,
    f: &mut Fonts,
    cache: &mut Cache,
    t: &Theme,
    b: &Loaded,
    a: &Asked,
) -> Option<Shown> {
    if b.dialect != Dialect::Native || b.root.child("dialog_message").is_some() {
        return None;
    }
    let ask = b.root.child("ask").filter(|n| !n.children.is_empty())?;
    let sheet = b.sheet();
    let mut screen = Node::named("screen");
    screen.children = ask.children.clone();
    let mut unknown = vec![];
    let choices: Vec<_> = a.choices.iter().take(CHOICES_MAX).cloned().collect();
    // The default answer last, where a reader ends.
    let mut order: Vec<_> = choices.iter().filter(|c| Some(c.0) != a.default).cloned().collect();
    order.extend(choices.iter().filter(|c| Some(c.0) == a.default).cloned());
    let mut choices_at = None;
    let mut placed: Vec<usize> = vec![];
    // Each answer is a clone of the first node of `template_choice`.
    let choice = b.root.child("template_choice").map_or(&[][..], |t| &t.children[..t.children.len().min(1)]);
    if let Some(at) = screen.find_id("__choices__")
        && let Some(target) = screen.at_mut(&at)
    {
        let mut row = target.children.first().cloned().unwrap_or_else(|| {
            let mut r = Node::named("panel");
            r.set("direction", "left_to_right");
            r
        });
        row.children.clear();
        placed = clones(&mut row, choice, &order, a.default, true).iter().map(|p| p.0).collect();
        target.children = vec![row];
        choices_at = Some(at);
    }
    let mut hints = vec![];
    if let Some(at) = screen.find_id("__hints__")
        && let Some(target) = screen.at_mut(&at)
    {
        let shown: Vec<_> = a.hints.iter().take(HINTS_MAX).cloned().collect();
        let template = b.root.child("template_hint").map_or(&[][..], |t| &t.children[..]);
        hints = clones(target, template, &shown, None, false)
            .into_iter()
            .map(|(place, k)| (place, [&at[..], &[k]].concat()))
            .collect();
    }
    walk(&mut screen, sheet, b.root.child("vars"), a, &mut unknown);
    if a.warn {
        state::add(&mut screen, WARN);
    }
    for u in unknown {
        tell(&b.name.chars().take(64).collect::<String>(), u);
    }

    let s = sheet.scale(c.h);
    let (w, h) = ((c.w as f32 / s) as i32, (c.h as f32 / s) as i32);
    let lay = |screen: &mut Node, f: &mut Fonts| with_env(f, &cache.images, b, |env| layout::layout(screen, env, w, h));
    lay(&mut screen, f);
    with_env(f, &cache.images, b, |env| rows(&mut screen, sheet, &|t: &str, font: &str| (env.text_size)(t, font).0));
    lay(&mut screen, f);
    let mut choice_at: Vec<(usize, Vec<usize>)> = vec![];
    if let Some(at) = &choices_at {
        let paths = split(&mut screen, at);
        lay(&mut screen, f);
        choice_at = placed.into_iter().zip(paths).collect();
    }
    let boxed = |screen: &Node, p: &[usize]| {
        let l = &screen.at(p)?.laid;
        let r = l.outer.intersect(l.clip);
        (l.visible && !r.is_empty()).then_some(r)
    };
    let spots: Vec<(usize, Vec<usize>, At)> =
        choice_at.iter().chain(&hints).filter_map(|(place, p)| Some((*place, p.clone(), boxed(&screen, p)?))).collect();
    let at = a.pointer.map(|(x, y)| ((x / s) as i32, (y / s) as i32));
    let hovered = at
        .and_then(|(x, y)| spots.iter().position(|(_, _, r)| x >= r.x && y >= r.y && x < r.right() && y < r.bottom()));
    if let Some(i) = hovered
        && let Some(n) = screen.at_mut(&spots[i].1)
    {
        state::add(n, HOVER);
        lay(&mut screen, f);
    }

    cache.background(c, t);
    let mut own = std::mem::take(&mut cache.images.own);
    own.clear();
    source::resolve(f, cache, t, &screen, sheet, s, &[], &mut own);
    cache.images.own = own;
    let faces = Some(&b.faces);
    let mut d = Draw {
        p: Pics { c: &mut *c, images: &mut cache.images, s, faces },
        f: &mut *f,
        faces: &b.faces,
        sheet,
        themes_root: &b.themes_root,
        done: 0.0,
    };
    d.tree(&screen, &mut vec![], &[], true);
    let rect = |r: At| {
        let p = px(r, s);
        Rect { x: p.x0 as f32, y: p.y0 as f32, w: p.w() as f32, h: p.h() as f32 }
    };
    let spots: Vec<(usize, Rect)> =
        spots.iter().filter_map(|(place, p, _)| Some((*place, rect(boxed(&screen, p)?)))).collect();
    cache.hints = spots.clone();
    Some(Shown { hover: spots.into_iter().map(|s| s.1).collect(), hovered })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::look::tests::keep;
    use std::path::Path;

    type Line = (usize, String, &'static str, &'static str);

    fn shipped(name: Option<&str>) -> Theme {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../themes");
        match name {
            Some(n) => {
                Theme::from_dir(&std::fs::read_to_string(root.join(n).join("theme.toml")).unwrap(), &root.join(n))
            }
            None => {
                let mut t = Theme::default();
                t.builtin = Loaded::builtin(&root, "", &[]);
                t
            }
        }
    }

    /// The answers of a question as a pad shows them, or the keys alone.
    fn answers(said: &[(&'static str, &'static str, &'static str)], pad: bool) -> Vec<Line> {
        let line = |(i, (b, k, w)): (usize, &(&'static str, &'static str, &'static str))| {
            (i, if pad { b.to_string() } else { String::new() }, *k, *w)
        };
        said.iter().enumerate().map(line).collect()
    }

    const CONFIRM: &[(&str, &str, &str)] = &[("cross", "Enter", "boot"), ("circle", "Esc", "back")];
    const RESTART: &[(&str, &str, &str)] = &[("cross", "Enter", "restart"), ("circle", "Esc", "back")];
    const DELETE: &[(&str, &str, &str)] = &[("cross", "Enter", "delete it"), ("circle", "Esc", "back")];
    const FIVE: &[(&str, &str, &str)] = &[
        ("cross", "Enter", "boot it"),
        ("triangle", "E", "change its options"),
        ("square", "D", "boot it by default"),
        ("Create", "Del", "forget it"),
        ("circle", "Esc", "back"),
    ];
    const TELL: &[(&str, &str, &str)] = &[("cross", "Enter", "OK"), ("circle", "Esc", "back")];

    type Said = &'static [(&'static str, &'static str, &'static str)];

    /// Name, title, text, warning, answers.
    fn scenes() -> Vec<(&'static str, String, String, bool, Said)> {
        let why = "Nothing checks what comes from tftp://192.168.7.1:\nanyone on this network can have put it there.";
        let gone = "Fedora Linux 43 on it and everything else it holds are gone, and nothing brings them back. ";
        let error = "kexec_file_load failed: Key was rejected by service. The kernel's signature is not one this \
                     machine trusts: ";
        vec![
            ("warn", "Boot Network boot?".into(), why.into(), true, CONFIRM),
            ("plain", "Restart into the firmware's setup?".into(), String::new(), false, RESTART),
            ("two", "Delete partition 5 of nvme0n1 for good?".into(), gone.repeat(3), false, DELETE),
            ("five", "What to do with Fedora Linux 43 (6.17.7-300.fc43.x86_64)?".into(), gone.into(), false, FIVE),
            ("message", "Cannot boot Fedora Linux 43".into(), error.repeat(12), false, TELL),
            ("busy", "Connecting to Wi-Fi network “Home 5 GHz”…".into(), String::new(), false, &[]),
        ]
    }

    /// The question drawn as psboot draws it: its answers, the first the default, and the same as hints.
    fn drawn(
        c: &mut Canvas,
        cache: &mut Cache,
        t: &Theme,
        title: &str,
        text: &str,
        warn: bool,
        said: &[Line],
        pad: bool,
        pointer: Option<(f32, f32)>,
    ) -> Option<Shown> {
        let mut f = Fonts::new();
        let a = Asked {
            title,
            text,
            warn,
            choices: said.to_vec(),
            default: (!said.is_empty()).then_some(0),
            hints: said.to_vec(),
            pad,
            pointer,
        };
        draw(c, &mut f, cache, t, t.menu_tree()?, &a)
    }

    fn centre(r: &Rect) -> (f32, f32) {
        (r.x + r.w / 2.0, r.y + r.h / 2.0)
    }

    /// Each question of the default theme, `light` and `classic` at three sizes, kept as
    /// `.n7d-<theme>-<scene>-<w>x<h>`: the card inside the screen, each answer's button answering to it, the hints
    /// along the bottom too, and the pointer over a button lighting it.
    #[test]
    fn questions_are_cards_of_the_built_in_tree() {
        let pad = crate::pad::parse("id *\nsouth cross\neast circle\nnorth triangle\nwest square\nselect Create\n");
        for theme in [None, Some("light"), Some("classic")] {
            let t = shipped(theme);
            let name = theme.unwrap_or("default");
            for (scene, title, text, warn, said) in scenes() {
                for (w, h) in [(1920, 1080), (1280, 720), (3840, 2160)] {
                    let with_pad = scene == "warn" || scene == "five";
                    let said = answers(said, with_pad);
                    let (mut c, mut cache) = (Canvas::new(w, h), Cache::default());
                    cache.pad = with_pad.then(|| pad.clone()).flatten();
                    let shown = drawn(&mut c, &mut cache, &t, &title, &text, warn, &said, with_pad, None);
                    let shown = shown.unwrap_or_else(|| panic!("{name} {scene}: no card"));
                    keep(&c, &format!(".n7d-{name}-{scene}-{w}x{h}"));
                    // A button for each answer, then a hint for each.
                    assert_eq!(cache.hints.len(), 2 * said.len(), "{name} {scene} {w}x{h}");
                    assert_eq!(shown.hover.len(), cache.hints.len());
                    let canvas = Rect { x: 0.0, y: 0.0, w: w as f32, h: h as f32 };
                    for (place, r) in &cache.hints {
                        assert!(r.w > 0.0 && r.h > 0.0 && r.x >= 0.0 && r.y >= 0.0, "{name} {scene} {r:?}");
                        assert!(r.x + r.w <= canvas.w && r.y + r.h <= canvas.h, "{name} {scene} {r:?}");
                        // A click there is that answer, as the first box a click finds.
                        let (x, y) = centre(r);
                        let first = cache.hints.iter().find(|h| h.1.contains(x, y)).map(|h| h.0);
                        assert_eq!(first, Some(*place), "{name} {scene} {w}x{h}");
                    }
                    // Buttons do not overlap one another, and the default is the last one.
                    let buttons = cache.hints[..said.len()].to_vec();
                    for (i, a) in buttons.iter().enumerate() {
                        for b in &buttons[i + 1..] {
                            let (x, y) = centre(&b.1);
                            assert!(!a.1.contains(x, y), "{name} {scene} {w}x{h}");
                        }
                    }
                    if let Some(last) = buttons.last() {
                        assert_eq!(last.0, 0);
                        // The pointer over the first button lights it, and only it.
                        let (x, y) = centre(&buttons[0].1);
                        let before = c.px[y as usize * w + (buttons[0].1.x as usize + 3)];
                        let shown = drawn(&mut c, &mut cache, &t, &title, &text, warn, &said, with_pad, Some((x, y)));
                        assert_eq!(shown.unwrap().hovered, Some(0), "{name} {scene} {w}x{h}");
                        let after = c.px[y as usize * w + (buttons[0].1.x as usize + 3)];
                        if buttons.len() > 1 {
                            assert_ne!(before, after, "{name} {scene} {w}x{h}");
                        }
                        if (w, h) == (1920, 1080) && scene == "warn" {
                            keep(&c, &format!(".n7d-{name}-{scene}-hover-{w}x{h}"));
                        }
                    }
                }
            }
        }
        // Nothing about the questions was logged for the shipped themes.
        let said = SAID.lock().unwrap();
        assert!(said.iter().all(|l| !l.starts_with("theme : ") && !l.starts_with("theme classic:")), "{said:?}");
    }

    fn native(text: &str) -> Node {
        super::super::node::parse_str_in(Path::new("/themes"), text, true).0
    }

    /// A bound text that wraps puts each row in a copy of itself under it, up to its `wrap` and [`ROWS_MAX`], the last
    /// row cut with `…`; however long the text, as no row is longer than its width; one with nothing takes no room.
    #[test]
    fn a_bound_text_is_rows_of_copies_of_itself() {
        let root = native(
            "screen { panel { direction = top_to_bottom text { id = t bind = ask.text wrap = 3 } text { text = after } }
                      panel { direction = left_to_right text { bind = ask.title wrap = 3 } } }",
        );
        let sheet = Sheet::of(&root, Dialect::Native);
        let mut screen = root.child("screen").unwrap().clone();
        let long = "word ".repeat(400);
        for (p, t) in [([0, 0], long.as_str()), ([1, 0], long.as_str())] {
            let n = screen.at_mut(&p).unwrap();
            n.set("text", t);
            (n.laid.visible, n.laid.outer.w) = (true, 100);
        }
        rows(&mut screen, sheet, &|t: &str, _: &str| t.chars().count() as u32 * 10);
        let col = &screen.children[0].children;
        let texts: Vec<&str> = col.iter().map(|c| c.prop("text").unwrap()).collect();
        assert_eq!(texts, ["word word", "word word", "word word…", "after"]);
        // Only the first keeps its id, none its bind; each is one row.
        assert_eq!(col[0].prop("id"), None);
        assert!(col.iter().take(3).all(|c| c.prop("bind").is_none() && c.prop("wrap") == Some("1")));
        // Across a row it stays one text, wrapped and cut as any other.
        assert_eq!(screen.children[1].children.len(), 1);
        let mut many = native("screen { panel { direction = top_to_bottom text { bind = ask.text wrap = 99 } } }");
        let n = &mut many.children[0].children[0].children[0];
        n.set("text", &long);
        (n.laid.visible, n.laid.outer.w) = (true, 100);
        let mut screen = many.children[0].clone();
        rows(&mut screen, Sheet::of(&many, Dialect::Native), &|t: &str, _: &str| t.chars().count() as u32 * 10);
        assert_eq!(screen.children[0].children.len(), super::super::draw::WRAP_MAX.min(ROWS_MAX));
        let n = &mut screen.children[0].children[0];
        assert!(n.prop("text").unwrap().chars().count() < 12);
        let mut empty = native("screen { panel { direction = top_to_bottom text { bind = ask.text wrap = 4 } } }");
        let n = &mut empty.children[0].children[0].children[0];
        (n.laid.visible, n.laid.outer.w) = (true, 100);
        let mut screen = empty.children[0].clone();
        rows(&mut screen, Sheet::of(&empty, Dialect::Native), &|t: &str, _: &str| t.chars().count() as u32 * 10);
        assert!(screen.children[0].children[0].run.dropped);
    }

    /// Choices that do not fit in a row go in more rows, the default's at the bottom; each keeps its order.
    #[test]
    fn choices_wrap_into_rows_from_the_last() {
        let mut screen = native("screen { panel { id = c panel { halign = right } } }").children.remove(0);
        screen.laid.inner.w = 250;
        let row = &mut screen.children[0].children[0];
        for (k, x) in [0, 110, 220, 330, 440].into_iter().enumerate() {
            let mut b = Node::named("panel");
            b.set("index", &k.to_string());
            (b.laid.kind, b.laid.outer) = (Some(Kind::Panel), At { x, y: 0, w: 100, h: 50 });
            row.children.push(b);
        }
        let paths = split(&mut screen, &[0]);
        let index = |p: &Vec<usize>| screen.at(p).unwrap().prop("index").unwrap().to_string();
        assert_eq!(paths.iter().map(index).collect::<Vec<_>>(), ["0", "1", "2", "3", "4"]);
        let sizes: Vec<usize> = screen.children[0].children.iter().map(|r| r.children.len()).collect();
        assert_eq!(sizes, [1, 2, 2]);
        assert!(screen.children[0].children.iter().all(|r| r.prop("halign") == Some("right")));
        // Room enough: one row, as it was.
        let mut wide = screen.clone();
        wide.laid.inner.w = 2000;
        let row = std::mem::take(&mut wide.children[0].children);
        wide.children[0].children =
            vec![Node { children: row.into_iter().flat_map(|r| r.children).collect(), ..Node::named("panel") }];
        assert_eq!(split(&mut wide, &[0]).len(), 5);
        assert_eq!(wide.children[0].children.len(), 1);
    }
}
