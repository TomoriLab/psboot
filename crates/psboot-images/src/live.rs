//! A stored image made to try live (psboot's "Try"): beside its layout in the image store, in [`DIR`], its root as
//! LZ4 squashfs files that overlayfs stacks in their order, each under the largest file the store's file system
//! holds; its kernel; a cpio of the modules psboot's live /init loads to reach the drive; and [`DESCRIPTION`], which
//! names them. Made in [`PART`] and renamed last, so a directory of that name is whole. And what psboot tells its
//! live /init in the initrd ([`Drive`]): the file system and the squashfs files on it. No I/O.
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

/// In a layout's directory.
pub const DIR: &str = "live";
pub const PART: &str = "live.part";
/// In [`DIR`].
pub const DESCRIPTION: &str = "live.txt";
pub const KERNEL: &str = "vmlinuz";
pub const MODULES: &str = "modules.cpio";
/// The most [`DESCRIPTION`] has.
pub const DESCRIPTION_MAX: u64 = 64 << 10;
const VERSION: &str = "1";
/// In the initrd psboot makes: [`Drive`]'s text.
pub const DRIVE: &str = "drive";
/// In the modules' cpio: the modules, and their names in the order they load.
pub const MODULES_DIR: &str = "lib/modules";
pub const ORDER: &str = "lib/modules/order";

/// The `n`th squashfs file, from 0.
pub fn squashfs_name(n: usize) -> String {
    format!("root.{n}.squashfs")
}

/// The modules the live /init loads before it reads the drive, where the kernel has them as modules: USB and other
/// disks, the store's file systems, loop, squashfs and its LZ4, overlayfs. Their dependencies come with them.
pub const WANTED: [&str; 21] = [
    "xhci_pci",
    "ehci_pci",
    "usb_storage",
    "uas",
    "sd_mod",
    "nvme",
    "ahci",
    "virtio_pci",
    "virtio_blk",
    "vfat",
    "nls_cp437",
    "nls_iso8859_1",
    "nls_utf8",
    "nls_ascii",
    "exfat",
    "ext4",
    "loop",
    "squashfs",
    "lz4_decompress",
    "overlay",
    // ext4's checksums, which it asks for by name rather than modules.dep.
    "crc32c_generic",
];

/// A module's name from its file: `kernel/fs/fat/vfat.ko.xz` is vfat; `-` is `_`, as modprobe takes them.
pub fn module_name(file: &str) -> String {
    let base = file.rsplit('/').next().unwrap_or(file);
    let name = base.split_once(".ko").map_or(base, |(n, _)| n);
    name.replace('-', "_")
}

/// Of the modules a modules.dep names, `wanted`'s with what they depend on, as its paths, each after what it needs.
pub fn modules(dep: &str, wanted: &[&str]) -> Vec<String> {
    let deps: BTreeMap<&str, Vec<&str>> = dep
        .lines()
        .filter_map(|l| l.split_once(':'))
        .map(|(m, d)| (m.trim(), d.split_whitespace().collect()))
        .collect();
    fn add<'a>(m: &'a str, deps: &BTreeMap<&'a str, Vec<&'a str>>, seen: &mut Vec<&'a str>, out: &mut Vec<String>) {
        if seen.contains(&m) {
            return;
        }
        seen.push(m);
        for d in deps.get(m).into_iter().flatten() {
            add(d, deps, seen, out);
        }
        out.push(m.into());
    }
    let (mut seen, mut out) = (vec![], vec![]);
    for w in wanted {
        if let Some(m) = deps.keys().find(|m| module_name(m) == *w) {
            add(m, &deps, &mut seen, &mut out);
        }
    }
    out
}

/// A plain file name: no directory, nothing of a path.
fn plain(n: &str) -> bool {
    !n.is_empty() && n != "." && n != ".." && !n.contains(['/', '\0', '\n'])
}

/// What [`DESCRIPTION`] says.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Description {
    /// The image's reference, as it was stored, and its manifest's digest.
    pub image: String,
    pub digest: String,
    /// The kernel's version.
    pub kernel: String,
    /// The image's own kernel arguments.
    pub options: String,
    /// The squashfs files in [`DIR`], the upper first.
    pub squashfs: Vec<String>,
}

