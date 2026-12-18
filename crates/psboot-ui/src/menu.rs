//! The boot menu.
use crate::bind::{self, Hot};
use crate::evdev::{EV_KEY, KEY_LEFTCTRL, KEY_LEFTSHIFT, KEY_RIGHTCTRL, KEY_RIGHTSHIFT};
use crate::input::{Inputs, Key, Term, burg_key, burg_term_key, hot, key, term_hot, term_key};
use crate::out::{Out, menu_tty};
use crate::pointer::Act;
use crate::tree::keys::Action;
use crate::tree::screen::Stop;
use crate::{beep, serial, settle};
use psboot_core::debug;
use psboot_core::icon::Look;
use std::time::{Duration, Instant};

#[derive(Clone, Default, PartialEq)]
pub struct Item {
    pub title: String,
    pub root: String,
    pub look: Look,
    /// One of [`choose`]'s small icons in the corner.
    pub tool: bool,
    /// Grey: not connected.
    pub off: bool,
    /// Triangle or E returns [`Choice::Edit`] for it.
    pub edit: bool,
    /// A warning in the corner of its icon: not to be trusted.
    pub warn: bool,
    /// The id systemd-boot gives such an entry (auto-reboot), where it has one: bootctl and systemctl ask for it by this.
    pub id: String,
}

pub enum Choice {
    Boot(usize),
    /// The menu's seconds went by: the entry picked then.
    Waited(usize),
    /// One of the small icons in the corner.
    Tool(usize),
    Shell,
    /// Esc, or a pad's button for it, when [`choose`] was asked to go back.
    Back,
    /// An entry's options, to change before it boots.
    Edit(usize),
    /// [`Menu::news`] said so: what was picked then, the seconds left of the countdown, and whether there was
    /// input, which stops a countdown.
    News(usize, Option<u64>, bool),
    /// [`Menu::hot`] ended the menu, with that picked.
    Hot(Hot, usize),
}

/// What is being done, under the menu's title, and how much of it (of 1), when that is known: a bar of that much,
/// else one that moves.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bar {
    pub step: String,
    pub part: Option<f32>,
    /// Under the bar, after how much of it: "1.2 of 2.9 GB · 31 MB/s".
    pub detail: String,
}

impl Bar {
    /// What it says under it: "41% · 1.2 of 2.9 GB · 31 MB/s". 99.9% is not 100%.
    pub(crate) fn says(&self) -> String {
        let Some(p) = self.part else { return self.detail.clone() };
        let pct = ((p.clamp(0.0, 1.0) * 1000.0).round() / 10.0).floor();
        match self.detail.as_str() {
            "" => format!("{pct}%"),
            d => format!("{pct}% · {d}"),
        }
    }
}

/// A [`Bar`] as drawn: how much of it is full, eased toward its part, or how far one that moves has moved, in seconds.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BarAt {
    pub bar: Bar,
    pub at: f32,
}

/// How long a bar takes to come most of the way to what it says.
const EASE: f32 = 0.25;

/// `b` drawn `dt` seconds after `was`: eased toward its part, never back in the same step, a new one from the start.
fn ease(was: Option<&BarAt>, b: Bar, dt: f32) -> BarAt {
    let same = was.filter(|w| w.bar.step == b.step && w.bar.part.is_some() == b.part.is_some());
    let at = match (same, b.part) {
        (Some(w), Some(p)) if p <= w.at + 0.0005 => w.at.max(p),
        (Some(w), Some(p)) => w.at + (p - w.at) * (1.0 - (-dt / EASE).exp()),
        (Some(w), None) => w.at + dt,
        (None, _) => 0.0,
    };
    BarAt { bar: b, at }
}

/// What a typed key did ([`Menu::hot`]).
pub enum Typed {
    Nothing,
    /// A line to show until the next key.
    Note(String),
    /// The entry to pick.
    Go(usize),
    /// The menu ends with [`Choice::Hot`].
    End,
}

