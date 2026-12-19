//! Themes: `psboot.theme=` or /etc/psboot/theme names /usr/share/psboot/themes/<name>/theme.toml, over the
//! built-in one. Icons come from the theme's `icons/`, the packs in /usr/share/psboot/icons, then icons/ here.
use crate::tree::screen::Loaded;
use psboot_core::icon::Look;
use psboot_core::{SHARE, log, option};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

pub struct Theme {
    /// The background: a gradient from top to bottom, darker at the corners by `vignette`.
    pub top: u32,
    pub bottom: u32,
    pub vignette: f32,
    /// A PNG or SVG covering the screen instead.
    pub image: Option<Vec<u8>>,
    pub text: u32,
    pub dim: u32,
    pub selection: u32,
    pub selection_alpha: f32,
    /// Regular and bold, TTF or OTF.
    pub fonts: Option<(Vec<u8>, Vec<u8>)>,
    icons: Vec<PathBuf>,
    /// The theme's own tree, BURG or native: it draws the boot menu. A BURG theme's background and colours are the
    /// other screens'.
    pub own: Option<Arc<Loaded>>,
    /// The built-in tree with this theme's variables, which draws the boot menu when `own` does not.
    pub(crate) builtin: Option<Arc<Loaded>>,
}

impl Default for Theme {
    /// Dark grey like a Mac's Startup Manager: big icons in a row, a soft tile on the one picked.
    fn default() -> Theme {
        Theme {
            top: 0x2c313a,
            bottom: 0x0c0e11,
            vignette: 0.35,
            image: None,
            text: 0xf3f5f8,
            dim: 0x9aa3af,
            selection: 0xffffff,
            selection_alpha: 0.13,
            fonts: None,
            icons: vec![],
            own: None,
            builtin: None,
        }
    }
}

/// The few TOML the themes need: [section] and key = "string", number, true or false.
fn parse(text: &str) -> HashMap<String, String> {
    let mut section = String::new();
    let mut out = HashMap::new();
    for l in text.lines().map(str::trim) {
        if let Some(s) = l.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = s.trim().to_string();
        } else if let Some((k, v)) = l.split_once('=') {
            let v = v.trim();
            let v = match v.strip_prefix('"') {
                Some(q) => q.split('"').next().unwrap_or_default(),
                None => v.split('#').next().unwrap_or_default().trim(),
            };
            out.insert(format!("{section}.{}", k.trim()), v.to_string());
        }
    }
    out
}

/// The icon packs of `named` ("a, b"), in that order; every one there is, by name, when it names none.
fn packs(named: &str) -> Vec<PathBuf> {
    let dir = Path::new("/").join(SHARE).join("icons");
    let named: Vec<&str> = named.split([',', ' ']).filter(|p| !p.is_empty() && !p.contains('/')).collect();
    if !named.is_empty() {
        return named.iter().map(|p| dir.join(p)).collect();
    }
    let mut all: Vec<PathBuf> = fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    all.sort();
    all
}

/// The theme picked in the menu for this boot: `Some(None)` is psboot's own look.
static PICKED: Mutex<Option<Option<String>>> = Mutex::new(None);
/// How many times a theme was picked: a screen kept from before loads its theme again.
static PICKS: AtomicU32 = AtomicU32::new(0);

/// The most themes [`installed`] lists, and the most characters of a name [`shown`] shows.
pub const MAX: usize = 64;
const SHOWN_MAX: usize = 40;

/// A theme in /usr/share/psboot/themes: its directory's name, and whether it is a BURG theme.
#[derive(Clone, Debug, PartialEq)]
pub struct Installed {
    pub name: String,
    pub burg: bool,
}

