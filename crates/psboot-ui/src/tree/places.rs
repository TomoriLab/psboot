//! psboot's own parts in a native tree: the corner tools, the notes and the key hints as clones of their
//! templates in their places, the data a node binds, the states and `when` conditions psboot knows on the boot
//! menu, and the built-in tree's places grafted into a theme that has none of its own.
use super::layout::Rect;
use super::menu::{Entry, Item as Placed, Menu, choose_class};
use super::node::Node;
use super::state::{self, FOCUS, HOVER, OFF, WARN};
use super::value::{Kind, Sheet, set_parm};
use crate::menu::{BarAt, Item};
use psboot_core::log;
use std::sync::Mutex;

/// The most notes, hints and corner tools put in their places.
pub const NOTES_MAX: usize = 8;
pub const HINTS_MAX: usize = 12;
pub const TOOLS_MAX: usize = 16;
/// The most places of one kind that get the notes.
pub const PLACES_MAX: usize = 4;

/// The places a native theme must have, grafted from the built-in tree where its screen has none.
pub const REQUIRED: [&str; 5] = ["__title__", "__notes__", "__hints__", "__timeout__", "__bar__"];

/// What a node may `bind`: on a text, the text psboot shows; on a progress widget, how much of it is done.
pub const BINDS: &[(&str, Bound)] = &[
    ("menu.title", Bound::Text),
    ("picked.title", Bound::Text),
    ("picked.root", Bound::Text),
    ("countdown.seconds", Bound::Text),
    ("countdown.text", Bound::Text),
    ("countdown.part", Bound::Part),
    ("bar.step", Bound::Text),
    ("bar.says", Bound::Text),
    ("bar.part", Bound::Part),
    ("ask.title", Bound::Text),
    ("ask.text", Bound::Text),
];

/// What a bound name gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bound {
    Text,
    Part,
}

/// What psboot shows on the boot menu now, for a native tree's places, binds and conditions.
pub(crate) struct Now<'a> {
    pub title: &'a str,
    pub items: &'a [Item],
    pub sel: usize,
    /// The countdown's whole seconds left, and whether it runs.
    pub seconds: Option<u64>,
    pub counting: bool,
    pub notes: &'a [String],
    pub bar: Option<&'a BarAt>,
    /// A menu to go back from, without a bar.
    pub back: bool,
    /// Each hint by its place among those asked for: the pad's button, the keys, what they do.
    pub hints: Vec<(usize, String, &'static str, &'a str)>,
    /// A pad is there.
    pub pad: bool,
    /// The picked entry's root goes in rows under its name.
    pub rows: bool,
    /// The most rows any entry's root takes under its name, 0 to 3.
    pub rows_most: usize,
}

impl Now<'_> {
    /// A flag of [`state::FLAGS`], in item `item` or outside any.
    fn flag(&self, name: &str, item: Option<usize>) -> bool {
        match name {
            "item.warn" => item.and_then(|i| self.items.get(i)).is_some_and(|it| it.warn),
            "item.selected" => item == Some(self.sel),
            "menu.back" => self.back,
            "countdown" => self.counting,
            "bar" => self.bar.is_some(),
            "bar.moving" => self.bar.is_some_and(|b| b.bar.part.is_none()),
            "pad" => self.pad,
            "notes" => !self.notes.is_empty(),
            "tools" => self.items.iter().any(|it| it.tool),
            "picked.rows" => self.rows,
            // A prompt's, not the boot menu's.
            _ => false,
        }
    }

    fn text(&self, name: &str) -> String {
        let picked = self.items.get(self.sel);
        match name {
            "menu.title" => self.title.to_string(),
            "picked.title" => picked.map(|it| it.title.clone()).unwrap_or_default(),
            "picked.root" => picked.map(|it| it.root.clone()).unwrap_or_default(),
            "countdown.seconds" => self.seconds.filter(|_| self.counting).map(|n| n.to_string()).unwrap_or_default(),
            "countdown.text" => match self.seconds.filter(|_| self.counting) {
                Some(n) => format!("Booting the highlighted entry in {n} s."),
                None => String::new(),
            },
            _ => bar_text(name, self.bar),
        }
    }
}

