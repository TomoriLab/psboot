use crate::{Opts, Root, disk, each, log, menu, modules, no_menu, plugins};
use std::fs;
use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant};

/// How long psboot.root= is waited for when psboot.wait= does not say.
const ROOT_WAIT: Duration = Duration::from_secs(30);
/// How long a root with entries is waited for before one that boots without them is the default: a disk with
/// entries may come later than one without.
const UNLISTED_WAIT: Duration = Duration::from_secs(5);
/// How long the root is looked for at most before the menu, when there is one: then the rest of the wait goes on
/// behind it. Less once the devices [`SETTLED`] with none.
const MENU_AFTER: Duration = Duration::from_secs(3);
/// No device came or went and no driver loaded for this long: a root that is not there yet is no disk's that is
/// being found, and one without entries will do ([`Search::settle`]).
pub(crate) const SETTLED: Duration = Duration::from_secs(1);

/// Where [`find_root`] is in its wait: a look when it is time, by the loop that waits for the root or by the
/// menu each second.
pub(crate) struct Search {
    started: Instant,
    until: Instant,
    /// From then on a root without entries will do.
    unlisted_from: Duration,
    /// The block devices at the last look, and when that was.
    seen: Vec<std::ffi::OsString>,
    tried: Option<Instant>,
    /// [`Plugin::unlock`](crate::Plugin::unlock) was asked.
    asked: bool,
    settled: bool,
}

/// What a [`Search::step`] did.
#[derive(Debug, PartialEq)]
pub(crate) enum Step {
    /// It looked: the root, or none yet.
    Looked(Option<PathBuf>),
    /// Not yet time to look.
    Later,
    /// The wait is over.
    Over,
}

impl Search {
    pub(crate) fn new(wait: Duration, now: Instant) -> Search {
        // Looked for once more before the wait is over, however short.
        let unlisted_from = UNLISTED_WAIT.min(wait.saturating_sub(Duration::from_secs(1)));
        Search {
            started: now,
            until: now + wait,
            unlisted_from,
            seen: vec![],
            tried: None,
            asked: false,
            settled: false,
        }
    }

    /// The devices settled at `now`: a root without entries will do from then on, and it looks again at once.
    /// False when they had.
    pub(crate) fn settle(&mut self, now: Instant) -> bool {
        if std::mem::replace(&mut self.settled, true) {
            return false;
        }
        self.unlisted_from = self.unlisted_from.min(now.saturating_duration_since(self.started));
        self.tried = None;
        true
    }

    /// A look at `now` when it is time: the first, a second after the last, or when the block devices changed
    /// (`blocks` is what they are now). `look` is told whether a root without entries will do.
    pub(crate) fn step(
        &mut self,
        now: Instant,
        blocks: Vec<std::ffi::OsString>,
        look: impl FnOnce(bool) -> Option<PathBuf>,
    ) -> Step {
        if self.over(now) {
            return Step::Over;
        }
        if blocks == self.seen && self.tried.is_some_and(|t| now < t + Duration::from_secs(1)) {
            return Step::Later;
        }
        (self.seen, self.tried) = (blocks, Some(now));
        Step::Looked(look(now.saturating_duration_since(self.started) >= self.unlisted_from))
    }

    /// The wait is over at `now`, after one look at least.
    fn over(&self, now: Instant) -> bool {
        self.tried.is_some() && now >= self.until
    }

    /// Whether a passphrase may be asked for after a look at `now` that found no root: once, when the devices
    /// `settled`, so that every locked volume is there to be named and opened. Without that from [`MENU_AFTER`] on,
    /// or at a shorter wait's last look.
    fn asks(&self, now: Instant, settled: bool) -> bool {
        let wait = self.until.saturating_duration_since(self.started);
        let late = MENU_AFTER.min(wait.saturating_sub(Duration::from_secs(1)));
        !self.asked && (settled || now.saturating_duration_since(self.started) >= late)
    }

    /// Whether it looked `after` its start or later.
    fn looked_after(&self, after: Duration) -> bool {
        self.tried.is_some_and(|t| t >= self.started + after)
    }
}

/// The block devices there are now.
fn blocks() -> Vec<std::ffi::OsString> {
    fs::read_dir("/sys/class/block").into_iter().flatten().flatten().map(|e| e.file_name()).collect()
}

/// The first of `specs` there is, else with none the first root by its partition type: with entries, or without
/// them when `unlisted`. The plugins make theirs first ([`Plugin::devices`](crate::Plugin::devices)).
fn look(specs: &[impl AsRef<str>], unlisted: bool) -> Option<PathBuf> {
    each(|p| p.devices());
    if !specs.is_empty() {
        return specs.iter().find_map(|s| disk::find(s.as_ref()));
    }
    // Its own disk's partitions come first.
    psboot_core::home::find();
    disk::by_type().or_else(|| unlisted.then(disk::by_type_unlisted)?)
}