/// Whether `name` can name a theme: one path component, one word on the command line.
pub fn name_ok(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name.len() <= 255
        && !name.contains('/')
        && !name.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// `name` for the screen: without control characters, cut after a few words.
pub fn shown(name: &str) -> String {
    let clean: String = name.chars().filter(|c| !c.is_control()).collect();
    match clean.char_indices().nth(SHOWN_MAX) {
        Some((i, _)) => format!("{}…", &clean[..i]),
        None => clean,
    }
}

/// The themes in /usr/share/psboot/themes.
pub fn installed() -> Vec<Installed> {
    installed_in(&Path::new("/").join(SHARE).join("themes"))
}

/// The themes in `dir`, by name, [`MAX`] at most: a directory with theme.toml, or a BURG theme's with a file
/// `theme`.
pub fn installed_in(dir: &Path) -> Vec<Installed> {
    let mut found: Vec<Installed> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok().filter(|n| name_ok(n))?;
            let d = dir.join(&name);
            if !fs::symlink_metadata(&d).is_ok_and(|m| m.is_dir()) {
                return None;
            }
            let psboot = d.join("theme.toml").is_file();
            (psboot || d.join("theme").is_file()).then_some(Installed { name, burg: !psboot })
        })
        .collect();
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found.truncate(MAX);
    found
}

/// Has the menu use theme `name` from now on, psboot's own look for `None`; a name that cannot be one is not taken.
pub fn pick(name: Option<&str>) {
    if name.is_some_and(|n| !name_ok(n)) {
        return;
    }
    *PICKED.lock().unwrap_or_else(|e| e.into_inner()) = Some(name.map(String::from));
    PICKS.fetch_add(1, Ordering::Relaxed);
}

/// The theme the menu is to use: none for psboot's own look.
pub fn current() -> Option<String> {
    wanted()
}

pub(crate) fn picks() -> u32 {
    PICKS.load(Ordering::Relaxed)
}

/// The theme's name: the one picked in the menu, else the one the command line or /etc/psboot/theme gives.
fn wanted() -> Option<String> {
    if let Some(p) = PICKED.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        return p;
    }
    let want = option("theme");
    let want = want.or_else(|| fs::read_to_string("/etc/psboot/theme").ok().map(|s| s.trim().to_string()));
    want.filter(|w| !w.is_empty() && !w.contains('/'))
}

/// The BURG theme [`Theme::load`] would take, for the text menu; none for any other theme.
pub(crate) fn burg_named() -> Option<Arc<Loaded>> {
    let want = wanted()?;
    let themes = Path::new("/").join(SHARE).join("themes");
    let dir = themes.join(&want);
    if fs::read_to_string(dir.join("theme.toml")).is_ok() || !dir.join("theme").is_file() {
        return None;
    }
    Loaded::get(&themes, &want)
}

fn color(s: &str) -> Option<u32> {
    u32::from_str_radix(s.strip_prefix('#')?, 16).ok().filter(|_| s.len() == 7)
}

/// The tree of the native theme in `dir` whose theme.toml has keys `k`: its `[theme] tree`, else `theme.ui`,
/// when that file is there and `[theme] format` is 1 or not given.
fn native(k: &HashMap<String, String>, dir: &Path) -> Option<Arc<Loaded>> {
    let name = dir.file_name()?.to_str()?;
    let themes = dir.parent()?;
    if let Some(f) = k.get("theme.format").filter(|f| f.as_str() != "1") {
        log!("theme {}: format {} is not known; its tree is not read", shown(name), shown(f));
        return None;
    }
    let named = k.get("theme.tree");
    let file = named.map_or("theme.ui", String::as_str);
    let found = crate::tree::node::confine(themes, Path::new(name), file);
    let why = match found {
        Ok(p) if p.is_file() => None,
        Ok(_) => Some(format!("{file}: not a file")),
        Err(e) => Some(e),
    };
    if let Some(why) = why {
        if named.is_some() {
            log!("theme {}: {}", shown(name), shown(&why));
        }
        return None;
    }
    let rel = crate::tree::node::below(themes, Path::new(name), file).ok()?;
    Loaded::native(themes, name, &rel, &vars(k, dir))
}

