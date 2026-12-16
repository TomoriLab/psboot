//! "Try Linux…" in the Advanced menu: an image in an image store on a drive here, with the live files
//! psboot-install's `store --live` made beside it (psboot_images::live), booted as the bootc plugin boots one it
//! pulled, but its root read from the drive: the image's kernel, and an initrd of psboot's live /init (the bootc
//! set's), what tells it where the squashfs files are, and the modules it needs to get there. psboot reads the drive
//! and writes nothing to it. With the platform's installer and its store command (crate::install), a stored image
//! without live files is made ready to try, and an image of the catalog downloaded and made ready, on a USB drive's
//! partition picked here: the installer writes them, in psboot/images/ there. Not when locked down: what it boots is
//! not signed.
use crate::install::{self, Found, Image, Installer, Line, Saved, Screens, Ui, again, download, save, store_parts};
use crate::stores::{Layout, with_store};
use crate::stub::Stub;
use crate::{Boot, Picked, Place, Plugin, log, policy, scratch, ui};
use psboot_formats::cpio::{self, Entry};
use psboot_images::catalog::{self, Catalog};
use psboot_images::live::{self, Description};
use psboot_images::store as layout;
use std::fs;
use std::path::{Path, PathBuf};

const ITEM: &str = "Try Linux…";
/// psboot's live /init, from the bootc set.
const INIT: &str = "/usr/lib/psboot/live";
/// The most the live /init, the kernel and the modules' cpio may have.
const INIT_MAX: u64 = 16 << 20;
const KERNEL_MAX: u64 = 256 << 20;
const MODULES_MAX: u64 = 256 << 20;
/// st_mode's file type.
const TYPE: u32 = 0o170000;

pub struct Live;

pub static LIVE: Live = Live;

impl Plugin for Live {
    fn name(&self) -> &'static str {
        "live"
    }

    fn items(&self, place: Place) -> Vec<ui::Item> {
        if !offered(place, policy().typed_boot, Path::new(INIT).is_file()) {
            return vec![];
        }
        let look = ui::Look::system("disk", ITEM, ui::accent::SYSTEM);
        vec![ui::Item {
            title: ITEM.into(),
            root: "An image stored on a drive, in memory".into(),
            look,
            ..Default::default()
        }]
    }

    fn picked(&self, _place: Place, _n: usize) -> Picked {
        log!("{ITEM}");
        let i = install::installer().filter(|i| i.stores());
        flow(&mut Ui(None), i, &install::found, &mut boot);
        Picked::Nothing
    }
}

/// Whether "Try Linux…" is in `place`: the Advanced menu, not when locked down, and with psboot's live /init.
pub(crate) fn offered(place: Place, typed_boot: bool, init: bool) -> bool {
    place == Place::Advanced && typed_boot && init
}

/// A line of "Try Linux…".
#[derive(Debug, PartialEq)]
pub(crate) enum Offer {
    /// Its live files are there.
    Ready(Try),
    /// Stored without them, on a partition the installer stores on: its name, its tag and its reference as its
    /// catalog has them.
    Make { name: String, tag: String, image: String, layout: Layout },
    /// The catalog's, from the network.
    Download(Image),
}

/// What to offer: the images ready to try; with an installer that stores, the stored ones it makes ready, then the
/// catalog's that are neither.
pub(crate) fn offers(found: &Found, i: Option<&dyn Installer>) -> Vec<Offer> {
    let ready = tries(&found.layouts);
    let Some(i) = i else { return ready.into_iter().map(Offer::Ready).collect() };
    let parts = store_parts(found, i);
    let ours = |dev: &str| parts.iter().any(|p| p.dev == dev && p.out.is_none());
    let mut make = vec![];
    for l in found.layouts.iter().filter(|l| l.live.is_none() && ours(&l.dev)) {
        let Some(own) = l.catalog.as_deref().and_then(|c| catalog::list(c, i.list()).ok()) else { continue };
        let held = |o: &catalog::Offer| o.digest.as_deref().is_some_and(|d| layout::holds(&l.index, d) == Ok(true));
        for o in own.offered().into_iter().filter(held) {
            make.push(Offer::Make { name: o.name, tag: o.tag, image: o.image, layout: l.clone() });
        }
    }
    let has = |image: &str| {
        ready.iter().any(|t| t.live.image == image)
            || make.iter().any(|m| matches!(m, Offer::Make { image: i, .. } if i == image))
    };
    let list = install::list(found, i.list());
    let net: Vec<Offer> = install::images(&[], list.as_ref(), i.list())
        .into_iter()
        .filter(|m| !has(&m.image))
        .map(Offer::Download)
        .collect();
    ready.into_iter().map(Offer::Ready).chain(make).chain(net).collect()
}

