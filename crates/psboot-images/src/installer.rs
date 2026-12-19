//! psboot's own installer, psboot-install, where a platform's build puts it in psboot's initramfs (psboot-build's
//! install set), with its config: `key=value` lines, as the settings have them.
use alloc::format;
use alloc::string::String;
pub const COMMAND: &str = "usr/lib/psboot/psboot-install";
pub const CONF: &str = "etc/psboot/install.conf";
/// The config's catalog list of the platform's images (`asahi`), which it must have.
pub const LIST: &str = "list";
/// Its target (the settings' `target=`): a new partition in a drive's free space, the partitions
/// after it one number higher, nothing on them changed.
pub const FREE: &str = "free";
/// Made while an install or a store runs, by any installer on psboot-install: it stops at its next safe point.
pub const CANCEL: &str = "/run/psboot-install.cancel";
/// The config's update source, which it may have: the https:// URL of a directory with `SHA256SUMS` (sha256sum's
/// lines, paths from the top of psboot's ESP) and those files under it (psboot-install update).
pub const UPDATE: &str = "update";
/// The kernel bundle it may name, an artifact's reference: an image whose kernel is not one the machine runs gets it
/// in its /var, for psboot to boot (psboot-install's kernel module).
pub const KERNEL: &str = "kernel";

/// What a line of an installer's log says to a screen that shows how far it is rather than its lines (psboot's
/// menu). After the program's name and `: `, `step: TEXT` is what it does now, and `progress: N% DETAIL` how much of
/// that it did (N of 100, a tenth at most), or `progress: DETAIL` when it does not know; any other line is the log's
/// alone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Said<'a> {
    Step(&'a str),
    Progress(Option<f32>, &'a str),
    Log,
}

pub fn said(line: &str) -> Said<'_> {
    let Some((name, rest)) = line.split_once(": ") else { return Said::Log };
    if name.is_empty() || name.contains(char::is_whitespace) {
        return Said::Log;
    }
    if let Some(step) = rest.strip_prefix("step: ") {
        return Said::Step(step.trim());
    }
    let Some(p) = rest.strip_prefix("progress: ").map(str::trim) else { return Said::Log };
    let (first, detail) = p.split_once(' ').unwrap_or((p, ""));
    match first.strip_suffix('%').and_then(|n| n.parse::<f32>().ok()).filter(|n| (0.0..=100.0).contains(n)) {
        Some(n) => Said::Progress(Some(n), detail.trim()),
        None => Said::Progress(None, p),
    }
}

/// [`Said::Step`]'s line, after the program's name.
pub fn step(text: &str) -> String {
    format!("step: {text}")
}

/// [`Said::Progress`]'s line, after the program's name: `done` bytes of `total`, at `per_s` bytes a second when it
/// is more than 0; in MB and GB, as psboot's screens give sizes. More than the total is no share of it.
pub fn progress(done: u64, total: Option<u64>, per_s: u64) -> String {
    const MB: u64 = 1_000_000;
    // In GB with a tenth where `of` is that much, else in MB.
    let size = |b: u64, of: u64| match of >= 1000 * MB {
        true => format!("{}.{}", b / (1000 * MB), b % (1000 * MB) / (100 * MB)),
        false => format!("{}", b / MB),
    };
    let unit = |of: u64| if of >= 1000 * MB { "GB" } else { "MB" };
    let rate = match per_s {
        0 => String::new(),
        r if r < 10 * MB => format!(" · {}.{} MB/s", r / MB, r % MB / (MB / 10)),
        r => format!(" · {} MB/s", r / MB),
    };
    match total.filter(|&t| t > 0 && done <= t) {
        Some(t) => {
            let tenths = (done as u128 * 1000 / t as u128) as u64;
            let (of, all, u) = (size(done, t), size(t, t), unit(t));
            format!("progress: {}.{}% {of} of {all} {u}{rate}", tenths / 10, tenths % 10)
        }
        None => format!("progress: {} {}{rate}", size(done, done), unit(done)),
    }
}

/// The config's update source, without a `/` at the end: none, or an https:// URL, as the catalog is read.
pub fn update(conf: &str) -> Result<Option<&str>, String> {
    let Some(url) = crate::settings::get(conf, UPDATE) else { return Ok(None) };
    let host = url.strip_prefix("https://").unwrap_or_default();
    match host.is_empty() || host.starts_with('/') || url.bytes().any(|b| b <= b' ' || b == 0x7f) {
        true => Err(format!("{UPDATE}={url}: not an https:// URL")),
        false => Ok(Some(url.trim_end_matches('/'))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_and_progress() {
        assert_eq!(said("psboot-install: step: Downloading the image"), Said::Step("Downloading the image"));
        assert_eq!(said("ps5-install: progress: 41% 548 of 1330 MiB"), Said::Progress(Some(41.0), "548 of 1330 MiB"));
        assert_eq!(said("psboot-install: progress: 100%"), Said::Progress(Some(100.0), ""));
        assert_eq!(said("psboot-install: progress: 2.7 GB · 9.5 MB/s"), Said::Progress(None, "2.7 GB · 9.5 MB/s"));
        assert_eq!(said("psboot-install: progress: 130% x"), Said::Progress(None, "130% x"));
        for log in [
            "psboot-install: getting the installer runtime x",
            "method: making a btrfs file system on /dev/sda3",
            "a line: step: of another's",
            "step: no name",
            "platform: unknown step: frobnicate",
            "",
        ] {
            assert_eq!(said(log), Said::Log, "{log}");
        }
        let line = |done, total, per_s| format!("psboot-install: {}", progress(done, total, per_s));
        let (gb, mb) = (1_000_000_000, 1_000_000);
        assert_eq!(
            line(1234 * mb, Some(2987 * mb), 31_400_000),
            "psboot-install: progress: 41.3% 1.2 of 2.9 GB · 31 MB/s"
        );
        assert_eq!(said(&line(1234 * mb, Some(2987 * mb), 0)), Said::Progress(Some(41.3), "1.2 of 2.9 GB"));
        assert_eq!(
            said(&line(548 * mb, Some(930 * mb), 1_250_000)),
            Said::Progress(Some(58.9), "548 of 930 MB · 1.2 MB/s")
        );
        // More than the total: how much, not a share.
        assert_eq!(said(&line(3 * gb, Some(2 * gb), 0)), Said::Progress(None, "3.0 GB"));
        assert_eq!(said(&line(5 * mb, None, 0)), Said::Progress(None, "5 MB"));
        assert_eq!(said(&line(gb - 1, Some(gb), 0)), Said::Progress(Some(99.9), "0.9 of 1.0 GB"));
        assert_eq!(said(&format!("x: {}", step("Writing the boot files"))), Said::Step("Writing the boot files"));
    }

    #[test]
    fn update_over_https_only() {
        assert_eq!(update("list=asahi\n"), Ok(None));
        assert_eq!(update("update=https://asahi.psboot.dev/esp/\n"), Ok(Some("https://asahi.psboot.dev/esp")));
        assert_eq!(update("update=https://h\r\n"), Ok(Some("https://h")));
        for bad in
            ["http://asahi.psboot.dev/esp", "HTTPS://h", "https://", "https:///x", "ftp://h", "/esp", "https://h/a b"]
        {
            assert_eq!(update(&format!("update={bad}\n")), Err(format!("update={bad}: not an https:// URL")), "{bad}");
        }
    }
}
