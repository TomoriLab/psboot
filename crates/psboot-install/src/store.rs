//! Image stores (psboot-ps5's README, "Offline installs"): `psboot/images/` at the top of a FAT, exFAT or ext4
//! partition of a drive other than the target, mounted read-only. The image comes from the first layout, stores in
//! the kernel's order of their partitions and a store's layouts by name, that is its (by the digest it names, or the
//! digest the catalog stored beside the layout gives it), with the runtime that catalog names; the runtime from the
//! first layout holding its digest for this machine (an index's manifest for its architecture). Each is checked blob
//! by blob before use. What no store has comes from its registry.
use crate::config::{config, hook};
use crate::mounts;
use crate::platform::{names, platform};
use crate::{Res, log, run};
use psboot_blk::probe::probe;
use psboot_images::oci::{ARCH, Image};
use psboot_images::store::{DIR, FileSystem};
use psboot_registry::store::{self as st, Store};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

/// Where the image's layout is in the runtime, read-only: the method's `--source oci:SOURCE`.
pub const SOURCE: &str = "/run/psboot-install/source";

/// A partition mounted where a store was looked for: unmounted, when the installer mounted it, with its last user.
pub struct Mount {
    pub dev: String,
    pub dir: PathBuf,
    ours: bool,
}

impl Drop for Mount {
    fn drop(&mut self) {
        if self.ours {
            let _ = run("umount", &[&self.dir.to_string_lossy()], 0);
            let _ = fs::remove_dir(&self.dir);
        }
    }
}

/// Mounted file systems: (device, mount point, type).
fn mount_table() -> Vec<(String, PathBuf, String)> {
    let text = fs::read_to_string("/proc/mounts").unwrap_or_default();
    text.lines()
        .filter_map(|l| {
            let w: Vec<&str> = l.split(' ').collect();
            let at = mounts::parse(l).into_iter().next()?;
            Some((w.first()?.to_string(), at, w.get(2)?.to_string()))
        })
        .collect()
}

/// The device's mount point, where it is mounted already.
fn mounted_at(dev: &str) -> Option<PathBuf> {
    let canon = |p: &str| fs::canonicalize(p).unwrap_or_else(|_| PathBuf::from(p));
    let want = canon(dev);
    mount_table().into_iter().find(|(d, _, _)| d.starts_with('/') && canon(d) == want).map(|(_, at, _)| at)
}

/// dev's file system, where it is mounted already, else mounted on a directory of /run: read-only unless `write`.
pub fn mount(dev: &str, kind: &str, write: bool) -> Res<Mount> {
    if let Some(dir) = mounted_at(dev) {
        return Ok(Mount { dev: dev.into(), dir, ours: false });
    }
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = PathBuf::from(format!(
        "/run/psboot-install.store.{}.{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    // An ext4 journal is not replayed: nothing is written to a partition read from.
    let opts = match (write, kind) {
        (true, _) => "rw",
        (false, "ext4") => "ro,noload",
        (false, _) => "ro",
    };
    let r = run("mount", &["-t", kind, "-o", opts, dev, &dir.to_string_lossy()], 0);
    if let Err(e) = r {
        let _ = fs::remove_dir(&dir);
        return Err(e);
    }
    Ok(Mount { dev: dev.into(), dir, ours: true })
}

/// A store's file system type (blkid's), when it is one a store may be on.
pub fn store_fs(kind: &str) -> Option<FileSystem> {
    FileSystem::of(kind).filter(|_| kind != "msdos")
}

/// Kernel names that are no drive's: loop devices (but those a test names as USB drives), RAM disks, device mapper,
/// optical drives.
fn not_a_drive(name: &str) -> bool {
    ["loop", "ram", "zram", "dm-", "md", "sr", "fd"].iter().any(|p| name.starts_with(p))
}

/// The devices a store may be on, in the kernel's order: partitions, and whole disks without any; never on the disk
/// the platform installs to (`installs_to`), nor those `skip` names or a partition of a disk it names.
fn candidates(sys: &Path, also: &[String], skip: &[String], installs_to: &dyn Fn(&str) -> bool) -> Vec<String> {
    let mut all: Vec<(String, Option<String>)> = fs::read_dir(sys)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let disk = e.path().join("partition").exists().then(|| {
                let parent = fs::canonicalize(e.path()).ok().and_then(|p| Some(p.parent()?.file_name()?.to_owned()));
                parent.map_or_else(String::new, |p| p.to_string_lossy().into_owned())
            });
            (name, disk)
        })
        .collect();
    all.sort();
    let drive = |d: &str| !installs_to(d) && (also.iter().any(|a| a == d) || !not_a_drive(d));
    let skipped = |n: &str| skip.iter().any(|s| s.trim_start_matches("/dev/") == n);
    let has_parts = |d: &str| all.iter().any(|(_, p)| p.as_deref() == Some(d));
    all.iter()
        .filter(|(n, disk)| match disk {
            Some(d) => drive(d) && !skipped(d) && !skipped(n),
            None => drive(n) && !skipped(n) && !has_parts(n),
        })
        .map(|(n, _)| format!("/dev/{n}"))
        .collect()
}

