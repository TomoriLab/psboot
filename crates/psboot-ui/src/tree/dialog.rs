//! psboot's message, question, typed line, passphrase and entry editor in a BURG theme's `dialog_message`,
//! `dialog_line`, `dialog_password` and `dialog_edit` (menu/ext/dialog.c): a clone of the dialog's first node with
//! psboot's text in it, and the edit or password widget that shows what psboot's own line editor holds.
use super::layout::Direction;
use super::node::Node;
use super::value::{Kind, Sheet};

/// The most rows of psboot's text a dialog gets.
pub const ROWS_MAX: usize = 24;

/// What psboot asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    /// A message or a question answered with keys; without `answer` it only says what is going on.
    Message { answer: bool },
    /// A line shown as it is typed.
    Line,
    /// A passphrase.
    Secret,
    /// An entry's lines.
    Lines,
}

impl Ask {
    /// The root node of the dialog BURG shows for it.
    pub fn template(self) -> &'static str {
        match self {
            Ask::Message { .. } => "dialog_message",
            Ask::Line => "dialog_line",
            Ask::Secret => "dialog_password",
            Ask::Lines => "dialog_edit",
        }
    }
}

/// A dialog's tree and where psboot's parts are in it.
#[derive(Clone, Debug)]
pub struct Dialog {
    pub node: Node,
    /// The text widgets that hold psboot's rows, in reading order.
    pub rows: Vec<Vec<usize>>,
    /// The edit or password widget that shows what is typed.
    pub input: Option<Vec<usize>>,
    /// Where BURG's focus is: the input, else the first shown node with a `command` (the OK button).
    pub focus: Option<Vec<usize>>,
}

/// The first node from `n` in pre-order for which `want` holds; `skip` leaves a node's subtree out.
fn first(n: &Node, want: &dyn Fn(&Node) -> bool, skip: &dyn Fn(&Node) -> bool) -> Option<Vec<usize>> {
    let mut stack: Vec<(&Node, Vec<usize>)> = vec![(n, vec![])];
    while let Some((n, path)) = stack.pop() {
        if want(n) {
            return Some(path);
        }
        if skip(n) {
            continue;
        }
        for (i, c) in n.children.iter().enumerate().rev() {
            let mut p = path.clone();
            p.push(i);
            stack.push((c, p));
        }
    }
    None
}

/// The node that the parameter `name` of the dialog's `parameters` names, as `grub_dialog_set_parm` finds it:
/// each part of its path a direct child by name, else a descendant by `id`.
pub fn parm_node(node: &Node, name: &str) -> Option<Vec<usize>> {
    let params = node.prop("parameters")?;
    let path = params.split(':').find_map(|p| p.split_once('=').filter(|(n, _)| *n == name).map(|(_, p)| p))?;
    let mut parts: Vec<&str> = path.split('.').collect();
    parts.pop();
    let (mut at, mut out) = (node, vec![]);
    for part in parts {
        let step = match at.children.iter().position(|c| c.name == part) {
            Some(i) => vec![i],
            None => at.find_id(part)?,
        };
        at = at.at(&step)?;
        out.extend(step);
    }
    Some(out)
}

fn is(n: &Node, kind: Kind) -> bool {
    Kind::of(&n.name) == Some(kind)
}

/// Where psboot's text goes: the text widget the `text` parameter names, else the first text widget with no text
/// of its own outside any node with a `command` (a button's label is no place for it).
fn text_place(node: &Node, sheet: &Sheet) -> Option<Vec<usize>> {
    if let Some(p) = parm_node(node, "text").filter(|p| node.at(p).is_some_and(|n| is(n, Kind::Text))) {
        return Some(p);
    }
    let empty = |n: &Node| is(n, Kind::Text) && sheet.text(n).is_empty();
    first(node, &empty, &|n: &Node| sheet.get(n, "command").is_some())
}

/// Where what is typed is shown: for a line or an entry, the edit widget the `text` parameter names, else the
/// first edit widget; for a passphrase the password widget the `password` parameter names, else the one with id
/// `__pass__`, else the first.
fn input_place(node: &Node, ask: Ask) -> Option<Vec<usize>> {
    let (kind, parm) = match ask {
        Ask::Message { .. } => return None,
        Ask::Line | Ask::Lines => (Kind::Edit, "text"),
        Ask::Secret => (Kind::Password, "password"),
    };
    let named = |p: Vec<usize>| node.at(&p).is_some_and(|n| is(n, kind)).then_some(p);
    parm_node(node, parm)
        .and_then(named)
        .or_else(|| (ask == Ask::Secret).then(|| node.find_id("__pass__")).flatten().and_then(named))
        .or_else(|| first(node, &|n: &Node| is(n, kind), &|_| false))
}

