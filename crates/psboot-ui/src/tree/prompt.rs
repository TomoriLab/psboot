//! psboot's typed line and passphrase drawn by a native tree: the first node of its `dialog_line` (of its
//! `dialog_password` for a passphrase, when it has one) over the screen's background, with psboot's title, label
//! and note bound in it; what is typed in its `__field__`, before and after the caret, a passphrase only as so many
//! dots; its `__caps__` while Caps Lock is on; the keyboard on the screen in its `__osk__`, one `template_key` a
//! key, where psboot's own table puts it; and the hints in its `__hints__`.
use super::dialog::parm_node;
use super::draw::{Draw, Pics, px};
use super::layout::{Env, layout};
use super::node::Node;
use super::screen::{Loaded, with_env};
use super::source;
use super::state::{self, FOCUS, PRESSED};
use super::value::{Axis, Dialect, Kind, Sheet, native_size, number, set_parm};
use crate::bind;
use crate::gfx::{Canvas, Fonts, Rect};
use crate::look::Cache;
use crate::osk::{self, Osk, Press};
use crate::theme::Theme;
use psboot_core::log;
use std::sync::Mutex;

/// What is typed, as a theme may have it: a line as it is, or of a passphrase only how many characters it has. Both
/// with the caret, before char `.1`.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Field<'a> {
    Line(&'a str, usize),
    Secret(usize, usize),
}

impl<'a> Field<'a> {
    /// What a screen gets of `text` typed so far, the caret before char `at`: with `shown` the text, else only how
    /// many characters it has.
    pub(crate) fn of(text: &'a str, at: usize, shown: bool) -> Field<'a> {
        match shown {
            true => Field::Line(text, at),
            false => Field::Secret(text.chars().count(), at),
        }
    }

    /// The text psboot's own screens show for it, a passphrase as dots, and the caret in it.
    pub(crate) fn shown(self) -> (String, usize) {
        match self {
            Field::Line(t, at) => (t.to_string(), at),
            Field::Secret(n, at) => (DOT.repeat(n.min(DOTS_MAX)), at.min(n).min(DOTS_MAX)),
        }
    }
}

/// The places a prompt's dialog must have.
pub const PLACES: [&str; 3] = ["__field__", "__caps__", "__osk__"];

const DOT: &str = "•";
/// The most dots a passphrase is shown as.
const DOTS_MAX: usize = 1024;
/// The most nodes of one `template_key`.
const KEY_NODES: usize = 64;
/// A key's place on the keyboard (`cell`) and the room between two keys (`space`), in theme pixels, when the
/// `__osk__` does not say.
const CELL: i32 = 66;
const SPACE: i32 = 8;

/// What psboot puts in a prompt's dialog.
struct Slots<'a> {
    title: &'a str,
    label: &'a str,
    note: &'a str,
    before: String,
    after: String,
    secret: bool,
    caps: bool,
    osk: bool,
    pad: bool,
}

impl Slots<'_> {
    fn text(&self, name: &str) -> Option<&str> {
        Some(match name {
            "prompt.title" => self.title,
            "prompt.label" => self.label,
            "prompt.note" => self.note,
            "field.before" => &self.before,
            "field.after" => &self.after,
            _ => return None,
        })
    }

    fn flag(&self, name: &str) -> bool {
        match name {
            "secret" => self.secret,
            "caps" => self.caps,
            "osk" => self.osk,
            "pad" => self.pad,
            _ => false,
        }
    }
}

/// Says `what` of theme `b` once a process; at most 16 such lines.
fn tell(b: &Loaded, what: String) {
    static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    let line: String = format!("theme {}: {what}", b.name).chars().take(240).collect();
    if said.len() < 16 && !said.contains(&line) {
        log!("{line}");
        said.push(line);
    }
}

/// The dialog's tree: `when` and `bind` on `n` and its subtree. A bound text with nothing to show takes no room,
/// and so does a key's picture that is left empty.
fn fill(n: &mut Node, sheet: Sheet, slots: &Slots, vars: Option<&Node>, said: &mut Vec<String>) {
    let mut say = |w: String| {
        if said.len() < 8 && !said.contains(&w) {
            said.push(w);
        }
    };
    if let Some(w) = sheet.get(n, "when").map(str::to_string) {
        let flag = |f: &str| slots.flag(f);
        let ok = state::holds(&w, &flag, &|_| String::new(), vars, &mut |u| say(format!("when: {u} is not known")));
        if !ok {
            n.run.dropped = true;
            return;
        }
    }
    if let Some(name) = sheet.get(n, "bind").map(|b| b.trim().to_string()) {
        match slots.text(&name) {
            Some(t) if Kind::of(&n.name) == Some(Kind::Text) => {
                if t.is_empty() {
                    n.run.dropped = true;
                    return;
                }
                if n.prop("gfx_text").is_some() {
                    n.set("gfx_text", t);
                }
                n.set("text", t);
            }
            Some(_) => say(format!("bind: {name} is not for a {}", n.name)),
            None => say(format!("bind: {name} is not known in a prompt")),
        }
    }
    for c in &mut n.children {
        fill(c, sheet, slots, vars, said);
    }
}

