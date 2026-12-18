//! BURG's theme tree (lib/uitree.c): the tokenizer, the statements, the node methods and `include`, with the
//! files confined below the themes root.
use super::layout::Laid;
use super::state::Run;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

/// The largest theme text file read.
pub const FILE_MAX: u64 = 1 << 20;
/// Files included in files included in ... at most.
pub const INCLUDE_DEPTH: usize = 16;
/// Nodes created in one load at most.
pub const NODES_MAX: usize = 20_000;
/// Nodes inside nodes inside ... at most, counted from the root.
pub const TREE_DEPTH: usize = 64;
/// Files read in one load at most, includes counted.
pub const FILES_MAX: usize = 1024;
/// Bytes read in one load at most.
pub const BYTES_MAX: u64 = 16 << 20;
/// Different properties on one node at most; more would make each assignment slow.
pub const PROPS_MAX: usize = 512;

/// One node of the tree. `selected`, `hidden`, `scroll` and `laid` are run-time state that the parser leaves at
/// their defaults: the menu sets the first three and `layout` fills `laid`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Node {
    pub name: String,
    /// The properties in the order they were first set.
    pub props: Vec<(String, String)>,
    pub children: Vec<Node>,
    /// BURG's SELECTED flag: the `normal:selected` values use their second half.
    pub selected: bool,
    /// BURG's HIDDEN flag: the node and its subtree are not drawn.
    pub hidden: bool,
    /// How far the flowing children are shifted along the main axis, in theme pixels (`grub_widget_scroll`).
    pub scroll: i32,
    pub laid: Laid,
    /// psboot's states, `when` and bound part on a native tree's node.
    pub run: Run,
}

impl Node {
    pub fn named(name: &str) -> Node {
        Node { name: name.into(), ..Node::default() }
    }

    /// The first direct child called `name`.
    pub fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }

    pub fn prop(&self, key: &str) -> Option<&str> {
        self.props.iter().find(|p| p.0 == key).map(|p| p.1.as_str())
    }

    /// Sets `key`, in place when it is there.
    pub fn set(&mut self, key: &str, value: &str) {
        match self.props.iter_mut().find(|p| p.0 == key) {
            Some(p) => p.1 = value.into(),
            None => self.props.push((key.into(), value.into())),
        }
    }

    /// The child indices from this node to the first node, in pre-order, whose `id` is `id`.
    pub fn find_id(&self, id: &str) -> Option<Vec<usize>> {
        if self.prop("id") == Some(id) {
            return Some(vec![]);
        }
        self.children.iter().enumerate().find_map(|(i, c)| {
            c.find_id(id).map(|mut p| {
                p.insert(0, i);
                p
            })
        })
    }

    pub fn at(&self, path: &[usize]) -> Option<&Node> {
        path.iter().try_fold(self, |n, &i| n.children.get(i))
    }

    pub fn at_mut(&mut self, path: &[usize]) -> Option<&mut Node> {
        path.iter().try_fold(self, |n, &i| n.children.get_mut(i))
    }

    /// This node and all below it.
    #[cfg(test)]
    pub fn count(&self) -> usize {
        1 + self.children.iter().map(Node::count).sum::<usize>()
    }

    /// 1 for a node without children.
    #[cfg(test)]
    pub fn depth(&self) -> usize {
        1 + self.children.iter().map(Node::depth).max().unwrap_or(0)
    }

    /// The node and its subtree with every run-time flag set or cleared.
    pub fn flag_all(&mut self, selected: bool) {
        self.selected = selected;
        for c in &mut self.children {
            c.flag_all(selected);
        }
    }
}

#[derive(Debug, PartialEq)]
enum Tok {
    Str(String),
    Eq,
    Open,
    Close,
}

fn space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0b' | '\x0c')
}

/// `read_token`. `dir` replaces `$$` inside quotes.
struct Lexer<'a> {
    it: std::iter::Peekable<std::str::Chars<'a>>,
    dir: &'a str,
}