/// The dialog for `ask` with psboot's `rows` of text in it, or why the theme's cannot hold them. The first row goes
/// to the text place, each further one to a copy of it after it in its parent's flow, which must go down (or up).
/// A typed line, passphrase or entry whose dialog has no text place gets no rows: psboot draws its text by the
/// dialog. A message without an answer leaves out the nodes whose command is `true` (BURG's OK buttons).
pub fn build(root: &Node, sheet: &Sheet, ask: Ask, rows: &[String]) -> Result<Dialog, &'static str> {
    let mut node = root.child(ask.template()).and_then(|t| t.children.first()).ok_or("no such dialog")?.clone();
    if ask == (Ask::Message { answer: false }) {
        drop_true(&mut node, sheet);
    }
    let typed = !matches!(ask, Ask::Message { .. });
    if typed {
        input_place(&node, ask).ok_or("no place for what is typed")?;
    }
    let label = match text_place(&node, sheet) {
        Some(l) => l,
        None if typed => {
            let input = input_place(&node, ask);
            return Ok(Dialog { node, rows: vec![], focus: input.clone(), input });
        }
        None => return Err("no place for psboot's text"),
    };
    let one = [String::new()];
    let rows = if rows.is_empty() { &one[..] } else { &rows[..rows.len().min(ROWS_MAX)] };
    let (&at, up) = label.split_last().ok_or("no place for psboot's text")?;
    let parent = node.at_mut(up).ok_or("no place for psboot's text")?;
    let dir = Direction::of(sheet, parent);
    if rows.len() > 1 && dir.horizontal() {
        return Err("its text cannot take more than one row");
    }
    let mut copy = parent.children[at].clone();
    copy.props.retain(|p| p.0 != "id");
    // An empty row is a space: BURG leaves a widget of no width out of the flow.
    let row = |n: &mut Node, t: &str| n.set("text", if t.is_empty() { " " } else { t });
    row(&mut parent.children[at], rows.first().map_or("", String::as_str));
    for (k, t) in rows.iter().enumerate().skip(1) {
        let mut n = copy.clone();
        row(&mut n, t);
        let to = if dir.reverse() { at } else { at + k };
        parent.children.insert(to, n);
    }
    let n = rows.len();
    let rows = (0..n)
        .map(|k| {
            let mut p = up.to_vec();
            p.push(if dir.reverse() { at + n - 1 - k } else { at + k });
            p
        })
        .collect();
    let input = input_place(&node, ask);
    let command = |n: &Node| !n.hidden && sheet.get(n, "command").is_some();
    let focus = input.clone().or_else(|| first(&node, &command, &|n: &Node| n.hidden));
    Ok(Dialog { node, rows, input, focus })
}

/// Leaves out the nodes below `n` whose `command` is `true`.
fn drop_true(n: &mut Node, sheet: &Sheet) {
    n.children.retain(|c| sheet.get(c, "command").map(str::trim) != Some("true"));
    for c in &mut n.children {
        drop_true(c, sheet);
    }
}

