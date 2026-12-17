//! The boot menu as a BURG tree (menu/ext/main.c `show_menu`): the theme's `screen` with one `template_menuitem`
//! per entry in `__menu__`, the selection, the countdown subtree and the items' rectangles.
use super::keys::{Action, action};
use super::layout::{Env, Rect, layout, layout_over, scroll_to};
use super::tree::Node;
use super::value::set_parm;

/// BURG class names (burg.cfg's `--class`) for systems that psboot calls otherwise, from psboot#161.
pub const CLASSES: &[(&str, &[&str])] = &[
    ("macosx", &["macos"]),
    ("osx", &["macos"]),
    ("mac", &["macos"]),
    ("suse", &["opensuse", "suse"]),
    ("opensuse", &["opensuse", "suse"]),
    ("archlinux", &["arch"]),
    ("mint", &["linuxmint"]),
    ("shutdown", &["power"]),
    ("restart", &["restart"]),
];

/// One item psboot puts in the menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub title: String,
    /// Ids for the item's class, best first (`Look.ids`).
    pub classes: Vec<String>,
    pub command: Action,
}

/// One item in the laid tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// Child indices from the screen to the item's root node.
    pub path: Vec<usize>,
    /// The class the item got, if the style sheet has one for it.
    pub class: Option<String>,
    pub command: Action,
}

/// The menu's tree and where its parts are in it.
#[derive(Clone)]
pub struct Menu {
    /// The clone of the theme's `screen`, with the items in it.
    pub screen: Node,
    /// The path to `__menu__`.
    pub menu: Vec<usize>,
    /// The path to `__timeout__`, if the theme has one in its screen.
    pub timeout: Option<Vec<usize>>,
    pub items: Vec<Item>,
    /// The picked item.
    pub picked: usize,
}

/// The class for an entry: the first candidate, or a BURG name for it, that the style sheet `class` has.
pub fn choose_class(classes: Option<&Node>, candidates: &[String]) -> Option<String> {
    let has = |c: &str| classes.is_some_and(|n| n.child(c).is_some());
    candidates.iter().find_map(|c| {
        let burg = CLASSES.iter().filter(|(_, ids)| ids.contains(&c.as_str())).map(|(b, _)| *b);
        std::iter::once(c.as_str()).chain(burg).find(|n| has(n)).map(String::from)
    })
}

/// `set_position` (menu/ext/main.c, `menu_popup -r`): a popup's place by the item `at` (theme pixels from the
/// screen's corner) that opens it, on a screen `w` by `h`. `popup` and `direction` are the item's parent's own
/// properties. `popup = abs` leaves the popup's own attachments; otherwise it gets `attach_left` or
/// `attach_right` and `attach_top` or `attach_bottom` as `v/v`: beside the item across a flow that goes down, under
/// or over it along one that goes across, on the side with more room unless `popup` names one.
pub fn set_position(popup: &mut Node, at: Rect, pos: Option<&str>, direction: Option<&str>, (w, h): (i32, i32)) {
    let pos = pos.unwrap_or("");
    if pos == "abs" {
        return;
    }
    let horizontal = matches!(direction, Some("left_to_right" | "right_to_left"));
    let near = |o: i32, l: i32, all: i32| i32::from(o.saturating_mul(2).saturating_add(l) <= all);
    let mut right = if horizontal { -1 } else { near(at.x, at.w, w) };
    match pos {
        "right" => right = 1,
        "left" => right = 0,
        _ => {}
    }
    let (key, v) = match right {
        0 => ("attach_right", w.saturating_sub(at.x)),
        r => ("attach_left", if r > 0 { at.right() } else { at.x }),
    };
    popup.set(key, &format!("{v}/{v}"));
    let mut bottom = if horizontal { near(at.y, at.h, h) } else { -1 };
    match pos {
        "bottom" => bottom = 1,
        "top" => bottom = 0,
        _ => {}
    }
    let (key, v) = match bottom {
        0 => ("attach_bottom", h.saturating_sub(at.y)),
        b => ("attach_top", if b > 0 { at.bottom() } else { at.y }),
    };
    popup.set(key, &format!("{v}/{v}"));
}