/// The stores on attached drives, but on `skip`'s, mounted.
fn open_all(skip: &[String]) -> Vec<(Arc<Mount>, Store)> {
    let mut out = vec![];
    for dev in candidates(&config().sys_block, &config().usb, skip, &installs_to) {
        let Some(kind) = probe(Path::new(&dev)).map(|f| f.kind).filter(|k| store_fs(k).is_some()) else { continue };
        let m = match mount(&dev, kind, false) {
            Ok(m) => Arc::new(m),
            Err(e) => {
                log(&format!("{dev}: not looked at for an image store: {e}"));
                continue;
            }
        };
        if let Some(s) = Store::open(&m.dir, names().list) {
            log(&format!("an image store on {dev} ({kind}): {} layouts", s.layouts.len()));
            out.push((m, s));
        }
    }
    out
}

/// The partition of `disk` (or the disk itself) that holds an image store: psboot/images with a layout.
pub fn on_disk(disk: &str) -> Option<String> {
    let name = disk.trim_start_matches("/dev/");
    let also = [name.to_string()];
    let devs = candidates(&config().sys_block, &also, &[], &installs_to);
    let ours = |d: &&String| d.trim_start_matches("/dev/") == name || part_of(d, name);
    devs.iter().filter(ours).find_map(|dev| {
        let kind = probe(Path::new(dev)).map(|f| f.kind).filter(|k| store_fs(k).is_some())?;
        let m = mount(dev, kind, false).ok()?;
        (!st::layouts(&m.dir.join(DIR)).is_empty()).then(|| dev.clone())
    })
}

/// Whether the partition dev is on disk `name`.
fn part_of(dev: &str, name: &str) -> bool {
    let p = config().sys_block.join(dev.trim_start_matches("/dev/"));
    fs::canonicalize(p).ok().and_then(|p| Some(p.parent()?.file_name()? == name)).unwrap_or(false)
}

/// An image's layout in a store, checked.
#[derive(Clone)]
pub struct Layout {
    pub dir: PathBuf,
    pub digest: String,
    pub image: Arc<Image>,
    mount: Arc<Mount>,
}

impl Layout {
    pub fn dev(&self) -> &str {
        &self.mount.dev
    }

    /// The bytes of its config and layers.
    pub fn size(&self) -> u64 {
        st::size(&self.image)
    }
}

impl fmt::Display for Layout {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let rel = self.dir.strip_prefix(&self.mount.dir).unwrap_or(&self.dir);
        write!(f, "the image store on {} ({})", self.mount.dev, rel.display())
    }
}

/// What an install takes from stores: the image's layout, the runtime (as the store's catalog names it, when the
/// image is from a store) and its layout.
#[derive(Clone, Default)]
pub struct Found {
    pub image: Option<Layout>,
    pub runtime: Option<String>,
    pub runtime_layout: Option<Layout>,
}

/// What a store-by-store look gives, before the blobs are checked: (store index, layout directory, digest).
#[derive(Debug, Default, PartialEq)]
pub struct Picked {
    pub image: Option<(usize, PathBuf, String)>,
    pub runtime: Option<String>,
    pub runtime_layout: Option<(usize, PathBuf, String)>,
    /// A line for each store that does not have the image.
    pub notes: Vec<String>,
    /// A line for each catalog beside a layout that could not be read.
    pub bad: Vec<String>,
    /// Why a store's runtime is not taken: it is there for another architecture only.
    pub runtime_note: Option<String>,
}