/// theme.toml's keys as the native tree's variables: the released keys by their meaning, then `[vars]`.
fn vars(k: &HashMap<String, String>, dir: &Path) -> Vec<(String, String)> {
    let get = |key: &str| k.get(key).map(String::as_str);
    let num = |key: &str| get(key).and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite());
    let hex = |key: &str| get(key).and_then(color).map(|c| format!("#{c:06x}"));
    let mut out: Vec<(String, String)> = vec![];
    let mut put = |name: &str, v: Option<String>| {
        if let Some(v) = v {
            out.push((name.into(), v));
        }
    };
    let both = hex("background.color");
    put("bg_top", hex("background.top").or(both.clone()));
    put("bg_bottom", hex("background.bottom").or(both));
    put("bg_vignette", num("background.vignette").map(|v| v.clamp(0.0, 1.0).to_string()));
    let below = |f: &&str| Path::new(f).components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
    let image = get("background.image").filter(below).map(|f| dir.join(f));
    let image = image.filter(|p| p.is_file()).and_then(|p| p.to_str().map(String::from));
    put("bg_image", image.filter(|p| !p.contains([',', ':'])));
    put("text", hex("colors.text"));
    put("dim", hex("colors.dim"));
    put("selection", hex("colors.selection"));
    put("selection_alpha", num("colors.selection_alpha").map(|v| v.clamp(0.0, 1.0).to_string()));
    put(
        "selection_style",
        get("layout.selection").filter(|s| ["tile", "ring", "underline"].contains(s)).map(String::from),
    );
    put("icon_size", num("layout.icon").map(|v| v.clamp(48.0, 320.0).to_string()));
    put("show_title", get("layout.title").map(|v| if v == "true" { "yes" } else { "no" }.into()));
    put("font", get("fonts.regular").filter(below).filter(|f| dir.join(f).is_file()).map(|_| "Theme".into()));
    let mut own: Vec<(String, String)> =
        k.iter().filter_map(|(key, v)| Some((key.strip_prefix("vars.")?.to_string(), v.clone()))).collect();
    own.sort();
    out.extend(own);
    out
}

impl Theme {
    /// The one the command line or /etc/psboot/theme names, else the built-in one.
    pub fn load() -> Theme {
        let themes = Path::new("/").join(SHARE).join("themes");
        let plain = || Theme { icons: packs(""), builtin: Loaded::builtin(&themes, "", &[]), ..Theme::default() };
        let Some(want) = wanted() else { return plain() };
        let dir = themes.join(&want);
        match fs::read_to_string(dir.join("theme.toml")) {
            Ok(t) => Theme::from_dir(&t, &dir),
            Err(_) if dir.join("theme").is_file() => Theme::burg(&themes, &want).unwrap_or_else(plain),
            Err(e) => {
                log!("theme {want}: {e}");
                plain()
            }
        }
    }

