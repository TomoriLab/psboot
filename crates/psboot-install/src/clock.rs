//! The clock of a machine that keeps none (an Apple Silicon Mac under psboot reads 1970), before a registry or an
//! update's host is used: set to when the installer was built, then to the time the host's answer says when that is
//! later. A certificate issued since the build is not valid yet by that first time, so the host is asked its time on
//! a connection of its own, which takes such a certificate and is checked like any other in everything else
//! (psboot_clock, as psboot's https plugin does it); what is downloaded comes on connections checked as usual, once
//! the clock is set. A clock that is set is left alone.
use crate::log;
use crate::store::registry_of;
use psboot_clock::{decide, http_date};
use std::time::{SystemTime, UNIX_EPOCH};

/// When the installer was built (build.rs: SOURCE_DATE_EPOCH, else the time).
fn built() -> u64 {
    env!("BUILT").parse().unwrap_or(0)
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Sets the clock before image's registry is looked at, when it reads earlier than the build.
pub fn set_if_unset(image: &str) {
    set_by(&registry_of(image), || psboot_registry::date(image))
}

/// Sets the clock before `host` is used, when it reads earlier than the build: `date` has host's time, an HTTP date,
/// asked once the clock reads the build's (psboot_registry::date_of asks so that a certificate issued since the
/// build does not stand in the way).
pub fn set_by(host: &str, date: impl FnOnce() -> Result<String, String>) {
    let (was, built) = (now(), built());
    if was >= built {
        return;
    }
    let unset = format!("the clock was not set ({})", day(was));
    if let Err(e) = set(built) {
        return log(&format!("{unset} and cannot be set: {e}"));
    }
    let at_build = format!("{unset}: now {}, when this installer was built", minute(built));
    let served = date().and_then(|d| http_date(&d).ok_or_else(|| format!("{d:?}: not a date")));
    let to = decide(was, built, served.as_ref().ok().copied()).unwrap_or(built);
    match served {
        Err(e) => log(&format!("{at_build}; {host}'s time: {e}")),
        Ok(_) if to == built => log(&format!("{at_build}; {host}'s time is earlier")),
        Ok(_) => match if to > now() { set(to) } else { Ok(()) } {
            Ok(()) => log(&format!("{unset}: now {}, as {host} says", minute(to))),
            Err(e) => log(&format!("{at_build}; to {host}'s time: {e}")),
        },
    }
}

/// The one call that sets the clock: no test makes it.
fn set(t: u64) -> Result<(), String> {
    // musl's timespec has padding on some targets.
    let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
    ts.tv_sec = t as _;
    match unsafe { libc::clock_settime(libc::CLOCK_REALTIME, &ts) } {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error().to_string()),
    }
}

/// The date of day n since 1970-01-01 (civil_from_days).
fn civil(n: u64) -> (u64, u64, u64) {
    let z = n + 719468;
    let (era, doe) = (z / 146097, z % 146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    (yoe + era * 400 + u64::from(m <= 2), m, d)
}

/// `1970-01-01`
fn day(t: u64) -> String {
    let (y, m, d) = civil(t / 86400);
    format!("{y}-{m:02}-{d:02}")
}

/// `2026-12-13 23:30 UTC`
fn minute(t: u64) -> String {
    format!("{} {:02}:{:02} UTC", day(t), t % 86400 / 3600, t % 3600 / 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_is_a_time() {
        assert!(built() > 1_700_000_000, "BUILT is {}", env!("BUILT"));
    }

    #[test]
    fn dates_for_the_log() {
        assert_eq!(day(76), "1970-01-01");
        assert_eq!(minute(1797204600), "2026-12-13 23:30 UTC");
        assert_eq!(minute(951782400 + 86399), "2000-02-29 23:59 UTC");
        assert_eq!(day(1798761599 + 1), "2027-01-01");
        for (t, date) in [(784111777, (1994, 11, 6)), (1709164800, (2024, 2, 29)), (4_102_444_800, (2100, 1, 1))] {
            assert_eq!(civil(t / 86400), date, "{t}");
        }
    }
}
