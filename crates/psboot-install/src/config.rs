//! Overrides from the environment (PSBOOT_INSTALL_<name>), read once: the tests point the installer at files with
//! them (the test-hooks feature); the installer's copy in the runtime, for the method, gets the disk.
use crate::platform::names;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub struct Config {
    /// The settings `auto` follows.
    pub settings: PathBuf,
    /// Where the block devices are listed.
    pub sys_block: PathBuf,
    /// An interface that is up already; `auto` skips Wi-Fi and DHCP.
    pub net: Option<String>,
    /// The disk the platform installs to.
    pub disk: Option<String>,
    /// The partition `install` writes, instead of the disk's.
    pub part: Option<String>,
    /// The image list's runtime, which makes the root.
    pub runtime: Option<String>,
    /// More arguments for the runtime's method, after `--`.
    pub method_args: Vec<String>,
    /// Disks that count as USB drives besides those on a USB bus (a test's loop disks).
    pub usb: Vec<String>,
}

/// The disk the installer works on, as it names it to its copy in the runtime (runtime::PLATFORM).
pub(crate) const METHOD_DISK: &str = "PSBOOT_INSTALL_DISK";

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// PSBOOT_INSTALL_<name>, when the tests set it (the test-hooks feature).
pub fn hook(name: &str) -> Option<String> {
    psboot_registry::test_hook(&format!("PSBOOT_INSTALL_{name}")).filter(|v| !v.is_empty())
}

impl Config {
    pub fn from_env() -> Config {
        let v = hook;
        Config {
            settings: v("CONF").map_or_else(|| Path::new("/").join(names().settings), PathBuf::from),
            sys_block: v("SYS").unwrap_or_else(|| "/sys/class/block".into()).into(),
            net: v("NET"),
            disk: v("DISK"),
            part: v("PART"),
            runtime: v("RUNTIME")
                .or_else(|| {
                    let named = std::fs::read_to_string(Path::new("/").join(names().runtime)).ok()?;
                    Some(named.trim().to_string()).filter(|r| !r.is_empty())
                })
                .or(option_env!("PSBOOT_INSTALL_RUNTIME").filter(|r| !r.is_empty()).map(String::from)),
            method_args: v("METHOD_ARGS").map(|a| a.split_whitespace().map(String::from).collect()).unwrap_or_default(),
            usb: v("USB").map(|u| u.split(',').map(String::from).collect()).unwrap_or_default(),
        }
    }
}

static CONFIG: OnceLock<Config> = OnceLock::new();

/// Before the first [`config`].
pub fn set(c: Config) {
    let _ = CONFIG.set(c);
}

pub fn config() -> &'static Config {
    // Not set: the copy in the runtime, which the installer runs the method with, and the disk it works on.
    CONFIG.get_or_init(|| Config { disk: var(METHOD_DISK), ..Config::from_env() })
}