/// `text`'s lines broken into rows no wider than `max` by `width`, between words where it can, inside a word
/// wider than a row; at most `most` rows, the last ending in `…` when there is more.
pub fn wrap(text: &str, max: u32, most: usize, width: &dyn Fn(&str) -> u32) -> Vec<String> {
    let mut rows: Vec<String> = vec![];
    'all: for line in text.lines() {
        let mut row = String::new();
        for word in line.split_whitespace() {
            let with = if row.is_empty() { word.to_string() } else { format!("{row} {word}") };
            if width(&with) <= max {
                row = with;
                continue;
            }
            if !row.is_empty() {
                rows.push(std::mem::take(&mut row));
            }
            for c in word.chars() {
                row.push(c);
                if row.chars().count() > 1 && width(&row) > max {
                    row.pop();
                    rows.push(std::mem::replace(&mut row, c.to_string()));
                }
                if rows.len() > most {
                    break 'all;
                }
            }
        }
        rows.push(row);
        if rows.len() > most {
            break;
        }
    }
    if rows.len() > most {
        rows.truncate(most);
        if let Some(last) = rows.last_mut() {
            while !last.is_empty() && width(&format!("{last}…")) > max {
                last.pop();
            }
            last.push('…');
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::node::parse_str;
    use std::path::Path;

    fn root(t: &str) -> Node {
        parse_str(Path::new("/themes"), t).0
    }

    fn rows(t: &[&str]) -> Vec<String> {
        t.iter().map(|s| s.to_string()).collect()
    }

    /// A message theme as the stock ones write it: the `text` parameter names an empty text, an OK button after it.
    const MESSAGE: &str = "dialog_message { panel { parameters = \"text=text.text\" class = dialog
        text { } panel { class = button command = true text { text = OK } } } }";

    #[test]
    fn the_text_parameter_names_the_place_of_the_message() {
        let r = root(MESSAGE);
        let d = build(&r, &Sheet::new(&r), Ask::Message { answer: true }, &rows(&["Boot it?"])).unwrap();
        assert_eq!(d.rows, [vec![0]]);
        assert_eq!(d.node.at(&[0]).unwrap().prop("text"), Some("Boot it?"));
        // BURG focuses the first node with a command: the OK button.
        assert_eq!((d.focus, d.input), (Some(vec![1]), None));
    }

    #[test]
    fn more_rows_are_copies_of_the_text_after_it() {
        let r = root(MESSAGE);
        let d = build(&r, &Sheet::new(&r), Ask::Message { answer: true }, &rows(&["a", "", "b"])).unwrap();
        assert_eq!(d.rows, [vec![0], vec![1], vec![2]]);
        let texts: Vec<_> = d.node.children.iter().map(|c| c.prop("text")).collect();
        // An empty row is a space, which has a width, so that layout keeps its place.
        assert_eq!(texts, [Some("a"), Some(" "), Some("b"), None]);
        assert_eq!(d.focus, Some(vec![3]));
        // Upward, the first row is the last child, and ids stay on the first only.
        let r = root("dialog_message { panel { direction = bottom_to_top panel { command = true } text { id = t } } }");
        let d = build(&r, &Sheet::new(&r), Ask::Message { answer: true }, &rows(&["a", "b", "c"])).unwrap();
        assert_eq!(d.rows, [vec![3], vec![2], vec![1]]);
        let texts: Vec<_> = d.rows.iter().map(|p| d.node.at(p).unwrap().prop("text")).collect();
        assert_eq!(texts, [Some("a"), Some("b"), Some("c")]);
        assert_eq!(d.node.find_id("t"), Some(vec![3]));
        // Across, one row fits and more do not.
        let r = root("dialog_message { panel { direction = left_to_right text { } } }");
        assert!(build(&r, &Sheet::new(&r), Ask::Message { answer: true }, &rows(&["a"])).is_ok());
        let e = build(&r, &Sheet::new(&r), Ask::Message { answer: true }, &rows(&["a", "b"]));
        assert_eq!(e.err(), Some("its text cannot take more than one row"));
        // No more than ROWS_MAX.
        let many: Vec<String> = (0..99).map(|i| i.to_string()).collect();
        let r = root(MESSAGE);
        let d = build(&r, &Sheet::new(&r), Ask::Message { answer: false }, &many).unwrap();
        assert_eq!(d.rows.len(), ROWS_MAX);
    }

    #[test]
    fn a_message_without_an_answer_has_no_ok_button() {
        let r = root(MESSAGE);
        let d = build(&r, &Sheet::new(&r), Ask::Message { answer: false }, &rows(&["Starting"])).unwrap();
        assert_eq!(d.node.children.len(), 1);
        assert_eq!(d.focus, None);
    }

    /// Without a `text` parameter for it, the first text widget with no text that is not inside a button; one
    /// with text, a button's label, or none at all is no place.
    #[test]
    fn the_text_place_without_a_parameter() {
        let r = root(
            "class { title { text = Title } }
             dialog_message { panel { text { class = title } panel { command = true text { } } panel { text { } } } }",
        );
        let d = build(&r, &Sheet::new(&r), Ask::Message { answer: true }, &rows(&["x"])).unwrap();
        assert_eq!(d.rows, [vec![2, 0]]);
        let r = root("dialog_message { panel { text { text = Hello } panel { command = true text { } } } }");
        let e = build(&r, &Sheet::new(&r), Ask::Message { answer: true }, &rows(&["x"]));
        assert_eq!(e.err(), Some("no place for psboot's text"));
        let r = root("dialog_line { } screen { }");
        assert_eq!(build(&r, &Sheet::new(&r), Ask::Line, &rows(&["x"])).err(), Some("no such dialog"));
    }

    /// The stock themes' line and editor dialogs: the `text` parameter names the edit, which shows what is typed;
    /// psboot's label needs a text widget of its own.
    #[test]
    fn the_edit_of_a_line_dialog() {
        // Only the edit and no text place: no rows, psboot's text goes by the dialog.
        let r = root("dialog_line { panel { parameters = \"text=edit.text\" edit { lines = 1 max_lines = 1 } } }");
        let d = build(&r, &Sheet::new(&r), Ask::Line, &rows(&["SSID"])).unwrap();
        assert!(d.rows.is_empty());
        assert_eq!((d.input, d.focus), (Some(vec![0]), Some(vec![0])));
        let r = root("dialog_password { panel { password { } } }");
        assert!(build(&r, &Sheet::new(&r), Ask::Secret, &rows(&["Disk"])).unwrap().rows.is_empty());
        let r = root("dialog_line { panel { text { text = Fixed } } }");
        assert_eq!(build(&r, &Sheet::new(&r), Ask::Line, &rows(&["x"])).err(), Some("no place for what is typed"));
        let r = root(
            "dialog_line { panel { parameters = \"text=box.edit.text\" text { } edit { id = other }
               panel { id = box edit { } } } }",
        );
        let d = build(&r, &Sheet::new(&r), Ask::Line, &rows(&["SSID", "", "b"])).unwrap();
        assert_eq!(d.input, Some(vec![4, 0]));
        assert_eq!(d.focus, d.input);
        let r = root("dialog_edit { panel { text { } panel { edit { lines = 10 } } } }");
        let d = build(&r, &Sheet::new(&r), Ask::Lines, &rows(&["Fedora"])).unwrap();
        assert_eq!(d.input, Some(vec![1, 0]));
        let r = root("dialog_edit { panel { text { } password { } } }");
        assert_eq!(build(&r, &Sheet::new(&r), Ask::Lines, &rows(&["x"])).err(), Some("no place for what is typed"));
    }

    /// A passphrase goes to the password widget: the `password` parameter's, else `__pass__`, else the first; the
    /// user's edit stays empty.
    #[test]
    fn the_password_of_a_password_dialog() {
        let t = "dialog_password { panel { parameters = \"username=__user__.text:password=__pass__.text\"
            text { } edit { id = __user__ } password { } password { id = __pass__ } } }";
        let r = root(t);
        let d = build(&r, &Sheet::new(&r), Ask::Secret, &rows(&["Disk"])).unwrap();
        assert_eq!(d.input, Some(vec![3]));
        assert_eq!(d.node.at(&[1]).unwrap().prop("text"), None);
        let r = root("dialog_password { panel { text { } password { } password { id = __pass__ } } }");
        assert_eq!(build(&r, &Sheet::new(&r), Ask::Secret, &rows(&["Disk"])).unwrap().input, Some(vec![2]));
        let r = root("dialog_password { panel { text { } edit { id = __pass__ } password { } } }");
        assert_eq!(build(&r, &Sheet::new(&r), Ask::Secret, &rows(&["Disk"])).unwrap().input, Some(vec![2]));
    }

    #[test]
    fn rows_wrap_between_words_and_inside_long_ones() {
        let w = |s: &str| s.chars().count() as u32 * 10;
        assert_eq!(wrap("one two three", 80, 9, &w), ["one two", "three"]);
        assert_eq!(wrap("a\n\nb", 80, 9, &w), ["a", "", "b"]);
        assert_eq!(wrap(&"x".repeat(20), 80, 9, &w), ["xxxxxxxx", "xxxxxxxx", "xxxx"]);
        assert_eq!(wrap("one two three four", 80, 2, &w), ["one two", "three…"]);
        assert_eq!(wrap(&"x".repeat(99), 30, 2, &w), ["xxx", "xx…"]);
        assert!(wrap("", 80, 9, &w).is_empty());
        // Too narrow for one character: one a row all the same.
        assert_eq!(wrap("ab", 5, 9, &w), ["a", "b"]);
    }
}