/// The image and the runtime in `stores` (in order: the first that has one wins, see [`Store::image`]). `runtime`
/// is the one the settings name, which the catalog stored beside the image's layout replaces.
pub fn pick(stores: &[(&str, &Store)], image: &str, runtime: Option<&str>) -> Picked {
    let mut p = Picked { runtime: runtime.map(String::from), ..Picked::default() };
    for (i, (dev, s)) in stores.iter().enumerate() {
        let (found, bad) = s.image(image);
        p.bad.extend(bad.into_iter().map(|e| format!("the image store on {dev}: {e}; that layout is passed over")));
        match found {
            Some((dir, st)) => {
                p.image = Some((i, dir, st.digest));
                p.runtime = st.runtime.or(p.runtime);
                break;
            }
            None => {
                let n = s.layouts.len();
                p.notes.push(format!("the image store on {dev}: {n} layouts, none stored as {image}"))
            }
        }
    }
    let digest = p.runtime.as_deref().and_then(|r| r.split_once('@')).map(|(_, d)| d.to_string());
    if let Some(d) = digest {
        p.runtime_layout = stores.iter().enumerate().find_map(|(i, (_, s))| Some((i, s.holding(&d)?, d.clone())));
        let elsewhere = stores.iter().find(|(_, s)| s.layouts.iter().any(|l| l.holds(&d)));
        if let (None, Some((dev, _))) = (&p.runtime_layout, elsewhere) {
            p.runtime_note = Some(format!(
                "the image store on {dev} has the installer runtime {} for another architecture, not this \
                 machine's ({ARCH}), which comes from its registry; storing the image again on this machine adds it",
                p.runtime.as_deref().unwrap_or_default()
            ));
        }
    }
    p
}

/// The stores on attached drives but `skip`'s, for `image` and `runtime` (see [`pick`]); what is taken from one is
/// checked blob by blob, a bad copy refused. Logs where each comes from.
pub fn find(image: &str, runtime: Option<&str>, skip: &[String]) -> Res<Found> {
    let stores = open_all(skip);
    let named: Vec<(&str, &Store)> = stores.iter().map(|(m, s)| (m.dev.as_str(), s)).collect();
    let p = pick(&named, image, runtime);
    p.bad.iter().chain(&p.runtime_note).for_each(|n| log(n));
    if p.image.is_none() {
        p.notes.iter().for_each(|n| log(n));
    }
    let checked = |(i, dir, digest): (usize, PathBuf, String)| -> Res<Layout> {
        let image = st::check(&dir, &digest)
            .map_err(|e| format!("{e}: the copy in the image store on {} is bad; store it again", stores[i].0.dev))?;
        Ok(Layout { dir, digest, image: Arc::new(image), mount: stores[i].0.clone() })
    };
    let found = Found {
        image: p.image.map(checked).transpose()?,
        runtime: p.runtime,
        runtime_layout: p.runtime_layout.map(checked).transpose()?,
    };
    found.log(image);
    Ok(found)
}

/// Whether `disk` (a kernel name) is the one the platform installs to.
fn installs_to(disk: &str) -> bool {
    platform().installs_to(disk).is_some()
}

/// Where an image comes from: its registry.
pub fn registry_of(image: &str) -> String {
    psboot_registry::Reference::parse(image).map_or_else(|_| "its registry".into(), |r| r.registry)
}

impl Found {
    /// What is not in a store, for the network: ("the image X", ...).
    pub fn missing(&self, image: &str) -> Vec<String> {
        let mut m = vec![];
        if self.image.is_none() {
            m.push(format!("the image {image}"));
        }
        if self.runtime_layout.is_none() {
            m.push(format!("the installer runtime {}", self.runtime.as_deref().unwrap_or("(none named)")));
        }
        m
    }

    /// Where the image comes from, for the log and the progress page.
    pub fn image_from(&self, image: &str) -> String {
        match &self.image {
            Some(l) => format!("{image} from {l}"),
            None => format!("{image} from {}", registry_of(image)),
        }
    }

    fn log(&self, image: &str) {
        log(&format!("image {}", self.image_from(image)));
        if let Some(r) = &self.runtime {
            match &self.runtime_layout {
                Some(l) => log(&format!("installer runtime {r} from {l}")),
                None => log(&format!("installer runtime {r} from {}", registry_of(r))),
            }
        }
    }
}

