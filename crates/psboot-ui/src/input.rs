//! Input for the menu: event devices and the serial console's keys.
use crate::evdev::{self, *};
use crate::pointer::{self, Act, Cursor};
use crate::tree::keys::KeyName;
use crate::{CONSOLE, POWER, bind, keymap, line, pad, serial};
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Key {
    Up,
    Down,
    Left,
    Right,
    First,
    Last,
    Boot,
    Shell,
    Back,
    Edit,
    Other,
}

/// What an input event is in the menu: [`bind::MENU`]'s, else Other for any other key pressed.
pub(crate) fn key(kind: u16, code: u16, value: i32) -> Option<Key> {
    let pressed = kind == EV_KEY && matches!(value, 1 | 2) && !BTN_MOUSE.contains(&code);
    bind::MENU.event(kind, code, value).or(pressed.then_some(Key::Other))
}

/// The keys of a device that were down when a screen opened it. One of them held on repeats, which is no key of this
/// screen: only when it is let go, or pressed again, is it one. Shift, Ctrl and Alt are held for the key after them.
struct Held(Vec<u8>);

impl Held {
    fn of(mut down: Vec<u8>) -> Held {
        for c in [KEY_LEFTSHIFT, KEY_RIGHTSHIFT, KEY_LEFTCTRL, KEY_RIGHTCTRL, KEY_LEFTALT, KEY_RIGHTALT] {
            down[usize::from(c) / 8] &= !(1 << (c % 8));
        }
        Held(down)
    }

    /// Whether an event is such a repeat. Anything else of the key ends that.
    fn stale(&mut self, (kind, code, value): Event) -> bool {
        if kind != EV_KEY || !evdev::has(&self.0, code) {
            return false;
        }
        if value != 2 {
            self.0[usize::from(code) / 8] &= !(1 << (code % 8));
        }
        value == 2
    }

    /// These that are still among `down`.
    fn still(&self, down: &[u8]) -> Held {
        Held(self.0.iter().zip(down).map(|(h, d)| h & d).collect())
    }
}

struct Dev {
    path: PathBuf,
    file: File,
    held: Held,
    kind: pointer::Kind,
    track: pointer::Track,
    /// Its profile, with the buttons it has, when it is a game pad.
    pad: Option<pad::Profile>,
    stick: Option<pad::Stick>,
}

/// What a key of a terminal on the serial console is in the menu.
pub(crate) fn term_key(k: line::Key) -> Key {
    bind::MENU.term(k).unwrap_or(Key::Other)
}

/// What a key the menu's binds leave does there ([`bind::hot`]): by the character it types, once when pressed, F1
/// as `h`.
pub(crate) fn hot(kind: u16, code: u16, value: i32, shift: bool) -> Option<bind::Hot> {
    if (kind, value) != (EV_KEY, 1) {
        return None;
    }
    bind::hot(if code == KEY_F1 { 'h' } else { keymap::typed(code, shift, false, false)? })
}

/// A key pressed as a BURG theme names it, for one psboot leaves unbound.
pub(crate) fn burg_key(kind: u16, code: u16, value: i32, shift: bool, ctrl: bool) -> Option<KeyName> {
    if (kind, value) != (EV_KEY, 1) {
        return None;
    }
    Some(match code {
        KEY_F1..=KEY_F10 => KeyName::F((code - KEY_F1 + 1) as u8),
        KEY_TAB => KeyName::Tab,
        KEY_DELETE => KeyName::Delete,
        KEY_BACKSPACE => KeyName::Backspace,
        KEY_SPACE => KeyName::Space,
        _ => match keymap::typed(code, shift && !ctrl, false, false)? {
            c if ctrl => KeyName::Ctrl(Some(c.to_ascii_lowercase()).filter(char::is_ascii_lowercase)?),
            c if c.is_ascii_graphic() => KeyName::Char(c),
            _ => return None,
        },
    })
}

/// The same of a key typed on a terminal.
pub(crate) fn burg_term_key(k: line::Key) -> Option<KeyName> {
    Some(match k {
        line::Key::Char(c) if c.is_ascii_graphic() => KeyName::Char(c),
        line::Key::Tab => KeyName::Tab,
        line::Key::Backspace => KeyName::Backspace,
        line::Key::Delete => KeyName::Delete,
        _ => return None,
    })
}