/// `grub_widget_select_node` on the tree from `root`: the node at `path`, its subtree and its ancestors are
/// SELECTED, nothing else.
pub fn select_path(root: &mut Node, path: &[usize]) {
    root.flag_all(false);
    let mut n = root;
    for &k in path {
        n.selected = true;
        let Some(c) = n.children.get_mut(k) else { return };
        n = c;
    }
    n.flag_all(true);
}

impl Menu {
    /// Builds the menu from the loaded root. The theme's own root `menu` node is not used. Fails when the
    /// theme has no `screen`, no `__menu__` in it, or no `template_menuitem`.
    pub fn build(root: &Node, entries: &[Entry]) -> Result<Menu, String> {
        let mut screen = root.child("screen").ok_or("the theme has no screen")?.clone();
        let menu = screen.find_id("__menu__").ok_or("the theme's screen has no __menu__")?;
        let template = root.child("template_menuitem").ok_or("the theme has no template_menuitem")?;
        let classes = root.child("class");
        let timeout = screen.find_id("__timeout__");
        let target = screen.at_mut(&menu).ok_or("no __menu__")?;
        let mut items = vec![];
        for (i, e) in entries.iter().enumerate() {
            let class = choose_class(classes, &e.classes);
            let first = target.children.len();
            for t in &template.children {
                let mut n = t.clone();
                set_parm(&mut n, "title", &e.title);
                if let Some(c) = &class {
                    set_parm(&mut n, "class", c);
                }
                n.set("index", &i.to_string());
                target.children.push(n);
            }
            if target.children.len() > first {
                let mut path = menu.clone();
                path.push(first);
                items.push(Item { path, class, command: e.command.clone() });
            }
        }
        Ok(Menu { screen, menu, timeout, items, picked: 0 })
    }

    /// A submenu as BURG pops it up (menu/ext/main.c `show_menu`, nested): a clone of `template_submenu`'s first
    /// node, a clone of `template_subitem`'s first node per entry in its `__child__` (else in its root). Fails when
    /// the theme lacks either.
    pub fn popup(root: &Node, entries: &[Entry]) -> Result<Menu, String> {
        let first = |name: &str| root.child(name).and_then(|t| t.children.first());
        let mut screen = first("template_submenu").ok_or("the theme has no template_submenu")?.clone();
        let template = first("template_subitem").ok_or("the theme has no template_subitem")?;
        let menu = screen.find_id("__child__").unwrap_or_default();
        let classes = root.child("class");
        let target = screen.at_mut(&menu).ok_or("no __child__")?;
        let mut items = vec![];
        for (i, e) in entries.iter().enumerate() {
            let class = choose_class(classes, &e.classes);
            let mut n = template.clone();
            set_parm(&mut n, "title", &e.title);
            if let Some(c) = &class {
                set_parm(&mut n, "class", c);
            }
            n.set("index", &i.to_string());
            let mut path = menu.clone();
            path.push(target.children.len());
            target.children.push(n);
            items.push(Item { path, class, command: e.command.clone() });
        }
        Ok(Menu { screen, menu, timeout: None, items, picked: 0 })
    }

    /// `grub_widget_select_node`: item `i` is picked; it, its subtree and its ancestors are SELECTED, nothing
    /// else. Lay out again afterwards, since a selected image may have another size.
    pub fn select(&mut self, i: usize) {
        let Some(item) = self.items.get(i) else { return };
        self.picked = i;
        let path = item.path.clone();
        self.select_node(&path);
    }

    /// The node at `path` is selected as [`Menu::select`] selects an item, whatever it is.
    pub fn select_node(&mut self, path: &[usize]) {
        select_path(&mut self.screen, path);
    }