/// How many nodes `n` and its subtree have.
fn nodes(n: &Node) -> usize {
    1 + n.children.iter().map(nodes).sum::<usize>()
}

/// A size property of `n` in theme pixels, within `lo..=hi`.
fn size_of(sheet: &Sheet, n: &Node, key: &str, default: i32, lo: i32, hi: i32) -> i32 {
    sheet.get(n, key).map_or(default, |v| native_size(v, 0, Axis::H)).clamp(lo, hi)
}

/// The keys of `osk` in `place`, one clone of `template` each at its place in psboot's table, the picked one in
/// its focus state and a held Shift pressed. Returns each key's path from `place`.
fn keys(place: &mut Node, sheet: Sheet, template: &Node, osk: &Osk, pad: Option<&crate::pad::Profile>) -> Vec<usize> {
    let cell = size_of(&sheet, place, "cell", CELL, 8, 400);
    let space = size_of(&sheet, place, "space", SPACE, 0, cell / 2);
    for (k, v) in [("width", osk::WIDTH as i32 * cell - space), ("height", osk::HEIGHT as i32 * cell - space)] {
        if sheet.get(place, k).is_none() {
            place.set(k, &v.to_string());
        }
    }
    let here = osk.at();
    let mut out = vec![];
    for cap in osk.caps() {
        let mut n = template.clone();
        set_parm(&mut n, "label", &cap.label);
        let button = bind::name(pad, bind::wide(cap.press));
        set_parm(&mut n, "button", &if button.is_empty() { String::new() } else { format!("@pad/{button}") });
        if button.is_empty()
            && let Some(p) = parm_node(&n, "button")
            && let Some(b) = n.at_mut(&p)
        {
            b.run.dropped = true;
        }
        let at = |u: f32| (u * cell as f32).round() as i32;
        n.set("attach_left", &at(cap.x).to_string());
        n.set("attach_top", &(cap.row as i32 * cell).to_string());
        n.set("width", &(at(cap.x + cap.w) - at(cap.x) - space).to_string());
        n.set("height", &(cell - space).to_string());
        let focus = if cap.row == here.row && cap.x == here.x { FOCUS } else { 0 };
        let held = if cap.press == Press::Shift && osk.shift { PRESSED } else { 0 };
        state::add(&mut n, focus | held);
        out.push(place.children.len());
        place.children.push(n);
    }
    out
}

/// The hints in `place`, as the boot menu's: one clone of `template_hint` each. Returns each one's place among those
/// asked for and its path from `place`.
fn hints(
    place: &mut Node,
    root: &Node,
    asked: &[bind::Shown],
    pad: Option<&crate::pad::Profile>,
) -> Vec<(usize, usize)> {
    let Some(t) = root.child("template_hint") else { return vec![] };
    let mut out = vec![];
    for (i, h) in asked.iter().enumerate().take(super::places::HINTS_MAX) {
        let Some((button, key, what)) = bind::lines(std::slice::from_ref(h), pad).pop() else { continue };
        let first = place.children.len();
        for c in &t.children {
            let mut c = c.clone();
            let button = button.split(' ').next().filter(|b| !b.is_empty());
            set_parm(&mut c, "button", &button.map(|b| format!("@pad/{b}")).unwrap_or_default());
            set_parm(&mut c, "key", key);
            set_parm(&mut c, "what", what);
            place.children.push(c);
        }
        if place.children.len() > first {
            out.push((i, first));
        }
    }
    out
}