impl Description {
    pub fn text(&self) -> String {
        let mut t = format!("version={VERSION}\n");
        for (k, v) in [("image", &self.image), ("digest", &self.digest), ("kernel", &self.kernel)] {
            t += &format!("{k}={v}\n");
        }
        t += &format!("options={}\n", self.options);
        for s in &self.squashfs {
            t += &format!("squashfs={s}\n");
        }
        t
    }

    pub fn parse(t: &str) -> Result<Description, String> {
        let mut d = Description::default();
        let mut version = None;
        for l in t.lines().map(|l| l.trim_end_matches('\r')).filter(|l| !l.is_empty()) {
            let (k, v) = l.split_once('=').ok_or_else(|| format!("{l}: no key=value"))?;
            match k {
                "version" => version = Some(v),
                "image" => d.image = v.into(),
                "digest" => d.digest = v.into(),
                "kernel" => d.kernel = v.into(),
                "options" => d.options = v.into(),
                "squashfs" => d.squashfs.push(v.into()),
                _ => {}
            }
        }
        match version {
            Some(VERSION) => {}
            Some(v) => return Err(format!("live files of version {v}, this reads version {VERSION}")),
            None => return Err("no version=".into()),
        }
        if !plain(&d.kernel) {
            return Err(format!("kernel={}: not a kernel's version", d.kernel));
        }
        if d.squashfs.is_empty() {
            return Err("no squashfs=".into());
        }
        if let Some(s) = d.squashfs.iter().find(|s| !plain(s)) {
            return Err(format!("squashfs={s}: not a file's name"));
        }
        Ok(d)
    }
}

/// What psboot tells its live /init: the file system the image is on, by `UUID=`, and the squashfs files' paths
/// from its top, the upper first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Drive {
    pub fs: String,
    pub squashfs: Vec<String>,
}

impl Drive {
    pub fn text(&self) -> String {
        let mut t = format!("fs={}\n", self.fs);
        for s in &self.squashfs {
            t += &format!("squashfs={s}\n");
        }
        t
    }

    pub fn parse(t: &str) -> Result<Drive, String> {
        let mut d = Drive::default();
        for l in t.lines().filter(|l| !l.is_empty()) {
            match l.split_once('=') {
                Some(("fs", v)) => d.fs = v.into(),
                Some(("squashfs", v)) => d.squashfs.push(v.into()),
                _ => return Err(format!("{l}: not fs= or squashfs=")),
            }
        }
        if d.fs.is_empty() || d.squashfs.is_empty() {
            return Err("no fs= or no squashfs=".into());
        }
        if let Some(s) = d.squashfs.iter().find(|s| s.split('/').any(|c| c == "..") || s.starts_with('/')) {
            return Err(format!("squashfs={s}: not a path under the file system's top"));
        }
        Ok(d)
    }
}

/// The path of a layout's live file `name` from the store's file system's top.
pub fn path(layout: &str, name: &str) -> String {
    format!("{}/{layout}/{DIR}/{name}", crate::store::DIR)
}