/// A bar's text bind for `bar`, none when it is not shown.
fn bar_text(name: &str, bar: Option<&BarAt>) -> String {
    match name {
        "bar.step" => bar.map(|b| b.bar.step.clone()).unwrap_or_default(),
        "bar.says" => bar.map(|b| b.bar.says()).unwrap_or_default(),
        _ => String::new(),
    }
}

/// A progress bind's part (`None`: the countdown's own, as BURG draws it) and, for a bar that moves, the seconds
/// since it began.
fn bar_part(name: &str, bar: Option<&BarAt>) -> (Option<f32>, Option<f32>) {
    match name {
        "bar.part" => {
            let at = |b: &BarAt| if b.at.is_finite() { b.at } else { 0.0 };
            let part = bar.filter(|b| b.bar.part.is_some()).map_or(0.0, |b| at(b).clamp(0.0, 1.0));
            (Some(part), bar.filter(|b| b.bar.part.is_none()).map(|b| at(b).max(0.0)))
        }
        _ => (None, None),
    }
}

/// The bar's binds in the subtree of `n` set again for `bar`, as [`fill`] sets them.
pub(crate) fn rebind_bar(n: &mut Node, sheet: Sheet, bar: &BarAt) {
    if let Some(name) = sheet.get(n, "bind").map(str::trim).filter(|b| b.starts_with("bar.")) {
        match Kind::of(&n.name) {
            Some(Kind::Text) => set_text(n, &bar_text(name, Some(bar))),
            Some(Kind::Progressbar | Kind::CircularProgress) => (n.run.part, n.run.clock) = bar_part(name, Some(bar)),
            _ => {}
        }
    }
    for c in &mut n.children {
        rebind_bar(c, sheet, bar);
    }
}

fn set_text(n: &mut Node, t: &str) {
    if n.prop("gfx_text").is_some() {
        n.set("gfx_text", t);
    }
    n.set("text", t);
}

/// Says `what` of theme `theme` once a process; at most 32 such lines.
fn tell(theme: &str, what: String) {
    static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    let line: String = format!("theme {theme}: {what}").chars().take(240).collect();
    if said.len() < 32 && !said.contains(&line) {
        log!("{line}");
        said.push(line);
    }
}

/// The path from `n` to the first node in pre-order whose `id` is `id`, not looking below `skip`.
fn find_outside(n: &Node, id: &str, skip: &[usize]) -> Option<Vec<usize>> {
    fn go(n: &Node, id: &str, skip: &[usize], path: &mut Vec<usize>) -> bool {
        if !skip.is_empty() && path.as_slice() == skip {
            return false;
        }
        if n.prop("id") == Some(id) {
            return true;
        }
        for (i, c) in n.children.iter().enumerate() {
            path.push(i);
            if go(c, id, skip, path) {
                return true;
            }
            path.pop();
        }
        false
    }
    let mut path = vec![];
    go(n, id, skip, &mut path).then_some(path)
}

/// Adds to `out` the path from `n` (at `path`) to each node whose `id` is `id`, not looking below `skip`; at
/// most [`PLACES_MAX`] of them.
fn each_outside(n: &Node, id: &str, skip: &[usize], path: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
    if out.len() >= PLACES_MAX || (!skip.is_empty() && path.as_slice() == skip) {
        return;
    }
    if n.prop("id") == Some(id) {
        out.push(path.clone());
    }
    for (i, c) in n.children.iter().enumerate() {
        path.push(i);
        each_outside(c, id, skip, path, out);
        path.pop();
    }
}

