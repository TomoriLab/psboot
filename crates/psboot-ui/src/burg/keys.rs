//! Theme commands and key names (menu/ext/widget.c `grub_widget_input`) mapped to psboot's fixed actions. No
//! string from a theme is run: a command that is not in the table maps to nothing.
use super::tree::Node;

/// A fixed action. The menu maps each to psboot's own keys and hot keys.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// The next item (`ui_next_node`).
    Next,
    Prev,
    /// The focus to the next anchor (`ui_next_anchor`): on the screen, between the menu and a theme's buttons; in
    /// text, the next item.
    NextAnchor,
    PrevAnchor,
    /// `ui_escape`, `ui_quit`: psboot's Back.
    Back,
    /// The next item with the picked item's class, or with the class given.
    NextClass(Option<String>),
    /// `halt`.
    Off,
    /// `reboot`.
    Restart,
    /// `menu_popup help`.
    Help,
    /// `menu_popup about`.
    Version,
    /// `menu_edit ...`: psboot's policy decides whether editing is allowed.
    Edit,
    /// `menu_popup term_window`, `menu_popup two_term`: psboot's policy decides.
    Shell,
    /// The picked item is chosen, as Enter does. Menu entries carry this as their command.
    Choose,
    /// `select_menu` (BURG's theme chooser, `t` and F2), `menu_popup theme_menu`: psboot's theme picker.
    Themes,
}

/// The fixed action for a theme command, after trimming and dropping a leading `*`.
pub fn action(command: &str) -> Option<Action> {
    let c = command.trim();
    let c = c.strip_prefix('*').unwrap_or(c);
    let w: Vec<&str> = c.split_whitespace().collect();
    Some(match w.as_slice() {
        ["ui_next_node"] => Action::Next,
        ["ui_prev_node"] => Action::Prev,
        ["ui_next_anchor"] => Action::NextAnchor,
        ["ui_prev_anchor"] => Action::PrevAnchor,
        ["ui_escape" | "ui_quit"] => Action::Back,
        ["ui_next_class"] => Action::NextClass(None),
        ["ui_next_class", class] => Action::NextClass(Some(class.to_string())),
        ["halt"] => Action::Off,
        ["reboot"] => Action::Restart,
        ["menu_popup", "help"] => Action::Help,
        ["menu_popup", "about"] => Action::Version,
        ["menu_edit", ..] => Action::Edit,
        ["menu_popup", "term_window" | "two_term"] => Action::Shell,
        ["select_menu"] | ["menu_popup", "theme_menu"] => Action::Themes,
        _ => return None,
    })
}

/// BURG's key names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeyName {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    Delete,
    PageUp,
    PageDown,
    Esc,
    Tab,
    Backspace,
    Enter,
    Space,
    /// One printable ASCII character, as typed (`e`, `2`, `E`).
    Char(char),
    /// `ctrl-a` .. `ctrl-z`, the letter.
    Ctrl(char),
    /// `f1` .. `f10`.
    F(u8),
}

impl KeyName {
    pub fn parse(name: &str) -> Option<KeyName> {
        use KeyName::*;
        Some(match name {
            "left" => Left,
            "right" => Right,
            "up" => Up,
            "down" => Down,
            "home" => Home,
            "end" => End,
            "delete" => Delete,
            "page_up" => PageUp,
            "page_down" => PageDown,
            "esc" => Esc,
            "tab" => Tab,
            "backspace" => Backspace,
            "enter" => Enter,
            "space" => Space,
            _ => {
                let mut cs = name.chars();
                if let (Some(c), None) = (cs.next(), cs.next()) {
                    return c.is_ascii_graphic().then_some(Char(c));
                }
                if let Some(l) = name.strip_prefix("ctrl-") {
                    let mut ls = l.chars();
                    return match (ls.next(), ls.next()) {
                        (Some(c), None) if c.is_ascii_lowercase() => Some(Ctrl(c)),
                        _ => None,
                    };
                }
                let n: u8 = name.strip_prefix('f')?.parse().ok()?;
                if !(1..=10).contains(&n) || name.starts_with("f0") {
                    return None;
                }
                F(n)
            }
        })
    }
}

/// BURG's own meaning of a key that no `onkey` entry names.
fn default_action(k: KeyName) -> Option<Action> {
    match k {
        KeyName::Enter => Some(Action::Choose),
        KeyName::Esc => Some(Action::Back),
        KeyName::Tab => Some(Action::NextAnchor),
        KeyName::Down | KeyName::Right => Some(Action::Next),
        KeyName::Up | KeyName::Left => Some(Action::Prev),
        _ => None,
    }
}