impl Lexer<'_> {
    fn comment(&mut self) {
        for c in self.it.by_ref() {
            if c == '\n' {
                break;
            }
        }
    }

    fn next(&mut self) -> Option<Tok> {
        loop {
            match *self.it.peek()? {
                c if space(c) || c == '\r' => {
                    self.it.next();
                }
                '#' => self.comment(),
                _ => break,
            }
        }
        let tok = match *self.it.peek()? {
            '=' => Tok::Eq,
            '{' => Tok::Open,
            '}' => Tok::Close,
            _ => return Some(Tok::Str(self.string())),
        };
        self.it.next();
        Some(tok)
    }

    fn string(&mut self) -> String {
        let mut s = String::new();
        let mut quoted = false;
        while let Some(&c) = self.it.peek() {
            if c == '\r' {
                self.it.next();
                continue;
            }
            if quoted {
                self.it.next();
                match c {
                    '"' => quoted = false,
                    '\\' => match self.it.next() {
                        Some('n') => s.push('\n'),
                        Some('\r') | None => {}
                        Some(x) => s.push(x),
                    },
                    '$' if self.it.peek() == Some(&'$') => {
                        self.it.next();
                        s.push_str(self.dir);
                    }
                    c => s.push(c),
                }
                continue;
            }
            match c {
                '"' => {
                    self.it.next();
                    quoted = true;
                }
                '=' | '{' | '}' => break,
                c if space(c) => break,
                // As BURG: `#` starts a comment also in the middle of a token.
                '#' => {
                    self.comment();
                    break;
                }
                c => {
                    self.it.next();
                    s.push(c);
                }
            }
        }
        s
    }
}

/// How a parse of one file ended.
#[derive(PartialEq)]
enum End {
    /// The `}` of the node being read.
    Closed,
    /// The end of the text.
    Eof,
    /// An unexpected token, a `}` at the file's top, or a cap.
    Stop,
}

struct Loader {
    root: PathBuf,
    warnings: Vec<String>,
    nodes: usize,
    files: usize,
    bytes: u64,
    /// A cap for the whole load was reached: nothing more is read.
    full: bool,
    /// Native: `@default/` names the built-in files, and the root's `vars` always merges.
    native: bool,
}

/// The virtual directory of the built-in files in a native tree.
pub const BUILTIN: &str = "@default";

/// Whether `rel` lies in the built-in files' virtual directory.
fn builtin_rel(rel: &Path) -> bool {
    rel.components().next() == Some(Component::Normal(BUILTIN.as_ref()))
}

/// `name` from `base` inside the built-in files: `@default/x` from anywhere, else relative to a built-in `base`;
/// lexically, never leaving `@default/`.
fn builtin_below(base: &Path, name: &str) -> Result<PathBuf, String> {
    let start = if name.starts_with("@default/") { PathBuf::new() } else { base.to_path_buf() };
    let mut out = start;
    for c in Path::new(name).components() {
        match c {
            Component::Normal(n) => out.push(n),
            Component::CurDir => {}
            Component::ParentDir if out.components().count() > 1 => {
                out.pop();
            }
            _ => return Err(format!("{name}: outside {BUILTIN}/")),
        }
    }
    if !builtin_rel(&out) || out.components().count() < 2 {
        return Err(format!("{name}: outside {BUILTIN}/"));
    }
    Ok(out)
}

/// `name` from `base` (both relative to `root`), lexically, without leaving `root`. An absolute `name` must lie
/// below `root`; `$$` gives such names. A device name like `(hd0,1)/x` is refused.
pub fn below(root: &Path, base: &Path, name: &str) -> Result<PathBuf, String> {
    let p = Path::new(name);
    let (start, rest) = if p.is_absolute() {
        match p.strip_prefix(root) {
            Ok(rest) => (PathBuf::new(), rest),
            Err(_) => return Err(format!("{name}: outside the themes")),
        }
    } else if name.starts_with('(') {
        return Err(format!("{name}: a device path"));
    } else {
        (base.to_path_buf(), p)
    };
    let mut out = start;
    for c in rest.components() {
        match c {
            Component::Normal(n) => out.push(n),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return Err(format!("{name}: outside the themes"));
                }
            }
            Component::RootDir | Component::Prefix(_) => return Err(format!("{name}: outside the themes")),
        }
    }
    if out.as_os_str().is_empty() {
        return Err(format!("{name}: no file"));
    }
    Ok(out)
}

/// `rel` below `root` as a path to open, when no part of it is a link.
pub fn no_links(root: &Path, rel: &Path) -> Result<PathBuf, String> {
    let mut p = root.to_path_buf();
    for c in rel.components() {
        p.push(c);
        match fs::symlink_metadata(&p) {
            Ok(m) if m.file_type().is_symlink() => return Err(format!("{}: a link", rel.display())),
            Ok(_) => {}
            Err(e) => return Err(format!("{}: {e}", rel.display())),
        }
    }
    Ok(p)
}