/// Copies into a native `root` the built-in tree `base`'s places that its screen lacks ([`REQUIRED`]), each the
/// built-in's node with its attachments, as the screen's last children; and the built-in's `__warn__` into its
/// item template. A countdown inside the item template counts as the screen's. The built-in's node is the one in
/// its `places`, else the one in its screen or item template. Returns a line for each.
pub fn graft(root: &mut Node, base: &Node) -> Vec<String> {
    let kept = |id: &str| base.child("places").and_then(|p| p.find_id(id).and_then(|at| p.at(&at))).cloned();
    let mut said = vec![];
    let item_has = |root: &Node, id: &str| {
        root.child("template_menuitem").and_then(|t| t.children.first()).is_some_and(|t| t.find_id(id).is_some())
    };
    let base_screen = base.child("screen");
    for id in REQUIRED {
        let Some(screen) = root.child("screen") else { break };
        if screen.find_id(id).is_some() || (id == "__timeout__" && item_has(root, id)) {
            continue;
        }
        let own = || base_screen.and_then(|s| s.find_id(id).and_then(|p| s.at(&p))).cloned();
        let Some(node) = kept(id).or_else(own) else { continue };
        if let Some(s) = root.children.iter_mut().find(|c| c.name == "screen") {
            s.children.push(node);
            said.push(format!("no {id} in its screen; the built-in one instead"));
        }
    }
    let own = || base.child("template_menuitem").and_then(|t| t.find_id("__warn__").and_then(|p| t.at(&p))).cloned();
    let warn = kept("__warn__").or_else(own);
    if let Some(w) = warn
        && !item_has(root, "__warn__")
        && let Some(t) = root.children.iter_mut().find(|c| c.name == "template_menuitem")
        && let Some(item) = t.children.first_mut()
    {
        item.children.push(w);
        said.push("no __warn__ in its template_menuitem; the built-in one instead".into());
    }
    said
}

/// The boot menu as [`Menu::build`] makes it; in a native tree with `__tools__` and `template_toolitem`, the
/// entries from `tools` on (the corner tools, at most [`TOOLS_MAX`]) go there instead of into `__menu__`.
pub fn build(root: &Node, entries: &[Entry], tools: Option<usize>) -> Result<Menu, String> {
    let template = root.child("template_toolitem");
    let n = tools.filter(|&n| n <= entries.len() && entries.len() - n <= TOOLS_MAX && template.is_some());
    let Some(n) = n.filter(|&n| n < entries.len()) else { return Menu::build(root, entries) };
    let mut m = Menu::build(root, &entries[..n])?;
    let Some(at) = find_outside(&m.screen, "__tools__", &m.menu) else { return Menu::build(root, entries) };
    let classes = root.child("class");
    let template = template.map_or(&[][..], |t| &t.children[..]);
    let Some(target) = m.screen.at_mut(&at) else { return Menu::build(root, entries) };
    for (k, e) in entries[n..].iter().enumerate() {
        let class = choose_class(classes, &e.classes);
        let first = target.children.len();
        for t in template {
            let mut c = t.clone();
            set_parm(&mut c, "title", &e.title);
            if let Some(cl) = &class {
                set_parm(&mut c, "class", cl);
            }
            c.set("index", &(n + k).to_string());
            target.children.push(c);
        }
        // An empty template leaves the tool out: the items stay in psboot's order.
        if target.children.len() == first {
            return Menu::build(root, entries);
        }
        let mut path = at.clone();
        path.push(first);
        m.items.push(Placed { path, class, command: e.command.clone() });
    }
    Ok(m)
}

