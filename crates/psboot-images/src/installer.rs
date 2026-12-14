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

/// What a line of an installer's log says to a screen that shows how far it is rather than its lines (psboot's
/// menu). After the program's name and `: `, `step: TEXT` is what it does now, and `progress: N% DETAIL` how much of
/// that it did (N of 100), or `progress: DETAIL` when it does not know; any other line is the log's alone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Said<'a> {
    Step(&'a str),
    Progress(Option<u8>, &'a str),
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
    match first.strip_suffix('%').and_then(|n| n.parse::<u8>().ok()).filter(|&n| n <= 100) {
        Some(n) => Said::Progress(Some(n), detail.trim()),
        None => Said::Progress(None, p),
    }
}

/// [`Said::Step`]'s line, after the program's name.
pub fn step(text: &str) -> String {
    format!("step: {text}")
}

/// [`Said::Progress`]'s line, after the program's name: `done` bytes of `total`, at `mib_s` MiB/s when it is more
/// than 0. More than the total is no share of it.
pub fn progress(done: u64, total: Option<u64>, mib_s: f64) -> String {
    let mib = |b: u64| b >> 20;
    let rate = if mib_s > 0.0 { format!(", {mib_s:.1} MiB/s") } else { String::new() };
    match total.filter(|&t| t > 0 && done <= t) {
        Some(t) => format!("progress: {}% {} of {} MiB{rate}", done * 100 / t, mib(done), mib(t)),
        None => format!("progress: {} MiB{rate}", mib(done)),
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
        assert_eq!(said("ps5-install: progress: 41% 548 of 1330 MiB"), Said::Progress(Some(41), "548 of 1330 MiB"));
        assert_eq!(said("psboot-install: progress: 100%"), Said::Progress(Some(100), ""));
        assert_eq!(said("psboot-install: progress: 2730 MiB, 9.5 MiB/s"), Said::Progress(None, "2730 MiB, 9.5 MiB/s"));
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
        let line = |done, total| format!("psboot-install: {}", progress(done, total, 0.0));
        assert_eq!(line(548 << 20, Some(1330 << 20)), "psboot-install: progress: 41% 548 of 1330 MiB");
        assert_eq!(said(&line(548 << 20, Some(1330 << 20))), Said::Progress(Some(41), "548 of 1330 MiB"));
        // More than the total: how much, not a share.
        assert_eq!(said(&line(2730 << 20, Some(1330 << 20))), Said::Progress(None, "2730 MiB"));
        assert_eq!(said(&line(5 << 20, None)), Said::Progress(None, "5 MiB"));
        assert_eq!(progress(1 << 20, Some(4 << 20), 12.34), "progress: 25% 1 of 4 MiB, 12.3 MiB/s");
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