/// As much of `s` as fits in `max`, by `width`, around char `at`, with … where it is cut; and `at` in it. As
/// psboot's own field cuts a long line: most of the room before the caret.
fn window(s: &str, at: usize, max: i32, width: &dyn Fn(&str) -> i32) -> (String, usize) {
    let cs: Vec<char> = s.chars().collect();
    let at = at.min(cs.len());
    if width(s) <= max {
        return (s.to_string(), at);
    }
    let room = max - 2 * width("…");
    let adv = |i: usize| width(cs[i].encode_utf8(&mut [0; 4]));
    let (mut a, mut b, mut w) = (at, at, 0);
    for (share, right) in [(0.7, false), (1.0, true), (1.0, false)] {
        loop {
            let i = if right { b } else { a.wrapping_sub(1) };
            if i >= cs.len() || w + adv(i) > (room as f32 * share) as i32 {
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

/// `s` split before char `at`.
fn split(s: &str, at: usize) -> (String, String) {
    let i = s.char_indices().nth(at).map_or(s.len(), |c| c.0);
    (s[..i].to_string(), s[i..].to_string())
}

/// The first shown node under `n` (at `path`) bound to `name`.
fn bound(n: &Node, sheet: Sheet, name: &str, path: &mut Vec<usize>) -> Option<Vec<usize>> {
    if !n.laid.visible {
        return None;
    }
    if sheet.get(n, "bind").map(str::trim) == Some(name) {
        return Some(path.clone());
    }
    for (i, c) in n.children.iter().enumerate() {
        path.push(i);
        let found = bound(c, sheet, name, path);
        path.pop();
        if found.is_some() {
            return found;
        }
    }
    None
}

/// The dialog laid out, the paths to its keys and hints.
struct Laid {
    screen: Node,
    keys: Vec<Vec<usize>>,
    hints: Vec<(usize, Vec<usize>)>,
    /// What of its `when` and `bind` psboot does not know.
    said: Vec<String>,
}

/// The dialog's screen with `slots` in it, laid out on `w` x `h` theme pixels.
#[allow(clippy::too_many_arguments)]
fn build(
    b: &Loaded,
    dialog: &Node,
    env: &Env,
    slots: &Slots,
    osk: Option<&Osk>,
    asked: &[bind::Shown],
    pad: Option<&crate::pad::Profile>,
    (w, h): (i32, i32),
) -> Laid {
    let sheet = env.sheet;
    let mut screen = Node::named("screen");
    screen.children.push(dialog.clone());
    let mut keys_at = vec![];
    if let (Some(o), Some(t)) = (osk, b.root.child("template_key").and_then(|t| t.children.first()))
        && let Some(p) = screen.find_id("__osk__")
        && let Some(place) = screen.at_mut(&p)
    {
        keys_at = keys(place, sheet, t, o, pad).into_iter().map(|i| [&p[..], &[i]].concat()).collect();
    }
    let mut hints_at = vec![];
    if let Some(p) = screen.find_id("__hints__")
        && let Some(place) = screen.at_mut(&p)
    {
        hints_at = hints(place, &b.root, asked, pad).into_iter().map(|(k, i)| (k, [&p[..], &[i]].concat())).collect();
    }
    let mut said = vec![];
    fill(&mut screen, sheet, slots, b.root.child("vars"), &mut said);
    layout(&mut screen, env, w, h);
    Laid { screen, keys: keys_at, hints: hints_at, said }
}

/// psboot's typed line or passphrase in the native tree `b` over the screen's background: `title`, `label` and `note`,
/// what is typed as `field` says, Caps Lock as `cache` has it, the keyboard with `osk`, the hints `asked`. Returns
/// the keys' boxes in the order of [`Osk::caps`]; `None`, logged, when `b` has no such dialog or it lacks a place.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw(
    c: &mut Canvas,
    f: &mut Fonts,
    cache: &mut Cache,
    t: &Theme,
    b: &Loaded,
    title: &str,
    label: &str,
    note: &str,
    field: Field,
    osk: Option<&Osk>,
    asked: &[bind::Shown],
) -> Option<Vec<Rect>> {
    match drawn(c, f, cache, t, b, title, label, note, field, osk, asked) {
        Ok((keys, said)) => {
            for s in said {
                tell(b, s);
            }
            Some(keys)
        }
        Err(why) => {
            tell(b, format!("{why}; psboot's own screen instead"));
            None
        }
    }
}

/// [`draw`]: the keys' boxes and what of the dialog's `when` and `bind` psboot does not know, or why it was not
/// drawn.
#[allow(clippy::too_many_arguments)]
fn drawn(
    c: &mut Canvas,
    f: &mut Fonts,
    cache: &mut Cache,
    t: &Theme,
    b: &Loaded,
    title: &str,
    label: &str,
    note: &str,
    field: Field,
    osk: Option<&Osk>,
    asked: &[bind::Shown],
) -> Result<(Vec<Rect>, Vec<String>), String> {
    if b.dialect != Dialect::Native {
        return Err("not a native tree".into());
    }
    let secret = matches!(field, Field::Secret(..));
    let named = secret.then(|| b.root.child("dialog_password")).flatten().or_else(|| b.root.child("dialog_line"));
    let Some(dialog) = named.and_then(|d| d.children.first()) else { return Err("no dialog_line".into()) };
    if let Some(id) = PLACES.iter().find(|id| dialog.prop("id") != Some(id) && dialog.find_id(id).is_none()) {
        return Err(format!("its dialog_line has no {id}"));
    }
    let template = b.root.child("template_key").and_then(|t| t.children.first());
    if osk.is_some() && template.is_none_or(|t| nodes(t) > KEY_NODES) {
        return Err(format!("no template_key of at most {KEY_NODES} nodes"));
    }
    let sheet = b.sheet();
    let s = sheet.scale(c.h);
    let size = ((c.w as f32 / s) as i32, (c.h as f32 / s) as i32);
    let (text, at) = field.shown();
    let (before, after) = split(&text, at);
    let pad = cache.pad.clone();
    let mut slots =
        Slots { title, label, note, before, after, secret, caps: cache.caps, osk: osk.is_some(), pad: pad.is_some() };
    let laid = with_env(f, &cache.images, b, |env| {
        let laid = build(b, dialog, env, &slots, osk, asked, pad.as_ref(), size);
        // What is typed is cut to the room the field has, by the font of the text before the caret.
        let Some(p) = laid.screen.find_id("__field__") else { return laid };
        let Some(fd) = laid.screen.at(&p) else { return laid };
        let Some(bp) =
            bound(fd, sheet, "field.before", &mut vec![]).or_else(|| bound(fd, sheet, "field.after", &mut vec![]))
        else {
            return laid;
        };
        let Some(bn) = fd.at(&bp) else { return laid };
        let font = sheet.get_state(bn, "font").unwrap_or(super::pf2::DEFAULT).to_string();
        let track = sheet.get_state(bn, "tracking").and_then(number).unwrap_or(0.0).clamp(-100.0, 100.0);
        let width = |t: &str| ((env.text_size)(t, &font).0 as f32 + track * t.chars().count() as f32).ceil() as i32;
        let caps = fd.find_id("__caps__").and_then(|q| fd.at(&q)).filter(|n| n.laid.visible);
        let right = caps.map_or(fd.laid.inner.right(), |n| n.laid.outer.x);
        let after = bound(fd, sheet, "field.after", &mut vec![]).and_then(|q| fd.at(&q));
        let gap = after.map_or(0, |a| a.laid.outer.x - bn.laid.outer.right()).max(0);
        let room = right - bn.laid.outer.x - gap - 4;
        if width(&text) <= room {
            return laid;
        }
        let (cut, at) = window(&text, at, room, &width);
        (slots.before, slots.after) = split(&cut, at);
        build(b, dialog, env, &slots, osk, asked, pad.as_ref(), size)
    });

    cache.background(c, t);
    let mut own = std::mem::take(&mut cache.images.own);
    own.clear();
    source::resolve(f, cache, t, &laid.screen, sheet, s, &[], &mut own);
    cache.images.own = own;
    let mut d = Draw {
        p: Pics { c: &mut *c, images: &mut cache.images, s, faces: Some(&b.faces) },
        f,
        faces: &b.faces,
        sheet,
        themes_root: &b.themes_root,
        done: 0.0,
    };
    d.tree(&laid.screen, &mut vec![], &[], true);
    let shown = |p: &Vec<usize>| {
        let l = &laid.screen.at(p)?.laid;
        let r = px(l.outer.intersect(l.clip), s);
        (l.visible && !r.empty()).then(|| Rect { x: r.x0 as f32, y: r.y0 as f32, w: r.w() as f32, h: r.h() as f32 })
    };
    cache.hints = laid.hints.iter().filter_map(|(i, p)| Some((*i, shown(p)?))).collect();
    let none = Rect { x: 0.0, y: 0.0, w: 0.0, h: 0.0 };
    Ok((laid.keys.iter().map(|p| shown(p).unwrap_or(none)).collect(), laid.said))
}

/// The first node of native tree `b`'s `dialog_line`.
fn line_dialog(b: &Loaded) -> Option<&Node> {
    b.root.child("dialog_line").and_then(|d| d.children.first()).filter(|_| b.dialect == Dialect::Native)
}

/// `part` laid out alone on a screen the size of `c` at scale `s`, its `when`s with the flags of `slots`, and drawn
/// over what `c` has. Returns the screen it is on.
fn alone(
    c: &mut Canvas,
    f: &mut Fonts,
    cache: &mut Cache,
    t: &Theme,
    b: &Loaded,
    part: Node,
    s: f32,
    slots: &Slots,
) -> Node {
    let sheet = b.sheet();
    let mut screen = Node::named("screen");
    screen.children.push(part);
    let mut said = vec![];
    fill(&mut screen, sheet, slots, b.root.child("vars"), &mut said);
    for w in said {
        tell(b, w);
    }
    let size = ((c.w as f32 / s) as i32, (c.h as f32 / s) as i32);
    with_env(f, &cache.images, b, |env| layout(&mut screen, env, size.0, size.1));
    let mut own = std::mem::take(&mut cache.images.own);
    own.clear();
    source::resolve(f, cache, t, &screen, sheet, s, &[], &mut own);
    cache.images.own = own;
    let mut d = Draw {
        p: Pics { c: &mut *c, images: &mut cache.images, s, faces: Some(&b.faces) },
        f,
        faces: &b.faces,
        sheet,
        themes_root: &b.themes_root,
        done: 0.0,
    };
    d.tree(&screen, &mut vec![], &[], true);
    screen
}

/// `v` screen pixels in theme pixels at scale `s`, as a size.
fn theme_px(v: f32, s: f32) -> String {
    ((v / s).round().clamp(-1e6, 1e6) as i32).to_string()
}

/// What psboot puts in a part of the prompt drawn on another screen: nothing typed, only its flags.
fn flags(cache: &Cache) -> Slots<'static> {
    let (before, after) = (String::new(), String::new());
    Slots {
        title: "",
        label: "",
        note: "",
        before,
        after,
        secret: false,
        caps: cache.caps,
        osk: true,
        pad: cache.pad.is_some(),
    }
}

/// The keyboard of `osk` as native tree `b`'s prompt draws it, for another screen: one `template_key` a key in its
/// prompt's `__osk__`, scaled so that a cell of it is `unit` pixels, each key centred on psboot's own key whose row 0
/// starts at `y0`. Returns where each key is drawn, in the order of [`Osk::caps`]; `None` when `b` cannot draw it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn keyboard(
    c: &mut Canvas,
    f: &mut Fonts,
    cache: &mut Cache,
    t: &Theme,
    b: &Loaded,
    osk: &Osk,
    y0: f32,
    unit: f32,
) -> Option<Vec<Rect>> {
    if b.dialect != Dialect::Native {
        return None;
    }
    let template = b.root.child("template_key").and_then(|t| t.children.first()).filter(|t| nodes(t) <= KEY_NODES)?;
    let sheet = b.sheet();
    let found = line_dialog(b).and_then(|d| d.at(&d.find_id("__osk__")?));
    let mut place = Node::named("panel");
    if let Some(p) = found {
        let kept = |k: &str| !k.starts_with("attach_") && !["halign", "valign", "when", "bind"].contains(&k);
        place.props = p.props.iter().filter(|p| kept(&p.0)).cloned().collect();
        place.children = p.children.clone();
    }
    let cell = size_of(&sheet, &place, "cell", CELL, 8, 400);
    let space = size_of(&sheet, &place, "space", SPACE, 0, cell / 2);
    let s = unit / cell as f32;
    if !(s > 0.001 && s < 100.0) {
        return None;
    }
    // psboot's own keys are 0.86 of a cell high with 0.12 of one between them.
    let x0 = c.w as f32 / 2.0 - unit * osk::WIDTH / 2.0 + s * space as f32 / 2.0;
    let top = y0 + 0.43 * unit - s * (cell - space) as f32 / 2.0;
    place.set("attach_left", &theme_px(x0, s));
    place.set("attach_top", &theme_px(top, s));
    let (pad, slots) = (cache.pad.clone(), flags(cache));
    let at = keys(&mut place, sheet, template, osk, pad.as_ref());
    let screen = alone(c, f, cache, t, b, place, s, &slots);
    let shown = |i: &usize| {
        let l = &screen.children.first()?.children.get(*i)?.laid;
        let r = px(l.outer.intersect(l.clip), s);
        Some(Rect { x: r.x0 as f32, y: r.y0 as f32, w: r.w() as f32, h: r.h() as f32 })
    };
    let none = Rect { x: 0.0, y: 0.0, w: 0.0, h: 0.0 };
    Some(at.iter().map(|i| shown(i).unwrap_or(none)).collect())
}

/// Caps Lock's mark as native tree `b`'s prompt has it, its `__caps__`, at the right of a field at `at` drawn at
/// scale `s`. Returns the mark's left edge; `None` when `b` has no such mark.
pub(crate) fn caps(
    c: &mut Canvas,
    f: &mut Fonts,
    cache: &mut Cache,
    t: &Theme,
    b: &Loaded,
    at: [f32; 4],
    s: f32,
) -> Option<f32> {
    let mark = line_dialog(b).and_then(|d| d.at(&d.find_id("__caps__")?)).filter(|m| nodes(m) <= KEY_NODES)?;
    if !(s > 0.001 && s < 100.0) {
        return None;
    }
    let mut field = Node::named("panel");
    for (k, v) in [("attach_left", at[0]), ("attach_top", at[1]), ("width", at[2]), ("height", at[3])] {
        field.set(k, &theme_px(v, s));
    }
    field.children.push(mark.clone());
    let mut slots = flags(cache);
    slots.caps = true;
    let screen = alone(c, f, cache, t, b, field, s, &slots);
    let l = &screen.children.first()?.children.first()?.laid;
    Some(if l.visible && l.outer.w > 0 { px(l.outer, s).x0 as f32 } else { at[0] + at[2] })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::look::tests::keep;
    use std::path::Path;

    /// A theme shipped in the repository's themes/, or none: the built-in tree.
    pub(crate) fn shipped(name: Option<&str>) -> Theme {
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

    /// One prompt as psboot asks it.
    pub(crate) struct Scene<'a> {
        pub label: &'a str,
        pub note: &'a str,
        pub field: Field<'a>,
        pub osk: Option<Osk>,
        pub caps: bool,
        pub pad: bool,
    }

    fn pad() -> Option<crate::pad::Profile> {
        crate::pad::parse("id *\nsouth cross\neast circle\nnorth triangle\nwest square\nselect Create\nstart Options\n")
    }

    /// `scene` drawn by `t`'s tree on `c`: the keys' boxes and what psboot did not know.
    pub(crate) fn drawn_in(c: &mut Canvas, f: &mut Fonts, t: &Theme, scene: &Scene) -> (Vec<Rect>, Vec<String>) {
        let mut cache = Cache::default();
        (cache.caps, cache.pad) = (scene.caps, if scene.pad { pad() } else { None });
        let b = t.menu_tree().expect("a tree");
        let hints = bind::LINE.screen.hints(0);
        let osk = scene.osk.as_ref();
        drawn(c, f, &mut cache, t, b, "psboot", scene.label, scene.note, scene.field, osk, &hints).expect("drawn")
    }

    fn focused(row: usize, col: usize, shift: bool) -> Option<Osk> {
        Some(Osk { row, col, shift })
    }

    /// The scenes of the pictures: a passphrase with and without the keyboard, Caps Lock, Shift held, a long line
    /// shown as it is typed, a wrong passphrase, a pad's buttons on the wide keys.
    fn scenes(long: &str) -> Vec<(&'static str, Scene<'_>)> {
        let label = "Passphrase for Samsung 990 PRO";
        let note = "Fedora Linux 43 is encrypted.";
        vec![
            (
                "secret",
                Scene { label, note, field: Field::Secret(9, 9), osk: focused(1, 3, false), caps: false, pad: false },
            ),
            ("plain", Scene { label, note, field: Field::Secret(9, 9), osk: None, caps: false, pad: false }),
            (
                "caps",
                Scene { label, note, field: Field::Secret(12, 12), osk: focused(2, 0, false), caps: true, pad: false },
            ),
            (
                "shift",
                Scene { label, note, field: Field::Secret(3, 3), osk: focused(3, 4, true), caps: false, pad: true },
            ),
            (
                "held",
                Scene { label, note, field: Field::Secret(0, 0), osk: focused(4, 0, true), caps: true, pad: true },
            ),
            (
                "long",
                Scene {
                    label: "Address",
                    note: "Of the image to boot, such as http://192.168.7.1/fedora.iso",
                    field: Field::Line(long, 70),
                    osk: focused(0, 5, false),
                    caps: true,
                    pad: false,
                },
            ),
            (
                "error",
                Scene {
                    label,
                    note: "Wrong passphrase",
                    field: Field::Secret(4, 2),
                    osk: focused(4, 3, false),
                    caps: false,
                    pad: false,
                },
            ),
        ]
    }

    const SIZES: [(usize, usize); 3] = [(1280, 720), (1920, 1080), (3840, 2160)];

    /// Each scene in the default theme, light and classic at three sizes, kept as `.n7k-<theme>-<scene>-<w>x<h>`:
    /// drawn by the tree with nothing it does not know, every key a box of its own on the screen.
    #[test]
    fn the_prompt_in_every_scene() {
        let long = "http://192.168.7.1/images/fedora-workstation-43-x86_64-live-with-a-long-name-to-cut.iso?x=1";
        let mut f = Fonts::new();
        for theme in [None, Some("light"), Some("classic")] {
            let t = shipped(theme);
            let name = theme.unwrap_or("default");
            for (scene, s) in scenes(long) {
                for (w, h) in SIZES {
                    let mut c = Canvas::new(w, h);
                    let (keys, said) = drawn_in(&mut c, &mut f, &t, &s);
                    keep(&c, &format!(".n7k-{name}-{scene}-{w}x{h}"));
                    assert!(said.is_empty(), "{name} {scene}: {said:?}");
                    let n = s.osk.as_ref().map_or(0, |o| o.caps().len());
                    assert_eq!(keys.len(), n, "{name} {scene}");
                    for (i, k) in keys.iter().enumerate() {
                        assert!(k.w > 4.0 && k.h > 4.0, "{name} {scene} {w}x{h} key {i}: {k:?}");
                        assert!(k.x >= 0.0 && k.y >= 0.0 && k.x + k.w <= w as f32 && k.y + k.h <= h as f32);
                        for (j, o) in keys.iter().enumerate().skip(i + 1) {
                            let apart = k.x + k.w <= o.x || o.x + o.w <= k.x || k.y + k.h <= o.y || o.y + o.h <= k.y;
                            assert!(apart, "{name} {scene} {w}x{h}: keys {i} and {j} overlap");
                        }
                    }
                }
            }
        }
    }

    /// Every key's box is where psboot's table has the key, one for one, and a click in it types that key, as
    /// the typing screen takes a click.
    #[test]
    fn each_key_drawn_is_its_key_in_the_table() {
        let mut f = Fonts::new();
        for theme in [None, Some("light"), Some("classic")] {
            let t = shipped(theme);
            for (w, h) in SIZES {
                for shift in [false, true] {
                    let osk = Osk { row: 2, col: 5, shift };
                    let scene = Scene {
                        label: "a",
                        note: "",
                        field: Field::Secret(3, 3),
                        osk: Some(osk),
                        caps: true,
                        pad: true,
                    };
                    let (keys, _) = drawn_in(&mut Canvas::new(w, h), &mut f, &t, &scene);
                    let caps = Osk { shift, ..Default::default() }.caps();
                    assert_eq!(keys.len(), caps.len());
                    let pitch = (keys[11].x - keys[0].x) / (caps[11].x - caps[0].x);
                    let gap = pitch - keys[0].w;
                    let (x0, y0) = (keys[0].x - caps[0].x * pitch, keys[0].y);
                    for (i, (k, cap)) in keys.iter().zip(&caps).enumerate() {
                        let near = |a: f32, b: f32| (a - b).abs() <= 2.0;
                        assert!(near(k.x, x0 + cap.x * pitch), "{theme:?} {w}x{h} key {i} {}: {k:?}", cap.label);
                        assert!(near(k.y, y0 + cap.row as f32 * pitch), "{theme:?} {w}x{h} key {i}: {k:?}");
                        assert!(near(k.w + gap, cap.w * pitch), "{theme:?} {w}x{h} key {i}: {k:?}");
                        for (x, y) in
                            [(k.x + k.w / 2.0, k.y + k.h / 2.0), (k.x, k.y), (k.x + k.w - 1.0, k.y + k.h - 1.0)]
                        {
                            let mut o = Osk { shift, ..Default::default() };
                            let hit = keys.iter().position(|r| r.contains(x, y));
                            assert_eq!(hit, Some(i), "{theme:?} {w}x{h} key {i} at {x},{y}");
                            o.select(i);
                            assert_eq!((o.press(), o.at().label), (cap.press, cap.label.clone()));
                        }
                    }
                }
            }
        }
    }

    /// A theme that binds every name there is, in every text, under every condition, upper-cased and in a huge
    /// font, still draws two passphrases of one length alike: it is never given more than how many characters
    /// they have. Shown as it is typed, the same text does draw otherwise.
    #[test]
    fn no_theme_gets_a_passphrase() {
        let names: Vec<&str> = ["prompt.title", "prompt.label", "prompt.note", "field.before", "field.after"]
            .into_iter()
            .chain(super::super::places::BINDS.iter().map(|b| b.0))
            .chain(["field.text", "field", "text", "secret", "password", "prompt.secret", "typed", "line", "pass"])
            .collect();
        let flags = super::super::state::FLAGS;
        let mut ui = String::from(
            "dialog_line { panel { attach_left = 0 attach_right = 0 attach_top = 0 attach_bottom = 0 direction = top_to_bottom ",
        );
        for (i, n) in names.iter().enumerate() {
            let when = flags[i % flags.len()];
            ui.push_str(&format!(
                "text {{ bind = \"{n}\" font = \"Inter 600 40\" color = \"#ffffff\" transform = upper }} \
                 text {{ bind = \"{n}\" when = \"{when}|!{when}\" font = \"Inter 400 30\" color = \"#ff0000\" }} "
            ));
        }
        ui.push_str(
            "panel { id = __field__ width = 1800 height = 200 direction = left_to_right \
               text { bind = field.before font = \"Inter 900 120\" color = \"#00ff00\" tracking = -50 } \
               text { bind = field.after font = \"Inter 900 120\" color = \"#00ff00\" } \
               panel { id = __caps__ text { text = \"${secret}\" } } } \
             panel { id = __osk__ } panel { id = __hints__ } } } \
             template_key { panel { parameters = \"label=l.text\" text { id = l bind = field.before } } }",
        );
        let root = super::super::node::tests::scratch("prompt-secret");
        super::super::node::tests::put(&root, "spy/theme.ui", &ui);
        super::super::node::tests::put(&root, "spy/theme.toml", "[vars]\nsecret = \"x\"\n");
        let spy = Theme::from_dir("[vars]\nsecret = \"x\"\n", &root.join("spy"));
        assert!(spy.own.is_some(), "the spy theme loads");
        let mut f = Fonts::new();
        for t in [spy, shipped(None), shipped(Some("classic"))] {
            for osk in [None, Some(Osk { row: 1, col: 2, shift: false })] {
                let picture = |f: &mut Fonts, typed: &str, at: usize, shown: bool| {
                    let mut c = Canvas::new(1280, 720);
                    let scene = Scene {
                        label: "L",
                        note: "N",
                        field: Field::of(typed, at, shown),
                        osk: osk.as_ref().map(|o| Osk { row: o.row, col: o.col, shift: o.shift }),
                        caps: true,
                        pad: true,
                    };
                    let (_, said) = drawn_in(&mut c, f, &t, &scene);
                    (c.px, said)
                };
                let (a, said) = picture(&mut f, "Zq7#xY!é", 5, false);
                assert_eq!(a, picture(&mut f, "aaaaaaaa", 5, false).0);
                assert_eq!(a, picture(&mut f, "        ", 5, false).0);
                assert_ne!(a, picture(&mut f, "aaaaaaaaa", 5, false).0, "the dots are drawn");
                assert_ne!(a, picture(&mut f, "Zq7#xY!é", 5, true).0, "a line shown as it is typed is drawn");
                assert!(said.iter().all(|s| !s.contains('Z')));
            }
        }
    }

    /// `drawn` with a random field, keyboard, Caps Lock, pad, hints and size on the native tree `root`, for the no-panic
    /// test; `below(n)` is a random number under `n`. Returns whether it drew, and checks the keys it returns.
    pub(crate) fn hostile(root: Node, themes: &Path, f: &mut Fonts, below: &mut dyn FnMut(usize) -> usize) -> bool {
        let b = Loaded {
            name: "fuzz".into(),
            themes_root: themes.to_path_buf(),
            root,
            keys: vec![],
            text: None,
            back: 0,
            faces: Default::default(),
            dialect: Dialect::Native,
        };
        let words = ["", "x", "é\n\t", &"a long line of many words ".repeat(60), "\u{202e}…"];
        let text = words[below(words.len())];
        let field = match below(3) {
            0 => Field::Line(text, below(500)),
            1 => Field::Secret(below(5000), below(6000)),
            _ => Field::Secret(usize::MAX, usize::MAX),
        };
        let osk = (below(3) > 0).then(|| Osk { row: below(9), col: below(20), shift: below(2) == 0 });
        let (w, h) = [(1, 1), (64, 48), (320, 240), (200, 900)][below(4)];
        let (mut c, mut cache) = (Canvas::new(w, h), Cache::default());
        (cache.caps, cache.pad) = (below(2) == 0, if below(2) == 0 { pad() } else { None });
        let t = Theme::default();
        let hints = bind::LINE.screen.hints(below(2) as u8);
        let r = drawn(
            &mut c,
            f,
            &mut cache,
            &t,
            &b,
            words[below(5)],
            words[below(5)],
            words[below(5)],
            field,
            osk.as_ref(),
            &hints,
        );
        // The same keyboard and Caps Lock's mark as the console and the entry editor draw them.
        let o = Osk { row: below(9), col: below(20), shift: below(2) == 0 };
        let unit = [0.0, 0.5, 9.0, 64.0, 1e6, f32::NAN, -3.0][below(7)];
        let y0 = [-1e9, 0.0, 100.0, f32::INFINITY][below(4)];
        if let Some(k) = keyboard(&mut c, f, &mut cache, &t, &b, &o, y0, unit) {
            assert_eq!(k.len(), o.caps().len());
        }
        let at = [[0.0; 4], [10.0, 10.0, 500.0, 56.0], [-1e9, 1e9, 1e30, -5.0], [f32::NAN; 4]][below(4)];
        caps(&mut c, f, &mut cache, &t, &b, at, [0.0, 0.5, 1.0, 3.0, 1e-9][below(5)]);
        match r {
            Ok((keys, said)) => {
                assert_eq!(keys.len(), osk.map_or(0, |o| o.caps().len()));
                assert!(said.len() <= 8);
                true
            }
            Err(_) => false,
        }
    }

    /// The focus moved from key to key at 3840x2160, drawn by the built-in tree and by psboot's own drawing.
    /// `cargo test --release -p psboot-ui -- --ignored the_focus_moving_timed --nocapture`
    #[test]
    #[ignore]
    fn the_focus_moving_timed() {
        let (mut c, mut f) = (Canvas::new(3840, 2160), Fonts::new());
        let t = shipped(None);
        let b = t.menu_tree().unwrap();
        let hints = bind::LINE.screen.hints(0);
        let mut cache = Cache::default();
        let mut osk = Osk::default();
        let moves = 60;
        for own in [false, true, false, true] {
            let started = std::time::Instant::now();
            for _ in 0..moves {
                osk.step(&crate::input::Key::Right);
                match own {
                    false => drop(draw(
                        &mut c,
                        &mut f,
                        &mut cache,
                        &t,
                        b,
                        "psboot",
                        "Passphrase",
                        "",
                        Field::Secret(9, 9),
                        Some(&osk),
                        &hints,
                    )),
                    true => drop(crate::look::prompt(
                        &mut c,
                        &mut f,
                        &mut cache,
                        &t,
                        "psboot",
                        "Passphrase",
                        Some(("•••••••••", 9)),
                        "",
                        Some(&osk),
                        &hints,
                    )),
                }
            }
            let what = if own { "psboot's own drawing" } else { "the built-in tree" };
            eprintln!("{what}: {:?} a move", started.elapsed() / moves);
        }
    }
}
