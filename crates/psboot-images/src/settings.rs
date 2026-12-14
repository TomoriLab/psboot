//! The installer's settings: `key=value` lines that a platform's pages write (psboot-ps5's payload) and its
//! installer follows, the first of a key counting, an empty value as none. A root's file system and bootc backend
//! are named here too. No I/O.
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::str::FromStr;

/// The image to install: a reference, or an alias of one, from the platform's list of the catalog.
pub const IMAGE: &str = "image";
/// The drive to install to, by the platform's name for it (ps5: `m2`, `usb`); never a default.
pub const TARGET: &str = "target";
/// The USB drive of this many bytes, partitioned when it is not yet.
pub const USB_SIZE: &str = "usb_size";
/// The drive to install to by the kernel's name (`sda`, `nvme0n1`) and its exact size in bytes, as a chooser in
/// Linux names it: refused when the two do not name one disk. With it `target=` says which of the platform's
/// layouts the drive gets, and the whole drive is erased; `target=free` only adds a partition in its free space.
pub const DRIVE: &str = "drive";
pub const DRIVE_SIZE: &str = "drive_size";
/// A data partition of this many GiB at the end of a USB drive partitioned for the install.
pub const USB_DATA_GIB: &str = "usb_data_gib";
/// With `target=free`: the new partition's GiB; none, all of the free space.
pub const SIZE_GIB: &str = "size_gib";
/// The root's label, its file system ([`Filesystem`]) and bootc's backend ([`Backend`]); empty: the defaults.
pub const LABEL: &str = "label";
pub const FILESYSTEM: &str = "filesystem";
pub const BACKEND: &str = "backend";
/// With `target=free` and a backend that keeps its boot files on an ESP: that ESP, the partition psboot was started
/// from (`/dev/nvme0n1p4`), which keeps psboot's files beside the system's and is never formatted ([`SharedEsp`]).
pub const ESP: &str = "esp";
/// The installer runtime, `<repository>@sha256:<hex>`: the catalog's for the platform's list.
pub const RUNTIME: &str = "runtime";
/// Anything but 0: only look the drive, image stores, the network and the registries up.
pub const DRYRUN: &str = "dryrun";
/// The time in unix seconds when the settings were written.
pub const TIME: &str = "time";
/// The Wi-Fi to join.
pub const WIFI_SSID: &str = "wifi_ssid";
pub const WIFI_PSK: &str = "wifi_psk";

/// The first `key=`, unless it is empty.
pub fn get<'a>(conf: &'a str, key: &str) -> Option<&'a str> {
    let v = conf.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('='))?;
    Some(v.trim_end_matches('\r')).filter(|v| !v.is_empty())
}

/// `key=` with anything but 0.
pub fn on(conf: &str, key: &str) -> bool {
    get(conf, key).is_some_and(|v| v != "0")
}

/// [`USB_SIZE`]: bytes.
pub fn usb_size(conf: &str) -> Result<Option<u64>, String> {
    get(conf, USB_SIZE).map(|s| s.parse().map_err(|_| format!("{USB_SIZE}={s}: not a size in bytes"))).transpose()
}

/// [`USB_DATA_GIB`], 0 without one.
pub fn usb_data_gib(conf: &str) -> Result<u64, String> {
    let gib =
        get(conf, USB_DATA_GIB).map(|g| g.parse::<u64>().map_err(|_| format!("{USB_DATA_GIB}={g}: not a number")));
    Ok(gib.transpose()?.unwrap_or(0))
}

/// [`SIZE_GIB`]: bytes.
pub fn size_gib(conf: &str) -> Result<Option<u64>, String> {
    let gib = |g: &str| {
        g.parse::<u32>().ok().filter(|&g| g > 0).ok_or_else(|| format!("{SIZE_GIB}={g}: not a number of GiB"))
    };
    get(conf, SIZE_GIB).map(|g| gib(g).map(|g| u64::from(g) << 30)).transpose()
}

/// [`DRIVE`] and [`DRIVE_SIZE`]: both or neither.
pub fn drive(conf: &str) -> Result<Option<(&str, u64)>, String> {
    match (get(conf, DRIVE), get(conf, DRIVE_SIZE)) {
        (None, None) => Ok(None),
        (Some(d), Some(s)) => {
            check(DRIVE, d)?;
            Ok(Some((d, s.parse().map_err(|_| format!("{DRIVE_SIZE}={s}: not a size in bytes"))?)))
        }
        (Some(d), None) => Err(format!("{DRIVE}={d} without {DRIVE_SIZE}=")),
        (None, Some(_)) => Err(format!("{DRIVE_SIZE}= without {DRIVE}=")),
    }
}

