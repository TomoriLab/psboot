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