/// The same of a key typed on a terminal.
pub(crate) fn term_hot(k: line::Key) -> Option<bind::Hot> {
    match k {
        line::Key::Char(c) => bind::hot(c),
        _ => None,
    }
}

/// A terminal read a key at a time, without echo, until dropped.
pub(crate) struct Raw {
    fd: libc::c_int,
    was: libc::termios,
}

impl Raw {
    /// None when `fd` is no terminal.
    pub(crate) fn on(fd: libc::c_int) -> Option<Raw> {
        let mut t: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(fd, &mut t) } != 0 {
            return None;
        }
        let mut raw = t;
        // Ctrl-c, Ctrl-s and Ctrl-v are keys like the others.
        raw.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG | libc::IEXTEN);
        raw.c_iflag &= !(libc::ICRNL | libc::IXON);
        (raw.c_cc[libc::VMIN], raw.c_cc[libc::VTIME]) = (1, 0);
        unsafe { libc::tcsetattr(fd, libc::TCSANOW, &raw) };
        Some(Raw { fd, was: t })
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        unsafe { libc::tcsetattr(self.fd, libc::TCSANOW, &self.was) };
    }
}

/// The serial console's keys.
pub(crate) struct Term {
    /// First: dropped before the file is closed.
    _raw: Raw,
    file: File,
    keys: line::Decoder,
}

impl Term {
    pub(crate) fn open() -> Option<Term> {
        let file = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(CONSOLE).ok()?;
        Some(Term { _raw: Raw::on(file.as_raw_fd())?, file, keys: Default::default() })
    }
}

/// A key that counts as held for a hidden menu: a keyboard's, but not the power button that started the
/// machine, or a pad's button.
fn holds(code: u16) -> bool {
    (code < BTN_MISC && code != KEY_POWER) || BTN_PAD.contains(&code)
}

/// systemd-boot's look for a key as it starts, which shows a hidden menu: a key or a pad's button that is down,
/// or one pressed within the 100 ms it waits too; on a serial console, a byte that came. With what the character
/// the key types does in the menu ([`bind::hot`]), where it types one: an entry's own key boots that entry.
pub fn held() -> Option<Option<bind::Hot>> {
    keymap::load();
    let term = serial().then(Term::open).flatten();
    let devs = inputs();
    let of = |codes: Vec<u16>| (!codes.is_empty()).then(|| typed_held(&codes).and_then(bind::hot));
    let down = |f: &File| {
        let keys = evdev::down(f);
        of((0..=KEY_MAX as u16).filter(|&c| holds(c) && evdev::has(&keys, c)).collect())
    };
    if let Some(h) = devs.iter().find_map(down) {
        return Some(h);
    }
    let mut fds: Vec<_> = devs
        .iter()
        .chain(term.as_ref().map(|t| &t.file))
        .map(|f| libc::pollfd { fd: f.as_raw_fd(), events: libc::POLLIN, revents: 0 })
        .collect();
    unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, 100) };
    let mut b = [0u8; evdev::EVENT_SIZE * 32];
    let pressed = |mut f: &File| {
        let n = f.read(&mut b).unwrap_or(0);
        of(evdev::events(&b[..n]).filter(|&(t, c, v)| t == EV_KEY && v != 0 && holds(c)).map(|e| e.1).collect())
    };
    if let Some(h) = devs.iter().find_map(pressed) {
        return Some(h);
    }
    let mut t = term?;
    let n = t.file.read(&mut b).ok().filter(|&n| n > 0)?;
    let mut keys = t.keys.feed(&b[..n]);
    keys.extend(t.keys.flush());
    Some(match keys.first() {
        Some(&line::Key::Char(c)) => bind::hot(c),
        _ => None,
    })
}

/// Whether [`held`] finds a key.
pub fn key_held() -> bool {
    held().is_some()
}

/// Whether a key or a pad's button is down now, without waiting: a keyboard that came after [`held`] looked.
pub fn key_down() -> bool {
    inputs().iter().any(|f| {
        let keys = evdev::down(f);
        (0..=KEY_MAX as u16).any(|c| holds(c) && evdev::has(&keys, c))
    })
}