/// `s` waited out with a look when it is time, until the root is there, the wait is over, it looked `by` its
/// start or later, or with `early` once the devices [`SETTLED`] and a look after found none. One plugin may
/// unlock a volume once when none is there ([`Plugin::unlock`](crate::Plugin::unlock)), when [`Search::asks`] says so.
fn wait_for(specs: &[impl AsRef<str>], s: &mut Search, by: Duration, early: bool) -> Option<PathBuf> {
    while !s.looked_after(by) {
        match s.step(Instant::now(), blocks(), |unlisted| look(specs, unlisted)) {
            Step::Looked(Some(dev)) => return Some(dev),
            Step::Looked(None) => {
                if s.asks(Instant::now(), modules::settled(SETTLED))
                    && let Some(more) = plugins().iter().find_map(|p| p.unlock())
                {
                    s.asked = true;
                    if more {
                        s.tried = None;
                    }
                }
            }
            Step::Later if early && modules::settled(SETTLED) => {
                if !s.settle(Instant::now()) {
                    return None;
                }
            }
            Step::Later => sleep(Duration::from_millis(100)),
            Step::Over => return None,
        }
    }
    None
}

/// The first of `specs` ([`disk::find`]'s names; none: the first root by its partition type, with entries, or
/// after [`UNLISTED_WAIT`] without) there is, looked for once a second and as a block device comes, until `wait`
/// is over. The plugins make theirs before each look ([`Plugin::devices`]), and one may unlock a volume once
/// when none is there ([`Plugin::unlock`]).
///
/// [`Plugin::devices`]: crate::Plugin::devices
/// [`Plugin::unlock`]: crate::Plugin::unlock
pub fn find_root(specs: &[&str], wait: Duration) -> Option<PathBuf> {
    wait_for(specs, &mut Search::new(wait, Instant::now()), wait, false)
}

/// The root looked for behind the menu for the rest of its wait ([`MENU_AFTER`]): the menu steps it each second,
/// and never asks [`Plugin::unlock`](crate::Plugin::unlock), which may ask on the screen.
pub(crate) struct Behind {
    pub(crate) specs: Vec<String>,
    pub(crate) search: Search,
    /// "no root", or "psboot.root=... not".
    pub(crate) what: String,
    pub(crate) wait: Duration,
}

impl Behind {
    /// Why nothing boots yet while it looks: in the log, not on the menu.
    pub(crate) fn note(&self) -> String {
        format!("{} found yet: looking until {}s", self.what, self.wait.as_secs())
    }

    /// Why nothing boots once the wait is over.
    pub(crate) fn over(&self) -> String {
        format!("{} found after {}s", self.what, self.wait.as_secs())
    }

    pub(crate) fn step(&mut self) -> Step {
        let specs = &self.specs;
        self.search.step(Instant::now(), blocks(), |unlisted| look(specs, unlisted))
    }

    /// The rest of the wait, with no menu to look behind.
    pub(crate) fn wait(mut self) -> Result<PathBuf, String> {
        wait_for(&self.specs, &mut self.search, self.wait, false).ok_or_else(|| self.over())
    }
}

/// How long of `wait` the root is looked for before anything else: with a `menu`, the rest is behind it.
fn first_wait(wait: Duration, menu: bool) -> Duration {
    if menu { MENU_AFTER.min(wait) } else { wait }
}

/// psboot.root=, else the first root by its partition type; an error when there is none: no other root stands
/// in for psboot.root=. With a menu to show, the root is looked for until the devices settled, [`MENU_AFTER`] at
/// most: not there by then, the rest of the wait goes on behind the menu ([`menu::behind`]).
pub(crate) fn default_root(o: &Opts) -> Result<PathBuf, String> {
    let wait = o.wait.map_or(ROOT_WAIT, Duration::from_secs);
    let specs: Vec<String> = o.root.iter().cloned().collect();
    let what = o.root.as_ref().map_or("no root".into(), |r| format!("psboot.root={r} not"));
    let menu = !no_menu(o);
    let mut search = Search::new(wait, Instant::now());
    if let Some(dev) = wait_for(&specs, &mut search, first_wait(wait, menu), menu) {
        return Ok(dev);
    }
    let over = search.over(Instant::now());
    let b = Behind { specs, search, what, wait };
    if !menu || over {
        return Err(b.over());
    }
    log!("{} found yet: the boot menu, and the root looked for behind it until {}s", b.what, wait.as_secs());
    let note = b.note();
    menu::behind(b);
    Err(note)
}