fn line(title: String, sub: String, icon: &'static str) -> Line {
    Line { title, sub, icon, off: false }
}

/// The screens, from the image to its boot; `look` reads the drives, the stores and, when asked to, the catalog;
/// `boot` boots one, and says why not.
pub(crate) fn flow(
    s: &mut dyn Screens,
    i: Option<&dyn Installer>,
    look: &dyn Fn(bool) -> Found,
    boot: &mut dyn FnMut(&Try) -> String,
) {
    s.busy("Looking for images");
    let mut found = look(i.is_some());
    loop {
        let offers = offers(&found, i);
        if offers.is_empty() {
            let note = match (i, &found.catalog) {
                (None, _) => "No image stored on a drive here has live files: its installer's store --live makes them.",
                (Some(_), None) => {
                    "No image stored on a drive here has live files, and there is no network for the catalog's."
                }
                (Some(_), Some(_)) => "No image stored on a drive here, and none from the catalog.",
            };
            s.tell("No image to try", note);
            return;
        }
        let lines: Vec<Line> = offers
            .iter()
            .map(|o| match o {
                Offer::Ready(t) => line(format!("Try {}", t.name), format!("{}, on {}", t.tag, t.layout.drive), "disk"),
                Offer::Make { name, tag, layout, .. } => line(
                    format!("Make {name} ready to try"),
                    format!("{tag}, stored on {}; its live files are made there", layout.drive),
                    "disk",
                ),
                Offer::Download(m) => line(
                    format!("Download and try {}", m.name),
                    format!("{}, from the network; saved on a USB drive", m.tag),
                    "network",
                ),
            })
            .collect();
        let Some(n) = s.choose(ITEM, &lines, 0) else { return };
        let (image, dev) = match (&offers[n], i) {
            (Offer::Ready(t), _) => {
                let e = boot(t);
                s.tell(&format!("Cannot try {}", t.name), &e);
                continue;
            }
            (Offer::Make { name, image, layout, .. }, Some(i)) => {
                let parts = store_parts(&found, i);
                let Some(p) = parts.iter().find(|p| p.dev == layout.dev) else { continue };
                match save(s, i, p, image, name, true, true) {
                    Saved::Yes => (image.clone(), layout.dev.clone()),
                    _ => continue,
                }
            }
            (Offer::Download(m), Some(i)) => match download(s, i, &found, &m.image, &m.name, true) {
                Some(dev) => (m.image.clone(), dev),
                None => continue,
            },
            _ => continue,
        };
        s.busy("Looking for images");
        found = again(look, found);
        match tries(&found.layouts).into_iter().find(|t| t.layout.dev == dev && t.live.image == image) {
            Some(t) => {
                let e = boot(&t);
                s.tell(&format!("Cannot try {}", t.name), &e);
            }
            None => s.tell("Cannot try it", &format!("No live files of {image} on {dev} after all")),
        }
    }
}

/// An image to try.
#[derive(Debug, PartialEq)]
pub(crate) struct Try {
    pub name: String,
    pub tag: String,
    pub layout: Layout,
    pub live: Description,
}