    /// Lays out the popup over the laid `screen` it is shown on ([`layout_over`]) and scrolls the picked item into
    /// its parent's area.
    pub fn layout_over(&mut self, screen: &Node, env: &Env) {
        layout_over(screen, &mut self.screen, env);
        if let Some(it) = self.items.get(self.picked) {
            scroll_to(&mut self.screen, env, &it.path);
        }
    }

    /// The nodes BURG's focus can be on, in the tree's order: each node's path, whether it is one (an item, or a
    /// shown widget whose command maps to an action and that has a size) and whether it is an anchor.
    fn stops(&self) -> Vec<(Vec<usize>, bool, bool)> {
        let mut out = vec![];
        let mut stack: Vec<(&Node, Vec<usize>)> = vec![(&self.screen, vec![])];
        while let Some((n, path)) = stack.pop() {
            let item = self.items.iter().any(|it| it.path == path);
            let inside = !self.menu.is_empty() && path.len() > self.menu.len() && path.starts_with(&self.menu);
            let node = item || (!inside && n.laid.focusable && n.laid.visible);
            out.push((path.clone(), node, n.laid.anchor || path.is_empty()));
            for (i, c) in n.children.iter().enumerate().rev() {
                let mut p = path.clone();
                p.push(i);
                stack.push((c, p));
            }
        }
        out
    }

    /// Where `ui_next_anchor` (`forward`) or `ui_prev_anchor` moves the focus from the node at `from`, as
    /// menu/ext/widget.c `run_dir_cmd` does: from the nearest anchor around it, the next (previous) focusable node
    /// in the tree's order outside that anchor, round the end; with no anchor around it but the root, the next
    /// (previous) focusable node after (before) it. `None`: nowhere else.
    pub fn anchor_step(&self, from: &[usize], forward: bool) -> Option<Vec<usize>> {
        self.step(from, forward, true)
    }

    /// Where `ui_next_node` (`forward`) or `ui_prev_node` moves the focus from the node at `from`: the next
    /// (previous) focusable node in the tree's order, round the end.
    pub fn node_step(&self, from: &[usize], forward: bool) -> Option<Vec<usize>> {
        self.step(from, forward, false)
    }

    fn step(&self, from: &[usize], forward: bool, anchors: bool) -> Option<Vec<usize>> {
        let all = self.stops();
        let is_anchor = |p: &[usize]| anchors && all.iter().any(|s| s.0 == p && s.2);
        let anchor = (1..=from.len()).rev().map(|k| &from[..k]).find(|p| is_anchor(p)).unwrap_or(&[]);
        let start = if anchor.is_empty() { from } else { anchor };
        let inside = |p: &[usize]| !anchor.is_empty() && p.len() > anchor.len() && p.starts_with(anchor);
        let list: Vec<&(Vec<usize>, bool, bool)> = all.iter().filter(|s| !inside(&s.0)).collect();
        let at = list.iter().position(|s| s.0 == start)?;
        if forward {
            return (1..list.len()).map(|k| list[(at + k) % list.len()]).find(|s| s.1).map(|s| s.0.clone());
        }
        let mut save = None;
        for s in &list {
            if s.0 == start {
                if save.is_some() {
                    break;
                }
            } else if s.1 {
                save = Some(s.0.clone());
            }
        }
        save
    }

    /// Lays out the screen at `w` x `h` theme pixels and scrolls the picked item into its parent's area.
    pub fn layout(&mut self, env: &Env, w: i32, h: i32) {
        layout(&mut self.screen, env, w, h);
        if let Some(it) = self.items.get(self.picked) {
            scroll_to(&mut self.screen, env, &it.path);
        }
    }

    /// The countdown is over or a key was pressed: `__timeout__` is no longer drawn.
    pub fn hide_timeout(&mut self) {
        if let Some(n) = self.timeout.as_ref().and_then(|p| self.screen.at_mut(p)) {
            n.hidden = true;
        }
    }

    /// The `__timeout__` node, laid out.
    #[cfg(test)]
    pub fn timeout_node(&self) -> Option<&Node> {
        self.timeout.as_ref().and_then(|p| self.screen.at(p))
    }