/// The catalog `store` reads: `--catalog`, else PSBOOT_CATALOG at build time (the repository's CATALOG variable),
/// else psboot's. PSBOOT_INSTALL_CATALOG (tests: the stand-in's over http, or a file) before them.
fn catalog(url: Option<&str>) -> Res<Vec<u8>> {
    if let Some(u) = hook("CATALOG") {
        if u.starts_with('/') {
            return fs::read(&u).map_err(|e| format!("{u}: {e}"));
        }
        return psboot_registry::get_bytes(&u);
    }
    let built = option_env!("PSBOOT_CATALOG").filter(|u| !u.is_empty());
    let url = url.or(built).unwrap_or(psboot_images::catalog::URL);
    log(&format!("reading the catalog {url}"));
    psboot_registry::get_https(url).map_err(|e| format!("{e} (the catalog is read over https only)"))
}

/// The disk a partition is on: itself for a whole disk.
fn disk_of(dev: &str) -> String {
    let name = dev.trim_start_matches("/dev/");
    let p = config().sys_block.join(name);
    let disk = fs::canonicalize(&p)
        .ok()
        .filter(|_| p.join("partition").exists())
        .and_then(|c| Some(c.parent()?.file_name()?.to_string_lossy().into_owned()));
    disk.unwrap_or_else(|| name.to_string())
}

/// Why a store may not go on dev: the disk the installer installs to, or the drive the running system is on.
fn refused(dev: &str) -> Option<String> {
    let disk = disk_of(&fs::canonicalize(dev).map_or(dev.to_string(), |p| p.to_string_lossy().into_owned()));
    if let Some(what) = platform().installs_to(&disk) {
        return Some(format!("{dev} is on {what}, which {} installs to", names().command));
    }
    let running = mount_table()
        .into_iter()
        .filter(|(d, at, _)| d.starts_with("/dev/") && (at == Path::new("/") || at == Path::new("/sysroot")));
    running
        .map(|(d, _, _)| disk_of(&fs::canonicalize(&d).map_or(d.clone(), |p| p.to_string_lossy().into_owned())))
        .any(|d| d == disk)
        .then(|| format!("{dev} is on the drive this system runs from"))
}