/// The layouts with live files, named as the catalog they were stored by names their image, else by its reference.
pub(crate) fn tries(layouts: &[Layout]) -> Vec<Try> {
    let mut out = vec![];
    for l in layouts {
        let Some(live) = &l.live else { continue };
        let catalog = l.catalog.as_deref().and_then(|c| Catalog::parse(c).ok());
        let offer = catalog
            .iter()
            .flat_map(|c| c.platforms.values())
            .flat_map(|p| p.offered())
            .find(|o| o.image == live.image && o.digest.as_deref() == Some(&live.digest));
        let (name, tag) = match offer {
            Some(o) => (o.name, o.tag),
            None => {
                let (name, tag) =
                    live.image.rsplit_once(':').filter(|(_, t)| !t.contains('/')).unwrap_or((&live.image, ""));
                (name.rsplit('/').next().unwrap_or(name).to_string(), tag.to_string())
            }
        };
        out.push(Try { name, tag, layout: l.clone(), live: live.clone() });
    }
    out
}

/// The kernel and initrd, in memory, and kexecs them; why not.
fn boot(t: &Try) -> String {
    let dir = PathBuf::from(scratch::LIVE);
    match files(t, &dir) {
        Ok((kernel, initrd, options)) => {
            let title = format!("{} (live)", t.name);
            log!("{title}: {} from {}, the squashfs on {}", t.live.image, t.layout.name, t.layout.dev);
            let (dev, spec, id, extra, trusted) = (PathBuf::new(), String::new(), String::new(), vec![], false);
            let file = kernel.clone();
            let stub = Stub::other();
            crate::boot::launch(Boot { dev, spec, id, title, kernel, initrd, options, extra, file, trusted, stub })
        }
        Err(e) => {
            let _ = fs::remove_dir_all(&dir);
            e
        }
    }
}

