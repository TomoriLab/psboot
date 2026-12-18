//! psboot's native dialect of the theme tree: the built-in files under `@default/`, and the variables that
//! `vars` nodes and `theme.toml` define and `${name}` uses in the tree's values.
use super::node::{self, BUILTIN, Node};
use std::path::{Path, PathBuf};

/// The built-in files, readable as `@default/<name>`.
const FILES: &[(&str, &str)] = &[("theme.ui", include_str!("../../themes/default/theme.ui"))];

/// The built-in tree's entry file.
pub const ENTRY: &str = "theme.ui";

/// The most variables, the longest value a variable or a `${}` gives, the longest variable name.
pub const VARS_MAX: usize = 256;
pub const VALUE_MAX: usize = 4096;
pub const NAME_MAX: usize = 64;

/// The text of built-in file `name`.
pub fn builtin(name: &str) -> Option<&'static str> {
    FILES.iter().find(|f| f.0 == name).map(|f| f.1)
}

/// Whether `name` can name a variable: letters, digits and `_`, not too long.
pub fn var_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= NAME_MAX && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// A native theme's tree: the built-in files, then `tree` (relative to `themes_root`) when given, then the
/// variables resolved with `overrides` (theme.toml's, in order, last wins) and put into the values. Returns the
/// root and what was refused, cut or undefined.
pub fn load(themes_root: &Path, tree: Option<&Path>, overrides: &[(String, String)]) -> (Node, Vec<String>) {
    let mut files = vec![Path::new(BUILTIN).join(ENTRY)];
    files.extend(tree.map(PathBuf::from));
    let (mut root, mut warnings) = node::load_in(themes_root, &files, true);
    resolve(&mut root, overrides, &mut warnings);
    (root, warnings)
}

fn warn(warnings: &mut Vec<String>, w: String) {
    if warnings.len() < 100 && !warnings.contains(&w) {
        warnings.push(w);
    }
}

/// Resolves the root's `vars` with `overrides` in place, then replaces `${name}` in every other value of the
/// tree. Each variable's value may use the variables before it; an override keeps the place of the variable it
/// replaces, and a new one comes after the tree's. A `vars` node holds the resolved values afterwards.
pub fn resolve(root: &mut Node, overrides: &[(String, String)], warnings: &mut Vec<String>) {
    let mut defs: Vec<(String, String)> = vec![];
    let own = root.child("vars").map(|v| v.props.clone()).unwrap_or_default();
    for (k, v) in own.into_iter().chain(overrides.iter().cloned()) {
        if !var_name(&k) {
            warn(warnings, format!("vars: {}: not a variable name", cut(&k)));
            continue;
        }
        let full = defs.len() >= VARS_MAX;
        match defs.iter_mut().find(|d| d.0 == k) {
            Some(d) => d.1 = v,
            None if full => warn(warnings, "vars: too many variables".into()),
            None => defs.push((k, v)),
        }
    }
    let mut done: Vec<(String, String)> = Vec::with_capacity(defs.len());
    for (k, v) in defs {
        let v = subst(&v, &done, warnings);
        done.push((k, v));
    }
    for c in &mut root.children {
        if c.name != "vars" {
            subst_all(c, &done, warnings);
        }
    }
    for p in &mut root.props {
        if p.1.contains("${") {
            p.1 = subst(&p.1, &done, warnings);
        }
    }
    if done.is_empty() {
        return;
    }
    match root.children.iter_mut().find(|c| c.name == "vars") {
        Some(n) => n.props = done,
        None => root.children.push(Node { name: "vars".into(), props: done, ..Node::default() }),
    }
}

fn subst_all(n: &mut Node, vars: &[(String, String)], warnings: &mut Vec<String>) {
    for p in &mut n.props {
        if p.1.contains("${") {
            p.1 = subst(&p.1, vars, warnings);
        }
    }
    for c in &mut n.children {
        subst_all(c, vars, warnings);
    }
}

fn cut(s: &str) -> String {
    s.chars().take(NAME_MAX).collect()
}