/// conf's lines but those of `keys`, each ended by a newline.
pub fn without(conf: &str, keys: &[&str]) -> String {
    let keep = |l: &&str| l.split_once('=').is_none_or(|(k, _)| !keys.contains(&k.trim()));
    conf.lines().filter(keep).map(|l| format!("{l}\n")).collect()
}

/// A value a page saves under `key`, refused as the installer would refuse it; one without a line break for any
/// key. Empty: the key goes.
pub fn check(key: &str, v: &str) -> Result<(), String> {
    if v.contains(['\n', '\r']) {
        return Err(format!("{key} has a line break"));
    }
    if v.is_empty() {
        return Ok(());
    }
    match key {
        FILESYSTEM => Filesystem::named(v).map(drop),
        BACKEND => v.parse::<Backend>().map(drop),
        // What every file system holds.
        LABEL if v.len() > XFS.label_max || !label_chars(v) => {
            Err(format!("label {v}: up to {} letters, digits, -, _ or .", XFS.label_max))
        }
        DRIVE if v.contains('/') || v.starts_with('.') => Err(format!("drive {v}: a disk's name, as sda")),
        USB_DATA_GIB if !v.parse::<u32>().is_ok_and(|g| g > 0) => {
            Err(format!("data partition {v}: a whole number of GiB"))
        }
        SIZE_GIB => size_gib(&format!("{SIZE_GIB}={v}")).map(drop),
        ESP if !v.starts_with("/dev/") || v.contains("..") || v.contains(char::is_whitespace) => {
            Err(format!("esp {v}: a partition's device, as /dev/nvme0n1p4"))
        }
        _ => Ok(()),
    }
}

fn label_chars(label: &str) -> bool {
    label.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
}

/// "a, b or c".
fn one_of<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    let names: Vec<&str> = names.into_iter().collect();
    match names.split_last() {
        Some((last, [])) => last.to_string(),
        Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
        None => String::new(),
    }
}

/// The file systems a root can have.
pub struct Filesystem {
    pub name: &'static str,
    pub label_max: usize,
    pub mount_options: &'static str,
    /// Kernel arguments that mount the root with mount_options.
    pub kargs: &'static [&'static str],
}

pub static EXT4: Filesystem = Filesystem { name: "ext4", label_max: 16, mount_options: "defaults", kargs: &[] };

pub static BTRFS: Filesystem = Filesystem {
    name: "btrfs",
    label_max: 255,
    mount_options: "compress=zstd:1",
    kargs: &["rootflags=compress=zstd:1"],
};

pub static XFS: Filesystem = Filesystem { name: "xfs", label_max: 12, mount_options: "defaults", kargs: &[] };

pub static FILESYSTEMS: [&Filesystem; 3] = [&EXT4, &BTRFS, &XFS];

impl Filesystem {
    pub fn named(name: &str) -> Result<&'static Filesystem, String> {
        FILESYSTEMS
            .into_iter()
            .find(|f| f.name == name)
            .ok_or_else(|| format!("filesystem {name}: {}", one_of(FILESYSTEMS.map(|f| f.name))))
    }

    /// A label it holds and stage-1's LABEL= can name.
    pub fn check_label(&self, label: &str) -> Result<(), String> {
        match (1..=self.label_max).contains(&label.len()) && label_chars(label) {
            true => Ok(()),
            false => Err(format!("label {label}: 1 to {} letters, digits, -, _ or . on {}", self.label_max, self.name)),
        }
    }
}

/// bootc's backends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Backend {
    #[default]
    Ostree,
    Composefs,
}

impl Backend {
    pub const ALL: [Backend; 2] = [Backend::Ostree, Backend::Composefs];

    pub fn name(self) -> &'static str {
        match self {
            Backend::Ostree => "ostree",
            Backend::Composefs => "composefs",
        }
    }

    /// Kernels and boot entries go to an ESP, laid out for systemd-boot (which psboot stands in for),
    /// rather than the root's /boot.
    pub fn uses_esp(self) -> bool {
        self == Backend::Composefs
    }
}

/// The least room free on the ESP a composefs system shares with psboot: a kernel and its initrd are about 80 MB, and
/// an upgrade keeps up to three sets. The images' bootc method checks the same (its `shared::ROOM`).
pub const ESP_ROOM: u64 = 256 << 20;