    /// theme.toml's text; its files are in `dir`.
    pub fn from_dir(text: &str, dir: &Path) -> Theme {
        let k = parse(text);
        let mut t = Theme::default();
        let get = |key: &str| k.get(key).map(String::as_str);
        // "nan" is a number to parse, and passes clamp.
        let num = |key: &str| get(key).and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite());
        // Below the theme: joined, "/dev/zero" would be read as it is.
        let below = |f: &&str| Path::new(f).components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
        let file = |key: &str| get(key).filter(below).and_then(|f| fs::read(dir.join(f)).ok());
        if let Some(c) = get("background.color").and_then(color) {
            (t.top, t.bottom) = (c, c);
        }
        t.top = get("background.top").and_then(color).unwrap_or(t.top);
        t.bottom = get("background.bottom").and_then(color).unwrap_or(t.bottom);
        t.vignette = num("background.vignette").unwrap_or(t.vignette).clamp(0.0, 1.0);
        t.image = file("background.image");
        t.text = get("colors.text").and_then(color).unwrap_or(t.text);
        t.dim = get("colors.dim").and_then(color).unwrap_or(t.dim);
        t.selection = get("colors.selection").and_then(color).unwrap_or(t.selection);
        t.selection_alpha = num("colors.selection_alpha").unwrap_or(t.selection_alpha).clamp(0.0, 1.0);
        t.fonts = file("fonts.regular").map(|r| (r.clone(), file("fonts.bold").unwrap_or(r)));
        t.icons = [dir.join("icons")].into_iter().chain(packs(get("icons.packs").unwrap_or_default())).collect();
        t.own = native(&k, dir);
        if t.own.is_none()
            && let Some((themes, name)) = dir.parent().zip(dir.file_name().and_then(|n| n.to_str()))
        {
            t.builtin = Loaded::builtin(themes, name, &vars(&k, dir));
        }
        t
    }

    /// BURG theme `name` of the tree at `themes`: its colours for psboot's screens; `None` when it makes no boot
    /// menu.
    pub fn burg(themes: &Path, name: &str) -> Option<Theme> {
        let b = Loaded::get(themes, name)?;
        // psboot's screens over a BURG theme keep the colours of psboot's first built-in look.
        let mut t = Theme {
            icons: packs(""),
            vignette: 0.0,
            top: b.back,
            bottom: b.back,
            text: 0xf5f6f8,
            dim: 0xa3a9b3,
            selection_alpha: 0.14,
            ..Theme::default()
        };
        if let Some(c) = b.text {
            let mix = |sh: u32| ((((c >> sh) & 0xff) * 13 + ((b.back >> sh) & 0xff) * 7) / 20) << sh;
            (t.text, t.dim, t.selection) = (c, mix(16) | mix(8) | mix(0), c);
        }
        t.own = Some(b);
        Some(t)
    }

    /// The tree that draws the boot menu: a BURG or native theme's own, else the built-in one.
    pub(crate) fn menu_tree(&self) -> Option<&Arc<Loaded>> {
        self.own.as_ref().or(self.builtin.as_ref())
    }

    /// The first icon for one of `ids`, an SVG before a PNG; psboot's own that are a mark alone in its text colour.
    pub fn icon(&self, ids: &[String]) -> Option<Vec<u8>> {
        self.icon_in(ids, self.text)
    }

    /// The same, psboot's own marks in `ink`.
    pub fn icon_in(&self, ids: &[String], ink: u32) -> Option<Vec<u8>> {
        for id in ids.iter().filter(|i| !i.contains('/')) {
            for d in &self.icons {
                if let Some(b) = ["svg", "png"].iter().find_map(|e| fs::read(d.join(format!("{id}.{e}"))).ok()) {
                    return Some(b);
                }
            }
            if let Some(b) = builtin(id, ink) {
                return Some(b);
            }
        }
        None
    }

    /// An entry's icon as the menu draws it: its file system's own, else this theme's for one of its ids, else
    /// its system's; psboot's own marks in `ink`.
    pub fn entry_icon<'a>(&self, look: &'a Look, ink: u32) -> Option<Cow<'a, [u8]>> {
        let own = look.icon.as_deref().filter(|_| look.own);
        let themed = if own.is_none() { self.icon_in(&look.ids, ink) } else { None };
        own.map(Cow::Borrowed).or(themed.map(Cow::Owned)).or(look.icon.as_deref().map(Cow::Borrowed))
    }
}

/// A disc's colours, top to bottom.
type Gradient = (&'static str, &'static str);

const BLUE: Gradient = ("#5ab0f0", "#2463b5");
const GREY: Gradient = ("#8b929c", "#4b5058");

/// What is under an icon's picture.
enum Under {
    /// A soft disc like a Mac's, the picture white on it.
    Disc(Gradient),
    /// Nothing: a mark alone, in the colour asked for (the theme's text).
    Ink,
    /// Nothing, its colours its own.
    Own,
}

/// psboot's own icons: their ids, what is under the picture, and the picture.
const BUILTIN: &[(&[&str], Under, &str)] = &[
    (&["network"], Under::Disc(("#4aa3df", "#1f5f9e")), include_str!("../icons/network.svg")),
    (&["wifi"], Under::Disc(BLUE), include_str!("../icons/wifi.svg")),
    (&["bluetooth"], Under::Disc(BLUE), include_str!("../icons/bluetooth.svg")),
    (&["wired"], Under::Disc(BLUE), include_str!("../icons/wired.svg")),
    (&["folder"], Under::Disc(BLUE), include_str!("../icons/folder.svg")),
    (&["kernel"], Under::Disc(BLUE), include_str!("../icons/kernel.svg")),
    (&["power"], Under::Disc(GREY), include_str!("../icons/power.svg")),
    (&["refresh", "restart"], Under::Disc(GREY), include_str!("../icons/refresh.svg")),
    (&["locked"], Under::Disc(GREY), include_str!("../icons/locked.svg")),
    (&["advanced"], Under::Disc(GREY), include_str!("../icons/advanced.svg")),
    (&["terminal", "efi-shell"], Under::Disc(GREY), include_str!("../icons/terminal.svg")),
    (&["file"], Under::Disc(GREY), include_str!("../icons/file.svg")),
    (&["disk"], Under::Disc(GREY), include_str!("../icons/disk.svg")),
    (&["macos"], Under::Ink, include_str!("../icons/macos.svg")),
    (&["windows"], Under::Ink, include_str!("../icons/windows.svg")),
    (&["warning"], Under::Own, include_str!("../icons/warning.svg")),
];