    /// Each item's outer rectangle and the part of it that is shown: inside its ancestors' areas, and empty when
    /// the item is hidden.
    pub fn item_rects(&self) -> Vec<(Rect, Rect)> {
        let one = |it: &Item| {
            let l = self.screen.at(&it.path).map(|n| &n.laid);
            l.map_or_else(Default::default, |l| {
                (l.outer, if l.visible { l.outer.intersect(l.clip) } else { Rect::default() })
            })
        };
        self.items.iter().map(one).collect()
    }

    /// The item at a point, for the pointer.
    #[cfg(test)]
    pub fn hit(&self, x: i32, y: i32) -> Option<usize> {
        self.item_rects().iter().position(|(_, shown)| shown.contains(x, y))
    }

    /// Other widgets of the screen whose `command` maps to an action (button bars): their rectangles, for
    /// pointer clicks only. Nodes inside `__menu__` are not among them.
    pub fn buttons(&self, env: &Env) -> Vec<(Rect, Action)> {
        let mut out = vec![];
        let mut stack: Vec<(&Node, Vec<usize>)> = vec![(&self.screen, vec![])];
        while let Some((n, path)) = stack.pop() {
            if path == self.menu {
                continue;
            }
            if n.laid.focusable
                && n.laid.visible
                && let Some(a) = env.sheet.get(n, "command").and_then(action)
            {
                out.push((n.laid.outer.intersect(n.laid.clip), a));
            }
            for (i, c) in n.children.iter().enumerate().rev() {
                let mut p = path.clone();
                p.push(i);
                stack.push((c, p));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::burg::layout::tests::{env, setup};

    const THEME: &str = "
        class { image { image = \"$$/8x8-unknown.png:$$/16x16-unknown.png\" }
                ubuntu { image = \"$$/32x32-ubuntu.png:$$/64x64-ubuntu.png\" }
                macosx { image = \"$$/32x32-osx.png\" } }
        screen {
          panel { halign = center attach_vcenter = 0 id = __menu__ direction = left_to_right space = 1 }
          panel { id = __timeout__ attach_bottom = 1 progressbar { height = 1 } }
          image { command = halt image = \"$$/16x16-halt.png\" attach_right = 0 attach_top = 0 }
        }
        template_menuitem {
          panel { width = 10 height = 5 parameters = \"class=image.class:title=label.text\"
                  image { attach_hcenter = 0 attach_vcenter = 0 } text { id = label } }
        }
        menu { Shutdown { command = halt } }";

    fn entries() -> Vec<Entry> {
        let e = |t: &str, c: &[&str]| Entry {
            title: t.into(),
            classes: c.iter().map(|s| s.to_string()).collect(),
            command: Action::Choose,
        };
        vec![
            e("Ubuntu", &["ubuntu-server", "ubuntu"]),
            e("Mac", &["macos"]),
            e("Other", &["x"]),
            e("Ubuntu 2", &["ubuntu"]),
        ]
    }

    #[test]
    fn items_are_template_clones_in_the_menu() {
        let (_, root) = setup(THEME);
        let m = Menu::build(&root, &entries()).unwrap();
        let menu = m.screen.at(&m.menu).unwrap();
        assert_eq!(menu.children.len(), 4);
        assert_eq!(m.items[0].path, [0, 0]);
        assert_eq!(menu.children[0].children[1].prop("text"), Some("Ubuntu"));
        assert_eq!(menu.children[3].prop("index"), Some("3"));
        // The theme's own `menu` node adds nothing.
        assert_eq!(m.items.len(), 4);
    }

    #[test]
    fn the_class_is_the_first_candidate_the_sheet_has() {
        let (_, root) = setup(THEME);
        let m = Menu::build(&root, &entries()).unwrap();
        let classes: Vec<_> = m.items.iter().map(|i| i.class.as_deref()).collect();
        assert_eq!(classes, [Some("ubuntu"), Some("macosx"), None, Some("ubuntu")]);
        let menu = m.screen.at(&m.menu).unwrap();
        assert_eq!(menu.children[1].children[0].prop("class"), Some("macosx"));
        assert_eq!(menu.children[2].children[0].prop("class"), None);
    }

    #[test]
    fn only_the_first_class_reaches_the_template() {
        let (_, root) = setup(
            "class { a { } b { } } screen { panel { id = __menu__ } }
            template_menuitem { panel { parameters = \"class=image.class\" image { } } }",
        );
        let e = Entry { title: "t".into(), classes: vec!["b".into(), "a".into()], command: Action::Choose };
        let m = Menu::build(&root, &[e]).unwrap();
        assert_eq!(m.screen.at(&[0, 0, 0]).unwrap().prop("class"), Some("b"));
    }

    #[test]
    fn selection_spreads_to_descendants_and_ancestors() {
        let (_, root) = setup(THEME);
        let mut m = Menu::build(&root, &entries()).unwrap();
        m.select(1);
        let s = &m.screen;
        assert!(s.selected && s.at(&[0]).unwrap().selected);
        assert!(s.at(&[0, 1]).unwrap().selected && s.at(&[0, 1, 0]).unwrap().selected);
        assert!(!s.at(&[0, 0]).unwrap().selected && !s.at(&[1]).unwrap().selected);
        m.select(0);
        assert!(!m.screen.at(&[0, 1, 0]).unwrap().selected);
        assert!(m.screen.at(&[0, 0, 1]).unwrap().selected);
    }

    #[test]
    fn items_are_laid_out_and_hit() {
        let (dir, root) = setup(THEME);
        let mut m = Menu::build(&root, &entries()).unwrap();
        let env = env(&root, &dir);
        m.select(0);
        m.layout(&env, 1000, 500);
        let r = m.item_rects();
        // 4 x 80 px plus 3 x 8 px of space, centred.
        assert_eq!(r[0].0, Rect { x: 328, y: 210, w: 80, h: 80 });
        assert_eq!(r[0].1, r[0].0);
        assert_eq!(r[1].0.x, 416);
        // The picked item's icon is its selected half; the others' are the normal one.
        let icon = |i: usize| m.screen.at(&m.items[i].path).unwrap().children[0].laid.outer;
        assert_eq!(icon(0), Rect { x: 336, y: 218, w: 64, h: 64 });
        assert_eq!(icon(1), Rect { x: 440, y: 234, w: 32, h: 32 });
        assert_eq!(icon(2), Rect { x: 540, y: 246, w: 8, h: 8 });
        assert_eq!(m.hit(330, 215), Some(0));
        assert_eq!(m.hit(0, 0), None);
    }

    #[test]
    fn the_countdown_is_found_and_hidden() {
        let (dir, root) = setup(THEME);
        let mut m = Menu::build(&root, &entries()).unwrap();
        let env = env(&root, &dir);
        m.layout(&env, 1000, 500);
        assert!(m.timeout_node().unwrap().laid.visible);
        m.hide_timeout();
        m.layout(&env, 1000, 500);
        let t = m.timeout_node().unwrap();
        assert!(!t.laid.visible && !t.children[0].laid.visible);
    }

    #[test]
    fn buttons_are_widgets_with_mapped_commands() {
        let (dir, root) = setup(THEME);
        let mut m = Menu::build(&root, &entries()).unwrap();
        let env = env(&root, &dir);
        m.layout(&env, 1000, 500);
        assert_eq!(m.buttons(&env), [(Rect { x: 984, y: 0, w: 16, h: 16 }, Action::Off)]);
    }

    #[test]
    fn a_popup_holds_subitems_in_its_child_panel() {
        let t = "template_submenu { panel { text { } panel { id = __child__ } } }
            template_subitem { panel { parameters = \"title=label.text\" text { id = label } } }";
        let (_, root) = setup(t);
        let m = Menu::popup(&root, &entries()[..2]).unwrap();
        assert_eq!(m.menu, [1]);
        assert_eq!(m.items.iter().map(|i| i.path.clone()).collect::<Vec<_>>(), [vec![1, 0], vec![1, 1]]);
        assert_eq!(m.screen.at(&[1, 1, 0]).unwrap().prop("text"), Some("Mac"));
        // Without a `__child__` the items go in the popup's root; without either template there is none.
        let (_, root) = setup("template_submenu { panel { } } template_subitem { text { } }");
        assert_eq!(Menu::popup(&root, &entries()).unwrap().items[3].path, [3]);
        let (_, root) = setup("template_submenu { panel { } }");
        assert!(Menu::popup(&root, &entries()).is_err());
    }

    #[test]
    fn a_popup_opens_on_the_side_with_room() {
        let at = Rect { x: 100, y: 50, w: 20, h: 10 };
        let set = |at: Rect, pos, dir| {
            let mut n = Node::default();
            set_position(&mut n, at, pos, dir, (1000, 500));
            n.props
        };
        let p = |k: &str, v: &str| (k.to_string(), v.to_string());
        // Beside an item of a list that goes down, under one of a row.
        assert_eq!(set(at, None, None), [p("attach_left", "120/120"), p("attach_top", "50/50")]);
        assert_eq!(set(Rect { x: 900, ..at }, None, None), [p("attach_right", "100/100"), p("attach_top", "50/50")]);
        let row = Some("left_to_right");
        assert_eq!(set(at, None, row), [p("attach_left", "100/100"), p("attach_top", "60/60")]);
        assert_eq!(set(at, Some("top"), row), [p("attach_left", "100/100"), p("attach_bottom", "450/450")]);
        assert_eq!(set(at, Some("left"), None), [p("attach_right", "900/900"), p("attach_top", "50/50")]);
        assert!(set(at, Some("abs"), None).is_empty());
    }

    const ANCHORS: &str = "
        screen {
          panel { id = __menu__ anchor = 1 direction = left_to_right }
          panel { anchor = 1 direction = left_to_right
                  text { text = A command = halt } text { text = B command = reboot } text { text = C command = \"set x\" } }
        }
        template_menuitem { panel { width = 10 height = 5 } }";

    #[test]
    fn anchors_take_the_focus_from_one_to_the_next() {
        let (dir, root) = setup(ANCHORS);
        let mut m = Menu::build(&root, &entries()[..3]).unwrap();
        m.layout(&env(&root, &dir), 1000, 500);
        // From an item out of the menu to the first button, from a button back to the menu's first item.
        assert_eq!(m.anchor_step(&[0, 1], true), Some(vec![1, 0]));
        assert_eq!(m.anchor_step(&[1, 0], true), Some(vec![0, 0]));
        assert_eq!(m.anchor_step(&[0, 1], false), Some(vec![1, 1]));
        assert_eq!(m.anchor_step(&[1, 1], false), Some(vec![0, 2]));
        // Inside an anchor, node by node.
        assert_eq!(m.node_step(&[1, 0], true), Some(vec![1, 1]));
        assert_eq!(m.node_step(&[1, 1], true), Some(vec![0, 0]));
        assert_eq!(m.node_step(&[1, 0], false), Some(vec![0, 2]));
        // Without anchors: the next node, the button with no action left out.
        let (dir, root) = setup(&ANCHORS.replace("anchor = 1", ""));
        let mut m = Menu::build(&root, &entries()[..3]).unwrap();
        m.layout(&env(&root, &dir), 1000, 500);
        assert_eq!(m.anchor_step(&[0, 2], true), Some(vec![1, 0]));
        assert_eq!(m.anchor_step(&[1, 1], true), Some(vec![0, 0]));
        assert_eq!(m.anchor_step(&[0, 0], false), Some(vec![1, 1]));
    }

    #[test]
    fn a_theme_without_its_parts_is_refused() {
        let (_, root) = setup("screen { panel { } } template_menuitem { panel { } }");
        assert!(Menu::build(&root, &entries()).is_err());
        let (_, root) = setup("screen { panel { id = __menu__ } }");
        assert!(Menu::build(&root, &entries()).is_err());
    }
}