/// Every root on the disks, the plugins looking on.
pub(crate) fn scan() -> Vec<Root> {
    each(|p| p.devices());
    if let Some((dev, dir)) = plugins().iter().find_map(|p| p.home()) {
        psboot_core::home::set(dev, dir);
    }
    let roots = disk::scan(&mut |dev, root| each(|p| p.scanning(dev, root)));
    each(|p| p.scanned(&roots));
    roots
}

#[cfg(test)]
mod tests {
    use super::*;

    /// [`wait_for`]'s loop on a clock of its own, 100 ms a pause, `found` saying what a look at a time finds and
    /// `settled` whether the devices settled then (none: no `early`): the root, when it ended, and each look's
    /// time and whether a root without entries would do.
    fn waited(
        s: &mut Search,
        t0: Instant,
        by: Duration,
        found: impl Fn(Duration, bool) -> Option<PathBuf>,
        settled: Option<&dyn Fn(Duration) -> bool>,
    ) -> (Option<PathBuf>, Duration, Vec<(Duration, bool)>) {
        let (mut now, mut looks) = (t0, vec![]);
        while !s.looked_after(by) {
            let at = now - t0;
            let look = |unlisted| {
                looks.push((at, unlisted));
                found(at, unlisted)
            };
            match s.step(now, vec![], look) {
                Step::Looked(Some(dev)) => return (Some(dev), at, looks),
                Step::Looked(None) => {}
                Step::Later if settled.is_some_and(|f| f(at)) => {
                    if !s.settle(now) {
                        return (None, at, looks);
                    }
                }
                Step::Later => now += Duration::from_millis(100),
                Step::Over => return (None, at, looks),
            }
        }
        (None, now - t0, looks)
    }

    const S: fn(u64) -> Duration = Duration::from_secs;
    const MS: fn(u64) -> Duration = Duration::from_millis;

    #[test]
    fn the_root_at_once() {
        let t0 = Instant::now();
        let mut s = Search::new(ROOT_WAIT, t0);
        let (dev, at, looks) =
            waited(&mut s, t0, first_wait(ROOT_WAIT, true), |_, _| Some("/dev/vda2".into()), Some(&|_| true));
        assert_eq!((dev, at, looks), (Some("/dev/vda2".into()), S(0), vec![(S(0), false)]));
    }

    #[test]
    fn the_menu_once_the_devices_settled() {
        let t0 = Instant::now();
        // Settled from the start: one look more, which takes a root without entries, then the menu.
        let mut s = Search::new(ROOT_WAIT, t0);
        let (dev, at, looks) = waited(&mut s, t0, first_wait(ROOT_WAIT, true), |_, _| None, Some(&|_| true));
        assert_eq!((dev, at, looks), (None, S(0), vec![(S(0), false), (S(0), true)]));
        let mut s = Search::new(ROOT_WAIT, t0);
        let unlisted = |_, u: bool| u.then(|| PathBuf::from("/dev/unlisted"));
        let (dev, at, _) = waited(&mut s, t0, first_wait(ROOT_WAIT, true), unlisted, Some(&|_| true));
        assert_eq!((dev, at), (Some("/dev/unlisted".into()), S(0)));
        // Settled at 1.5 s: looked for each second until then, the menu then.
        let mut s = Search::new(ROOT_WAIT, t0);
        let (dev, at, looks) = waited(&mut s, t0, first_wait(ROOT_WAIT, true), |_, _| None, Some(&|at| at >= MS(1500)));
        assert_eq!((dev, at), (None, MS(1500)));
        assert_eq!(looks, [(S(0), false), (S(1), false), (MS(1500), true)]);
        // Behind the menu a second after that look.
        assert_eq!(s.step(t0 + MS(2000), vec![], |_| None), Step::Later);
        assert_eq!(
            s.step(t0 + MS(2600), vec![], |u| u.then(|| "/dev/sda1".into())),
            Step::Looked(Some("/dev/sda1".into()))
        );
        // Never settled: MENU_AFTER at most.
        let mut s = Search::new(ROOT_WAIT, t0);
        let (dev, at, _) = waited(&mut s, t0, first_wait(ROOT_WAIT, true), |_, _| None, Some(&|_| false));
        assert_eq!((dev, at), (None, MENU_AFTER));
    }