/// `name` from `base` as a file below `root` that may be opened: lexically below it and not through a link.
pub fn confine(root: &Path, base: &Path, name: &str) -> Result<PathBuf, String> {
    no_links(root, &below(root, base, name)?)
}

impl Loader {
    fn new(root: &Path) -> Loader {
        let root = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf());
        Loader { root, warnings: vec![], nodes: 0, files: 0, bytes: 0, full: false, native: false }
    }

    fn warn(&mut self, w: String) {
        if self.warnings.len() < 100 {
            self.warnings.push(w);
        }
    }

    /// Reads `rel` (relative to the root) into `node`. `quiet`: a missing file is no warning.
    fn file(&mut self, node: &mut Node, rel: &Path, at_root: bool, includes: usize, depth: usize, quiet: bool) {
        if self.full {
            return;
        }
        if includes > INCLUDE_DEPTH {
            return self.warn(format!("{}: included too deep", rel.display()));
        }
        if self.files >= FILES_MAX || self.bytes >= BYTES_MAX {
            self.full = true;
            return self.warn("too many theme files read".into());
        }
        let text = match self.read(rel) {
            Ok(t) => t,
            Err(None) => {
                if !quiet {
                    self.warn(format!("{}: not found", rel.display()));
                }
                return;
            }
            Err(Some(e)) => return self.warn(e),
        };
        let dir = match rel.parent() {
            Some(d) if self.native && builtin_rel(rel) => d.to_path_buf(),
            Some(d) => self.root.join(d),
            None => self.root.clone(),
        };
        let dir = dir.to_string_lossy().into_owned();
        let mut lx = Lexer { it: text.chars().peekable(), dir: &dir };
        let base = rel.parent().unwrap_or(Path::new("")).to_path_buf();
        self.block(node, &mut lx, at_root, true, &base, includes, depth);
    }

    /// The text of `rel`; `Err(None)` when it is not there.
    fn read(&mut self, rel: &Path) -> Result<String, Option<String>> {
        if self.native && builtin_rel(rel) {
            let name = rel.strip_prefix(BUILTIN).unwrap_or(rel);
            let text = super::native::builtin(&name.to_string_lossy()).ok_or(None)?;
            self.files += 1;
            self.bytes += text.len() as u64;
            return Ok(text.to_string());
        }
        let path = match no_links(&self.root, rel) {
            Ok(p) => p,
            Err(_) if fs::symlink_metadata(self.root.join(rel)).is_err() => return Err(None),
            Err(e) => return Err(Some(e)),
        };
        let mut f = File::open(&path).map_err(|e| Some(format!("{}: {e}", rel.display())))?;
        let m = f.metadata().map_err(|e| Some(format!("{}: {e}", rel.display())))?;
        if !m.is_file() {
            return Err(Some(format!("{}: not a file", rel.display())));
        }
        if m.len() > FILE_MAX {
            return Err(Some(format!("{}: larger than 1 MB", rel.display())));
        }
        let mut b = vec![];
        (&mut f).take(FILE_MAX + 1).read_to_end(&mut b).map_err(|e| Some(format!("{}: {e}", rel.display())))?;
        if b.len() as u64 > FILE_MAX {
            return Err(Some(format!("{}: larger than 1 MB", rel.display())));
        }
        self.files += 1;
        self.bytes += b.len() as u64;
        Ok(String::from_utf8_lossy(&b).into_owned())
    }

    /// Statements into `node` up to its `}`. `at_root`: `node` is the tree's root and a plain `name {` replaces;
    /// `top`: `node` is where this file's text starts, so a `}` ends the file.
    #[allow(clippy::too_many_arguments)]
    fn block(
        &mut self,
        node: &mut Node,
        lx: &mut Lexer,
        at_root: bool,
        top: bool,
        base: &Path,
        includes: usize,
        depth: usize,
    ) -> End {
        loop {
            if self.full {
                return End::Stop;
            }
            let Some(t) = lx.next() else { return End::Eof };
            let name = match t {
                Tok::Close if top => return End::Stop,
                Tok::Close => return End::Closed,
                Tok::Eq | Tok::Open => return End::Stop,
                Tok::Str(s) => s,
            };
            match lx.next() {
                Some(Tok::Eq) => match lx.next() {
                    Some(Tok::Str(v)) => {
                        if node.prop(&name).is_none() && node.props.len() >= PROPS_MAX {
                            self.warn(format!("{}: too many properties", node.name));
                            return End::Stop;
                        }
                        node.set(&name, &v);
                    }
                    _ => return End::Stop,
                },
                Some(Tok::Open) => {
                    if depth >= TREE_DEPTH {
                        self.warn(format!("{name}: nested too deep"));
                        return End::Stop;
                    }
                    let Some(i) = self.open(node, &name, at_root) else { return End::Stop };
                    match self.block(&mut node.children[i], lx, false, false, base, includes, depth + 1) {
                        End::Closed => {}
                        end => return end,
                    }
                }
                Some(Tok::Str(f)) if name == "include" || name == "-include" => match self.resolve(base, &f) {
                    Ok(rel) => self.file(node, &rel, at_root, includes + 1, depth, name == "-include"),
                    Err(e) => self.warn(e),
                },
                _ => return End::Stop,
            }
        }
    }

    /// The file an `include` of `name` in a file in `base` reads.
    fn resolve(&self, base: &Path, name: &str) -> Result<PathBuf, String> {
        if self.native && (name.starts_with("@default/") || builtin_rel(base)) {
            return builtin_below(base, name);
        }
        below(&self.root, base, name)
    }

    /// The index of the child that `name {` opens in `node`, by the node methods.
    fn open(&mut self, node: &mut Node, name: &str, at_root: bool) -> Option<usize> {
        enum How {
            Append,
            Merge,
            Replace,
        }
        let (how, bare) = if let Some(b) = name.strip_prefix('+') {
            (How::Merge, b)
        } else if let Some(b) = name.strip_prefix('-') {
            (How::Replace, b)
        } else if at_root && self.native && name == "vars" {
            (How::Merge, name)
        } else if at_root {
            (How::Replace, name)
        } else {
            (How::Append, name)
        };
        let found = match how {
            How::Append => None,
            How::Merge | How::Replace => node.children.iter().position(|c| c.name == bare),
        };
        if let Some(i) = found {
            if let How::Replace = how {
                let c = &mut node.children[i];
                c.props.clear();
                c.children.clear();
            }
            return Some(i);
        }
        if self.nodes >= NODES_MAX {
            self.full = true;
            self.warn("too many theme nodes".into());
            return None;
        }
        self.nodes += 1;
        node.children.push(Node::named(bare));
        Some(node.children.len() - 1)
    }
}