/// The keys the root's `mapkey` and `onkey` nodes bind to fixed actions, `mapkey` entries first. `mapkey` turns
/// a key into another before `onkey` is looked at, so a mapped key takes the action of the key it becomes
/// (`onkey`'s, else BURG's default for it). Unknown key names and commands are left out.
pub fn bindings(root: &Node) -> Vec<(KeyName, Action)> {
    let on = root.child("onkey");
    let lookup = |k: &str| on.and_then(|n| n.prop(k)).and_then(action);
    let mut out: Vec<(KeyName, Action)> = vec![];
    let mut seen = vec![];
    for (from, to) in root.child("mapkey").map_or(&[][..], |n| &n.props[..]) {
        let (Some(f), Some(t)) = (KeyName::parse(from), KeyName::parse(to)) else { continue };
        seen.push(f);
        let to_action = if on.and_then(|n| n.prop(to)).is_some() { lookup(to) } else { default_action(t) };
        if let Some(a) = to_action {
            out.push((f, a));
        }
    }
    for (k, cmd) in on.map_or(&[][..], |n| &n.props[..]) {
        let Some(key) = KeyName::parse(k) else { continue };
        if seen.contains(&key) {
            continue;
        }
        if let Some(a) = action(cmd) {
            out.push((key, a));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::burg::tree::parse_str;
    use std::path::Path;

    #[test]
    fn commands_map_to_fixed_actions() {
        assert_eq!(action("ui_next_node"), Some(Action::Next));
        assert_eq!(action(" ui_prev_anchor "), Some(Action::PrevAnchor));
        assert_eq!(action("ui_next_anchor"), Some(Action::NextAnchor));
        assert_eq!(action("ui_quit"), Some(Action::Back));
        assert_eq!(action("ui_next_class"), Some(Action::NextClass(None)));
        assert_eq!(action("ui_next_class  windows"), Some(Action::NextClass(Some("windows".into()))));
        assert_eq!(action("halt"), Some(Action::Off));
        assert_eq!(action("reboot"), Some(Action::Restart));
        assert_eq!(action("menu_popup help"), Some(Action::Help));
        assert_eq!(action("menu_popup about"), Some(Action::Version));
        assert_eq!(action("*menu_edit dialog_edit text=command"), Some(Action::Edit));
        assert_eq!(action("menu_popup term_window"), Some(Action::Shell));
        assert_eq!(action("menu_popup two_term"), Some(Action::Shell));
        assert_eq!(action("select_menu"), Some(Action::Themes));
        assert_eq!(action("menu_popup theme_menu"), Some(Action::Themes));
    }

    #[test]
    fn anything_else_maps_to_nothing() {
        for c in [
            "",
            "true",
            "set theme_name=x",
            "halt; linux /evil",
            "reboot now",
            "menu_popup tools_menu",
            "menu_toggle_mode",
            "chainloader +1",
            "ui_next_class a b",
            "HALT",
        ] {
            assert_eq!(action(c), None, "{c}");
        }
    }

    #[test]
    fn key_names() {
        assert_eq!(KeyName::parse("page_down"), Some(KeyName::PageDown));
        assert_eq!(KeyName::parse("e"), Some(KeyName::Char('e')));
        assert_eq!(KeyName::parse("2"), Some(KeyName::Char('2')));
        assert_eq!(KeyName::parse("ctrl-x"), Some(KeyName::Ctrl('x')));
        assert_eq!(KeyName::parse("f10"), Some(KeyName::F(10)));
        for bad in ["f11", "f0", "f01", "ctrl-", "ctrl-1", "ctrl-ab", "Left", "", " ", "é", "pageup"] {
            assert_eq!(KeyName::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn mapkey_applies_before_onkey() {
        let t = parse_str(
            Path::new("/t"),
            "onkey { f9 = halt f1 = \"menu_popup help\" h = \"menu_popup help\" e = \"*menu_edit x\" t = select_menu
                     ctrl-x = reboot f5 = halt }
             mapkey { f5 = ctrl-x j = down x = f2 bad = f1 }",
        )
        .0;
        let b = bindings(&t);
        assert_eq!(
            b,
            [
                (KeyName::F(5), Action::Restart),
                (KeyName::Char('j'), Action::Next),
                (KeyName::F(9), Action::Off),
                (KeyName::F(1), Action::Help),
                (KeyName::Char('h'), Action::Help),
                (KeyName::Char('e'), Action::Edit),
                (KeyName::Char('t'), Action::Themes),
                (KeyName::Ctrl('x'), Action::Restart),
            ]
        );
    }
}