    #[test]
    fn the_root_behind_the_menu() {
        let t0 = Instant::now();
        let mut s = Search::new(ROOT_WAIT, t0);
        // Once a second until the menu, the devices never settled.
        let (dev, at, looks) = waited(&mut s, t0, first_wait(ROOT_WAIT, true), |_, _| None, None);
        assert_eq!((dev, at), (None, MENU_AFTER));
        let wanted: Vec<_> = (0..=3).map(|n| (S(n), false)).collect();
        assert_eq!(looks, wanted);
        // The menu's seconds: not before one has gone by, then the root that came.
        let at = |ms| t0 + Duration::from_millis(ms);
        let tick = |s: &mut Search, ms| s.step(at(ms), vec![], |_| (ms >= 6000).then(|| PathBuf::from("/dev/sda1")));
        assert_eq!(tick(&mut s, 3500), Step::Later);
        assert_eq!(tick(&mut s, 4100), Step::Looked(None));
        assert_eq!(tick(&mut s, 5100), Step::Looked(None));
        assert_eq!(tick(&mut s, 6100), Step::Looked(Some("/dev/sda1".into())));
        // A block device that came is looked at before the second is over.
        let mut s = Search::new(ROOT_WAIT, t0);
        let sda = || vec!["sda".into()];
        assert_eq!(s.step(t0, sda(), |_| None), Step::Looked(None));
        assert_eq!(s.step(at(300), sda(), |_| None), Step::Later);
        assert_eq!(s.step(at(300), vec!["sda".into(), "sda1".into()], |_| None), Step::Looked(None));
    }

    #[test]
    fn no_root_in_the_wait() {
        let t0 = Instant::now();
        let mut s = Search::new(ROOT_WAIT, t0);
        waited(&mut s, t0, first_wait(ROOT_WAIT, true), |_, _| None, None);
        // Behind the menu each second to the end: then over, with no look more.
        for n in 4..30 {
            assert_eq!(s.step(t0 + S(n), vec![], |_| None), Step::Looked(None), "{n}s");
        }
        assert_eq!(s.step(t0 + S(30), vec![], |_| panic!("looked after the wait")), Step::Over);
        assert!(s.over(t0 + S(30)) && !s.over(t0 + S(29)));
        // Without a menu the whole wait here, as before.
        let mut s = Search::new(ROOT_WAIT, t0);
        let (dev, at, looks) = waited(&mut s, t0, first_wait(ROOT_WAIT, false), |_, _| None, None);
        assert_eq!((dev, at, looks.len()), (None, ROOT_WAIT, 30));
    }

    #[test]
    fn a_wait_shorter_than_the_menus() {
        // psboot.wait=2: the whole wait before the menu, a root without entries in its last second.
        let (t0, wait) = (Instant::now(), S(2));
        assert_eq!(first_wait(wait, true), wait);
        let mut s = Search::new(wait, t0);
        let (dev, at, looks) = waited(&mut s, t0, first_wait(wait, true), |_, _| None, None);
        assert_eq!((dev, at, looks), (None, wait, vec![(S(0), false), (S(1), true)]));
        assert!(s.over(t0 + at));
        // psboot.wait=0: one look.
        let mut s = Search::new(S(0), t0);
        let (dev, _, looks) = waited(&mut s, t0, first_wait(S(0), true), |_, _| None, None);
        assert_eq!((dev, looks), (None, vec![(S(0), true)]));
    }

    #[test]
    fn a_root_without_entries_after_a_while() {
        // One with entries comes at 7 s; the one without is there all along, and does from 5 s.
        let t0 = Instant::now();
        let found = |at: Duration, unlisted: bool| match (at >= S(7), unlisted) {
            (true, _) => Some(PathBuf::from("/dev/listed")),
            (false, true) => Some(PathBuf::from("/dev/unlisted")),
            (false, false) => None,
        };
        // With a menu, the devices never settled: behind it.
        let mut s = Search::new(ROOT_WAIT, t0);
        assert_eq!(waited(&mut s, t0, first_wait(ROOT_WAIT, true), found, None).0, None);
        assert_eq!(s.step(t0 + S(4), vec![], |u| found(S(4), u)), Step::Looked(None));
        assert_eq!(s.step(t0 + S(5), vec![], |u| found(S(5), u)), Step::Looked(Some("/dev/unlisted".into())));
        let mut s = Search::new(ROOT_WAIT, t0);
        let (dev, at, _) = waited(&mut s, t0, ROOT_WAIT, found, None);
        assert_eq!((dev, at), (Some("/dev/unlisted".into()), UNLISTED_WAIT), "without a menu");
    }

    #[test]
    fn a_passphrase_once_the_devices_settled() {
        let t0 = Instant::now();
        let mut s = Search::new(ROOT_WAIT, t0);
        assert!(!s.asks(t0, false) && s.asks(t0, true), "not while disks still come");
        assert!(!s.asks(t0 + S(2), false) && s.asks(t0 + MENU_AFTER, false), "they never settle");
        s.asked = true;
        assert!(!s.asks(t0 + S(9), true), "once");
        // A wait too short for that: at its last look.
        assert!(Search::new(S(0), t0).asks(t0, false));
        assert!(!Search::new(S(2), t0).asks(t0, false) && Search::new(S(2), t0).asks(t0 + S(1), false));
    }
}
