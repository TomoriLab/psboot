//! `store IMAGE --to DRIVE --live`: a stored image made to try live from psboot's menu (psboot_images::live), in its
//! layout's directory on the drive. Its layers are checked against their digests, then read from the drive top
//! first, a piece at a time, into LZ4 squashfs files beside them, as the bootc plugin builds one in memory: nothing
//! of the image is held in memory but its tree, and nothing is written anywhere else. On FAT each squashfs file
//! stays under 4 GiB (psboot_squashfs's split: one tree as several images, which overlayfs stacks); elsewhere there is
//! one. With them: the image's kernel, a cpio of the modules psboot's live /init loads to reach the drive, and the
//! description, written last into live.part, which is renamed live once whole.
use crate::{Res, log};
use psboot_images::live::{self, Description};
use psboot_images::store::FileSystem;
use psboot_images::{bootc, oci};
use psboot_registry::store as st;
use psboot_selinux as selinux;
use psboot_squashfs::blob::{Blob, Io, Tar};
use psboot_squashfs::{layer, squashfs};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What each squashfs file keeps for its tables, which come last: an image's inodes and directories take tens of
/// MiB.
const RESERVE: u64 = 256 << 20;
/// The most kept aside while the layers are read: the kernel, its modules for disks and file systems, modules.dep,
/// kargs.d and the SELinux policy's files.
const KEPT_MAX: u64 = 512 << 20;
/// LZ4's squashfs against the layers' gzip or zstd: about this many times the layers' bytes.
const PER_LAYER: u64 = 2;
const REPORT: Duration = Duration::from_secs(30);

/// Where under a kernel's modules folder (`usr/lib/modules/<version>/`) the modules psboot_images::live::WANTED
/// names and what they depend on are.
const MODULE_DIRS: [&str; 14] = [
    "kernel/fs/",
    "kernel/block/",
    "kernel/lib/",
    "kernel/crypto/",
    "kernel/arch/",
    "kernel/drivers/usb/",
    "kernel/drivers/scsi/",
    "kernel/drivers/ata/",
    "kernel/drivers/nvme/",
    "kernel/drivers/block/",
    "kernel/drivers/virtio/",
    "kernel/drivers/base/",
    "kernel/drivers/ufs/",
    "kernel/drivers/mmc/",
];

/// What is kept aside from the layers as they go into the squashfs.
#[derive(Default)]
struct Kept {
    files: BTreeMap<String, Vec<u8>>,
    size: u64,
}

impl layer::Keep for Kept {
    fn wants(&mut self, p: &str) -> bool {
        if let Some(rest) = p.strip_prefix("usr/lib/modules/") {
            let Some((_, f)) = rest.split_once('/') else { return false };
            return f == "vmlinuz"
                || f == "modules.dep"
                || (f.contains(".ko") && MODULE_DIRS.iter().any(|d| f.starts_with(d)));
        }
        bootc::kargs_d(p) || selinux::wanted(p)
    }

    fn fits(&mut self, size: u64) -> Result<(), String> {
        self.size = self.size.saturating_add(size);
        if self.size > KEPT_MAX {
            return Err(format!("more than {} MiB of kernels, modules and policy files", KEPT_MAX >> 20));
        }
        Ok(())
    }

    fn got(&mut self, p: &str, data: Vec<u8>) {
        self.files.insert(p.into(), data);
    }

    fn room(&mut self) -> Result<(), String> {
        if psboot_registry::CANCEL.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        Ok(())
    }
}

/// The bytes written to the squashfs files, against what is free.
struct Room {
    written: AtomicU64,
    free: Option<u64>,
    at: Mutex<Instant>,
}

/// A squashfs file in live.part.
struct Out {
    file: File,
    path: PathBuf,
    end: u64,
    room: Arc<Room>,
}

impl Out {
    fn create(path: PathBuf, room: Arc<Room>) -> Result<Out, String> {
        let file = File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Out { file, path, end: 0, room })
    }
}

