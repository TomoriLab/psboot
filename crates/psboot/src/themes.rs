//! Theme in the Advanced menu: the themes installed, by name. The one picked is used at once and kept as
//! `psboot.theme=` in psboot/config when the command line's `save` could write it too.
use crate::opts::Policy;
use crate::{log, title, ui};
use psboot_core::config;
use std::fs;
use std::sync::Mutex;

const KEY: &str = "psboot.theme";

/// Why the theme picked last was not saved: a line under the menu.
static NOTE: Mutex<Option<String>> = Mutex::new(None);

/// Whether Advanced has Theme: some theme is installed, so there is more than psboot's own look to pick.
pub(crate) fn offered() -> bool {
    !ui::themes::installed().is_empty()
}

pub(crate) fn item() -> ui::Item {
    let look = ui::Look::system("theme", "Theme", ui::accent::SYSTEM);
    ui::Item { title: "Theme".into(), root: "How the menu looks".into(), look, ..Default::default() }
}

pub(crate) fn note() -> Option<String> {
    NOTE.lock().unwrap().clone()
}

/// The picker's items, psboot's own look first, and the theme each names; the one in use, `now`, is marked and
/// its place returned.
fn listed(installed: &[ui::themes::Installed], now: Option<&str>) -> (Vec<ui::Item>, Vec<Option<String>>, usize) {
    let at = now.and_then(|n| installed.iter().position(|t| t.name == n)).map_or(0, |i| i + 1);
    let own = (None, "Default".to_string(), "psboot's own look");
    let themes = installed.iter().map(|t| {
        let kind = if t.burg { "BURG theme" } else { "Theme" };
        (Some(t.name.clone()), ui::themes::shown(&t.name), kind)
    });
    let (mut shown, mut names) = (vec![], vec![]);
    for (n, (name, title, kind)) in [own].into_iter().chain(themes).enumerate() {
        let title = if n == at { format!("{title} (current)") } else { title };
        let look = ui::Look::system("theme", &title, ui::accent::SYSTEM);
        shown.push(ui::Item { title, root: kind.into(), look, ..Default::default() });
        names.push(name);
    }
    (shown, names, at)
}

/// Whether the theme picked may be saved: as the command line's `save`, which `console` says is there; why not
/// when not.
fn saves(p: &Policy, console: bool) -> Result<(), &'static str> {
    match (p.locked, p.console && console) {
        (true, _) => Err("Secure Boot"),
        (false, false) => Err("no command line"),
        (false, true) => Ok(()),
    }
}

/// The word that keeps `name` in psboot/config; for psboot's own look none, or an empty one where the kernel's
/// command line or /etc/psboot/theme names a theme (`elsewhere`).
fn word(name: Option<&str>, elsewhere: bool) -> Option<String> {
    match name {
        Some(n) => Some(format!("{KEY}={n}")),
        None if elsewhere => Some(format!("{KEY}=")),
        None => None,
    }
}

fn elsewhere() -> bool {
    let named = |t: Option<String>| t.is_some_and(|t| !t.trim().is_empty());
    named(psboot_core::kernel_option("theme")) || named(fs::read_to_string("/etc/psboot/theme").ok())
}

/// The themes to pick from until one is picked or Esc; `console`: the command line is there.
pub(crate) fn picker(console: bool) {
    let (shown, names, at) = listed(&ui::themes::installed(), ui::themes::current().as_deref());
    let menu = ui::Menu { title: title(), entries: &shown, default: at, back: true, ..Default::default() };
    let ui::Choice::Boot(i) = ui::choose(menu) else { return };
    let Some(name) = names.get(i) else { return };
    let name = name.as_deref();
    ui::themes::pick(name);
    log!("theme: {}", name.map_or("psboot's own".into(), ui::themes::shown));
    let note = match saves(&crate::policy(), console) {
        Err(why) => Some(format!("Theme for this boot only: {why}")),
        Ok(()) => match config::save_word(KEY, word(name, elsewhere()).as_deref()) {
            Ok(Some((f, d))) => {
                log!("{} on {}: {}", f.display(), d.display(), config::words().join(" "));
                None
            }
            Ok(None) => None,
            Err(e) => Some(format!("Theme not saved: {e}")),
        },
    };
    if let Some(n) = &note {
        log!("{n}");
    }
    *NOTE.lock().unwrap() = note;
}

#[cfg(test)]
mod tests {
    use super::*;
    use ui::themes::Installed;

    #[test]
    fn the_list() {
        let t = |name: &str, burg| Installed { name: name.into(), burg };
        let all = [t("burg", true), t("dark", false), t("x\x1by", false)];
        let (shown, names, at) = listed(&all, Some("dark"));
        let titles: Vec<&str> = shown.iter().map(|i| i.title.as_str()).collect();
        assert_eq!(titles, ["Default", "burg", "dark (current)", "xy"]);
        let kinds: Vec<&str> = shown.iter().map(|i| i.root.as_str()).collect();
        assert_eq!(kinds, ["psboot's own look", "BURG theme", "Theme", "Theme"]);
        assert_eq!((names[0].as_deref(), names[3].as_deref(), at), (None, Some("x\x1by"), 2));
        // None picked, or one that is not there: psboot's own look is the one in use.
        for now in [None, Some("gone")] {
            let (shown, _, at) = listed(&all, now);
            assert_eq!((shown[0].title.as_str(), at), ("Default (current)", 0));
        }
        assert_eq!(listed(&[], None).0.len(), 1);
    }

    #[test]
    fn saved_only_where_save_could() {
        assert_eq!(saves(&Policy::new(false, true), true), Ok(()));
        assert_eq!(saves(&Policy::new(false, true), false), Err("no command line"));
        assert_eq!(saves(&Policy::new(false, false), true), Err("no command line"));
        assert_eq!(saves(&Policy::new(true, true), true), Err("Secure Boot"));
        assert_eq!(saves(&Policy::new(true, false), false), Err("Secure Boot"));
    }

    #[test]
    fn words() {
        assert_eq!(word(Some("dark"), false).as_deref(), Some("psboot.theme=dark"));
        assert_eq!(word(Some("dark"), true).as_deref(), Some("psboot.theme=dark"));
        assert_eq!(word(None, false), None);
        assert_eq!(word(None, true).as_deref(), Some("psboot.theme="));
    }
}
