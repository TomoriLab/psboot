//! What the lines between psboot and a plugin carry.
#[cfg(doc)]
use crate::Plugin;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Something to pick: in a plugin's [`Item`]s, or in a list it shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    pub id: String,
    pub title: String,
    /// The line under the title.
    pub sub: String,
    /// A theme's icon id ("folder", "disk", "wifi"...).
    pub icon: String,
    /// Grey.
    pub off: bool,
}

/// Where in the menu items go.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    /// After the entries.
    Entries,
    Advanced,
    /// Small icons in the corner; asked again each second.
    Corner,
    /// Behind the power icon.
    Power,
    /// In the Network menu, after its entries.
    Network,
}

const PLACES: [(Place, &str); 5] = [
    (Place::Entries, "entries"),
    (Place::Advanced, "advanced"),
    (Place::Corner, "corner"),
    (Place::Power, "power"),
    (Place::Network, "network"),
];

impl Place {
    /// As the hooks name it: "entries", "network"...
    pub fn name(self) -> &'static str {
        PLACES.iter().find(|p| p.0 == self).map_or("", |p| p.1)
    }

    /// The place `s` names.
    pub fn from(s: &str) -> Option<Place> {
        PLACES.iter().find(|p| p.1 == s).map(|p| p.0)
    }
}

/// A root: one psboot found (`dev` its device, `spec` as psboot.root= names it), or one a plugin adds, `dev` a
/// directory of BLS entries (loader/entries/*.conf) and the files they name.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Root {
    pub dev: String,
    pub spec: String,
    pub name: String,
    /// A theme's icon id, for one a plugin adds.
    pub icon: String,
}

/// The entry about to boot.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Boot {
    pub dev: String,
    pub spec: String,
    pub id: String,
    pub title: String,
    pub kernel: String,
    pub initrd: String,
    /// The entry's own, as edited in the menu.
    pub options: Vec<String>,
    /// From psboot's command line and the plugins.
    pub extra: Vec<String>,
}

/// What picking an item brought.
#[derive(Debug, PartialEq)]
pub enum Picked {
    Nothing,
    Roots(Vec<Root>),
    /// The disks changed: psboot scans them again.
    Rescan,
}

#[derive(Debug, PartialEq)]
pub enum Hook {
    Early,
    Scanning { dev: String, root: String },
    Scanned(Vec<Root>),
    Roots,
    Arguments(Vec<Root>),
    Start,
    Items(Place),
    Picked(Place, String),
    Prepare(Boot),
    Stop,
    Kexec,
    Thread(String),
    Get { url: String, to: String, max: u64, headers: Vec<String> },
    Address(String),
    Open(String),
}

#[derive(Debug, PartialEq)]
pub enum Answer {
    Done,
    Roots(Vec<Root>),
    Words(Vec<String>),
    Items(Vec<Item>),
    Rescan,
    Boot(Boot),
    Size(u64),
    Error(String),
    Status(Status),
}

/// A server's answer that is no success.
#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub code: u16,
    /// Its WWW-Authenticate header.
    pub authenticate: Option<String>,
}

/// Why a download failed; the URL is not in it.
#[derive(Clone, Debug, PartialEq)]
pub enum GetError {
    Status(Status),
    Other(String),
}

impl core::fmt::Display for GetError {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        match self {
            GetError::Status(s) => write!(f, "HTTP {}", s.code),
            GetError::Other(e) => f.write_str(e),
        }
    }
}

impl From<String> for GetError {
    fn from(e: String) -> GetError {
        GetError::Other(e)
    }
}

impl From<&str> for GetError {
    fn from(e: &str) -> GetError {
        GetError::Other(e.into())
    }
}

impl From<GetError> for String {
    fn from(e: GetError) -> String {
        e.to_string()
    }
}

/// A disk psboot found a file system on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Disk {
    pub dev: String,
    pub label: String,
    /// "ext4", "vfat"...
    pub kind: String,
    pub uuid: String,
}

