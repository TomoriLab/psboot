//! psboot's run-time data on a native tree's nodes: the states that `key@state` values follow, a `when` that
//! leaves a node out, and the part a bound progress widget shows. BURG trees never have any of it.
use super::native::var_name;
use super::node::Node;

/// The pointer is over it.
pub const HOVER: u8 = 1;
/// The keyboard's focus is on it, away from the items (a theme's button reached by its anchors).
pub const FOCUS: u8 = 2;
/// Held down. psboot's boot menu has nothing held; the on-screen keyboard's Shift is (step 7).
pub const PRESSED: u8 = 4;
/// Not connected: a grey corner tool.
pub const OFF: u8 = 8;
/// Not to be trusted: an entry with the warning mark.
pub const WARN: u8 = 16;
/// Cannot be used. Nothing in psboot is so today.
pub const DISABLED: u8 = 32;

/// The states a value may name after `@`, first the one that wins. `selected` is BURG's SELECTED flag.
const ORDER: [(&str, u8); 7] = [
    ("disabled", DISABLED),
    ("off", OFF),
    ("pressed", PRESSED),
    ("focus", FOCUS),
    ("selected", 0),
    ("hover", HOVER),
    ("warn", WARN),
];

/// What psboot sets on a node of a native tree for one picture.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Run {
    /// [`HOVER`], [`FOCUS`] and the others.
    pub states: u8,
    /// Its `when` does not hold: it is no widget, takes no room and is not drawn.
    pub dropped: bool,
    /// What a progress widget bound to something else than the countdown shows, of 1.
    pub part: Option<f32>,
    /// Seconds since a moving bar began, for a progress widget that shows it moving.
    pub clock: Option<f32>,
}

/// The states `node` is in, first the one that wins.
pub fn held(node: &Node) -> impl Iterator<Item = &'static str> + '_ {
    ORDER.iter().filter(|(_, bit)| if *bit == 0 { node.selected } else { node.run.states & bit != 0 }).map(|s| s.0)
}

/// `bits` added to the states of `node` and its subtree.
pub fn add(node: &mut Node, bits: u8) {
    node.run.states |= bits;
    for c in &mut node.children {
        add(c, bits);
    }
}

/// The flags a `when` may name. Outside an item, `item.*` is false.
pub const FLAGS: &[&str] = &[
    "item.warn",
    "item.selected",
    "menu.back",
    "countdown",
    "bar",
    "bar.moving",
    "caps",
    "osk",
    "pad",
    "notes",
    "tools",
    "picked.rows",
    "secret",
    "answer",
    "ask.warn",
    "ask.text",
];

/// psboot's values a `when` may compare as `name=value`, as it compares a variable.
pub const VALUES: &[&str] = &["detail.rows"];

/// The most terms a `when` is read for; the rest are left out.
pub const TERMS_MAX: usize = 16;

/// Whether a `when` holds: terms split by `|`, any of them true; a term is a flag of [`FLAGS`] that `flag` says
/// is set, `name=value` for a value of [`VALUES`] that `value` gives or else for the root's `vars`, either after
/// `!` for its opposite. A name that is neither is false and given to `unknown`.
pub fn holds(
    when: &str,
    flag: &dyn Fn(&str) -> bool,
    value: &dyn Fn(&str) -> String,
    vars: Option<&Node>,
    unknown: &mut dyn FnMut(&str),
) -> bool {
    if when.trim().is_empty() {
        return true;
    }
    when.split('|').take(TERMS_MAX).any(|t| {
        let t = t.trim();
        let (not, t) = match t.strip_prefix('!') {
            Some(rest) => (true, rest.trim()),
            None => (false, t),
        };
        let is = match t.split_once('=') {
            Some((name, v)) if VALUES.contains(&name.trim()) => value(name.trim()) == v.trim(),
            Some((name, value)) if var_name(name.trim()) => {
                vars.and_then(|v| v.prop(name.trim())).unwrap_or("") == value.trim()
            }
            None if FLAGS.contains(&t) => flag(t),
            _ => {
                unknown(t);
                false
            }
        };
        is != not
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn when(w: &str) -> (bool, Vec<String>) {
        let mut vars = Node::named("vars");
        vars.set("show_title", "yes");
        vars.set("style", "tile");
        let mut bad = vec![];
        let on = |f: &str| matches!(f, "countdown" | "item.warn");
        let value = |v: &str| if v == "detail.rows" { "2".to_string() } else { "x".to_string() };
        (holds(w, &on, &value, Some(&vars), &mut |n| bad.push(n.to_string())), bad)
    }

    #[test]
    fn a_when_reads_flags_values_variables_and_or() {
        assert!(when("countdown").0 && when("").0 && when(" item.warn ").0);
        assert!(when("detail.rows=2").0 && !when("detail.rows=0").0 && when("!detail.rows=1").0);
        assert!(!when("bar").0 && when("!bar").0 && !when("!countdown").0);
        assert!(when("show_title=yes").0 && !when("show_title=no").0 && when("!style=ring").0);
        assert!(when("bar|style=tile").0 && when("menu.back|show_title=yes").0 && !when("bar|pad").0);
        // A variable not defined is empty.
        assert!(when("nothing=").0 && !when("nothing=x").0);
    }

    #[test]
    fn an_unknown_name_is_false_and_told() {
        assert_eq!(when("bar.secret|countdown"), (true, vec!["bar.secret".to_string()]));
        assert_eq!(when("rm -rf"), (false, vec!["rm -rf".to_string()]));
        assert_eq!(when("bad name=1").1, ["bad name=1"]);
        // Past the cap, terms are not read.
        let many = format!("{}countdown", "bar|".repeat(TERMS_MAX));
        assert!(!when(&many).0);
    }

    #[test]
    fn states_go_by_precedence() {
        let mut n = Node::named("text");
        n.selected = true;
        add(&mut n, HOVER | OFF | WARN);
        assert_eq!(held(&n).collect::<Vec<_>>(), ["off", "selected", "hover", "warn"]);
        n.selected = false;
        n.run.states = FOCUS;
        assert_eq!(held(&n).collect::<Vec<_>>(), ["focus"]);
    }
}