/// Fills `menu`, built from a native `root`, with what psboot shows now: the items' `root` parameter, their
/// states, the notes and the hints in their places, the binds, the countdown inside the picked item when the
/// screen has none of its own, and drops the nodes whose `when` does not hold. `theme` names it in the log.
/// Returns each hint's place among those asked for and the path to its clone.
pub(crate) fn fill(menu: &mut Menu, root: &Node, sheet: Sheet, now: &Now, theme: &str) -> Vec<(usize, Vec<usize>)> {
    for (it, placed) in now.items.iter().zip(&menu.items) {
        let Some(n) = menu.screen.at_mut(&placed.path) else { continue };
        set_parm(n, "root", &it.root);
        let bits = if it.off { OFF } else { 0 } | if it.warn { WARN } else { 0 };
        state::add(n, bits);
        // The warning mark is psboot's own picture unless the theme names one.
        if let Some(w) = n.find_id("__warn__").and_then(|p| n.at_mut(&p))
            && w.name == "image"
            && sheet.get(w, "image").is_none()
        {
            w.set("image", "@warning");
        }
    }
    let mut notes = vec![];
    each_outside(&menu.screen, "__notes__", &menu.menu, &mut vec![], &mut notes);
    if let Some(t) = root.child("template_note") {
        for at in notes {
            let Some(target) = menu.screen.at_mut(&at) else { continue };
            for note in now.notes.iter().take(NOTES_MAX) {
                for c in &t.children {
                    let mut c = c.clone();
                    set_parm(&mut c, "text", note);
                    target.children.push(c);
                }
            }
        }
    }
    let mut hints = vec![];
    if let Some(at) = find_outside(&menu.screen, "__hints__", &menu.menu)
        && let Some(t) = root.child("template_hint")
        && let Some(target) = menu.screen.at_mut(&at)
    {
        for (place, button, key, what) in now.hints.iter().take(HINTS_MAX) {
            let first = target.children.len();
            for c in &t.children {
                let mut c = c.clone();
                let button = button.split(' ').next().filter(|b| !b.is_empty());
                set_parm(&mut c, "button", &button.map(|b| format!("@pad/{b}")).unwrap_or_default());
                set_parm(&mut c, "key", key);
                set_parm(&mut c, "what", what);
                target.children.push(c);
            }
            if target.children.len() > first {
                let mut path = at.clone();
                path.push(first);
                hints.push((*place, path));
            }
        }
    }
    if menu.timeout.is_none() {
        for (i, placed) in menu.items.iter().enumerate() {
            let Some(n) = menu.screen.at_mut(&placed.path) else { continue };
            let Some(p) = n.find_id("__timeout__") else { continue };
            if i == now.sel {
                menu.timeout = Some(placed.path.iter().chain(&p).copied().collect());
            } else if let Some(t) = n.at_mut(&p) {
                t.hidden = true;
            }
        }
    }
    let items: Vec<(Vec<usize>, usize)> = menu.items.iter().enumerate().map(|(i, it)| (it.path.clone(), i)).collect();
    let mut unknown = vec![];
    walk(&mut menu.screen, &mut vec![], None, &items, sheet, root.child("vars"), now, &mut unknown);
    for u in unknown {
        tell(theme, u);
    }
    hints
}

/// Binds and `when` on `n` and its subtree; `item` is the item it is in.
fn walk(
    n: &mut Node,
    path: &mut Vec<usize>,
    item: Option<usize>,
    items: &[(Vec<usize>, usize)],
    sheet: Sheet,
    vars: Option<&Node>,
    now: &Now,
    unknown: &mut Vec<String>,
) {
    let item = items.iter().find(|i| i.0 == *path).map(|i| i.1).or(item);
    let mut said = |what: String| {
        if unknown.len() < 16 && !unknown.contains(&what) {
            unknown.push(what);
        }
    };
    if let Some(w) = sheet.get(n, "when") {
        let flag = |f: &str| now.flag(f, item);
        let value = |v: &str| match v {
            "detail.rows" => now.rows_most.to_string(),
            _ => String::new(),
        };
        let ok =
            state::holds(w, &flag, &value, vars, &mut |u| said(format!("when: {u} is no flag or variable; false")));
        if !ok {
            n.run.dropped = true;
            return;
        }
    }
    if let Some(name) = sheet.get(n, "bind").map(str::trim) {
        let kind = Kind::of(&n.name);
        match BINDS.iter().find(|b| b.0 == name).map(|b| b.1) {
            Some(Bound::Text) if kind == Some(Kind::Text) => set_text(n, &now.text(name)),
            Some(Bound::Part) if matches!(kind, Some(Kind::Progressbar | Kind::CircularProgress)) => {
                (n.run.part, n.run.clock) = bar_part(name, now.bar);
            }
            Some(_) => said(format!("bind: {name} is not for a {}; left as it is", n.name)),
            None => said(format!("bind: {name} is not known; left as it is")),
        }
    }
    for (i, c) in n.children.iter_mut().enumerate() {
        path.push(i);
        walk(c, path, item, items, sheet, vars, now, unknown);
        path.pop();
    }
}