/// A whole disk the kernel has, blank or not: no loop, RAM, device mapper, MD or optical one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Drive {
    /// The kernel's name: "sda", "nvme0n1"; its node is /dev/<name>.
    pub name: String,
    /// Bytes.
    pub size: u64,
    /// Its logical sector size.
    pub sector: u64,
    pub removable: bool,
    /// On a USB bus.
    pub usb: bool,
    /// sysfs' model text; empty where it has none.
    pub model: String,
    /// psboot's own directory is on it: the disk psboot was started from, as far as psboot knows.
    pub psboot: bool,
    /// "gpt", "mbr" or "" for none.
    pub table: String,
    /// A GPT's room for partitions, in bytes from the disk's start: from its first usable LBA to after its last.
    pub first: u64,
    pub end: u64,
    /// A file system on the whole disk ("vfat"...), and its label.
    pub fs: String,
    pub label: String,
    pub parts: Vec<Part>,
}

/// A partition of a [`Drive`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Part {
    pub n: u32,
    /// Bytes from the disk's start, and its size in bytes.
    pub start: u64,
    pub size: u64,
    /// A GPT's name.
    pub name: String,
    /// A GPT's type GUID, an MBR's type as two hex digits ("83").
    pub kind: String,
    /// The file system on it ("ext4"...), and its label, where psboot knows them.
    pub fs: String,
    pub label: String,
}

/// psboot's answers.
#[derive(Debug, PartialEq)]
pub enum ToPlugin {
    /// Item n of the list shown.
    Chose(usize),
    Typed(String),
    /// Esc on a list or prompt.
    Back,
    Ok,
    Error(String),
    /// A download the server refused.
    Status(Status),
    Disks(Vec<Disk>),
    Drives(Vec<Drive>),
    /// Where a disk was mounted, a UKI's cmdline.
    Text(String),
}

/// What a plugin says.
#[derive(Debug, PartialEq)]
pub enum FromPlugin {
    /// Runs [`Plugin::thread`] with this id on a thread of its own.
    Spawn(String),
    /// A host's IPv4 address, once the network is up; answered by Text or Error.
    Resolve(String),
    /// A list to pick one of; answered by Chose or Back.
    Choose {
        head: String,
        items: Vec<Item>,
        default: usize,
    },
    /// Text to type, starting as `text`; `secret` shows dots. Answered by Typed or Back.
    Ask {
        label: String,
        note: String,
        text: String,
        secret: bool,
    },
    /// Shown until the next message.
    Busy {
        text: String,
        note: String,
    },
    /// Shown until a key; answered by Ok.
    Tell {
        label: String,
        note: String,
    },
    /// Text to read; answered by Ok.
    Show {
        head: String,
        text: String,
    },
    /// The disks with a file system.
    Disks,
    /// Every whole disk, blank ones too; answered by Drives.
    Drives,
    /// Mounts a disk read-only (unmounted as psboot ends), or an image file on a disk it mounted (an ISO);
    /// answered by Text or Error.
    Mount(String),
    /// A UKI's cmdline, empty: the running psboot's; answered by Text or Error.
    Uki(String),
    /// Boot this; answered by Error when it cannot.
    Boot {
        title: String,
        /// A kernel or a UKI; empty: the running psboot's UKI, the file it was started from.
        kernel: String,
        /// One a line, put one after another; a UKI's after its own and what psboot adds to it.
        initrd: String,
        /// A UKI's in place of its own; empty: its own.
        cmdline: String,
        root: String,
    },
    /// [`Plugin::get`] by psboot or the plugin that takes the URL: http://, tftp://, https:// with that plugin.
    /// Answered by Text (the size), Status or Error.
    Get {
        url: String,
        to: String,
        max: u64,
        headers: Vec<String>,
    },
    Log(String),
    /// Stops psboot and restarts the machine; answered by Error when it cannot.
    Restart,
    /// Has another plugin open a file ([`Plugin::open`]); answered by Ok when one took it, else Error.
    Open(String),
    /// The plugin panicked: psboot ends.
    Panic(String),
}