/// Reads `files` (relative to `themes_root`, or absolute below it) in order into one root, as BURG's
/// `load_config`: a missing file is skipped, and a later top-level `name {` replaces an earlier one. Returns the
/// root and what was refused or cut.
pub fn load(themes_root: &Path, files: &[PathBuf]) -> (Node, Vec<String>) {
    load_in(themes_root, files, false)
}

/// [`load`], in the native dialect when `native`: `@default/...` names a built-in file, and the root's `vars`
/// nodes merge.
pub fn load_in(themes_root: &Path, files: &[PathBuf], native: bool) -> (Node, Vec<String>) {
    let mut l = Loader::new(themes_root);
    l.native = native;
    let mut root = Node::default();
    for f in files {
        let rel = match below(&l.root, Path::new(""), &f.to_string_lossy()) {
            Ok(r) => r,
            Err(e) => {
                l.warn(e);
                continue;
            }
        };
        l.file(&mut root, &rel, true, 0, 0, true);
    }
    (root, l.warnings)
}

/// `text` parsed as one file at the root of `themes_root`, with `$$` as that directory. `include`s are read
/// relative to `themes_root`.
#[cfg(test)]
pub fn parse_str(themes_root: &Path, text: &str) -> (Node, Vec<String>) {
    parse_str_in(themes_root, text, false)
}