/// What [`choose`] shows.
pub struct Menu<'a> {
    pub title: &'a str,
    pub entries: &'a [Item],
    /// Small icons for the corner (Wi-Fi, Bluetooth), asked again each second.
    pub tools: &'a dyn Fn() -> Vec<Item>,
    /// The entry picked at first.
    pub default: usize,
    /// Seconds without input until the picked entry is taken; none: no countdown.
    pub secs: Option<u64>,
    /// Lines under the corner's icons, asked again each second.
    pub notes: &'a dyn Fn() -> Vec<String>,
    /// Asked again each second: a bar under the title, the entries below it where they are with any bar.
    pub bar: &'a dyn Fn() -> Option<Bar>,
    /// Esc returns [`Choice::Back`].
    pub back: bool,
    /// `c` returns [`Choice::Shell`] in a menu with `back` too, as it does in every one without.
    pub shell: bool,
    /// Asked each second: true ends the menu with [`Choice::News`], for one with other entries.
    pub news: &'a dyn Fn() -> bool,
    /// What a typed key does on what is picked, while the menu is up.
    pub hot: &'a dyn Fn(Hot, usize) -> Typed,
}

impl Default for Menu<'_> {
    fn default() -> Self {
        Menu {
            title: "",
            entries: &[],
            tools: &Vec::new,
            default: 0,
            secs: None,
            notes: &Vec::new,
            bar: &|| None,
            back: false,
            shell: false,
            news: &|| false,
            hot: &|_, _| Typed::Nothing,
        }
    }
}