/// What an installer, or psboot's menu, found of the ESP psboot was started from, which a composefs system in free
/// space shares with psboot: bootc puts its kernels in `EFI/Linux` there and owns `loader/entries`, which an upgrade
/// replaces with `loader/entries.staged`.
#[derive(Clone, Debug, PartialEq)]
pub struct SharedEsp {
    /// Its GPT type is the ESP's.
    pub esp: bool,
    /// It has a FAT file system.
    pub fat: bool,
    /// It is on the drive the free space is on, where bootc looks for it.
    pub same_drive: bool,
    /// Where something has it mounted.
    pub mounted: Option<String>,
    /// `loader/entries` has an entry (`.conf`), or `loader/entries.staged` is there: another system's.
    pub entries: bool,
    /// `loader/loader.conf` is there, which bootc writes over with an image's when the image ships one.
    pub loader_conf: bool,
    /// Bytes free on it.
    pub free: u64,
}

impl Default for SharedEsp {
    /// One that takes a system.
    fn default() -> SharedEsp {
        SharedEsp {
            esp: true,
            fat: true,
            same_drive: true,
            mounted: None,
            entries: false,
            loader_conf: false,
            free: ESP_ROOM,
        }
    }
}

impl SharedEsp {
    /// Why a composefs system of file system `fs`, where memory pages are `page` bytes, is not put beside psboot on
    /// this ESP.
    pub fn refused(&self, fs: &Filesystem, page: u64) -> Result<(), String> {
        if !self.same_drive {
            return Err("psboot's ESP is on another drive".into());
        }
        if !self.esp {
            return Err("psboot's partition is not an ESP".into());
        }
        if !self.fat {
            return Err("psboot's ESP is not FAT".into());
        }
        if let Some(m) = &self.mounted {
            return Err(format!("psboot's ESP is mounted on {m}"));
        }
        if self.entries {
            return Err("psboot's ESP has another system's boot entries: one composefs system per ESP".into());
        }
        if self.loader_conf {
            return Err("psboot's ESP has loader/loader.conf, which an image's would replace".into());
        }
        if self.free < ESP_ROOM {
            return Err(format!(
                "psboot's ESP has {} MiB free, and composefs needs {} MiB there",
                self.free >> 20,
                ESP_ROOM >> 20
            ));
        }
        // btrfs' 4 KiB blocks are then smaller than a page, and whether fs-verity, which bootc wants, works so is not
        // known.
        if fs.name == BTRFS.name && page > 4096 {
            return Err("composefs on btrfs where memory pages are larger than 4 KiB is not known to work".into());
        }
        Ok(())
    }
}

impl FromStr for Backend {
    type Err = String;