/// `value` with each `${name}` replaced by its variable's value: by nothing, with a warning, when it is not
/// defined; left as it is when no name follows. The result is cut at [`VALUE_MAX`] bytes.
pub fn subst(value: &str, vars: &[(String, String)], warnings: &mut Vec<String>) -> String {
    let mut out = String::new();
    let mut rest = value;
    while let Some(i) = rest.find("${") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        let name = after.find('}').map(|e| &after[..e]).filter(|n| var_name(n));
        match name {
            Some(name) => {
                match vars.iter().find(|v| v.0 == name) {
                    Some(v) => out.push_str(&v.1),
                    None => warn(warnings, format!("undefined variable {name}")),
                }
                rest = &after[name.len() + 1..];
            }
            None => {
                out.push_str("${");
                rest = after;
            }
        }
        if out.len() > VALUE_MAX {
            break;
        }
    }
    if out.len() <= VALUE_MAX {
        out.push_str(rest);
    }
    if out.len() > VALUE_MAX {
        let mut end = VALUE_MAX;
        while !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
        warn(warnings, format!("a value longer than {VALUE_MAX} bytes was cut"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::node::tests::{put, scratch};

    fn vars(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    fn resolved(text: &str, over: &[(&str, &str)]) -> (Node, Vec<String>) {
        let (mut root, mut w) = node::parse_str_in(Path::new("/themes"), text, true);
        resolve(&mut root, &vars(over), &mut w);
        (root, w)
    }

    #[test]
    fn the_built_in_tree_reads_without_warnings_and_names_every_variable() {
        let (root, w) = load(Path::new("/nowhere"), None, &[]);
        assert!(w.is_empty(), "{w:?}");
        let v = root.child("vars").unwrap();
        for k in [
            "bg_top",
            "bg_bottom",
            "bg_vignette",
            "bg_image",
            "text",
            "dim",
            "selection",
            "selection_alpha",
            "selection_style",
            "icon_size",
            "show_title",
            "font",
        ] {
            assert!(v.prop(k).is_some(), "{k}");
        }
    }

    #[test]
    fn variables_go_into_values() {
        let t = r##"vars { a = "#102030" b = "alpha(${a}, 0.5)" }
            screen { x = "${b}" y = "${a}-${a}" z = "$${a}" w = "${a" }
            scale = "${s}""##;
        let (root, w) = resolved(t, &[("s", "1.5")]);
        assert!(w.is_empty(), "{w:?}");
        let s = root.child("screen").unwrap();
        assert_eq!(s.prop("x"), Some("alpha(#102030, 0.5)"));
        assert_eq!(s.prop("y"), Some("#102030-#102030"));
        // `$$` is the file's directory, read first.
        assert_eq!(s.prop("z"), Some("/themes{a}"));
        assert_eq!(s.prop("w"), Some("${a"));
        assert_eq!(root.prop("scale"), Some("1.5"));
        assert_eq!(root.child("vars").unwrap().prop("b"), Some("alpha(#102030, 0.5)"));
    }

    #[test]
    fn later_definitions_win_and_a_value_sees_only_those_before_it() {
        let t = r#"vars { a = "1" b = "${a}" c = "${d}" d = "4" e = "${e}" }
            vars { a = "2" } screen { x = "${a}${b}${c}${d}${e}" }"#;
        let (root, w) = resolved(t, &[("a", "3"), ("f", "${b}")]);
        // A plain `vars` at the root merges; theme.toml's value replaces the tree's in its place.
        let v = root.child("vars").unwrap();
        assert_eq!(v.props.iter().map(|p| p.0.as_str()).collect::<Vec<_>>(), ["a", "b", "c", "d", "e", "f"]);
        assert_eq!(root.child("screen").unwrap().prop("x"), Some("334"));
        assert_eq!(v.prop("f"), Some("3"));
        assert_eq!(w, ["undefined variable d", "undefined variable e"]);
    }

    #[test]
    fn an_undefined_variable_is_empty_and_told_once() {
        let (root, w) = resolved("screen { x = \"a${none}b\" y = \"${none}\" }", &[]);
        assert_eq!(root.child("screen").unwrap().prop("x"), Some("ab"));
        assert_eq!(w, ["undefined variable none"]);
    }

    #[test]
    fn bad_names_and_too_many_variables_are_refused() {
        let many: String = (0..VARS_MAX + 5).map(|i| format!("v{i} = \"{i}\" ")).collect();
        let (root, w) = resolved(&format!("vars {{ {many} }} screen {{ x = \"${{v3}}\" }}"), &[("bad name", "x")]);
        assert_eq!(root.child("vars").unwrap().props.len(), VARS_MAX);
        assert_eq!(root.child("screen").unwrap().prop("x"), Some("3"));
        assert!(w.contains(&"vars: too many variables".to_string()));
        assert!(w.iter().any(|w| w.contains("not a variable name")));
    }

    #[test]
    fn expansion_is_bounded() {
        let mut t = String::from("vars { a0 = \"xxxxxxxxxxxxxxxx\" ");
        for i in 1..40 {
            t.push_str(&format!("a{i} = \"${{a{0}}}${{a{0}}}\" ", i - 1));
        }
        t.push_str("} screen { x = \"${a39}${a39}\" }");
        let (root, w) = resolved(&t, &[]);
        let v = root.child("vars").unwrap();
        assert!(v.props.iter().all(|p| p.1.len() <= VALUE_MAX));
        assert_eq!(root.child("screen").unwrap().prop("x").unwrap().len(), VALUE_MAX);
        assert!(w.iter().any(|w| w.contains("was cut")));
        let wide = format!("é{}", "${a}".repeat(VALUE_MAX));
        let out = subst(&wide, &vars(&[("a", "é")]), &mut vec![]);
        assert!(out.len() <= VALUE_MAX && out.chars().all(|c| c == 'é'));
    }

    #[test]
    fn a_native_theme_includes_the_built_in_files_by_their_root() {
        let r = scratch("native-load");
        put(&r, "mine/theme.ui", "include \"@default/theme.ui\"\ninclude \"part.ui\"\nscreen { c = \"${text}\" }");
        put(&r, "mine/part.ui", "+vars { text = \"#000\" }");
        let (root, w) = load(&r, Some(Path::new("mine/theme.ui")), &vars(&[("dim", "#111")]));
        assert!(w.is_empty(), "{w:?}");
        let v = root.child("vars").unwrap();
        assert_eq!((v.prop("text"), v.prop("dim"), v.prop("icon_size")), (Some("#000"), Some("#111"), Some("156")));
        assert_eq!(root.child("screen").unwrap().prop("c"), Some("#000"));
        // The built-in files cannot be left with `..`, nor reached as a theme's own directory.
        for bad in ["@default/../mine/part.ui", "@default/../../x", "@default/", "@default/none.ui"] {
            put(&r, "mine/theme.ui", &format!("include \"{bad}\"\nok {{ }}"));
            let (root, w) = load(&r, Some(Path::new("mine/theme.ui")), &[]);
            assert_eq!(w.len(), 1, "{bad}: {w:?}");
            assert!(root.child("ok").is_some());
        }
        put(&r, "mine/theme.ui", "include \"../@default/theme.ui\"\nscreen { }");
        put(&r, "@default/theme.ui", "leak { }");
        let (root, _) = load(&r, Some(Path::new("mine/theme.ui")), &[]);
        assert!(root.child("leak").is_none());
    }
}