/// From the store: the kernel and the modules, and the file system's UUID.
fn files(t: &Try, dir: &Path) -> Result<(PathBuf, PathBuf, Vec<String>), String> {
    let init = read(Path::new(INIT), INIT_MAX)?;
    let dev = &t.layout.dev;
    let uuid = psboot_blk::probe::probe(Path::new(dev)).map(|f| f.uuid).filter(|u| !u.is_empty());
    let uuid = uuid.ok_or_else(|| format!("{dev}: a file system without a UUID, which the live /init finds it by"))?;
    let (live, kernel, modules) = with_store(dev, |top| -> Result<_, String> {
        let at = |f: &str| top.join(live::path(&t.layout.name, f));
        let text = String::from_utf8(read(&at(live::DESCRIPTION), live::DESCRIPTION_MAX)?).unwrap_or_default();
        let live = Description::parse(&text)?;
        if live != t.live {
            return Err(format!("{}: its live files changed; look again", t.layout.name));
        }
        Ok((live, read(&at(live::KERNEL), KERNEL_MAX)?, read(&at(live::MODULES), MODULES_MAX)?))
    })??;
    let drive = live.drive(&t.layout.name, &format!("UUID={uuid}"));
    let initrd = initrd(&init, &drive, &modules)?;
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let (k, i) = (dir.join("vmlinuz"), dir.join("initrd"));
    for (p, b) in [(&k, &kernel), (&i, &initrd)] {
        fs::write(p, b).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    Ok((k, i, options(&live.options, &fs::read_to_string("/proc/cmdline").unwrap_or_default())))
}

fn read(p: &Path, max: u64) -> Result<Vec<u8>, String> {
    let m = fs::metadata(p).map_err(|e| format!("{}: {e}", p.display()))?;
    if m.len() > max {
        return Err(format!("{}: more than {} MiB", p.display(), max >> 20));
    }
    psboot_core::read_file(p, max).map_err(|e| format!("{}: {e}", p.display()))
}

/// The live /init, what tells it where the image is, and the modules' cpio's files.
pub(crate) fn initrd(init: &[u8], drive: &live::Drive, modules: &[u8]) -> Result<Vec<u8>, String> {
    let text = drive.text();
    let mut entries = vec![
        Entry::new("init", cpio::FILE | 0o755, init),
        Entry::new(live::DRIVE, cpio::FILE | 0o644, text.as_bytes()),
    ];
    let module = |n: &str| n.strip_prefix(live::MODULES_DIR).is_some_and(|r| r.starts_with('/') && !r.contains(".."));
    for e in cpio::read(modules).map_err(|e| format!("{}: {e}", live::MODULES))? {
        match e.mode & TYPE {
            cpio::DIR => {}
            cpio::FILE if module(e.name) => entries.push(e),
            _ => return Err(format!("{}: {} is not a module", live::MODULES, e.name)),
        }
    }
    cpio::write(cpio::with_dirs(entries)).map_err(|e| e.to_string())
}

/// The image's own kernel arguments, then psboot's console= ones, so that its kernel writes where psboot does.
pub(crate) fn options(own: &str, cmdline: &str) -> Vec<String> {
    let consoles = cmdline.split_whitespace().filter(|a| a.starts_with("console="));
    own.split_whitespace().chain(consoles).map(String::from).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(name: &str, catalog: Option<String>, live: Option<Description>) -> Layout {
        Layout {
            drive: "sdb".into(),
            dev: "/dev/sdb1".into(),
            name: name.into(),
            catalog: catalog.map(String::into_bytes),
            live,
            ..Layout::default()
        }
    }

    #[test]
    fn what_is_offered() {
        let d = |c: char| format!("sha256:{}", c.to_string().repeat(64));
        let live = |image: &str, c| Description {
            image: image.into(),
            digest: d(c),
            kernel: "6.9".into(),
            squashfs: vec!["root.0.squashfs".into()],
            ..Description::default()
        };
        let catalog = format!(
            r#"{{"version":3,"platforms":{{"ps5":{{"method":"bootc","images":[{{"name":"Bazzite","image":"ghcr.io/o/bazzite:stable","tag":"stable","digest":"{}"}}]}}}}}}"#,
            d('a')
        );
        let l = [
            layout("a", Some(catalog.clone()), Some(live("ghcr.io/o/bazzite:stable", 'a'))),
            layout("b", Some(catalog.clone()), None),
            layout("c", None, Some(live("quay.io/fedora/fedora-bootc:42", 'c'))),
            layout("d", Some(catalog), Some(live("ghcr.io/o/bazzite:stable", 'e'))),
        ];
        let t: Vec<(String, String, String)> = tries(&l).into_iter().map(|t| (t.name, t.tag, t.layout.name)).collect();
        assert_eq!(
            t,
            [
                ("Bazzite".into(), "stable".into(), "a".into()),
                ("fedora-bootc".into(), "42".into(), "c".into()),
                ("bazzite".into(), "stable".into(), "d".into())
            ]
        );
    }

    #[test]
    fn its_initrd() {
        let mods = cpio::write(cpio::with_dirs([
            Entry::new("lib/modules/squashfs.ko.xz", cpio::FILE | 0o644, b"sq"),
            Entry::new("lib/modules/order", cpio::FILE | 0o644, b"squashfs.ko.xz\n"),
        ]))
        .unwrap();
        let drive =
            live::Drive { fs: "UUID=AB12-CD34".into(), squashfs: vec!["psboot/images/a/live/root.0.squashfs".into()] };
        let i = initrd(b"init", &drive, &mods).unwrap();
        let e = cpio::read(&i).unwrap();
        let files: Vec<(&str, &[u8])> =
            e.iter().filter(|e| e.mode & TYPE == cpio::FILE).map(|e| (e.name, e.data)).collect();
        assert_eq!(
            files,
            [
                ("init", &b"init"[..]),
                ("drive", drive.text().as_bytes()),
                ("lib/modules/squashfs.ko.xz", b"sq"),
                ("lib/modules/order", b"squashfs.ko.xz\n")
            ]
        );
        assert!(e.iter().any(|e| e.name == "lib/modules" && e.mode & TYPE == cpio::DIR));
        let bad = cpio::write([Entry::new("init", cpio::FILE | 0o755, b"x")]).unwrap();
        assert_eq!(initrd(b"init", &drive, &bad), Err("modules.cpio: init is not a module".into()));
        assert_eq!(
            options("rhgb quiet", "psboot.menu=6 console=ttyS0,115200 console=tty0"),
            ["rhgb", "quiet", "console=ttyS0,115200", "console=tty0"]
        );
    }
}