/// Bytes free for an unprivileged writer under dir.
fn free(dir: &Path) -> Option<u64> {
    let path = std::ffi::CString::new(dir.as_os_str().as_encoded_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    (unsafe { libc::statvfs(path.as_ptr(), &mut s) } == 0).then(|| s.f_bavail as u64 * s.f_frsize as u64)
}

/// Where `--to` names: a partition, mounted here when it is not yet, or the directory a partition is mounted on.
fn destination(to: &str) -> Res<(Mount, FileSystem)> {
    let meta = fs::metadata(to).map_err(|e| format!("{to}: {e}"))?;
    if std::os::unix::fs::FileTypeExt::is_block_device(&meta.file_type()) {
        if let Some(why) = refused(to) {
            return Err(format!("{why}; not storing there"));
        }
        let kind = probe(Path::new(to)).map(|f| f.kind).unwrap_or("none");
        let fs = store_fs(kind).ok_or_else(|| format!("{to} has a {kind} file system, not FAT, exFAT or ext4"))?;
        return Ok((mount(to, kind, true)?, fs));
    }
    let dir = fs::canonicalize(to).map_err(|e| format!("{to}: {e}"))?;
    if !meta.is_dir() {
        return Err(format!("{to}: neither a partition nor a directory"));
    }
    // The tests' stand-in for a mounted partition.
    if let Some(kind) = hook("STORE_FS") {
        let fs = store_fs(&kind).ok_or_else(|| format!("PSBOOT_INSTALL_STORE_FS={kind}"))?;
        return Ok((Mount { dev: to.into(), dir, ours: false }, fs));
    }
    let (dev, at, kind) = mount_table()
        .into_iter()
        .filter(|(_, at, _)| dir.starts_with(at))
        .max_by_key(|(_, at, _)| at.as_os_str().len())
        .ok_or_else(|| format!("{to} is on no mounted file system"))?;
    if at != dir {
        return Err(format!(
            "{to} is not where a partition is mounted: a store is at the top of one ({})",
            at.display()
        ));
    }
    if let Some(why) = dev.starts_with("/dev/").then(|| refused(&dev)).flatten() {
        return Err(format!("{why}; not storing there"));
    }
    let fs = store_fs(&kind).ok_or_else(|| format!("{to} is a {kind} file system, not FAT, exFAT or ext4"))?;
    Ok((Mount { dev, dir, ours: false }, fs))
}

/// `store IMAGE --to DRIVE [--live]`: IMAGE and the runtime the catalog names, by their digests, into the image store
/// on DRIVE, with the catalog; with `live`, the image's live files beside it (crate::live), for psboot to try it.
/// Without the catalog, the one stored beside IMAGE there: its live files are made without the network. A loader's
/// menu stops it as it stops `auto` (crate::auto::CANCEL): before the next piece is read, what is half made not
/// offered.
pub fn command(image: &str, to: &str, url: Option<&str>, live: bool) -> Res {
    let (m, fs) = destination(to)?;
    log(&format!("storing {image} in the image store on {} ({fs:?}, {})", m.dev, m.dir.display()));
    watch_cancel();
    crate::clock::set_if_unset(image);
    let catalog = match catalog(url) {
        Ok(c) => c,
        Err(e) => match stored_catalog(&m.dir, image) {
            Some(c) => {
                log(&format!("{e}; the catalog stored beside {image} is read instead"));
                c
            }
            None => return Err(e),
        },
    };
    crate::step("Downloading the image");
    let layout = psboot_registry::store::store(&m.dir, names().list, fs, free(&m.dir), &catalog, image)?;
    if live {
        crate::step("Making the live files");
        let r = live_files(&layout, &catalog, image, fs, free(&m.dir));
        unsafe { libc::sync() };
        r?;
        log(&format!("psboot's Try Linux… boots {image} from {}", m.dev));
    }
    unsafe { libc::sync() };
    log(&format!("done: {} take {image} from {}", names().store_users, m.dev));
    Ok(())
}

/// The catalog stored beside the layout that is `image`'s in the store at `top`.
fn stored_catalog(top: &Path, image: &str) -> Option<Vec<u8>> {
    let have = st::layouts(&top.join(DIR));
    let (found, _) = st::image_of(&have, names().list, image);
    found?.0.catalog.clone()
}

/// psboot_registry's CANCEL once the menu asks, by crate::auto::CANCEL; an earlier ask is forgotten.
fn watch_cancel() {
    const POLL: std::time::Duration = std::time::Duration::from_millis(200);
    let _ = fs::remove_file(crate::auto::CANCEL);
    std::thread::spawn(|| {
        while !Path::new(crate::auto::CANCEL).exists() {
            std::thread::sleep(POLL);
        }
        log("cancelled; stopping before the next piece is read");
        psboot_registry::CANCEL.store(true, Ordering::Relaxed);
    });
}

/// The live files of the image `layout` holds, which `catalog` stored as `image`.
fn live_files(layout: &Path, catalog: &[u8], image: &str, fs: FileSystem, free: Option<u64>) -> Res {
    let list = psboot_images::catalog::list(catalog, names().list)?;
    let o = st::offer(&list, image).ok_or_else(|| format!("the catalog does not name {image}"))?;
    let digest = o.digest.ok_or_else(|| format!("{}: the catalog has no digest for it", o.image))?;
    crate::live::make(layout, &o.image, &digest, fs, free)
}

#[cfg(test)]
mod tests {
    use super::*;
    use psboot_images::oci;
    use std::os::unix::fs::symlink;

    fn d(c: char) -> String {
        format!("sha256:{}", c.to_string().repeat(64))
    }

    const O: &str = "ghcr.io/o/ps5-";

    /// A catalog: bazzite:stable at `image` (none: not pushed yet), the runtime at `runtime`.
    fn catalog(image: Option<&str>, runtime: char) -> String {
        let digest = image.map_or("null".into(), |d| format!("\"{d}\""));
        format!(
            r#"{{"version":3,"platforms":{{"ps5":{{"method":"bootc","runtime":"ghcr.io/o/psboot-install-runtime@{}",
              "images":[{{"name":"bazzite","image":"{O}bazzite:stable","tag":"stable","aliases":["latest"],"digest":{digest}}},
                        {{"name":"bluefin","image":"{O}bluefin:lts","tag":"lts"}}]}}}}}}"#,
            d(runtime)
        )
    }

    /// A store in dir of the layouts `held`: (directory, the digest it holds, the catalog beside it).
    fn store(dir: &Path, held: &[(&str, char, Option<String>)]) -> Store {
        let images = dir.join("psboot/images");
        let _ = fs::remove_dir_all(&images);
        fs::create_dir_all(&images).unwrap();
        for (name, digest, catalog) in held {
            let l = images.join(name);
            fs::create_dir_all(&l).unwrap();
            fs::write(l.join("oci-layout"), psboot_images::store::LAYOUT_VERSION).unwrap();
            let index = format!(
                r#"{{"schemaVersion":2,"manifests":[{{"mediaType":"{}","digest":"{}","size":1}}]}}"#,
                oci::MANIFEST,
                d(*digest)
            );
            fs::write(l.join("index.json"), index).unwrap();
            if let Some(c) = catalog {
                fs::write(l.join("catalog.json"), c).unwrap();
            }
        }
        Store::open(dir, "ps5").unwrap()
    }

    #[test]
    fn picks_from_stores() {
        let t = std::env::temp_dir().join(format!("psboot-install-store-pick-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        let (a, b) = (t.join("a"), t.join("b"));
        let bazzite = format!("{O}bazzite:stable");
        let rt = |c| format!("ghcr.io/o/psboot-install-runtime@{}", d(c));
        let settings_rt = rt('9');
        let by = |image: char, runtime: char| Some(catalog(Some(&d(image)), runtime));

        // No store: psboot/images without a layout is none; everything from the registry, the settings' runtime.
        fs::create_dir_all(a.join("psboot/images/empty")).unwrap();
        assert!(Store::open(&a, "ps5").is_none());
        let p = pick(&[], &bazzite, Some(&settings_rt));
        assert_eq!(p, Picked { runtime: Some(settings_rt.clone()), ..Picked::default() });

        // A store without the image: another image's layout, a runtime; one line for the store.
        let s1 = store(&a, &[("other", 'c', None), ("bluefin", 'b', by('a', 'e')), ("rt", 'e', None)]);
        let p = pick(&[("/dev/sda1", &s1)], &bazzite, Some(&settings_rt));
        assert_eq!((p.image, p.runtime.as_deref()), (None, Some(settings_rt.as_str())));
        assert_eq!(p.notes, [format!("the image store on /dev/sda1: 3 layouts, none stored as {bazzite}")]);
        assert!(p.bad.is_empty() && p.runtime_layout.is_none());

        // A wrong digest: the layout holds another manifest of the image than its catalog gives.
        let s1 = store(&a, &[("bazzite", 'b', by('a', 'e'))]);
        assert_eq!(pick(&[("/dev/sda1", &s1)], &bazzite, None).image, None);
        // A catalog that cannot be read, or of another version: the layout is passed over, with a line.
        let s1 = store(&a, &[("bazzite", 'a', Some("{".into())), ("old", 'a', Some(r#"{"version":2}"#.into()))]);
        let p = pick(&[("/dev/sda1", &s1)], &bazzite, None);
        assert_eq!(p.image, None);
        assert_eq!(
            p.bad,
            [
                "the image store on /dev/sda1: psboot/images/bazzite/catalog.json: the catalog is not JSON; that layout is passed over",
                "the image store on /dev/sda1: psboot/images/old/catalog.json: catalog version 2, this reads version 3; that layout is passed over",
            ]
        );

        // The image, by an alias and by its digest too, and the runtime its catalog names, not the settings'.
        let s1 = store(&a, &[("bazzite", 'a', by('a', 'e')), ("rt", 'e', None)]);
        for i in [bazzite.clone(), format!("{O}bazzite:latest"), format!("{O}bazzite@{}", d('a'))] {
            let p = pick(&[("/dev/sda1", &s1)], &i, Some(&settings_rt));
            assert_eq!(p.image, Some((0, a.join("psboot/images/bazzite"), d('a'))), "{i}");
            assert_eq!(p.runtime, Some(rt('e')));
            assert_eq!(p.runtime_layout, Some((0, a.join("psboot/images/rt"), d('e'))));
        }
        // By its digest, in a layout skopeo wrote without a catalog: the settings' runtime.
        let s1 = store(&a, &[("mine", 'a', None)]);
        let p = pick(&[("/dev/sda1", &s1)], &format!("{O}bazzite@{}", d('a')), Some(&settings_rt));
        assert_eq!((p.image.map(|i| i.2), p.runtime), (Some(d('a')), Some(settings_rt.clone())));
        assert!(pick(&[("/dev/sda1", &s1)], &bazzite, None).image.is_none());

        // Two images stored on different days by two catalogs: each found by its own, with its own runtime.
        let bluefin = catalog(None, 'f').replace(r#""tag":"lts"}"#, &format!(r#""tag":"lts","digest":"{}"}}"#, d('b')));
        let s1 = store(&a, &[("bazzite", 'a', by('a', 'e')), ("bluefin", 'b', Some(bluefin))]);
        let p = pick(&[("/dev/sda1", &s1)], &bazzite, None);
        assert_eq!((p.image.map(|i| i.1), p.runtime), (Some(a.join("psboot/images/bazzite")), Some(rt('e'))));
        let p = pick(&[("/dev/sda1", &s1)], &format!("{O}bluefin:lts"), None);
        assert_eq!((p.image.map(|i| i.1), p.runtime), (Some(a.join("psboot/images/bluefin")), Some(rt('f'))));

        // Two stores: the first with the image wins, with its catalog's runtime, which the second holds; a store's
        // layouts by name.
        let s1 = store(&a, &[("rt", 'f', None)]);
        let s2 = store(&b, &[("x", 'a', by('a', 'e')), ("y", 'a', by('a', 'f')), ("rt", 'e', None)]);
        let p = pick(&[("/dev/sda1", &s1), ("/dev/sdb1", &s2)], &bazzite, None);
        assert_eq!(p.image, Some((1, b.join("psboot/images/x"), d('a'))));
        assert_eq!((p.runtime, p.runtime_layout), (Some(rt('e')), Some((1, b.join("psboot/images/rt"), d('e')))));
        let s1 = store(&a, &[("bazzite", 'a', by('a', 'f')), ("rt", 'f', None)]);
        let p = pick(&[("/dev/sda1", &s1), ("/dev/sdb1", &s2)], &bazzite, None);
        assert_eq!(p.image, Some((0, a.join("psboot/images/bazzite"), d('a'))));
        assert_eq!(p.runtime_layout, Some((0, a.join("psboot/images/rt"), d('f'))));
        let s1 = store(&a, &[("bazzite", 'a', by('a', 'e'))]);
        let p = pick(&[("/dev/sda1", &s1), ("/dev/sdb1", &s2)], &bazzite, None);
        assert_eq!(p.runtime_layout, Some((1, b.join("psboot/images/rt"), d('e'))));
        fs::remove_dir_all(&t).unwrap();
    }

    /// A runtime the catalog names by its index's digest: taken from a layout that has the index's manifest for this
    /// machine, else from its registry, said why.
    #[test]
    fn a_runtime_by_its_index() {
        let t = std::env::temp_dir().join(format!("psboot-install-store-index-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        let bazzite = format!("{O}bazzite:stable");
        let other = if ARCH == "arm64" { "amd64" } else { "arm64" };
        let runtime = |archs: &[&str]| {
            let mut s = store(&t, &[("bazzite", 'a', Some(catalog(Some(&d('a')), 'e'))), ("runtime", 'e', None)]);
            let children = archs.iter().map(|a| {
                format!(
                    r#",{{"mediaType":"{}","digest":"{}","size":1,"platform":{{"architecture":"{a}","os":"linux"}}}}"#,
                    oci::MANIFEST,
                    d('f')
                )
            });
            let index = format!(
                r#"{{"schemaVersion":2,"manifests":[{{"mediaType":"{}","digest":"{}","size":1}}{}]}}"#,
                oci::INDEX,
                d('e'),
                children.collect::<String>()
            );
            s.layouts[1].index = index;
            s
        };
        let s = runtime(&[other, ARCH]);
        let p = pick(&[("/dev/sda1", &s)], &bazzite, None);
        assert_eq!((p.runtime_layout.map(|r| r.1), p.runtime_note), (Some(t.join("psboot/images/runtime")), None));
        let s = runtime(&[other]);
        let p = pick(&[("/dev/sda1", &s)], &bazzite, None);
        assert_eq!(p.runtime_layout, None);
        assert_eq!(
            p.runtime_note.unwrap(),
            format!(
                "the image store on /dev/sda1 has the installer runtime ghcr.io/o/psboot-install-runtime@{} for \
                 another architecture, not this machine's ({ARCH}), which comes from its registry; storing the image \
                 again on this machine adds it",
                d('e')
            )
        );
        fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn checks_the_copy() {
        let t = std::env::temp_dir().join(format!("psboot-install-store-check-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        let blob = |b: &[u8]| (oci::digest(b), b.to_vec());
        let (config, layer) = (blob(br#"{"architecture":"amd64","os":"linux"}"#), blob(&[7; 3000]));
        let manifest = format!(
            r#"{{"schemaVersion":2,"mediaType":"{}","config":{{"mediaType":"{}","digest":"{}","size":{}}},"layers":[{{"mediaType":"application/vnd.oci.image.layer.v1.tar+zstd","digest":"{}","size":3000}}]}}"#,
            oci::MANIFEST,
            oci::CONFIG,
            config.0,
            config.1.len(),
            layer.0
        );
        let digest = oci::digest(manifest.as_bytes());
        let plan = psboot_images::store::Plan::new(manifest.as_bytes(), &digest, None).unwrap();
        let dir = t.join("l");
        fs::create_dir_all(dir.join("blobs/sha256")).unwrap();
        for (d, b) in [&config, &layer, &(digest.clone(), manifest.clone().into_bytes())] {
            fs::write(dir.join(oci::blob_path(d).unwrap()), b).unwrap();
        }
        fs::write(dir.join("oci-layout"), psboot_images::store::LAYOUT_VERSION).unwrap();
        fs::write(dir.join("index.json"), &plan.index_json).unwrap();
        let image = st::check(&dir, &digest).unwrap();
        assert_eq!(st::size(&image), 3000 + config.1.len() as u64);
        assert_eq!(st::first_layer(&dir, &image).unwrap(), dir.join(oci::blob_path(&layer.0).unwrap()));
        assert!(st::check(&dir, &d('a')).unwrap_err().ends_with(&format!("index.json: no {}", d('a'))));
        // A blob that fails its check is named.
        let bad = dir.join(oci::blob_path(&layer.0).unwrap());
        let mut b = layer.1.clone();
        b[1000] = 8;
        fs::write(&bad, &b).unwrap();
        let e = st::check(&dir, &digest).unwrap_err();
        assert!(e.starts_with(&format!("{}: {}: the data's digest is", bad.display(), layer.0)), "{e}");
        fs::write(&bad, &layer.1[..10]).unwrap();
        assert_eq!(
            st::check(&dir, &digest).unwrap_err(),
            format!("{}: {}: 10 bytes, not 3000", bad.display(), layer.0)
        );
        fs::remove_file(&bad).unwrap();
        assert!(st::check(&dir, &digest).unwrap_err().starts_with(&bad.display().to_string()));
        fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn where_stores_are_looked_for() {
        let t = std::env::temp_dir().join(format!("psboot-install-store-devs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        let block = t.join("class/block");
        fs::create_dir_all(&block).unwrap();
        let dev = |path: &str, partition: bool| {
            let d = t.join("devices").join(path);
            fs::create_dir_all(&d).unwrap();
            if partition {
                fs::write(d.join("partition"), "1").unwrap();
            }
            symlink(&d, block.join(d.file_name().unwrap())).unwrap();
        };
        for (p, part) in [
            ("usb/sda", false),
            ("usb/sda/sda1", true),
            ("usb/sda/sda2", true),
            ("usb/sdb", false),
            ("usb/sdc", false),
            ("usb/sdc/sdc1", true),
            ("nvme/nvme0n1", false),
            ("nvme/nvme0n1/nvme0n1p1", true),
            ("virtual/loop0", false),
            ("virtual/loop3", false),
            ("virtual/loop3/loop3p1", true),
            ("virtual/zram0", false),
        ] {
            dev(p, part);
        }
        let c = |also: &[&str], skip: &[&str]| {
            let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
            candidates(&block, &s(also), &s(skip), &|d| d.starts_with("nvme"))
        };
        assert_eq!(c(&[], &[]), ["/dev/sda1", "/dev/sda2", "/dev/sdb", "/dev/sdc1"]);
        assert_eq!(c(&["loop3"], &["/dev/sda1", "/dev/sdc"]), ["/dev/loop3p1", "/dev/sda2", "/dev/sdb"]);
        fs::remove_dir_all(&t).unwrap();
    }
}