/// The focus on the node at `path` (a theme's button reached by its anchors).
pub fn focus(menu: &mut Menu, path: &[usize]) {
    if let Some(n) = menu.screen.at_mut(path) {
        state::add(n, FOCUS);
    }
}

/// What the pointer can be over, in theme pixels as laid out: the items, the theme's buttons and the hints;
/// each with its path.
pub fn spots(menu: &Menu, sheet: &Sheet, hints: &[(usize, Vec<usize>)]) -> Vec<(Vec<usize>, Rect)> {
    let shown = |p: &[usize]| {
        let l = &menu.screen.at(p)?.laid;
        let r = l.outer.intersect(l.clip);
        (l.visible && !r.is_empty()).then_some(r)
    };
    let mut out: Vec<(Vec<usize>, Rect)> =
        menu.items.iter().filter_map(|it| Some((it.path.clone(), shown(&it.path)?))).collect();
    let mut stack: Vec<(&Node, Vec<usize>)> = vec![(&menu.screen, vec![])];
    while let Some((n, path)) = stack.pop() {
        if path == menu.menu || menu.items.iter().any(|it| it.path == path) {
            continue;
        }
        if n.laid.focusable
            && sheet.get(n, "command").and_then(super::keys::action).is_some()
            && let Some(r) = shown(&path)
        {
            out.push((path.clone(), r));
        }
        for (i, c) in n.children.iter().enumerate().rev() {
            let mut p = path.clone();
            p.push(i);
            stack.push((c, p));
        }
    }
    out.extend(hints.iter().filter_map(|(_, p)| Some((p.clone(), shown(p)?))));
    out
}