fn inputs() -> Vec<File> {
    let devs = fs::read_dir("/dev/input").into_iter().flatten().flatten().map(|e| e.path());
    devs.filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("event")))
        .filter_map(|p| OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(p).ok())
        .collect()
}

/// The character the keys `codes` held type: the first that is no Shift, with Shift if that is held too.
fn typed_held(codes: &[u16]) -> Option<char> {
    let shift = |c: &u16| matches!(*c, KEY_LEFTSHIFT | KEY_RIGHTSHIFT);
    keymap::typed(*codes.iter().find(|c| !shift(c))?, codes.iter().any(shift), false, false)
}

/// What a menu that ended for news had of its devices' keys held ([`Inputs::carry`]), for the menu that goes on.
static CARRIED: Mutex<Vec<(PathBuf, Vec<u8>)>> = Mutex::new(vec![]);

/// Event devices, the serial console's keys for the menu, and the pads' profiles.
pub(crate) struct Inputs {
    devs: Vec<Dev>,
    term: Option<Term>,
    profiles: Vec<pad::Profile>,
    /// For the first scan: the keys a menu before this one had as held, by device.
    carried: Vec<(PathBuf, Vec<u8>)>,
    /// A key held since before the screen repeated ([`Inputs::held`]).
    stale: bool,
}

impl Inputs {
    /// A screen's: a key that is down as it opens is none of its keys until it is let go.
    pub(crate) fn new(term: Option<Term>) -> Inputs {
        Inputs { carried: vec![], ..Inputs::resumed(term) }
    }

    /// A screen's, with the serial console's keys too when that is the console: whoever is at it answers what
    /// the screen asks, as in the menu.
    pub(crate) fn every() -> Inputs {
        Inputs::new(serial().then(Term::open).flatten())
    }

    /// The menu's, which may go on from one that ended for news: a key pressed in that one and held on repeats here.
    pub(crate) fn resumed(term: Option<Term>) -> Inputs {
        keymap::load();
        let carried = std::mem::take(&mut *CARRIED.lock().unwrap_or_else(|e| e.into_inner()));
        Inputs { devs: vec![], term, profiles: pad::profiles(), carried, stale: false }
    }

    /// The menu ends for news: the next one's [`Inputs::resumed`] go on from these.
    pub(crate) fn carry(&self) {
        let held = self.devs.iter().map(|d| (d.path.clone(), d.held.0.clone())).collect();
        *CARRIED.lock().unwrap_or_else(|e| e.into_inner()) = held;
    }

    /// Whether a key held since before the screen repeated since this was last asked: no key, but someone is there.
    pub(crate) fn held(&mut self) -> bool {
        std::mem::take(&mut self.stale)
    }

    /// The profile of the pad that came last.
    pub(crate) fn pad(&self) -> Option<&pad::Profile> {
        self.devs.iter().rev().find_map(|d| d.pad.as_ref())
    }

