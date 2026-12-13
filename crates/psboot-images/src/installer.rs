//! psboot's own installer, psboot-install, where a platform's build puts it in psboot's initramfs (psboot-build's
//! install set), with its config: `key=value` lines, as the settings have them.
pub const COMMAND: &str = "usr/lib/psboot/psboot-install";
pub const CONF: &str = "etc/psboot/install.conf";
/// The config's catalog list of the platform's images (`asahi`), which it must have; the progress page's title and
/// the system its restart button starts.
pub const LIST: &str = "list";
pub const TITLE: &str = "title";
pub const RESTART_INTO: &str = "restart_into";
/// Its target (the settings' `target=`): a new partition in a drive's free space, the partitions
/// after it one number higher, nothing on them changed.
pub const FREE: &str = "free";
/// Made while an install or a store runs, by any installer on psboot-install: it stops at its next safe point.
pub const CANCEL: &str = "/run/psboot-install.cancel";