/// The pointer over the node at `path`.
pub fn hover(menu: &mut Menu, path: &[usize]) {
    if let Some(n) = menu.screen.at_mut(path) {
        state::add(n, HOVER);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::keys::Action;
    use crate::tree::layout::tests::{env, setup};
    use crate::tree::node::parse_str_in;
    use crate::tree::value::Dialect;
    use std::path::Path;

    fn entries(n: usize) -> Vec<Entry> {
        (0..n).map(|i| Entry { title: format!("E{i}"), classes: vec![], command: Action::Choose }).collect()
    }

    fn items() -> Vec<Item> {
        let it = |t: &str, root: &str| Item { title: t.into(), root: root.into(), ..Default::default() };
        vec![
            it("Fedora", "SSD"),
            Item { warn: true, ..it("Network boot", "Network") },
            Item { tool: true, off: true, ..it("Wi-Fi", "Not connected") },
            Item { tool: true, ..it("Power", "") },
        ]
    }

    fn now<'a>(items: &'a [Item], notes: &'a [String]) -> Now<'a> {
        Now {
            title: "Advanced",
            items,
            sel: 1,
            seconds: Some(4),
            counting: true,
            notes,
            bar: None,
            back: true,
            hints: vec![(0, "cross".into(), "Enter", "start"), (2, String::new(), "Esc", "back")],
            pad: false,
            rows: false,
            rows_most: 0,
        }
    }

    const TREE: &str = "
        vars { style = tile }
        screen {
          panel { id = __menu__ direction = left_to_right }
          panel { id = __tools__ direction = left_to_right attach_top = 0 attach_right = 0 }
          text { id = __title__ bind = menu.title when = \"show_title=yes|menu.back\" }
          text { id = detail bind = picked.root }
          panel { id = __notes__ }
          panel { id = __hints__ direction = left_to_right }
          text { bind = \"rm -rf /\" }
          text { bind = countdown.text when = \"!countdown\" }
          progressbar { bind = bar.part }
        }
        template_menuitem { panel { width = 10 height = 10 parameters = \"title=t.text:root=r.text\"
          text { id = t } text { id = r } image { id = __warn__ when = item.warn width = 3 height = 3 }
          panel { id = __timeout__ text { bind = countdown.seconds } } } }
        template_toolitem { panel { width = 5 height = 5 parameters = \"title=t.text:root=r.text\"
          text { id = t } text { id = r } } }
        template_note { text { color = \"#fff\" } }
        template_hint { panel { parameters = \"button=b.image:key=k.text:what=w.text\"
          image { id = b when = pad } text { id = k } text { id = w } } }";

    fn native(text: &str) -> Node {
        parse_str_in(Path::new("/themes"), text, true).0
    }

    #[test]
    fn tools_go_in_their_own_place_and_keep_their_index() {
        let root = native(TREE);
        let m = build(&root, &entries(4), Some(2)).unwrap();
        let paths: Vec<_> = m.items.iter().map(|i| i.path.clone()).collect();
        assert_eq!(paths, [vec![0, 0], vec![0, 1], vec![1, 0], vec![1, 1]]);
        assert_eq!(m.screen.at(&[1, 1, 0]).unwrap().prop("text"), Some("E3"));
        assert_eq!(m.screen.at(&[1, 1]).unwrap().prop("index"), Some("3"));
        // Without the place or its template, as BURG: after the entries in the menu.
        for t in [TREE.replace("id = __tools__", ""), TREE.replace("template_toolitem", "x")] {
            let m = build(&native(&t), &entries(4), Some(2)).unwrap();
            assert_eq!(m.items[3].path, [0, 3]);
        }
        // Too many to place: all in the menu.
        let m = build(&root, &entries(TOOLS_MAX + 3), Some(2)).unwrap();
        assert_eq!(m.items.last().unwrap().path, [0, TOOLS_MAX + 2]);
    }

    #[test]
    fn places_binds_states_and_conditions_are_filled() {
        let root = native(TREE);
        let sheet = Sheet::of(&root, Dialect::Native);
        let items = items();
        let notes = vec!["Network: eth0".to_string(), "Typed: x".to_string()];
        let mut m = build(&root, &entries(4), Some(2)).unwrap();
        let hints = fill(&mut m, &root, sheet, &now(&items, &notes), "t");
        let s = &m.screen;
        // The title and the picked entry's root.
        assert_eq!(s.at(&[2]).unwrap().prop("text"), Some("Advanced"));
        assert!(!s.at(&[2]).unwrap().run.dropped);
        assert_eq!(s.at(&[3]).unwrap().prop("text"), Some("Network"));
        // Notes and hints as clones of their templates.
        let notes_at = s.at(&[4]).unwrap();
        assert_eq!(
            notes_at.children.iter().map(|n| n.prop("text").unwrap()).collect::<Vec<_>>(),
            ["Network: eth0", "Typed: x"]
        );
        let hint = s.at(&[5, 0]).unwrap();
        assert_eq!(hint.children[0].prop("image"), Some("@pad/cross"));
        assert!(hint.children[0].run.dropped, "no pad");
        assert_eq!(s.at(&[5, 1, 0]).unwrap().prop("image"), Some(""));
        assert_eq!((hint.children[1].prop("text"), hint.children[2].prop("text")), (Some("Enter"), Some("start")));
        assert_eq!(hints, [(0, vec![5, 0]), (2, vec![5, 1])]);
        // An unknown bind is left as it is; a condition on the countdown hides its node.
        assert_eq!(s.at(&[6]).unwrap().prop("text"), None);
        assert!(s.at(&[7]).unwrap().run.dropped);
        assert_eq!(s.at(&[8]).unwrap().run.part, Some(0.0));
        // Items: their root, their states, the warning only on the warned one, the countdown in the picked one.
        assert_eq!(s.at(&[0, 0, 1]).unwrap().prop("text"), Some("SSD"));
        assert!(s.at(&[0, 0, 2]).unwrap().run.dropped && !s.at(&[0, 1, 2]).unwrap().run.dropped);
        assert_eq!(s.at(&[0, 1, 2]).unwrap().prop("image"), Some("@warning"));
        assert_eq!(s.at(&[0, 1, 1]).unwrap().run.states, WARN);
        assert_eq!(s.at(&[1, 0, 1]).unwrap().prop("text"), Some("Not connected"));
        assert_eq!(s.at(&[1, 0, 0]).unwrap().run.states, OFF);
        assert_eq!(m.timeout, Some(vec![0, 1, 3]));
        assert!(s.at(&[0, 0, 3]).unwrap().hidden);
        assert_eq!(s.at(&[0, 1, 3, 0]).unwrap().prop("text"), Some("4"));
    }

    #[test]
    fn a_hidden_node_takes_no_room() {
        let t = "screen { panel { id = __menu__ direction = left_to_right
                   text { text = a width = 10 height = 5 } text { text = b width = 10 height = 5 when = bar }
                   text { text = c width = 10 height = 5 } } }
                 template_menuitem { panel { } }";
        let (dir, _) = setup("");
        let root = native(t);
        let mut m = build(&root, &[], None).unwrap();
        let items = items();
        fill(&mut m, &root, Sheet::of(&root, Dialect::Native), &now(&items, &[]), "t");
        let mut e = env(&root, &dir);
        e.sheet = Sheet::of(&root, Dialect::Native);
        m.layout(&e, 100, 100);
        let xs: Vec<_> = m.screen.children[0].children.iter().map(|c| (c.laid.visible, c.laid.outer.x)).collect();
        assert_eq!(xs, [(true, 0), (false, 0), (true, 10)]);
    }

    #[test]
    fn missing_places_are_grafted_from_the_built_in() {
        let base = native(
            "screen { text { id = __title__ attach_top = 9 } panel { id = __notes__ } panel { id = __hints__ }
                      text { id = __timeout__ } }
             template_menuitem { panel { image { id = __warn__ attach_right = 0 } } }",
        );
        let mut root = native(
            "screen { panel { id = __menu__ } panel { id = __hints__ } }
            template_menuitem { panel { text { } } }",
        );
        let said = graft(&mut root, &base);
        assert_eq!(said.len(), 4);
        let s = root.child("screen").unwrap();
        let ids: Vec<_> = s.children.iter().map(|c| c.prop("id").unwrap()).collect();
        assert_eq!(ids, ["__menu__", "__hints__", "__title__", "__notes__", "__timeout__"]);
        assert_eq!(s.children[2].prop("attach_top"), Some("9"));
        let item = &root.child("template_menuitem").unwrap().children[0];
        assert_eq!(item.children[1].prop("id"), Some("__warn__"));
        // A countdown in the item template is the theme's own.
        let mut root = native("screen { } template_menuitem { panel { text { id = __timeout__ } } }");
        graft(&mut root, &base);
        assert!(root.child("screen").unwrap().find_id("__timeout__").is_none());
    }

    #[test]
    fn the_built_in_places_node_is_grafted_before_its_screen() {
        let base = native(
            "screen { text { id = __title__ attach_top = 9 } panel { id = __notes__ } }
             template_menuitem { panel { image { id = __warn__ attach_right = 0 } } }
             places { text { id = __title__ attach_top = 1 } image { id = __warn__ attach_left = 2 } }",
        );
        let mut root = native("screen { panel { id = __menu__ } } template_menuitem { panel { } }");
        assert_eq!(graft(&mut root, &base).len(), 3);
        let s = root.child("screen").unwrap();
        assert_eq!((s.children[1].prop("attach_top"), s.children[2].prop("id")), (Some("1"), Some("__notes__")));
        let item = &root.child("template_menuitem").unwrap().children[0];
        assert_eq!(item.children[0].prop("attach_left"), Some("2"));
    }

    #[test]
    fn every_notes_place_gets_the_notes_and_when_knows_the_tools_and_the_rows() {
        let root = native(
            "screen { panel { id = __menu__ } panel { id = __notes__ } panel { panel { id = __notes__ } }
               text { when = tools } text { when = \"detail.rows=2\" } text { when = \"!tools|detail.rows=1\" } }
             template_menuitem { panel { } } template_note { text { } }",
        );
        let (items, notes) = (items(), vec!["a".to_string(), "b".into()]);
        let mut m = build(&root, &entries(4), None).unwrap();
        fill(&mut m, &root, Sheet::of(&root, Dialect::Native), &Now { rows_most: 2, ..now(&items, &notes) }, "t");
        let s = &m.screen;
        assert_eq!((s.at(&[1]).unwrap().children.len(), s.at(&[2, 0]).unwrap().children.len()), (2, 2));
        let dropped: Vec<bool> = (3..6).map(|i| s.at(&[i]).unwrap().run.dropped).collect();
        assert_eq!(dropped, [false, false, true]);
        let mut m = build(&root, &entries(4), None).unwrap();
        fill(&mut m, &root, Sheet::of(&root, Dialect::Native), &now(&items[..2], &notes), "t");
        let dropped: Vec<bool> = (3..6).map(|i| m.screen.at(&[i]).unwrap().run.dropped).collect();
        assert_eq!(dropped, [true, true, false]);
    }

    #[test]
    fn a_progress_bound_to_the_bar_shows_its_part_and_not_the_countdown() {
        use crate::gfx::{Canvas, Fonts};
        use crate::tree::draw::{Draw, Images, Pics};
        use crate::tree::pf2::Faces;
        let root = native(
            "screen { panel { id = __menu__ }
               progressbar { bind = bar.part width = 100 height = 10 color = \"#ffffff:#808080\" } }
             template_menuitem { panel { } }",
        );
        let sheet = Sheet::of(&root, Dialect::Native);
        let mut m = build(&root, &[], None).unwrap();
        let bar = BarAt { bar: crate::menu::Bar { part: Some(0.9), ..Default::default() }, at: 0.75 };
        let items = items();
        let now = Now { bar: Some(&bar), ..now(&items, &[]) };
        fill(&mut m, &root, sheet, &now, "t");
        let (dir, _) = setup("");
        let mut e = env(&root, &dir);
        e.sheet = sheet;
        m.layout(&e, 100, 20);
        let (mut c, mut images, mut f, faces) =
            (Canvas::new(100, 20), Images::default(), Fonts::new(), Faces::default());
        let p = Pics { c: &mut c, images: &mut images, s: 1.0, faces: None };
        let mut d = Draw { p, f: &mut f, faces: &faces, sheet, themes_root: &dir, done: 0.1 };
        d.tree(&m.screen, &mut vec![], &[], false);
        assert_eq!((c.px[5 * 100 + 74], c.px[5 * 100 + 76]), (0xffffff, 0x808080));
    }

    #[test]
    fn native_paint_follows_the_states() {
        use crate::gfx::{Canvas, Fonts};
        use crate::tree::draw::{Draw, Images, Pics};
        use crate::tree::pf2::Faces;
        use crate::tree::state::{HOVER, OFF};
        let root = native(
            "screen { panel { id = __menu__ }
               panel { width = 20 height = 10 fill = \"#101010\" fill@hover = \"#ff0000\" fill@selected = \"#00ff00\"
                       stroke_width = 0 stroke_width@off = 2 stroke = \"#0000ff\" } }
             template_menuitem { panel { } }",
        );
        let sheet = Sheet::of(&root, Dialect::Native);
        let mut m = build(&root, &[], None).unwrap();
        let (dir, _) = setup("");
        let mut e = env(&root, &dir);
        e.sheet = sheet;
        m.layout(&e, 20, 10);
        let drawn = |m: &Menu| {
            let (mut c, mut images, mut f, faces) =
                (Canvas::new(20, 10), Images::default(), Fonts::new(), Faces::default());
            let p = Pics { c: &mut c, images: &mut images, s: 1.0, faces: None };
            let mut d = Draw { p, f: &mut f, faces: &faces, sheet, themes_root: &dir, done: 0.0 };
            d.tree(&m.screen, &mut vec![], &[], false);
            (c.px[5 * 20 + 10], c.px[0])
        };
        assert_eq!(drawn(&m), (0x101010, 0x101010));
        m.screen.children[1].run.states = HOVER;
        assert_eq!(drawn(&m), (0xff0000, 0xff0000));
        m.screen.children[1].selected = true;
        assert_eq!(drawn(&m), (0x00ff00, 0x00ff00));
        m.screen.children[1].run.states |= OFF;
        assert_eq!(drawn(&m), (0x00ff00, 0x0000ff));
    }
}
