use crate::{Picked, Place, Plugin, fail, log, plugins, stop, ui};
use std::io;
use std::sync::{Arc, Mutex};

/// Restart and Shut down behind the power icon.
pub(crate) struct PowerMenu;

impl Plugin for PowerMenu {
    fn name(&self) -> &'static str {
        "power"
    }

    fn items(&self, place: Place) -> Vec<ui::Item> {
        let item = |icon, title: &str, id: &str| ui::Item {
            title: title.into(),
            look: ui::Look::system(icon, title, ui::accent::SYSTEM),
            id: id.into(),
            ..Default::default()
        };
        match place {
            Place::Power => {
                vec![item("restart", "Restart", "auto-reboot"), item("power", "Shut down", "auto-poweroff")]
            }
            _ => vec![],
        }
    }

    fn picked(&self, _place: Place, n: usize) -> Picked {
        fail(power(if n == 0 { Power::Restart } else { Power::Off }))
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Power {
    Restart,
    Off,
}

/// Restarts or shuts down: the first plugin whose [`Plugin::power`] takes it, else [`reboot`]. Returns why not.
pub fn power(p: Power) -> String {
    match plugins().iter().find(|x| x.power(p)) {
        Some(x) => format!("the {} plugin did not {}", x.name(), if p == Power::Off { "shut down" } else { "restart" }),
        None => reboot(p),
    }
}

/// Stops every plugin and has the kernel restart the machine or shut it down; returns why it did not.
pub(crate) fn reboot(p: Power) -> String {
    stop();
    unsafe { libc::sync() };
    unsafe { libc::reboot(if p == Power::Off { libc::RB_POWER_OFF } else { libc::RB_AUTOBOOT }) };
    format!("cannot restart or shut down: {}", io::Error::last_os_error())
}

/// How a [`Job`] is asked to stop.
type Stop = Arc<dyn Fn() + Send + Sync>;

/// The work a shutdown must not cut off ([`Job`]).
struct Jobs {
    /// Each one's number.
    running: Vec<(u64, Stop)>,
    next: u64,
    /// The power button was pressed while one ran: the machine shuts down when the last has ended.
    off: bool,
}

static JOBS: Mutex<Jobs> = Mutex::new(Jobs { running: vec![], next: 0, off: false });

impl Jobs {
    fn add(&mut self, stop: Stop) -> u64 {
        self.next += 1;
        self.running.push((self.next, stop));
        self.next
    }

    /// Job `n` has ended: whether the machine shuts down now.
    fn ended(&mut self, n: u64) -> bool {
        self.running.retain(|j| j.0 != n);
        self.off && self.running.is_empty()
    }

    /// The power button: none to shut down now, else whom to ask to stop, each once.
    fn pressed(&mut self) -> Option<Vec<Stop>> {
        if self.running.is_empty() {
            return None;
        }
        let first = !std::mem::replace(&mut self.off, true);
        Some(self.running.iter().filter(|_| first).map(|j| j.1.clone()).collect())
    }
}

/// Work the power button must not cut off, an installer's child that writes a disk: pressed while one is held, it
/// asks each to stop, and the machine shuts down when the last is dropped. Drop it once the work has ended, on any
/// thread.
pub(crate) struct Job(u64);

/// A [`Job`] from now on: `stop` asks its work to end at its next safe point, and does not wait for that.
#[cfg_attr(not(feature = "install"), allow(dead_code))]
pub(crate) fn job(stop: impl Fn() + Send + Sync + 'static) -> Job {
    Job(JOBS.lock().unwrap_or_else(|e| e.into_inner()).add(Arc::new(stop)))
}

impl Drop for Job {
    fn drop(&mut self) {
        if JOBS.lock().unwrap_or_else(|e| e.into_inner()).ended(self.0) {
            log!("power button: shutting down");
            fail(power(Power::Off));
        }
    }
}

pub(crate) fn power_button() {
    let stops = JOBS.lock().unwrap_or_else(|e| e.into_inner()).pressed();
    let Some(stops) = stops else {
        log!("power button: shutting down");
        fail(power(Power::Off))
    };
    if !stops.is_empty() {
        log!("power button: shutting down once what is running has stopped");
    }
    stops.iter().for_each(|stop| stop());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn the_power_button_waits_for_what_runs() {
        let mut j = Jobs { running: vec![], next: 0, off: false };
        let n = j.add(Arc::new(|| {}));
        assert!(!j.ended(n) && j.pressed().is_none(), "nothing runs: it shuts down at once");
        let asked = Arc::new(AtomicBool::new(false));
        let a = asked.clone();
        let (one, two) = (j.add(Arc::new(move || a.store(true, Ordering::Relaxed))), j.add(Arc::new(|| {})));
        let stops = j.pressed().unwrap();
        stops.iter().for_each(|stop| stop());
        assert!(stops.len() == 2 && asked.load(Ordering::Relaxed));
        assert!(j.pressed().is_some_and(|again| again.is_empty()), "pressed again: asked once");
        assert!(!j.ended(one) && j.ended(two), "it shuts down when the last has ended");
    }
}