    /// Opens event devices it does not have yet; true when a pad was one of them. A keyboard or touchpad that
    /// comes late (a Mac's, after its firmware) is no input.
    pub(crate) fn scan(&mut self) -> bool {
        let (mut pads, carried) = (false, std::mem::take(&mut self.carried));
        for e in fs::read_dir("/dev/input").into_iter().flatten().flatten() {
            let p = e.path();
            if !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("event"))
                || self.devs.iter().any(|d| d.path == p)
            {
                continue;
            }
            if let Ok(f) = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(&p) {
                evdev::grab(&f);
                let down = evdev::down(&f);
                let held = match carried.iter().find(|c| c.0 == p) {
                    Some(c) => Held(c.1.clone()).still(&down),
                    None => Held::of(down),
                };
                let pad = pad::find(&self.profiles, &f).map(|i| self.profiles[i].having(&evdev::bits(&f, EV_KEY)));
                let kind = pointer::kind(&f);
                let stick = pad.as_ref().and_then(|_| pad::Stick::of(&f));
                pads |= pad.is_some();
                self.devs.push(Dev { path: p, kind, file: f, held, track: Default::default(), pad, stick });
            }
        }
        pads
    }

    /// Keys typed on the serial console.
    pub(crate) fn term(&mut self) -> Vec<line::Key> {
        let Some(t) = &mut self.term else { return vec![] };
        let mut b = [0u8; 64];
        match t.file.read(&mut b) {
            Ok(n @ 1..) => t.keys.feed(&b[..n]),
            // Nothing came after what it waits on: an Esc was the key, not the start of an arrow's.
            _ => t.keys.flush(),
        }
    }

    /// Type, code, value, a pad's keys as its profile has them; and what they did to the cursor.
    pub(crate) fn events(&mut self, wait: Duration, cur: &mut Cursor) -> (Vec<(u16, u16, i32)>, Vec<Act>) {
        let mut fds: Vec<_> = self
            .devs
            .iter()
            .map(|d| &d.file)
            .chain(self.term.as_ref().map(|t| &t.file))
            .map(|f| libc::pollfd { fd: f.as_raw_fd(), events: libc::POLLIN, revents: 0 })
            .collect();
        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, wait.as_millis() as _) };
        let (mut out, mut acts, stale) = (vec![], vec![], &mut self.stale);
        self.devs.retain_mut(|d| {
            let mut b = [0u8; evdev::EVENT_SIZE * 64];
            // All it has: a touchpad sends more in a frame of the menu than one read takes.
            loop {
                let n = match d.file.read(&mut b) {
                    Ok(n) => n,
                    Err(e) => {
                        return matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted);
                    }
                };
                for ev in evdev::events(&b[..n]) {
                    if d.held.stale(ev) {
                        *stale = true;
                        continue;
                    }
                    // The kernel dropped some: a touch goes on from where it is now.
                    if ev.0 == EV_SYN && ev.1 == SYN_DROPPED {
                        d.track = Default::default();
                    }
                    if let (Some(f), (EV_KEY, KEY_POWER, 1)) = (POWER.get(), ev) {
                        f();
                    }
                    acts.extend(cur.event(d.kind, &mut d.track, ev));
                    out.extend(match (&d.pad, ev) {
                        (Some(p), (EV_KEY, code, v)) => p.key(code).map(|c| (EV_KEY, c, v)),
                        (Some(_), (EV_ABS, code @ (ABS_X | ABS_Y), v)) => {
                            d.stick.as_mut().and_then(|s| s.event(code, v))
                        }
                        (None, (kind, code, _)) if pad::stray(kind, code) => None,
                        _ => Some(ev),
                    });
                }
                if n < b.len() {
                    return true;
                }
            }
        });
        (out, acts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn burg_keys() {
        // F9, Tab, n (49), N, Ctrl-n, a release, an arrow.
        assert_eq!(burg_key(1, 67, 1, false, false), Some(KeyName::F(9)));
        assert_eq!(burg_key(1, 15, 1, false, false), Some(KeyName::Tab));
        assert_eq!(burg_key(1, 49, 1, false, false), Some(KeyName::Char('n')));
        assert_eq!(burg_key(1, 49, 1, true, false), Some(KeyName::Char('N')));
        assert_eq!(burg_key(1, 49, 1, true, true), Some(KeyName::Ctrl('n')));
        assert_eq!((burg_key(1, 49, 0, false, false), burg_key(1, 49, 2, false, false)), (None, None));
        assert_eq!(burg_key(1, 103, 1, false, false), None);
        assert_eq!(burg_term_key(line::Key::Char('q')), Some(KeyName::Char('q')));
    }

    #[test]
    fn keys() {
        assert_eq!(key(1, 108, 1), Some(Key::Down));
        assert_eq!(key(1, 108, 2), Some(Key::Down));
        assert_eq!(key(1, 108, 0), None);
        assert_eq!(key(3, 0x11, -1), Some(Key::Up));
        assert_eq!(key(3, 0x11, 0), None);
        assert_eq!(key(3, 0x01, 200), None);
        assert_eq!(key(1, 0x130, 1), Some(Key::Boot));
        assert_eq!((key(1, 0x133, 1), key(1, 18, 1)), (Some(Key::Edit), Some(Key::Edit)));
        assert_eq!((key(1, 1, 1), key(1, 0x131, 1)), (Some(Key::Back), Some(Key::Back)));
        assert_eq!(key(3, 0x10, 1), Some(Key::Right));
        assert_eq!((key(1, 46, 1), key(1, 0x134, 1)), (Some(Key::Shell), Some(Key::Shell)));
        assert_eq!(key(1, 0x110, 1), None);
        let mut d = line::Decoder::default();
        let term = |b: &[u8], d: &mut line::Decoder| d.feed(b).into_iter().map(term_key).collect::<Vec<_>>();
        assert_eq!(
            term(b"\x1b[B\x1bOA\x1b[C\rcex\x10\x1b[5~\x1b", &mut d),
            [Key::Down, Key::Up, Key::Right, Key::Boot, Key::Shell, Key::Edit, Key::Other, Key::Up, Key::First]
        );
        assert_eq!(d.flush().into_iter().map(term_key).collect::<Vec<_>>(), [Key::Back]);
        // Typed keys: with Shift another, once for a press, F1 for help; the menu's binds come first.
        use bind::Hot;
        assert_eq!(
            (key(1, 32, 1), hot(1, 32, 1, false), hot(1, 32, 1, true)),
            (Some(Key::Other), Some(Hot::Preferred), Some(Hot::Default))
        );
        assert_eq!(
            (hot(1, 32, 2, false), hot(1, 32, 0, false), hot(1, KEY_F1, 1, false)),
            (None, None, Some(Hot::Help))
        );
        assert_eq!(
            (hot(1, 3, 1, false), hot(1, 48, 1, false), hot(1, 48, 1, true)),
            (Some(Hot::Entry(1)), None, Some(Hot::Restart))
        );
        assert_eq!((term_hot(line::Key::Char('T')), term_hot(line::Key::Up)), (Some(Hot::Shorter), None));
    }

    /// Enter and Shift are down as a screen opens: Enter is no key until it is let go or pressed again, Shift is.
    #[test]
    fn a_key_held_before_the_screen() {
        let bit = |b: &mut Vec<u8>, c: u16| b[usize::from(c) / 8] |= 1 << (c % 8);
        let mut down = vec![0u8; KEY_MAX / 8 + 1];
        [KEY_ENTER, KEY_LEFTSHIFT].into_iter().for_each(|c| bit(&mut down, c));
        let stale = |h: &mut Held, code, values: &[i32]| -> Vec<bool> {
            values.iter().map(|&v| h.stale((EV_KEY, code, v))).collect()
        };
        let mut h = Held::of(down.clone());
        assert_eq!(stale(&mut h, KEY_ENTER, &[2, 2, 0, 1, 2, 0]), [true, true, false, false, false, false]);
        assert_eq!(stale(&mut h, KEY_LEFTSHIFT, &[2, 0]), [false, false]);
        assert_eq!(stale(&mut h, KEY_DOWN, &[1, 2, 0]), [false, false, false]);
        // Pressed again, its release not seen.
        let mut h = Held::of(down.clone());
        assert_eq!(stale(&mut h, KEY_ENTER, &[2, 1, 2]), [true, false, false]);
        assert!(!h.stale((EV_ABS, KEY_ENTER, 2)));
        // A menu that goes on from another: held there and still down is held here, pressed there is not.
        let was = Held::of(down);
        let mut now = vec![0u8; KEY_MAX / 8 + 1];
        bit(&mut now, KEY_DOWN);
        let mut h = was.still(&now);
        assert_eq!((h.stale((EV_KEY, KEY_DOWN, 2)), h.stale((EV_KEY, KEY_ENTER, 2))), (false, false));
        bit(&mut now, KEY_ENTER);
        assert!(was.still(&now).stale((EV_KEY, KEY_ENTER, 2)));
    }

    #[test]
    fn held_keys_type() {
        // l, Shift and l, Shift alone; 2, Esc, a pad's button.
        assert_eq!(
            (typed_held(&[38]), typed_held(&[KEY_RIGHTSHIFT, 38]), typed_held(&[KEY_LEFTSHIFT])),
            (Some('l'), Some('L'), None)
        );
        assert_eq!((typed_held(&[3]), typed_held(&[1]), typed_held(&[0x130])), (Some('2'), None, None));
    }
}