fn builtin(id: &str, ink: u32) -> Option<Vec<u8>> {
    let (_, under, svg) = BUILTIN.iter().find(|b| b.0.contains(&id))?;
    let (top, bottom) = match under {
        Under::Disc(g) => g,
        Under::Ink => return Some(svg.replace(r##"fill="#fff""##, &format!(r##"fill="#{ink:06x}""##)).into_bytes()),
        Under::Own => return Some(svg.as_bytes().to_vec()),
    };
    // The disc goes under the picture: first after the <svg> tag.
    let at = svg.find('>')? + 1;
    let disc = format!(
        concat!(
            r#"<defs><linearGradient id="g" x1="0" y1="0" x2="0" y2="1">"#,
            r#"<stop offset="0" stop-color="{}"/><stop offset="1" stop-color="{}"/></linearGradient></defs>"#,
            r#"<circle cx="64" cy="64" r="58" fill="url(#g)"/>"#,
        ),
        top, bottom
    );
    Some(format!("{}{disc}{}", &svg[..at], &svg[at..]).into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml() {
        let k = "# a theme\n[background]\ntop = \"#102030\"\nvignette = 0.2 # less\n[layout]\nselection = \"ring\"\nicon = 128\ntitle = true\n";
        let dir = std::env::temp_dir().join(format!("psboot-theme-{}", std::process::id()));
        fs::create_dir_all(dir.join("icons")).unwrap();
        fs::write(dir.join("icons/fedora.png"), b"png").unwrap();
        let t = Theme::from_dir(k, &dir);
        assert_eq!((t.top, t.bottom, t.vignette), (0x102030, Theme::default().bottom, 0.2));
        let var =
            |t: &Theme, k: &str| t.builtin.as_ref().unwrap().root.child("vars").unwrap().prop(k).map(String::from);
        let layout = |t: &Theme| ["selection_style", "icon_size", "show_title"].map(|k| var(t, k));
        assert_eq!(layout(&t), ["ring", "128", "yes"].map(|v| Some(v.into())));
        let bad = format!(
            "[layout]\nicon = nan\n[background]\nvignette = inf\nimage = \"{}\"\n",
            dir.join("icons/fedora.png").display()
        );
        let b = Theme::from_dir(&bad, &dir);
        assert_eq!((var(&b, "icon_size"), b.vignette, b.image), (Some("156".into()), 0.35, None));
        assert_eq!(Theme::from_dir("[background]\nimage = \"icons/fedora.png\"\n", &dir).image.unwrap(), b"png");
        assert!(Theme::from_dir("[background]\nimage = \"icons/../icons/fedora.png\"\n", &dir).image.is_none());
        let ids = |v: &[&str]| v.iter().map(ToString::to_string).collect::<Vec<_>>();
        assert_eq!(t.icon(&ids(&["bazzite", "fedora"])).unwrap(), b"png");
        assert!(t.icon(&ids(&["network"])).unwrap().starts_with(b"<svg"));
        assert!(t.icon(&ids(&["arch"])).is_none());
        // A mark alone in the text's colour, or the one asked for.
        let mac = String::from_utf8(t.icon(&ids(&["macos"])).unwrap()).unwrap();
        assert!(mac.contains(r##"fill="#f3f5f8""##) && !mac.contains("<circle"));
        assert!(String::from_utf8(t.icon_in(&ids(&["windows"]), 0xffffff).unwrap()).unwrap().contains("#ffffff"));
        // The file system's own icon, the theme's, the system's.
        let look =
            |own, icon: &[u8], id: &str| Look { own, icon: Some(icon.into()), ids: ids(&[id]), ..Default::default() };
        assert_eq!(&*t.entry_icon(&look(true, b"own", "fedora"), 0).unwrap(), b"own");
        assert_eq!(&*t.entry_icon(&look(false, b"logo", "fedora"), 0).unwrap(), b"png");
        assert_eq!(&*t.entry_icon(&look(false, b"logo", "arch"), 0).unwrap(), b"logo");
        assert!(t.entry_icon(&Look { ids: ids(&["arch"]), ..Default::default() }, 0).is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_theme_toml_theme_draws_from_its_tree_only_with_one() {
        let root = std::env::temp_dir().join(format!("psboot-native-{}", std::process::id()));
        let tree = "screen { panel { id = __menu__ } } template_menuitem { text { parameters = \"title=text\" } }";
        let dir = |n: &str, files: &[(&str, &str)]| {
            let d = root.join(n);
            fs::create_dir_all(&d).unwrap();
            for (f, t) in files {
                fs::write(d.join(f), t).unwrap();
            }
            d
        };
        let toml = "[colors]\ntext = \"#102030\"\n[layout]\nselection = \"ring\"\ntitle = true\n[vars]\nmine = \"x\"\n";
        let d = dir("tree", &[("theme.ui", tree)]);
        let t = Theme::from_dir(toml, &d);
        let b = t.own.as_ref().expect("a tree");
        assert_eq!(b.dialect, crate::tree::value::Dialect::Native);
        assert_eq!(t.text, 0x102030);
        let v = b.root.child("vars").unwrap();
        let got = ["text", "selection_style", "show_title", "mine", "dim"].map(|k| v.prop(k));
        assert_eq!(got, [Some("#102030"), Some("ring"), Some("yes"), Some("x"), Some("#9aa3af")]);
        assert!(t.builtin.is_none());
        // Without a tree file, or with a format not known, the built-in tree draws it with its keys.
        let plain = Theme::from_dir(toml, &dir("plain", &[]));
        assert!(plain.own.is_none());
        let v = plain.builtin.as_ref().expect("the built-in tree").root.child("vars").unwrap();
        assert_eq!(["text", "selection_style", "show_title", "mine"].map(|k| v.prop(k)), got[..4]);
        assert!(Theme::from_dir("[theme]\nformat = 2\n", &d).own.is_none());
        assert!(Theme::from_dir("[theme]\nformat = 1\n", &d).own.is_some());
        let named = dir("named", &[("menu.ui", tree), ("theme.ui", "screen { }")]);
        assert!(Theme::from_dir("[theme]\ntree = \"menu.ui\"\n", &named).own.is_some());
        assert!(Theme::from_dir("", &named).own.is_none());
        for bad in ["none.ui", "../tree/theme.ui/x", "/etc/hostname", "."] {
            assert!(Theme::from_dir(&format!("[theme]\ntree = \"{bad}\"\n"), &named).own.is_none(), "{bad}");
        }
        // A BURG theme's directory with a theme.ui stays BURG's.
        dir("burgish", &[("theme", tree), ("theme.ui", "screen { }")]);
        assert_eq!(Theme::burg(&root, "burgish").unwrap().own.unwrap().dialect, crate::tree::value::Dialect::Burg);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn theme_toml_keys_become_variables() {
        let k = parse(concat!(
            "[background]\ncolor = \"#010203\"\nbottom = \"#0a0b0c\"\nvignette = 3\nimage = \"../x.png\"\n",
            "[colors]\ndim = \"#fff\"\nselection_alpha = 0.5\n[layout]\nicon = 9\nselection = \"box\"\ntitle = no\n",
            "[vars]\nzeta = \"z\"\nalpha = \"${zeta}\"\n",
        ));
        let v = vars(&k, Path::new("/nowhere"));
        let want = [
            ("bg_top", "#010203"),
            ("bg_bottom", "#0a0b0c"),
            ("bg_vignette", "1"),
            ("selection_alpha", "0.5"),
            ("icon_size", "48"),
            ("show_title", "no"),
            ("alpha", "${zeta}"),
            ("zeta", "z"),
        ];
        assert_eq!(v, want.map(|(a, b)| (a.to_string(), b.to_string())));
    }

    #[test]
    fn no_theme_toml_panics_or_breaks_a_cap() {
        let root = std::env::temp_dir().join(format!("psboot-native-fuzz-{}", std::process::id()));
        let d = root.join("t");
        fs::create_dir_all(&d).unwrap();
        let tree = "screen { panel { id = __menu__ } x = \"${a}${b}${c}\" } template_menuitem { text { } }";
        fs::write(d.join("theme.ui"), tree).unwrap();
        let lines = [
            "[vars]",
            "[theme]",
            "[colors]",
            "[layout]",
            "[background]",
            "a = \"${b}${b}${b}${b}\"",
            "b = \"${a}\"",
            "c = \"#fff\"",
            "text = \"#zzzzzz\"",
            "icon = nan",
            "icon = 1e40",
            "vignette = -inf",
            "image = \"/dev/zero\"",
            "image = \"theme.ui\"",
            "tree = \"../t/theme.ui\"",
            "tree = \"\"",
            "format = 1",
            "format = \"1\"",
            "bad name = 1",
            "=",
            "[",
            "\"",
        ];
        let mut n: u64 = 0x9e37_79b9_7f4a_7c15;
        for i in 0..300 {
            let mut text = String::new();
            for _ in 0..(i % 40) {
                n ^= n << 13;
                n ^= n >> 7;
                n ^= n << 17;
                text.push_str(lines[(n % lines.len() as u64) as usize]);
                text.push('\n');
            }
            text.push_str(&format!("[vars]\nlong = \"{}\"\n", "${c}".repeat(i * 20)));
            let t = Theme::from_dir(&text, &d);
            if let Some(v) = t.own.as_ref().and_then(|b| b.root.child("vars")) {
                assert!(v.props.len() <= crate::tree::native::VARS_MAX);
                assert!(v.props.iter().all(|p| p.1.len() <= crate::tree::native::VALUE_MAX));
            }
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn names() {
        for good in ["dark", "Metro.v2", "a=b", "ünï"] {
            assert!(name_ok(good), "{good}");
        }
        for bad in ["", ".", "..", "a/b", "/", "two words", "tab\there", "nl\n", "bell\x07", &"x".repeat(256)] {
            assert!(!name_ok(bad), "{bad:?}");
        }
        assert_eq!(shown("a\x1b[2Jb"), "a[2Jb");
        assert_eq!(shown(&"y".repeat(50)), format!("{}…", "y".repeat(40)));
        // Not taken: the theme does not change.
        let before = picks();
        pick(Some("../etc"));
        assert_eq!(picks(), before);
    }

    #[test]
    fn installed_themes() {
        let dir = std::env::temp_dir().join(format!("psboot-themes-{}", std::process::id()));
        for d in ["zeta", "alpha", "burg", "fonts", "bad name", "both"] {
            fs::create_dir_all(dir.join(d)).unwrap();
        }
        fs::write(dir.join("zeta/theme.toml"), "").unwrap();
        fs::write(dir.join("alpha/theme.toml"), "").unwrap();
        fs::write(dir.join("burg/theme"), "").unwrap();
        fs::write(dir.join("both/theme"), "").unwrap();
        fs::write(dir.join("both/theme.toml"), "").unwrap();
        fs::write(dir.join("bad name/theme.toml"), "").unwrap();
        fs::write(dir.join("stray"), "").unwrap();
        fs::write(dir.join("theme.toml"), "").unwrap();
        std::os::unix::fs::symlink(dir.join("alpha"), dir.join("link")).unwrap();
        let it = |name: &str, burg| Installed { name: name.into(), burg };
        assert_eq!(installed_in(&dir), [it("alpha", false), it("both", false), it("burg", true), it("zeta", false)]);
        for n in 0..70 {
            fs::create_dir_all(dir.join(format!("t{n:02}"))).unwrap();
            fs::write(dir.join(format!("t{n:02}/theme.toml")), "").unwrap();
        }
        let all = installed_in(&dir);
        assert_eq!((all.len(), all[63].name.as_str()), (MAX, "t60"));
        fs::remove_dir_all(&dir).unwrap();
        assert!(installed_in(&dir).is_empty());
    }
}