    fn from_str(name: &str) -> Result<Backend, String> {
        Backend::ALL
            .into_iter()
            .find(|b| b.name() == name)
            .ok_or_else(|| format!("backend {name}: {}", one_of(Backend::ALL.map(Backend::name))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conf() {
        let c = "# x\nimage=ghcr.io/a/b:c\r\nwifi_psk=a=b \nimage=other\ndryrun=\nlabel=0\n";
        assert_eq!(get(c, "image"), Some("ghcr.io/a/b:c"));
        assert_eq!(get(c, "wifi_psk"), Some("a=b "));
        assert_eq!(get(c, "dryrun"), None);
        assert_eq!(get(c, "wifi"), None);
        assert!(on(c, "image") && !on(c, "dryrun") && !on(c, "label"));
    }

    #[test]
    fn numbers() {
        assert_eq!(usb_size("usb_size=32017047552\n"), Ok(Some(32017047552)));
        assert_eq!(usb_size("image=x\n"), Ok(None));
        assert_eq!(usb_size("usb_size=32G\n"), Err("usb_size=32G: not a size in bytes".into()));
        assert_eq!(usb_data_gib("usb_data_gib=64\n"), Ok(64));
        assert_eq!(usb_data_gib(""), Ok(0));
        assert_eq!(usb_data_gib("usb_data_gib=6.5\n"), Err("usb_data_gib=6.5: not a number".into()));
        assert_eq!(size_gib("size_gib=64\n"), Ok(Some(64 << 30)));
        assert_eq!(size_gib("image=x\n"), Ok(None));
        assert_eq!(size_gib("size_gib=0\n"), Err("size_gib=0: not a number of GiB".into()));
        assert_eq!(check(SIZE_GIB, "1.5"), Err("size_gib=1.5: not a number of GiB".into()));
    }

    #[test]
    fn a_drive_by_name_and_size() {
        assert_eq!(drive("image=x\n"), Ok(None));
        assert_eq!(drive("drive=sda\ndrive_size=32017047552\n"), Ok(Some(("sda", 32017047552))));
        assert_eq!(drive("drive=sda\n"), Err("drive=sda without drive_size=".into()));
        assert_eq!(drive("drive_size=1\n"), Err("drive_size= without drive=".into()));
        assert_eq!(drive("drive=sda\ndrive_size=32G\n"), Err("drive_size=32G: not a size in bytes".into()));
        assert_eq!(drive("drive=../sda\ndrive_size=1\n"), Err("drive ../sda: a disk's name, as sda".into()));
        assert_eq!(check(DRIVE, "/dev/sda"), Err("drive /dev/sda: a disk's name, as sda".into()));
    }

    #[test]
    fn written() {
        let c = "image=a\ntime=1\n# x\nwifi_ssid = n\nlabel=l\n";
        assert_eq!(without(c, &[TIME, WIFI_SSID]), "image=a\n# x\nlabel=l\n");
        assert_eq!(check(LABEL, "ps5root-m2"), Ok(()));
        assert_eq!(
            check(LABEL, "ps5root-games"),
            Err("label ps5root-games: up to 12 letters, digits, -, _ or .".into())
        );
        assert_eq!(check(LABEL, "a b"), Err("label a b: up to 12 letters, digits, -, _ or .".into()));
        assert_eq!(check(FILESYSTEM, "zfs"), Err("filesystem zfs: ext4, btrfs or xfs".into()));
        assert_eq!(check(BACKEND, "x"), Err("backend x: ostree or composefs".into()));
        assert_eq!(check(USB_DATA_GIB, "0"), Err("data partition 0: a whole number of GiB".into()));
        assert_eq!(check(USB_DATA_GIB, "64"), Ok(()));
        assert_eq!(check(IMAGE, "a\nb"), Err("image has a line break".into()));
        assert_eq!(check(FILESYSTEM, ""), Ok(()));
        assert_eq!(check(ESP, "/dev/nvme0n1p4"), Ok(()));
        for bad in ["nvme0n1p4", "/dev/../sda", "/dev/a b"] {
            assert_eq!(check(ESP, bad), Err(format!("esp {bad}: a partition's device, as /dev/nvme0n1p4")));
        }
    }

    #[test]
    fn shared_esps() {
        let ok = SharedEsp::default();
        assert_eq!(ok.refused(&EXT4, 16384), Ok(()));
        assert_eq!(ok.refused(&XFS, 16384), Ok(()));
        assert_eq!(ok.refused(&BTRFS, 4096), Ok(()));
        let e = |s: SharedEsp, fs: &Filesystem| s.refused(fs, 16384).unwrap_err();
        assert!(e(ok.clone(), &BTRFS).starts_with("composefs on btrfs where memory pages are larger than 4 KiB"));
        assert_eq!(e(SharedEsp { esp: false, ..ok.clone() }, &EXT4), "psboot's partition is not an ESP");
        assert_eq!(e(SharedEsp { fat: false, ..ok.clone() }, &EXT4), "psboot's ESP is not FAT");
        assert_eq!(e(SharedEsp { same_drive: false, ..ok.clone() }, &EXT4), "psboot's ESP is on another drive");
        assert_eq!(
            e(SharedEsp { mounted: Some("/boot".into()), ..ok.clone() }, &EXT4),
            "psboot's ESP is mounted on /boot"
        );
        assert_eq!(
            e(SharedEsp { entries: true, ..ok.clone() }, &EXT4),
            "psboot's ESP has another system's boot entries: one composefs system per ESP"
        );
        assert_eq!(
            e(SharedEsp { loader_conf: true, ..ok.clone() }, &EXT4),
            "psboot's ESP has loader/loader.conf, which an image's would replace"
        );
        assert_eq!(
            e(SharedEsp { free: ESP_ROOM - 1, ..ok.clone() }, &EXT4),
            "psboot's ESP has 255 MiB free, and composefs needs 256 MiB there"
        );
    }

    #[test]
    fn labels() {
        assert!(EXT4.check_label("ps5root-m2").is_ok());
        assert!(XFS.check_label("ps5root-m2").is_ok());
        assert!(XFS.check_label("ps5root-games").is_err());
        assert!(BTRFS.check_label("ps5root-games").is_ok());
        assert!(EXT4.check_label("").is_err());
        assert!(EXT4.check_label("a b").is_err());
    }

    #[test]
    fn names() {
        assert_eq!(Filesystem::named("btrfs").map(|f| f.name), Ok("btrfs"));
        assert_eq!(Filesystem::named("zfs").err().as_deref(), Some("filesystem zfs: ext4, btrfs or xfs"));
        assert_eq!("composefs".parse::<Backend>(), Ok(Backend::Composefs));
        assert!(Backend::Composefs.uses_esp() && !Backend::default().uses_esp());
    }
}