impl squashfs::Out for Out {
    fn write_at(&mut self, at: u64, b: &[u8]) -> Result<(), String> {
        let end = at + b.len() as u64;
        if end > self.end {
            let written = self.room.written.fetch_add(end - self.end, Ordering::Relaxed) + end - self.end;
            self.end = end;
            if self.room.free.is_some_and(|f| written > f) {
                return Err(format!("the drive is full: {} MiB written", written >> 20));
            }
            crate::progress(written, None);
            let mut at = self.room.at.lock().unwrap();
            if at.elapsed() >= REPORT {
                *at = Instant::now();
                log(&format!("{} MiB of squashfs written", written >> 20));
            }
        }
        self.file.write_all_at(b, at).map_err(|e| format!("{}: {e}", self.path.display()))
    }
}

/// The description of the live files in `dir` (a layout's live/), if they are whole and this reads them.
pub fn description(dir: &Path) -> Option<Description> {
    let t = fs::read_to_string(dir.join(live::DESCRIPTION)).ok()?;
    Description::parse(&t).ok()
}

/// The live files of the image `reference` at `digest`, in the store's layout `dir` on a file system `fs` with
/// `free` bytes free: made once, its blobs checked first. Live files of another digest there are replaced: once the
/// new ones are whole when there is room for both, else before they are written.
pub fn make(dir: &Path, reference: &str, digest: &str, fs: FileSystem, free: Option<u64>) -> Res {
    make_split(dir, reference, digest, free, (fs.max_file(), RESERVE))
}

/// [`make`] with squashfs files of at most `most.0` bytes, `most.1` of each kept for its tables: the tests split a
/// small image with it.
pub fn make_split(dir: &Path, reference: &str, digest: &str, free: Option<u64>, most: (u64, u64)) -> Res {
    let done = dir.join(live::DIR);
    if description(&done).is_some_and(|d| d.digest == digest) {
        log(&format!("{}: live files there already; left as they are", done.display()));
        return Ok(());
    }
    let image = st::check(dir, digest)?;
    let part = dir.join(live::PART);
    if part.exists() {
        fs::remove_dir_all(&part).map_err(io(&part))?;
    }
    let layers: u64 = image.layers.iter().filter_map(|l| l.size).sum();
    let need = layers * PER_LAYER;
    // What is there now stays until the new ones are whole, unless they need its room.
    let old = if done.exists() { size_of(&done) } else { 0 };
    let first = old > 0 && free.is_some_and(|f| f < need);
    let free = free.map(|f| if first { f + old } else { f });
    log(&format!("live files for {reference}: about {} MiB, into {}", need >> 20, done.display()));
    if let Some(f) = free.filter(|&f| f < need) {
        return Err(format!(
            "{} MiB free, about {} MiB needed for live files (squashfs, LZ4, of {} MiB of layers)",
            f >> 20,
            need >> 20,
            layers >> 20
        ));
    }
    if first {
        log(&format!("{}: no room beside the live files there; they are removed first", done.display()));
        fs::remove_dir_all(&done).map_err(io(&done))?;
    }
    fs::create_dir_all(&part).map_err(io(&part))?;
    let r = write(dir, &part, &image, reference, digest, most, free);
    if let Err(e) = r {
        let _ = fs::remove_dir_all(&part);
        return Err(e);
    }
    if done.exists() {
        fs::remove_dir_all(&done).map_err(io(&done))?;
    }
    fs::rename(&part, &done).map_err(io(&part))?;
    log(&format!("live files for {reference}: {}", done.display()));
    Ok(())
}

fn io(p: &Path) -> impl Fn(std::io::Error) -> String + '_ {
    move |e| format!("{}: {e}", p.display())
}

fn size_of(dir: &Path) -> u64 {
    fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum()
}