/// [`parse_str`] in the native dialect when `native`.
#[cfg(test)]
pub fn parse_str_in(themes_root: &Path, text: &str, native: bool) -> (Node, Vec<String>) {
    let mut l = Loader::new(themes_root);
    l.native = native;
    let mut root = Node::default();
    let dir = l.root.to_string_lossy().into_owned();
    let mut lx = Lexer { it: text.chars().peekable(), dir: &dir };
    l.block(&mut root, &mut lx, true, true, Path::new(""), 0, 0);
    (root, l.warnings)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A new empty directory for one test.
    pub(crate) fn scratch(name: &str) -> PathBuf {
        static N: AtomicUsize = AtomicUsize::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("psboot-tree-{}-{name}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    pub(crate) fn put(root: &Path, rel: &str, text: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }

    fn parse(text: &str) -> Node {
        parse_str(Path::new("/themes"), text).0
    }

    fn toks(text: &str) -> Vec<Tok> {
        let mut lx = Lexer { it: text.chars().peekable(), dir: "/d" };
        std::iter::from_fn(|| lx.next()).collect()
    }

    fn s(x: &str) -> Tok {
        Tok::Str(x.into())
    }

    #[test]
    fn whitespace_separates_tokens_and_cr_is_dropped() {
        assert_eq!(toks("a\tb\r\nc  d"), [s("a"), s("b"), s("c"), s("d")]);
        assert_eq!(toks("\"x\r y\""), [s("x y")]);
    }

    #[test]
    fn equals_and_braces_end_a_token() {
        assert_eq!(toks("text{}a=b"), [s("text"), Tok::Open, Tok::Close, s("a"), Tok::Eq, s("b")]);
    }

    #[test]
    fn a_quote_toggles_anywhere_in_a_token() {
        assert_eq!(toks("ab\"c d\"e f"), [s("abc de"), s("f")]);
        assert_eq!(toks("\"a{b}=c#d\""), [s("a{b}=c#d")]);
        assert_eq!(toks("\"\""), [s("")]);
    }

    #[test]
    fn escapes_in_quotes() {
        assert_eq!(toks(r#""a\nb\"c\\d\x""#), [s("a\nb\"c\\dx")]);
        // Outside quotes a backslash is an ordinary character.
        assert_eq!(toks(r"a\nb"), [s(r"a\nb")]);
    }

    #[test]
    fn a_comment_starts_also_in_the_middle_of_a_token() {
        assert_eq!(toks("a#b c\nd"), [s("a"), s("d")]);
        assert_eq!(toks("# x\ny"), [s("y")]);
    }

    #[test]
    fn hash_values_must_be_quoted() {
        let t = parse("x {\n color = #808080\n next = 1\n}");
        // As BURG: `color` takes `next` as its value, then `=` stops the parse.
        assert_eq!(t.children[0].prop("color"), Some("next"));
        assert_eq!(t.children[0].prop("next"), None);
        let t = parse("x { color = \"#808080\" }");
        assert_eq!(t.children[0].prop("color"), Some("#808080"));
    }

    #[test]
    fn dollars_are_replaced_only_inside_quotes() {
        assert_eq!(toks("\"$$/a.png\" $$/b x\"$$\""), [s("/d/a.png"), s("$$/b"), s("x/d")]);
    }

    #[test]
    fn a_property_is_replaced_in_place() {
        let t = parse("n { a = 1 b = 2 a = 3 }");
        assert_eq!(t.children[0].props, [("a".into(), "3".into()), ("b".into(), "2".into())]);
    }

    #[test]
    fn the_parse_stops_at_an_unexpected_token() {
        let t = parse("a = 1\nfoo bar\nb = 2");
        assert_eq!(t.prop("a"), Some("1"));
        assert_eq!(t.prop("b"), None);
        let t = parse("n { x = { } } m { }");
        assert_eq!(t.children.len(), 1);
        assert_eq!(t.children[0].children.len(), 0);
        let t = parse("= a");
        assert!(t.children.is_empty() && t.props.is_empty());
    }

    #[test]
    fn a_closing_brace_at_the_root_stops_the_parse() {
        let t = parse("a { } } b { }");
        assert_eq!(t.children.len(), 1);
        // Metro's `/*menu { ... }*/` gives a node `/*menu`, then `*/` stops the file.
        let t = parse("/*menu { x = 1 }*/\nscreen { }");
        assert_eq!(t.children.len(), 1);
        assert_eq!(t.children[0].name, "/*menu");
    }

    #[test]
    fn a_plain_node_appends_inside_a_node() {
        let t = parse("s { text { } text { } }");
        assert_eq!(t.children[0].children.len(), 2);
    }

    #[test]
    fn a_plain_node_replaces_at_the_root() {
        let t = parse("screen { a = 1 x { } } other { } screen { b = 2 }");
        assert_eq!(t.children.len(), 2);
        assert_eq!(t.children[0].name, "screen");
        assert_eq!(t.children[0].props, [("b".into(), "2".into())]);
        assert!(t.children[0].children.is_empty());
    }

    #[test]
    fn plus_merges_and_creates() {
        let t = parse("class { a { x = 1 } } +class { a { y = 2 } +b { z = 3 } } +class { +b { w = 4 } }");
        let c = &t.children[0];
        assert_eq!(t.children.len(), 1);
        assert_eq!(c.children.len(), 3);
        assert_eq!(c.children[2].name, "b");
        assert_eq!(c.children[2].props.len(), 2);
    }

    #[test]
    fn minus_replaces_and_creates() {
        let t = parse("c { a { x = 1 k { } } -a { y = 2 } -b { z = 3 } }");
        let c = &t.children[0];
        assert_eq!(c.children.len(), 2);
        assert_eq!(c.children[0].props, [("y".into(), "2".into())]);
        assert!(c.children[0].children.is_empty());
        assert_eq!(c.children[1].name, "b");
    }

    #[test]
    fn child_lookup_is_direct_and_first() {
        let t = parse("c { a { n = 1 } a { n = 2 } d { a { } } +a { m = 3 } }");
        let c = &t.children[0];
        assert_eq!(c.children[0].prop("m"), Some("3"));
        assert_eq!(c.children[1].prop("m"), None);
    }

    #[test]
    fn include_is_relative_to_the_file_and_may_go_up() {
        let r = scratch("inc");
        put(&r, "radiance/theme", "include \"menus\"\ninclude \"../icons/hover\"\nscreen { s = 1 }");
        put(&r, "radiance/menus", "about { a = \"$$/x.png\" }");
        put(&r, "icons/hover", "+class { -linux { image = \"$$/g.png:$$/l.png\" } }\n-include \"../custom/none\"");
        let (t, w) = load(&r, &["radiance/theme".into()]);
        assert!(w.is_empty(), "{w:?}");
        let names: Vec<_> = t.children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["about", "class", "screen"]);
        let abs = std::path::absolute(&r).unwrap();
        assert_eq!(t.children[0].prop("a"), Some(abs.join("radiance/x.png").to_str().unwrap()));
        let img = t.children[1].children[0].prop("image").unwrap();
        assert_eq!(img, format!("{0}/g.png:{0}/l.png", abs.join("icons").display()));
    }

    #[test]
    fn include_inside_a_node_appends_there() {
        let r = scratch("innode");
        put(&r, "t/theme", "screen { include \"part\" }\nlast { }");
        put(&r, "t/part", "panel { } panel { } x = 1 } after { }");
        let (t, _) = load(&r, &["t/theme".into()]);
        let sc = &t.children[0];
        assert_eq!(sc.children.len(), 2);
        assert_eq!(sc.prop("x"), Some("1"));
        // The included file's stray `}` ends only that file.
        assert_eq!(t.children[1].name, "last");
    }

    #[test]
    fn include_dollars_names_the_including_directory() {
        let r = scratch("incdollar");
        put(&r, "t/theme", "include \"$$/part\"");
        put(&r, "t/part", "p { }");
        let (t, w) = load(&r, &["t/theme".into()]);
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(t.children[0].name, "p");
    }

    #[test]
    fn a_missing_include_warns_and_a_quiet_one_does_not() {
        let r = scratch("missing");
        put(&r, "t/theme", "include \"none\"\n-include \"none2\"\na { }");
        let (t, w) = load(&r, &["t/theme".into()]);
        assert_eq!(w.len(), 1);
        assert_eq!(t.children.len(), 1);
    }

    #[test]
    fn later_files_replace_top_level_nodes() {
        let r = scratch("later");
        put(&r, "conf.d/10_hotkey", "onkey { f9 = halt }");
        put(&r, "t/theme", "screen { a = 1 }\nonkey { f10 = reboot }");
        put(&r, "custom/theme_t", "screen { b = 1 }");
        let files: Vec<PathBuf> = vec!["conf.d/10_hotkey".into(), "t/theme".into(), "custom/theme_t".into()];
        let (t, _) = load(&r, &files);
        assert_eq!(t.child("onkey").unwrap().props, [("f10".into(), "reboot".into())]);
        assert_eq!(t.child("screen").unwrap().props, [("b".into(), "1".into())]);
    }

    #[test]
    fn an_include_cycle_ends() {
        let r = scratch("cycle");
        put(&r, "t/theme", "include \"theme\"\ninclude \"theme\"\nn { }");
        let (t, w) = load(&r, &["t/theme".into()]);
        assert!(!w.is_empty());
        assert!(t.count() <= NODES_MAX + 1);
    }

    #[test]
    fn an_include_may_not_leave_the_root() {
        let r = scratch("escape");
        fs::create_dir_all(r.join("themes/t")).unwrap();
        put(&r, "secret", "leak { }");
        put(&r, "themes/t/theme", "include \"../../secret\"\ninclude \"/etc/hostname\"\ninclude \"(hd0,1)/x\"\nok { }");
        let (t, w) = load(&r.join("themes"), &["t/theme".into()]);
        assert_eq!(w.len(), 3, "{w:?}");
        assert_eq!(t.children.len(), 1);
        assert_eq!(t.children[0].name, "ok");
        let (t, w) = load(&r.join("themes"), &["../secret".into(), "/etc/hostname".into()]);
        assert!(t.children.is_empty());
        assert_eq!(w.len(), 2);
    }

    #[test]
    fn a_link_is_refused() {
        let r = scratch("link");
        put(&r, "real/part", "leak { }");
        put(&r, "t/theme", "include \"part\"\ninclude \"../d/part\"\nok { }");
        std::os::unix::fs::symlink(r.join("real/part"), r.join("t/part")).unwrap();
        std::os::unix::fs::symlink(r.join("real"), r.join("d")).unwrap();
        let (t, w) = load(&r, &["t/theme".into()]);
        assert_eq!(w.len(), 2, "{w:?}");
        assert_eq!(t.children.len(), 1);
        let (t, _) = load(&r, &["d/part".into()]);
        assert!(t.children.is_empty());
    }

    #[test]
    fn a_file_over_one_megabyte_is_refused() {
        let r = scratch("big");
        let mut big = "a { }\n".to_string();
        big.push_str(&" ".repeat(FILE_MAX as usize));
        put(&r, "t/theme", &big);
        put(&r, "t/ok", &format!("a {{ }}{}", " ".repeat(FILE_MAX as usize - 5)));
        let (t, w) = load(&r, &["t/theme".into(), "t/ok".into()]);
        assert_eq!(w.len(), 1);
        assert_eq!(t.children.len(), 1);
    }

    #[test]
    fn nesting_deeper_than_the_cap_stops() {
        let deep = "a { ".repeat(TREE_DEPTH + 10);
        let (t, w) = parse_str(Path::new("/t"), &deep);
        assert_eq!(t.depth(), TREE_DEPTH + 1);
        assert_eq!(w.len(), 1);
    }

    #[test]
    fn nodes_beyond_the_cap_are_not_made() {
        let many = "+x { } a { b { } } ".repeat(NODES_MAX);
        let (t, w) = parse_str(Path::new("/t"), &format!("r {{ {many} }}"));
        assert!(t.count() <= NODES_MAX + 1);
        assert_eq!(w.len(), 1);
    }

    #[test]
    fn properties_beyond_the_cap_stop() {
        let many: String = (0..PROPS_MAX + 5).map(|i| format!("p{i} = 1 ")).collect();
        let (t, w) = parse_str(Path::new("/t"), &format!("r {{ {many} }}"));
        assert_eq!(t.children[0].props.len(), PROPS_MAX);
        assert_eq!(w.len(), 1);
    }

    #[test]
    fn in_a_burg_theme_at_default_is_a_directory_and_vars_a_node() {
        let r = scratch("burgdefault");
        put(&r, "t/theme", "include \"@default/theme.ui\"\nvars { a = 1 } vars { b = 2 }");
        put(&r, "t/@default/theme.ui", "mine { }");
        let (t, w) = load(&r, &["t/theme".into()]);
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(t.children[0].name, "mine");
        assert_eq!(t.child("vars").unwrap().props, [("b".into(), "2".into())]);
    }

    #[test]
    fn ids_are_found_in_pre_order() {
        let t = parse("s { a { b { id = x } } c { id = x } }");
        assert_eq!(t.find_id("x"), Some(vec![0, 0, 0]));
        assert_eq!(t.at(&[0, 1]).unwrap().name, "c");
    }
}
