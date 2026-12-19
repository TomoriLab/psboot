//! Messages and questions on the screen.
use crate::bind::{self, Read};
use crate::evdev::*;
use crate::input::{Inputs, Key, Term};
use crate::out::{OnScreen, Out, or, safe};
use crate::pointer::{Act, Cursor};
use crate::{CONSOLE, serial};
use psboot_core::log;
use std::fs::OpenOptions;
use std::time::Duration;

/// A message on the screen, or the console, while something takes a while; gone when dropped.
pub struct Busy {
    out: Option<OnScreen>,
}

pub fn busy(title: &str, text: &str, note: &str) -> Busy {
    let mut b = Busy { out: OnScreen::open() };
    b.say(title, text, note);
    b
}

impl Busy {
    /// Another message, on the same screen: no console in between.
    pub fn say(&mut self, title: &str, text: &str, note: &str) {
        log!("{text}");
        if let Some(out) = &mut self.out {
            let cur = Cursor::new(0, 0);
            if !out.ask(text, note, false, &[], None, &cur) {
                out.prompt(title, text, None, false, note, None, &cur, &[]);
            }
        }
    }
}

/// What the pointer did on a screen with hints: the one clicked, by its place; else the cursor is where it went.
fn clicked(out: &mut Out, cur: &Cursor, acts: &[Act]) -> Option<usize> {
    if acts.is_empty() {
        return None;
    }
    let hit = out.hint(cur).filter(|_| acts.iter().any(|a| matches!(a, Act::Click)));
    if hit.is_none() {
        out.point(cur);
    }
    hit
}

/// A message on the screen until Enter, Esc, a pad's button or a click on what says so; on the console, only
/// logged.
pub fn tell(title: &str, label: &str, note: &str) {
    log!("{label}");
    let Some(mut out) = OnScreen::open() else { return };
    let mut inputs = Inputs::every();
    let mut cur = out.cursor();
    let ok = |&(kind, code, v): &(u16, u16, i32)| kind == EV_KEY && v == 1 && bind::TELL.event(kind, code, v).is_some();
    let (mut shown, mut card) = (false, false);
    loop {
        inputs.scan();
        if out.pad(inputs.pad()) || !shown || (card && out.hover_moved(&cur)) {
            let keys = bind::TELL.hints(0);
            card = out.ask(label, note, false, &keys, Some(0), &cur);
            if !card {
                out.prompt(title, label, None, false, note, None, &cur, &keys);
            }
            shown = true;
        }
        let (events, acts) = inputs.events(Duration::from_millis(100), &mut cur);
        let typed = inputs.term().into_iter().any(|k| bind::TELL.term(k).is_some());
        if events.iter().any(ok) || typed || clicked(&mut out, &cur, &acts).is_some() {
            break;
        }
    }
}

/// A question on the screen, or the console without one: true for Enter, a pad's button for it or a click on what
/// says so, false for Esc.
pub fn confirm(title: &str, label: &str, note: &str) -> bool {
    confirm_to(title, label, note, "boot")
}

/// [`confirm`] for a question that is not about booting: `verb` is what the hints say Enter does ("stop", "enroll").
pub fn confirm_to(title: &str, label: &str, note: &str, verb: &str) -> bool {
    log!("{label}");
    // Booting what is not to be trusted, and enrolling keys, come with a warning.
    let warn = matches!(verb, "boot" | "enroll");
    let mut screen = OnScreen::open();
    let mut console = match screen {
        Some(_) => None,
        None => OpenOptions::new().write(true).open(CONSOLE).ok().map(Out::text),
    };
    let Some(out) = screen.as_deref_mut().or(console.as_mut()) else { return false };
    let mut inputs = Inputs::every();
    let mut cur = out.cursor();
    let (mut shown, mut card) = (false, false);
    let yes = loop {
        inputs.scan();
        if out.pad(inputs.pad()) || !shown || (card && out.hover_moved(&cur)) {
            // Text has no hints: the keys go under the note.
            let or = |key, act| or(inputs.pad(), key, bind::CONFIRM.on(act));
            let keys = format!("{}: {verb}   {}: back", or("Enter", Key::Boot), or("Esc", Key::Back));
            let text = format!("{}\n\n  {keys}", note.replace('\n', "\n  "));
            let note = if out.pic.is_some() { note } else { &text };
            let keys = bind::confirm(verb);
            card = out.ask(label, note, warn, &keys, Some(0), &cur);
            if !card {
                out.prompt(title, label, None, false, note, None, &cur, &keys);
            }
            shown = true;
        }
        // A key held since the menu repeats: only one pressed now counts.
        let (events, acts) = inputs.events(Duration::from_millis(100), &mut cur);
        let pressed = events.into_iter().filter(|e| e.0 != EV_KEY || e.2 == 1);
        let pressed = pressed.filter_map(|(t, c, v)| bind::CONFIRM.event(t, c, v));
        let pressed = pressed.chain(clicked(out, &cur, &acts).and_then(|i| bind::CONFIRM.hint(0, i)));
        let keys: Vec<Key> = pressed.chain(inputs.term().into_iter().filter_map(|k| bind::CONFIRM.term(k))).collect();
        if let Some(k) = keys.first() {
            break *k == Key::Boot;
        }
    };
    if let Some(c) = &mut console {
        c.done();
    }
    yes
}

/// Text to read on the screen, from its end, scrolled with the arrows or d-pad and a page at a time, until
/// Enter, Esc, a pad's button or a click on what says so; on the console, only printed.
pub fn show(title: &str, head: &str, text: &str) {
    page(title, head, text, false)
}

/// [`show`] from the text's start; the serial console's menu waits for a key before it draws over it.
pub fn read(title: &str, head: &str, text: &str) {
    page(title, head, text, true)
}

fn page(title: &str, head: &str, text: &str, top: bool) {
    let Some(mut out) = OnScreen::open() else {
        println!("{}", safe(&text.replace('\t', "    ")));
        if let Some(term) = (top && serial()).then(Term::open).flatten() {
            println!("\n  Any key: back");
            let mut inputs = Inputs::new(Some(term));
            while inputs.term().is_empty() {
                inputs.events(Duration::from_millis(200), &mut Cursor::new(0, 0));
            }
        }
        return;
    };
    let mut inputs = Inputs::every();
    let mut cur = out.cursor();
    let (mut first, mut dirty, mut per) = (if top { 0 } else { usize::MAX }, true, 1);
    'read: loop {
        if dirty {
            (first, per) = out.page(title, head, text, first, &cur);
            dirty = false;
        }
        inputs.scan();
        dirty |= out.pad(inputs.pad());
        let (events, acts) = inputs.events(Duration::from_millis(100), &mut cur);
        let done = clicked(&mut out, &cur, &acts).and_then(|i| bind::READ.hint(0, i)).filter(|a| *a == Read::Done);
        let typed = inputs.term().into_iter().filter_map(|k| bind::READ.term(k));
        let keys = events.into_iter().filter_map(|(kind, code, v)| bind::READ.event(kind, code, v));
        for act in keys.chain(typed).chain(done) {
            let before = first;
            match act {
                Read::Done => break 'read,
                Read::PageUp => first = first.saturating_sub(per),
                Read::PageDown => first += per,
                Read::Up => first = first.saturating_sub(1),
                Read::Down => first += 1,
                Read::First => first = 0,
                Read::Last => first = usize::MAX,
            }
            dirty |= first != before;
        }
    }
}