impl Description {
    /// For the live /init: the squashfs files of the layout `layout` on the file system `fs`.
    pub fn drive(&self, layout: &str, fs: &str) -> Drive {
        Drive { fs: fs.to_string(), squashfs: self.squashfs.iter().map(|s| path(layout, s)).collect() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_set() {
        let dep = "kernel/fs/squashfs/squashfs.ko.xz: kernel/lib/lz4/lz4_decompress.ko.xz\n\
                   kernel/lib/lz4/lz4_decompress.ko.xz:\n\
                   kernel/fs/overlayfs/overlay.ko.xz:\n\
                   kernel/fs/ext4/ext4.ko.xz: kernel/fs/jbd2/jbd2.ko.xz kernel/fs/mbcache.ko.xz\n\
                   kernel/fs/jbd2/jbd2.ko.xz:\n\
                   kernel/fs/mbcache.ko.xz:\n\
                   kernel/drivers/usb/storage/usb-storage.ko.zst: kernel/drivers/scsi/scsi_mod.ko.zst\n\
                   kernel/drivers/usb/storage/uas.ko.zst: kernel/drivers/usb/storage/usb-storage.ko.zst kernel/drivers/scsi/scsi_mod.ko.zst\n\
                   kernel/drivers/scsi/scsi_mod.ko.zst:\n\
                   kernel/drivers/gpu/drm/drm.ko.zst:\n";
        assert_eq!(
            modules(dep, &WANTED),
            [
                "kernel/drivers/scsi/scsi_mod.ko.zst",
                "kernel/drivers/usb/storage/usb-storage.ko.zst",
                "kernel/drivers/usb/storage/uas.ko.zst",
                "kernel/fs/jbd2/jbd2.ko.xz",
                "kernel/fs/mbcache.ko.xz",
                "kernel/fs/ext4/ext4.ko.xz",
                "kernel/lib/lz4/lz4_decompress.ko.xz",
                "kernel/fs/squashfs/squashfs.ko.xz",
                "kernel/fs/overlayfs/overlay.ko.xz",
            ]
        );
        // Built in, all of them: none.
        assert!(modules("kernel/drivers/gpu/drm/drm.ko:\n", &WANTED).is_empty());
        assert_eq!(module_name("kernel/fs/nls/nls_iso8859-1.ko"), "nls_iso8859_1");
        // A loop in modules.dep ends.
        assert_eq!(modules("a.ko: b.ko\nb.ko: a.ko\n", &["a"]), ["b.ko", "a.ko"]);
    }

    #[test]
    fn description() {
        let d = Description {
            image: "ghcr.io/o/ps5-bazzite:stable".into(),
            digest: format!("sha256:{}", "a".repeat(64)),
            kernel: "6.12.5-200.fc41.x86_64".into(),
            options: "rhgb quiet".into(),
            squashfs: vec![squashfs_name(0), squashfs_name(1)],
        };
        let t = d.text();
        assert!(t.starts_with("version=1\nimage=ghcr.io/o/ps5-bazzite:stable\n"));
        assert!(t.ends_with("options=rhgb quiet\nsquashfs=root.0.squashfs\nsquashfs=root.1.squashfs\n"));
        assert_eq!(Description::parse(&t), Ok(d.clone()));
        assert_eq!(Description::parse(&t.replace('\n', "\r\n")), Ok(d.clone()));
        assert_eq!(Description::parse(&format!("{t}later=1\n")), Ok(d.clone()));
        for (bad, why) in [
            (t.replace("version=1", "version=2"), "live files of version 2, this reads version 1"),
            (t.replace("version=1\n", ""), "no version="),
            (t.replace("squashfs=root.1.squashfs", "squashfs=../x"), "squashfs=../x: not a file's name"),
            (t.replace("kernel=6.12.5-200.fc41.x86_64", "kernel=a/b"), "kernel=a/b: not a kernel's version"),
            (t.lines().filter(|l| !l.starts_with("squashfs")).collect::<Vec<_>>().join("\n"), "no squashfs="),
        ] {
            assert_eq!(Description::parse(&bad), Err(why.into()));
        }
        let drive = d.drive("bazzite-stable-aaaaaaaaaaaa", "UUID=AB12-CD34");
        assert_eq!(
            drive.text(),
            "fs=UUID=AB12-CD34\nsquashfs=psboot/images/bazzite-stable-aaaaaaaaaaaa/live/root.0.squashfs\n\
             squashfs=psboot/images/bazzite-stable-aaaaaaaaaaaa/live/root.1.squashfs\n"
        );
        assert_eq!(Drive::parse(&drive.text()), Ok(drive));
        assert!(Drive::parse("fs=UUID=1\nsquashfs=/etc/x\n").is_err() && Drive::parse("fs=UUID=1\n").is_err());
        assert!(Drive::parse("fs=UUID=1\nsquashfs=a/../../x\n").is_err());
    }
}