/// The layers of `image` in the layout `dir`, top first, into squashfs files in `part`; the kernel, the modules'
/// cpio, and the description last.
fn write(
    dir: &Path,
    part: &Path,
    image: &oci::Image,
    reference: &str,
    digest: &str,
    most: (u64, u64),
    free: Option<u64>,
) -> Res {
    let room = Arc::new(Room { written: AtomicU64::new(0), free, at: Mutex::new(Instant::now()) });
    let first = Out::create(part.join(live::squashfs_name(0)), room.clone())?;
    let at = part.to_path_buf();
    let next = Box::new(move |n: usize| Out::create(at.join(live::squashfs_name(n)), room.clone()));
    let mut w = squashfs::Writer::split(first, next, most.0, most.1);
    let (mut gone, mut kept) = (layer::Gone::default(), Kept::default());
    let n = image.layers.len();
    for (i, l) in image.layers.iter().enumerate().rev() {
        let path = dir.join(oci::blob_path(&l.digest)?);
        log(&format!("layer {} of {n}: {}, {} MiB", n - i, l.digest, l.size.unwrap_or(0) >> 20));
        let tar = || -> Result<Tar<Io<File>>, String> {
            let f = File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            Tar::new(&l.media_type, Blob::new(Io(f)))
        };
        let at = |e: String| format!("{}: {e}", path.display());
        let later = layer::unpack(&mut tar()?, &mut w, &mut gone, &mut kept).map_err(at)?;
        if !later.is_empty() {
            layer::links(&mut tar()?, &mut w, &later, &mut kept).map_err(at)?;
        }
    }
    let kver = bootc::kernel(kept.files.keys().map(String::as_str)).ok_or("no kernel in /usr/lib/modules")?;
    label(&mut w, &kept);
    let files = w.finish(0)?;
    let mut names = vec![];
    for (n, (out, size)) in files.into_iter().enumerate() {
        out.file.set_len(size).and_then(|_| out.file.sync_all()).map_err(|e| format!("{}: {e}", out.path.display()))?;
        log(&format!("{}: {} MiB", out.path.display(), size >> 20));
        names.push(live::squashfs_name(n));
    }
    let modules = format!("usr/lib/modules/{kver}");
    put(part, live::KERNEL, &kept.files[&format!("{modules}/vmlinuz")])?;
    put(part, live::MODULES, &modules_cpio(&kept, &kver)?)?;
    let arch = std::env::consts::ARCH;
    let options = bootc::kargs(kept.files.iter().map(|(k, v)| (k.as_str(), &v[..])), arch).join(" ");
    let d = Description { image: reference.into(), digest: digest.into(), kernel: kver, options, squashfs: names };
    put(part, live::DESCRIPTION, d.text().as_bytes())
}

/// The image's files labelled from its own SELinux policy, as the bootc plugin labels the image it pulls.
fn label<O: squashfs::Out>(w: &mut squashfs::Writer<O>, kept: &Kept) {
    match selinux::policy(&mut |p| kept.files.get(p).cloned()) {
        Ok(Some(p)) => {
            log(&format!("labelling the image's files for SELinux ({} policy)", p.name));
            w.relabel(selinux::XATTR, &mut |path, mode| {
                p.labels.lookup(path, selinux::Kind::of(mode)).map(|c| [c.as_bytes(), b"\0"].concat())
            });
        }
        Ok(None) => {}
        Err(e) => log(&format!("SELinux: {e}; the image's files keep the labels their layers give")),
    }
}

/// The modules psboot's live /init loads before it reads the drive, those the image's kernel has as modules, with
/// their order.
fn modules_cpio(kept: &Kept, kver: &str) -> Res<Vec<u8>> {
    use psboot_formats::cpio::{self, Entry};
    let at = format!("usr/lib/modules/{kver}");
    let dep = kept.files.get(&format!("{at}/modules.dep")).map(|d| String::from_utf8_lossy(d).into_owned());
    let modules = live::modules(dep.as_deref().unwrap_or_default(), &live::WANTED);
    let mut files = vec![];
    for m in &modules {
        let data = kept.files.get(&format!("{at}/{m}")).ok_or_else(|| format!("/{at}/{m}: not in the image"))?;
        files.push((format!("{}/{}", live::MODULES_DIR, m.rsplit('/').next().unwrap_or(m)), data));
    }
    let order: String = modules.iter().map(|m| format!("{}\n", m.rsplit('/').next().unwrap_or(m))).collect();
    log(&format!(
        "{} modules for the live /init: {}",
        modules.len(),
        order.split_whitespace().collect::<Vec<_>>().join(" ")
    ));
    let mut entries: Vec<Entry> = files.iter().map(|(n, d)| Entry::new(n, cpio::FILE | 0o644, d)).collect();
    entries.push(Entry::new(live::ORDER, cpio::FILE | 0o644, order.as_bytes()));
    cpio::write(cpio::with_dirs(entries)).map_err(|e| e.to_string())
}

