//! The clock of a machine that keeps none (an Apple Silicon Mac under psboot reads 1970), before a registry or an
//! update's host is used: set to when the installer was built, then to the time its answer says when that is later.
//! Sound: the host's certificate is checked as of the build time at least, as psboot's https plugin checks them; a
//! clock that is set is left alone.
use crate::log;
use crate::store::registry_of;
use std::time::{SystemTime, UNIX_EPOCH};

const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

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
/// asked once the clock reads the build's.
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

/// What a clock that reads now becomes, with the registry's time when it has one: None, left as it is, at or after
/// built; else built, or the registry's time when that is later. Never earlier than now.
pub(crate) fn decide(now: u64, built: u64, served: Option<u64>) -> Option<u64> {
    (now < built).then(|| served.filter(|&s| s > built).unwrap_or(built))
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

/// An HTTP date (RFC 9110's IMF-fixdate, `Sun, 06 Nov 1994 08:49:37 GMT`) in seconds since 1970; the obsolete forms
/// and anything before 1970 are None.
pub(crate) fn http_date(s: &str) -> Option<u64> {
    let (_, rest) = s.split_once(", ").filter(|(w, _)| DAYS.contains(w))?;
    let [d, mon, y, hms, "GMT"] = rest.split(' ').collect::<Vec<_>>()[..] else { return None };
    let num = |s: &str, len: usize| -> Option<u64> {
        (s.len() == len && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok())?
    };
    let [h, mi, sec] = hms.split(':').collect::<Vec<_>>()[..] else { return None };
    let (d, y, h, mi, sec) = (num(d, 2)?, num(y, 4)?, num(h, 2)?, num(mi, 2)?, num(sec, 2)?);
    let m = MONTHS.iter().position(|&n| n == mon)? as u64 + 1;
    // Second 60: a leap second.
    if y < 1970 || d == 0 || d > month_days(y, m) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    Some(days(y, m, d) * 86400 + h * 3600 + mi * 60 + sec)
}

fn month_days(y: u64, m: u64) -> u64 {
    match m {
        2 if y.is_multiple_of(4) && (!y.is_multiple_of(100) || y.is_multiple_of(400)) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days from 1970-01-01 to the date, from 1970 on (Howard Hinnant's days_from_civil, years from March).
fn days(y: u64, m: u64, d: u64) -> u64 {
    let y = if m <= 2 { y - 1 } else { y };
    let (era, yoe) = (y / 400, y % 400);
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468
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

    const BUILT: u64 = 1_790_000_000;

    #[test]
    fn only_a_clock_before_the_build_is_set_and_never_back() {
        assert_eq!(decide(76, BUILT, None), Some(BUILT));
        assert_eq!(decide(76, BUILT, Some(BUILT + 600)), Some(BUILT + 600));
        // The registry's time before the build: not believed.
        assert_eq!(decide(76, BUILT, Some(BUILT - 600)), Some(BUILT));
        assert_eq!(decide(76, BUILT, Some(0)), Some(BUILT));
        for now in [BUILT, BUILT + 1, u64::MAX] {
            assert_eq!(decide(now, BUILT, Some(BUILT + 600)), None);
            assert_eq!(decide(now, BUILT, Some(now - 1)), None);
        }
        assert_eq!(decide(BUILT - 1, BUILT, None), Some(BUILT));
        assert!(built() > 1_700_000_000, "BUILT is {}", env!("BUILT"));
    }

    #[test]
    fn http_dates() {
        assert_eq!(http_date("Sun, 06 Nov 1994 08:49:37 GMT"), Some(784111777));
        assert_eq!(http_date("Sun, 13 Dec 2026 23:30:00 GMT"), Some(1797204600));
        assert_eq!(http_date("Thu, 31 Dec 2026 23:59:59 GMT"), Some(1798761599));
        assert_eq!(http_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        assert_eq!(http_date("Sat, 31 Dec 2016 23:59:60 GMT"), Some(1483228800));
        // The day's name is not checked against the date.
        assert_eq!(http_date("Mon, 06 Nov 1994 08:49:37 GMT"), Some(784111777));
        let firsts = [
            1767225600, 1769904000, 1772323200, 1775001600, 1777593600, 1780272000, 1782864000, 1785542400, 1788220800,
            1790812800, 1793491200, 1796083200,
        ];
        for (m, t) in MONTHS.iter().zip(firsts) {
            assert_eq!(http_date(&format!("Thu, 01 {m} 2026 00:00:00 GMT")), Some(t), "{m}");
        }
        assert_eq!(http_date("Thu, 29 Feb 2024 00:00:00 GMT"), Some(1709164800));
        assert_eq!(http_date("Tue, 29 Feb 2000 00:00:00 GMT"), Some(951782400));
        for bad in [
            "Wed, 29 Feb 2023 00:00:00 GMT",
            "Mon, 29 Feb 2100 00:00:00 GMT",
            "Thu, 31 Apr 2026 00:00:00 GMT",
            "Thu, 00 Jan 2026 00:00:00 GMT",
            "Sun, 06 nov 1994 08:49:37 GMT",
            "sun, 06 Nov 1994 08:49:37 GMT",
            "Sun, 06 Nov 1994 08:49:37 UTC",
            "Sun, 6 Nov 1994 08:49:37 GMT",
            "Sun, 06 Nov 94 08:49:37 GMT",
            "Sun, 06 Nov 1994 24:00:00 GMT",
            "Sun, 06 Nov 1994 08:60:00 GMT",
            "Sun, 06 Nov 1994 08:49:61 GMT",
            "Sun, 06 Nov 1994 8:49:37 GMT",
            "Sun, 06 Nov 1994 08:49 GMT",
            "Sun, 06 Nov 1994 08:49:37 GMT x",
            "Sun, 06  Nov 1994 08:49:37 GMT",
            "Sun, +6 Nov 1994 08:49:37 GMT",
            "Wed, 31 Dec 1969 23:59:59 GMT",
            "Sunday, 06-Nov-94 08:49:37 GMT",
            "Sun Nov  6 08:49:37 1994",
            "",
        ] {
            assert_eq!(http_date(bad), None, "{bad}");
        }
    }

    #[test]
    fn dates_for_the_log() {
        assert_eq!(day(76), "1970-01-01");
        assert_eq!(minute(1797204600), "2026-12-13 23:30 UTC");
        assert_eq!(minute(951782400 + 86399), "2000-02-29 23:59 UTC");
        assert_eq!(day(1798761599 + 1), "2027-01-01");
        for t in [0, 784111777, 951782400, 1709164800, 1798761599, 4_102_444_800] {
            let (y, m, d) = civil(t / 86400);
            assert_eq!(days(y, m, d), t / 86400, "{t}");
        }
    }
}