/// Shows the entries until one is picked, or the menu's seconds go by without input.
pub fn choose(menu: Menu) -> Choice {
    let Menu { title, entries, tools, default, secs, notes, bar, back, shell, news, hot: typed } = menu;
    // What its hints say of its keys.
    let state = if back { bind::BACK } else { 0 } | if shell || !back { bind::COMMANDS } else { 0 };
    let n = entries.len();
    let mut items = entries.to_vec();
    let pick = |i: usize| if i < n { Choice::Boot(i) } else { Choice::Tool(i - n) };
    let Some((tty, screen)) = menu_tty() else { return Choice::Boot(default) };
    // The screen the menu had when it went for news: shown again without going back to the console.
    let mut out = crate::out::kept().unwrap_or_else(|| Out::new(tty, screen));
    let mut cur = out.cursor();
    let mut inputs = Inputs::resumed(serial().then(Term::open).flatten());
    inputs.scan();
    out.pad(inputs.pad());
    // Input stops the countdown.
    let (start, mut sel, mut touched) = (Instant::now(), default, false);
    let (mut shown, mut beeped) = (None, None);
    // What the picture has: drawn again only when that changes, a big screen taking a while.
    let mut drawn = None;
    // What a typed key said, until the next key.
    let (mut note, mut shift, mut ctrl) = (None::<String>, false, false);
    // The bar as drawn last, and when.
    let (mut eased, mut eased_at) = (None::<BarAt>, Instant::now());
    // A BURG theme's node that has the focus instead of an item: one of its buttons, reached by its anchors.
    let mut focus: Option<Vec<usize>> = None;
    let choice = loop {
        let counting = secs.is_some() && !touched;
        let left = counting.then(|| secs.unwrap_or(0).saturating_sub(start.elapsed().as_secs()));
        if left == Some(0) {
            break if sel < n { Choice::Waited(sel) } else { pick(sel) };
        }
        // How much of the countdown is left, for its ring.
        let part = secs.filter(|_| counting).map(|s| 1.0 - start.elapsed().as_secs_f32() / (s as f32).max(1.0));
        // Each second too, for the notes and icons.
        let now = (sel, left, start.elapsed().as_secs());
        if shown != Some(now) {
            if news() {
                break Choice::News(sel, left, touched);
            }
            items.truncate(n);
            items.extend(tools().into_iter().map(|t| Item { tool: true, ..t }));
            sel = sel.min(items.len().saturating_sub(1));
            let notes: Vec<String> = notes().into_iter().chain(note.clone()).collect();
            let said = bar();
            let has = Some((sel, left, items.clone(), notes.clone(), said.clone(), focus.clone()));
            if shown.is_none() || drawn != has {
                let dt = eased_at.elapsed().as_secs_f32();
                (eased, eased_at) = (said.map(|b| ease(eased.as_ref(), b, dt)), Instant::now());
                let t = Instant::now();
                out.focus(focus.clone());
                out.draw(title, &items, sel, left.zip(part), &notes, eased.as_ref(), state, &cur);
                debug!("menu drawn in {} ms", t.elapsed().as_millis());
                drawn = has;
            }
            shown = Some(now);
        }
        // Between the seconds the ring alone, so that it turns evenly; and the bar alone, asked again, eased toward
        // what it says while it moves.
        let mut even = part.is_some_and(|p| out.ring(p, &cur));
        if let Some(said) = eased.as_ref().and_then(|_| bar()) {
            let b = ease(eased.as_ref(), said.clone(), eased_at.elapsed().as_secs_f32());
            if eased.as_ref() != Some(&b) && out.bar(&b, &cur) {
                if let Some(d) = &mut drawn {
                    d.4 = Some(said);
                }
                even |= b.bar.part.is_none_or(|p| b.at < p);
            }
            (eased, eased_at) = (Some(b), Instant::now());
        }
        // systemd-boot's beeps, as many as the picked entry's place: each second of the countdown, and at a key.
        if beeped != Some((sel, left)) {
            beep::beep(sel + 1);
            beeped = Some((sel, left));
        }
        // A pad that just connected counts as input.
        if inputs.scan() {
            touched = true;
        }
        if out.pad(inputs.pad()) {
            shown = None;
        }
        let mut picked = None;
        let (events, acts) = inputs.events(Duration::from_millis(if even { 33 } else { 100 }), &mut cur);
        // A key held since before the menu is none of its keys, but stops the countdown.
        touched |= inputs.held();
        // A click on a BURG theme's button does its action.
        let mut button = None;
        if !acts.is_empty() {
            touched = true;
            let click = acts.iter().any(|a| matches!(a, Act::Click));
            // Pointing picks the entry under the cursor, clicking boots it.
            match out.hit(&cur) {
                Some(i) if click => picked = Some(pick(i)),
                Some(i) if i != sel || focus.is_some() => (sel, focus) = (i, None),
                // Onto or off a native theme's part that has a look for the pointer: drawn again.
                _ if out.hover_moved(&cur) => {
                    button = out.button(&cur).filter(|_| click);
                    (shown, drawn) = (None, None);
                }
                _ => {
                    button = out.button(&cur).filter(|_| click);
                    let t = Instant::now();
                    out.point(&cur);
                    if t.elapsed() > Duration::from_millis(8) {
                        debug!("cursor drawn in {} ms", t.elapsed().as_millis());
                    }
                }
            }
        }
        let mut keys = vec![];
        for (t, c, v) in events {
            if t == EV_KEY && matches!(c, KEY_LEFTSHIFT | KEY_RIGHTSHIFT) {
                shift = v != 0;
            }
            if t == EV_KEY && matches!(c, KEY_LEFTCTRL | KEY_RIGHTCTRL) {
                ctrl = v != 0;
            }
            let name = burg_key(t, c, v, shift, ctrl);
            keys.extend(key(t, c, v).map(|k| (k, hot(t, c, v, shift), v == 2, name)));
        }
        keys.extend(inputs.term().into_iter().map(|k| (term_key(k), term_hot(k), false, burg_term_key(k))));
        // A key psboot leaves unbound does what a BURG theme binds to it.
        let mut keys: Vec<_> = keys
            .into_iter()
            .map(|(k, h, held, name)| {
                let theme = (k == Key::Other && h.is_none()).then(|| name.and_then(|n| out.theme_key(n))).flatten();
                (k, h, held, theme)
            })
            .collect();
        keys.extend(button.map(|a| (Key::Other, None, false, Some(a))));
        for (k, h, held, mut theme) in keys {
            touched = true;
            // Enter does what the node with the focus does, nothing when that is none of psboot's actions.
            let k = match &focus {
                Some(at) if k == Key::Boot => {
                    theme = out.focused(at);
                    Key::Other
                }
                _ => k,
            };
            if !held {
                beeped = None;
            }
            // The key that brought the line, held, leaves it.
            if !held && note.take().is_some() {
                shown = None;
            }
            let (k, h) = match theme {
                Some(a @ (Action::NextAnchor | Action::PrevAnchor)) => {
                    let forward = a == Action::NextAnchor;
                    // In text, and with no tree to move in, the next or previous item.
                    let k = match out.anchor(focus.as_deref(), sel, forward, true) {
                        Some(Stop::Node(at)) => {
                            (focus, shown) = (Some(at), None);
                            Key::Other
                        }
                        // Back from a button to the menu, the picked item stays picked.
                        Some(Stop::Item(i)) => {
                            (sel, focus, shown) = (if focus.is_some() { sel } else { i }, None, None);
                            Key::Other
                        }
                        None if forward => Key::Right,
                        None => Key::Left,
                    };
                    (k, None)
                }
                Some(Action::Next) => (Key::Right, None),
                Some(Action::Prev) => (Key::Left, None),
                Some(Action::Back) => (Key::Back, None),
                Some(Action::Choose) => (Key::Boot, None),
                Some(Action::Edit) => (Key::Edit, None),
                Some(Action::Shell) => (Key::Shell, None),
                Some(Action::Off) => (k, Some(Hot::Off)),
                Some(Action::Restart) => (k, Some(Hot::Restart)),
                Some(Action::Help) => (k, Some(Hot::Help)),
                Some(Action::Version) => (k, Some(Hot::Version)),
                Some(Action::Themes) => (k, Some(Hot::Themes)),
                Some(Action::NextClass(class)) => {
                    sel = out.next_class(&items, sel, class.as_deref()).unwrap_or(sel);
                    if focus.take().is_some() {
                        shown = None;
                    }
                    (k, None)
                }
                None => (k, h),
            };
            // With the focus on a theme's button, Left and Right go from button to button, round to the menu; the
            // other arrows go back to the menu as it was.
            if let Some(at) = focus.clone()
                && matches!(k, Key::Up | Key::Down | Key::Left | Key::Right | Key::First | Key::Last)
            {
                let next =
                    matches!(k, Key::Left | Key::Right).then(|| out.anchor(Some(&at), sel, k == Key::Right, false));
                focus = match next.flatten() {
                    Some(Stop::Node(to)) => Some(to),
                    _ => None,
                };
                shown = None;
                continue;
            }
            match k {
                Key::Up => sel = out.step(sel, items.len(), false),
                Key::Down => sel = out.step(sel, items.len(), true),
                Key::Left => sel = sel.saturating_sub(1),
                Key::Right => sel = (sel + 1).min(items.len().saturating_sub(1)),
                Key::First => sel = 0,
                Key::Last => sel = items.len().saturating_sub(1),
                Key::Boot if sel < items.len() => picked = Some(pick(sel)),
                Key::Boot => {}
                Key::Shell if state & bind::COMMANDS != 0 => picked = Some(Choice::Shell),
                Key::Shell => {}
                Key::Back if back => picked = Some(Choice::Back),
                Key::Back => {}
                Key::Edit if sel < n && items[sel].edit => picked = Some(Choice::Edit(sel)),
                Key::Other => match h.map_or(Typed::Nothing, |h| typed(h, sel)) {
                    Typed::Nothing => {}
                    Typed::Note(n) => (note, shown) = (Some(n), None),
                    Typed::Go(i) => sel = i.min(items.len().saturating_sub(1)),
                    Typed::End => picked = h.map(|h| Choice::Hot(h, sel)),
                },
                Key::Edit => {}
            }
        }
        if let Some(p) = picked {
            break p;
        }
    };
    beep::stop();
    if matches!(choice, Choice::News(..)) {
        inputs.carry();
        crate::out::keep(out);
        return choice;
    }
    if !out.handed() {
        out.done();
        settle();
    }
    choice
}