fn put(dir: &Path, name: &str, b: &[u8]) -> Res {
    let p = dir.join(name);
    File::create(&p)
        .and_then(|mut f| std::io::Write::write_all(&mut f, b).and_then(|_| f.sync_all()))
        .map_err(|e| format!("{}: {e}", p.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn sh(dir: &Path, script: &str) {
        let r = Command::new("sh").arg("-ec").arg(script).current_dir(dir).output().unwrap();
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    }

    /// A layout of two layers, gzip then zstd, as a store holds one: its manifest's digest.
    fn layout(dir: &Path) -> String {
        sh(
            dir,
            "m=usr/lib/modules/6.9.1; mkdir -p 1/$m/kernel/fs/squashfs 1/$m/kernel/lib/lz4 1/$m/kernel/drivers/gpu \
                1/etc 1/bin 2/etc 2/usr/lib/bootc/kargs.d
            echo kernel > 1/$m/vmlinuz; echo sq > 1/$m/kernel/fs/squashfs/squashfs.ko.xz
            echo lz > 1/$m/kernel/lib/lz4/lz4_decompress.ko.xz; echo gpu > 1/$m/kernel/drivers/gpu/gpu.ko.xz
            printf '%s\\n' 'kernel/fs/squashfs/squashfs.ko.xz: kernel/lib/lz4/lz4_decompress.ko.xz' \
                'kernel/lib/lz4/lz4_decompress.ko.xz:' 'kernel/drivers/gpu/gpu.ko.xz:' > 1/$m/modules.dep
            echo old > 1/etc/gone; echo sh > 1/bin/sh; touch 2/etc/.wh.gone; echo new > 2/etc/new
            echo 'kargs = [\"psboot-test=live\", \"quiet\"]' > 2/usr/lib/bootc/kargs.d/10-test.toml
            tar --owner=0 --group=0 -C 1 -cf - . | gzip -n > l1; tar --owner=0 --group=0 -C 2 -cf - . | zstd -q > l2",
        );
        let blob = |name: &str| fs::read(dir.join(name)).unwrap();
        let (l1, l2, config) = (blob("l1"), blob("l2"), br#"{"architecture":"amd64","os":"linux"}"#.to_vec());
        let d = |b: &[u8]| oci::digest(b);
        let manifest = format!(
            r#"{{"schemaVersion":2,"mediaType":"{}","config":{{"mediaType":"{}","digest":"{}","size":{}}},"layers":[{{"mediaType":"application/vnd.oci.image.layer.v1.tar+gzip","digest":"{}","size":{}}},{{"mediaType":"application/vnd.oci.image.layer.v1.tar+zstd","digest":"{}","size":{}}}]}}"#,
            oci::MANIFEST,
            oci::CONFIG,
            d(&config),
            config.len(),
            d(&l1),
            l1.len(),
            d(&l2),
            l2.len()
        );
        let digest = d(manifest.as_bytes());
        let plan = psboot_images::store::Plan::new(manifest.as_bytes(), &digest, None).unwrap();
        let l = dir.join("layout");
        fs::create_dir_all(l.join("blobs/sha256")).unwrap();
        for b in [&config, &l1, &l2, &manifest.into_bytes()] {
            fs::write(l.join(oci::blob_path(&d(b)).unwrap()), b).unwrap();
        }
        fs::write(l.join("oci-layout"), psboot_images::store::LAYOUT_VERSION).unwrap();
        fs::write(l.join("index.json"), &plan.index_json).unwrap();
        digest
    }

    #[test]
    fn live_files() {
        let t = std::env::temp_dir().join(format!("psboot-install-live-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        fs::create_dir_all(&t).unwrap();
        let digest = layout(&t);
        let l = t.join("layout");
        let image = "ghcr.io/o/test:1";
        // Too little room: refused before anything is written.
        let e = make(&l, image, &digest, FileSystem::Fat, Some(100)).unwrap_err();
        assert!(e.starts_with("0 MiB free, about"), "{e}");
        assert!(!l.join(live::PART).exists() && !l.join(live::DIR).exists());
        // A run cut short left live.part: made again.
        fs::create_dir_all(l.join(live::PART)).unwrap();
        fs::write(l.join(live::PART).join("root.0.squashfs"), "cut short").unwrap();
        make(&l, image, &digest, FileSystem::Fat, None).unwrap();
        let live = l.join(live::DIR);
        assert!(!l.join(live::PART).exists());
        let d = description(&live).unwrap();
        assert_eq!(
            d,
            Description {
                image: image.into(),
                digest: digest.clone(),
                kernel: "6.9.1".into(),
                options: "psboot-test=live quiet".into(),
                squashfs: vec!["root.0.squashfs".into()],
            }
        );
        assert_eq!(fs::read(live.join(live::KERNEL)).unwrap(), b"kernel\n");
        let cpio = fs::read(live.join(live::MODULES)).unwrap();
        let entries = psboot_formats::cpio::read(&cpio).unwrap();
        let files: Vec<(&str, &[u8])> =
            entries.iter().filter(|e| !e.data.is_empty()).map(|e| (e.name, e.data)).collect();
        assert_eq!(
            files,
            [
                ("lib/modules/lz4_decompress.ko.xz", &b"lz\n"[..]),
                ("lib/modules/squashfs.ko.xz", b"sq\n"),
                ("lib/modules/order", b"lz4_decompress.ko.xz\nsquashfs.ko.xz\n"),
            ]
        );
        let x = t.join("x");
        let r =
            Command::new("unsquashfs").args(["-no-xattrs", "-d"]).arg(&x).arg(live.join("root.0.squashfs")).output();
        let r = r.unwrap();
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
        assert_eq!(fs::read_to_string(x.join("etc/new")).unwrap(), "new\n");
        assert!(!x.join("etc/gone").exists() && x.join("bin/sh").exists());
        // Again: there already.
        let before = fs::metadata(live.join("root.0.squashfs")).unwrap().modified().unwrap();
        make(&l, image, &digest, FileSystem::Fat, None).unwrap();
        assert_eq!(fs::metadata(live.join("root.0.squashfs")).unwrap().modified().unwrap(), before);
        // Live files of another image stay while the new ones cannot be made, and go once they are.
        fs::write(live.join(live::DESCRIPTION), "another image's").unwrap();
        let need = PER_LAYER * ["l1", "l2"].iter().map(|f| fs::metadata(t.join(f)).unwrap().len()).sum::<u64>();
        let e = make(&l, image, &digest, FileSystem::Fat, Some(need)).unwrap_err();
        assert!(e.starts_with("the drive is full"), "{e}");
        assert_eq!(fs::read_to_string(live.join(live::DESCRIPTION)).unwrap(), "another image's");
        assert!(live.join("root.0.squashfs").exists() && !l.join(live::PART).exists());
        make(&l, image, &digest, FileSystem::Fat, None).unwrap();
        assert_eq!(description(&live).unwrap().digest, digest);
        // Split small, as the tests' QEMU run has it: every directory in every file, each other file in one.
        fs::remove_dir_all(&live).unwrap();
        make_split(&l, image, &digest, None, (64 << 10, (64 << 10) - 266)).unwrap();
        let d = description(&live).unwrap();
        assert!(d.squashfs.len() > 1, "{:?}", d.squashfs);
        let mut seen = vec![];
        for (n, s) in d.squashfs.iter().enumerate() {
            let x = t.join(format!("x{n}"));
            let r = Command::new("unsquashfs").args(["-no-xattrs", "-d"]).arg(&x).arg(live.join(s)).output().unwrap();
            assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
            assert!(x.join("etc").is_dir() && x.join("usr/lib/modules/6.9.1").is_dir() && x.join("bin").is_dir());
            for f in ["etc/new", "bin/sh", "usr/lib/modules/6.9.1/vmlinuz", "etc/gone"] {
                if x.join(f).is_file() {
                    seen.push(f);
                }
            }
        }
        seen.sort();
        assert_eq!(seen, ["bin/sh", "etc/new", "usr/lib/modules/6.9.1/vmlinuz"]);
        // A layer that is not what its digest names: nothing made.
        fs::remove_dir_all(&live).unwrap();
        let blob = fs::read_dir(l.join("blobs/sha256")).unwrap().flatten().find(|e| e.metadata().unwrap().len() > 100);
        fs::write(blob.unwrap().path(), "bad").unwrap();
        assert!(make(&l, image, &digest, FileSystem::Fat, None).is_err());
        assert!(!live.exists() && !l.join(live::PART).exists());
        fs::remove_dir_all(&t).unwrap();
    }
}