/// The screen a menu kept when it went for news, when no menu takes it again: given up as a menu gives it up
/// for the entry picked, to the log over the boot logo or else the console.
pub fn let_go() {
    if let Some(mut out) = crate::out::kept()
        && !out.handed()
    {
        out.done();
        settle();
    }
}

/// The one corner icon of a list of what was found: look again.
pub fn again() -> Vec<Item> {
    let look = Look::system("refresh", "Search again", crate::accent::SYSTEM);
    vec![Item { title: "Search again".into(), look, ..Default::default() }]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Toward what it says, never back in its step; a new step from the start.
    #[test]
    fn a_bar_eased() {
        let bar = |step: &str, part| Bar { step: step.into(), part, ..Default::default() };
        let b = ease(None, bar("Downloading", Some(0.5)), 1.0);
        assert_eq!(b.at, 0.0);
        let b = ease(Some(&b), bar("Downloading", Some(0.5)), 0.1);
        assert!(b.at > 0.0 && b.at < 0.5);
        let b = ease(Some(&b), bar("Downloading", Some(0.5)), 10.0);
        assert_eq!(b.at, 0.5);
        assert_eq!(ease(Some(&b), bar("Downloading", Some(0.3)), 1.0).at, 0.5);
        assert_eq!(ease(Some(&b), bar("Installing", Some(0.9)), 1.0).at, 0.0);
        assert_eq!(ease(Some(&b), bar("Downloading", None), 1.0).at, 0.0);
    }
}
