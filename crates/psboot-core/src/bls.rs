//! Boot Loader Specification entries of a root: type 1 (loader/entries/*.conf) and type 2 (EFI/Linux/*.efi),
//! read and ordered as systemd-boot does ([`psboot_formats::bls`]); and what a root without any boots
//! ([`unlisted`]).
mod unlisted;

use crate::{MNT, log, rooted, uki};
pub use psboot_formats::bls::{ARCH, Entry, counter, entry_files, loader_id, named, options};
use psboot_formats::bls::{entry_file, next, parse_with, profile, sort, words};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Counts a boot of the entry in `file` as systemd-boot does: renames it to [`next`], and returns that. None
/// when it has no counter.
pub fn count_boot(file: &Path) -> Option<io::Result<PathBuf>> {
    let to = file.with_file_name(next(file.file_name()?.to_str()?)?);
    Some(rename_new(file, &to).map(|()| to))
}

/// Renames `from` to `to`, never over a file there.
pub fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let c = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes()).map_err(io::Error::other);
    let (f, t, cwd) = (c(from)?, c(to)?, libc::AT_FDCWD);
    if unsafe { libc::syscall(libc::SYS_renameat2, cwd, f.as_ptr(), cwd, t.as_ptr(), libc::RENAME_NOREPLACE) } == 0 {
        return Ok(());
    }
    match io::Error::last_os_error() {
        // A file system that does not know the flag.
        e if e.raw_os_error() == Some(libc::EINVAL) => match fs::symlink_metadata(to) {
            Ok(_) => Err(io::ErrorKind::AlreadyExists.into()),
            Err(_) => fs::rename(from, to),
        },
        e => Err(e),
    }
}

/// The path of `file`, on the root mounted on `root`, as systemd-bless-boot is told it (LoaderBootCountPath):
/// from the top of the partition with `loader`.
pub fn loader_path(root: &Path, file: &Path) -> Option<String> {
    let rel = file.strip_prefix(top(root)).ok()?.to_string_lossy().into_owned();
    Some(format!("\\{}", rel.replace('/', "\\")))
}

/// The top of the boot partition on `root`: the root itself when it is one, else its /boot.
pub fn top(root: &Path) -> PathBuf {
    let dir = crate::config::dir(root);
    root.join(dir.strip_suffix(crate::config::DIR).unwrap_or_default())
}

/// Type 1 ([`parse_with`]), `uki-url :<name>` beside this boot's LoaderDeviceURL.
fn parse(text: &str) -> Result<Option<Entry>, String> {
    parse_with(text, || crate::efivar::text("LoaderDeviceURL"), |w| log!("{w}"))
}

/// The first of `keys` an os-release has: systemd-boot's name, version and sort-key of a UKI.
fn first<'a>(osrel: &'a str, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| uki::osrel(osrel, k))
}

const NAME: [&str; 4] = ["PRETTY_NAME", "IMAGE_ID", "NAME", "ID"];
const VERSION: [&str; 4] = ["IMAGE_VERSION", "VERSION", "VERSION_ID", "BUILD_ID"];
const SORT_KEY: [&str; 2] = ["IMAGE_ID", "ID"];

/// A UKI's own command line, when its entry gives none, its title and version, and its os-release; the title as
/// systemd-boot gives a profile's.
fn with_uki(mut e: Entry, info: Option<uki::Info>) -> Entry {
    let Some(i) = info else { return e };
    if e.options.is_empty() && !i.cmdline.is_empty() {
        e.options.push(i.cmdline);
    }
    if e.title.is_none()
        && let Some(n) = first(&i.osrel, &NAME)
    {
        let (title, id) = (uki::osrel(&i.profile, "TITLE"), uki::osrel(&i.profile, "ID"));
        e.title = Some(match (title, id) {
            (Some(t), _) => format!("{n} ({t})"),
            _ if e.profile == 0 => n.to_string(),
            (_, Some(id)) => format!("{n} ({id})"),
            _ => format!("{n} (Profile #{})", e.profile + 1),
        });
    }
    e.profile_id = uki::osrel(&i.profile, "ID").map(str::to_lowercase);
    e.version = e.version.or_else(|| first(&i.osrel, &VERSION).map(String::from));
    e.osrel = Some(i.osrel);
    e
}

/// GRUB's `$name` and `${name}` in an entry, as GRUB's blscfg reads it (Fedora's `$tuned_initrd` and
/// `$tuned_params`): from `env`, empty when it has none; an `initrd` line with one is a list.
fn grub_vars(e: &mut Entry, env: &[(String, String)]) {
    e.linux = expand(&e.linux, env).trim().to_string();
    let initrd = std::mem::take(&mut e.initrd).into_iter().flat_map(|i| match i.contains('$') {
        true => expand(&i, env).split_whitespace().map(String::from).collect(),
        false => vec![i],
    });
    e.initrd = initrd.collect();
    e.options = e.options.iter().map(|o| expand(o, env)).collect();
}

fn expand(s: &str, env: &[(String, String)]) -> String {
    let (mut out, mut rest) = (String::new(), s);
    while let Some(i) = rest.find('$') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let (name, tail) = match after.strip_prefix('{').and_then(|a| a.split_once('}')) {
            Some(split) => split,
            None => after.split_at(after.find(|c: char| !c.is_ascii_alphanumeric() && c != '_').unwrap_or(after.len())),
        };
        match name {
            "" => out.push('$'),
            n => out.push_str(env.iter().find(|(k, _)| k == n).map_or("", |(_, v)| v)),
        }
        rest = tail;
    }
    out + rest
}

/// The type 1 files of `dir` that are entries, as they are written.
fn confs(dir: &Path) -> impl Iterator<Item = (PathBuf, Entry)> {
    files(dir, "conf").into_iter().filter_map(|p| {
        let skip = |why: String| log!("skipping {}: {why}", p.display());
        let text = crate::read_text(&p, ENTRY_MAX).map_err(|e| skip(e.to_string())).ok()?;
        let e = parse(&text).map_err(|e| skip(e.to_string())).ok()??;
        Some((p, e))
    })
}

/// Whether a profile's CONDITION_TPM= and CONDITION_SECUREBOOT= hold, and CONDITION_NETBOOT= (psboot reads a
/// disk's UKIs: no network boot).
fn shown(profile: &str) -> bool {
    let state = |key: &str| match key {
        "CONDITION_TPM" => crate::tpm::there(),
        "CONDITION_SECUREBOOT" => crate::kexec::locked_down(),
        _ => false,
    };
    ["CONDITION_TPM", "CONDITION_SECUREBOOT", "CONDITION_NETBOOT"]
        .into_iter()
        .all(|k| uki::osrel(profile, k).and_then(crate::boolean).is_none_or(|want| want == state(k)))
}

/// The entry files of `dir` as systemd-boot takes them ([`entry_file`]), the case aside.
fn files(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let named = |p: &Path| entry_file(&p.file_name().unwrap_or_default().to_string_lossy().to_lowercase(), ext);
    // Files only: a link may lead to a device that opening is enough to start (a watchdog).
    fs::read_dir(dir)
        .map(|d| d.flatten().map(|e| e.path()).filter(|p| named(p) && p.is_file()).collect())
        .unwrap_or_default()
}

/// Where type 1 entries are: the first of these on a root that is there, its /boot or an ESP or XBOOTLDR.
const ENTRY_DIRS: [&str; 2] = ["boot/loader/entries", "loader/entries"];
/// Where type 2 entries (UKIs found on their own) are.
const UKI_DIRS: [&str; 2] = ["boot/EFI/Linux", "EFI/Linux"];
/// The most of an entry file that is read.
const ENTRY_MAX: u64 = 64 << 10;

/// A root mounted on a directory, and its entries.
#[derive(Clone, Copy)]
pub struct Root<'a>(pub &'a Path);

/// The root psboot boots from, mounted on [`MNT`].
pub fn mounted() -> Root<'static> {
    Root(Path::new(MNT))
}

impl Root<'_> {
    /// Every entry, in boot order; of a file system without any, what it boots without ([`Root::unlisted`]).
    pub fn entries(self) -> Vec<(PathBuf, Entry)> {
        let mut v = self.entries_dir().map(|d| self.type1(&d)).unwrap_or_default();
        let mut seen = vec![];
        for d in UKI_DIRS.iter().filter_map(|d| self.real(d)) {
            v.extend(self.type2(&d, &mut seen));
        }
        sort(&mut v);
        if v.is_empty()
            && let Some((uuid, subvolume)) = crate::disk::whole(self.0)
        {
            return self.unlisted(&uuid, subvolume.as_deref());
        }
        v
    }

    /// What it boots without Boot Loader Specification entries, as the file system `uuid` or its btrfs
    /// `subvolume`: the Linux entries of its GRUB configuration, else the kernels in its /boot.
    pub fn unlisted(self, uuid: &str, subvolume: Option<&str>) -> Vec<(PathBuf, Entry)> {
        unlisted::entries(self, uuid, subvolume)
    }

    /// Whether it has entries: the first one says so, and no more of them is read.
    pub fn found(self) -> bool {
        let ukis = |d: PathBuf| files(&d, "efi").iter().filter_map(|p| self.uki(p)).any(|p| uki::info(&p).is_ok());
        self.entries_dir().is_some_and(|d| confs(&d).next().is_some())
            || UKI_DIRS.iter().filter_map(|d| self.real(d)).any(ukis)
    }

    fn entries_dir(self) -> Option<PathBuf> {
        ENTRY_DIRS.iter().filter_map(|d| self.real(d)).find(|d| d.is_dir())
    }

    /// `rel` on the root, through no link that leads out of it ([`rooted::real`]).
    fn real(self, rel: impl AsRef<Path>) -> Option<PathBuf> {
        rooted::real(self.0, rel).ok()
    }

    /// The file a UKI `listed` in its directory is, a link followed as the root has it.
    fn uki(self, listed: &Path) -> Option<PathBuf> {
        self.real(listed.strip_prefix(self.0).ok()?).filter(|f| f.is_file())
    }

    /// GRUB's variables in its entries come from the root's [`Root::grubenv`].
    fn type1(self, dir: &Path) -> Vec<(PathBuf, Entry)> {
        let env = std::cell::OnceCell::new();
        confs(dir)
            .map(|(p, mut e)| {
                if [&e.linux].into_iter().chain(&e.initrd).chain(&e.options).any(|v| v.contains('$'))
                    && let Some(env) = env.get_or_init(|| self.grubenv())
                {
                    grub_vars(&mut e, env);
                }
                e.tries = counter(&p.file_name().unwrap_or_default().to_string_lossy()).1;
                let file = e.efi.as_deref().filter(|_| e.linux.is_empty()).and_then(|f| self.resolve(f));
                e.missing = match (&e.efi, e.linux.is_empty()) {
                    (_, false) => self.resolve(&e.linux).is_none(),
                    (efi, true) => efi.is_some() && file.is_none(),
                };
                e.program |= file.as_deref().is_some_and(uki::program);
                let info = file.filter(|_| !e.program).and_then(|f| info_of(&f, e.profile));
                (p, with_uki(e, info))
            })
            .collect()
    }

    /// GRUB's environment block on the root (grub2-editenv's), its variables; None without one.
    fn grubenv(self) -> Option<Vec<(String, String)>> {
        const AT: [&str; 4] = ["boot/grub2/grubenv", "grub2/grubenv", "boot/grub/grubenv", "grub/grubenv"];
        let f = AT.iter().filter_map(|p| self.real(p)).find(|f| f.is_file())?;
        let text = crate::read_text(&f, 64 << 10).ok()?;
        let vars = text.lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.split_once('='));
        Some(vars.map(|(k, v)| (k.to_string(), v.to_string())).collect())
    }

    /// UKIs found on their own, as systemd-boot finds them: an entry for each profile whose conditions hold and
    /// whose os-release names it. Each boots its own file; one `seen` in another directory already (boot/ is a
    /// link to the root, as on a /boot of its own) is left out.
    fn type2(self, dir: &Path, seen: &mut Vec<(u64, u64)>) -> Vec<(PathBuf, Entry)> {
        let mut v = vec![];
        for p in files(dir, "efi") {
            let Some(efi) = p.strip_prefix(self.0).ok().map(|r| format!("/{}", r.to_string_lossy())) else { continue };
            let Some(file) = self.uki(&p) else { continue };
            let Some(id) = file_id(&file).filter(|f| !seen.contains(f)) else { continue };
            seen.push(id);
            let Ok(own) = uki::info(&file) else { continue };
            let tries = counter(&p.file_name().unwrap_or_default().to_string_lossy()).1;
            for n in 0..own.profiles {
                let shown = |i: &uki::Info| shown(&i.profile) && first(&i.osrel, &NAME).is_some();
                let Some(i) = info_of(&file, n).filter(shown) else { continue };
                let sort_key = first(&i.osrel, &SORT_KEY).map(String::from);
                let e = Entry {
                    efi: Some(efi.clone()),
                    file: Some(file.clone()),
                    sort_key,
                    profile: n,
                    tries,
                    ..Default::default()
                };
                v.push((p.clone(), with_uki(e, Some(i))));
            }
        }
        v
    }

    /// The kernel and initrd to kexec: the entry's, its initrds joined in order, or split out of its UKI, the
    /// files it writes for that in `scratch`.
    pub fn boot_files(self, conf: &Path, e: &Entry, scratch: &Path) -> Result<(PathBuf, PathBuf), String> {
        let missing = |what: &str| format!("{what} of {} not found", conf.display());
        if !e.linux.is_empty() {
            let kernel = self.resolve(&e.linux).ok_or_else(|| missing("kernel"))?;
            let initrds: Vec<PathBuf> = e
                .initrd
                .iter()
                .map(|i| self.resolve(i).ok_or_else(|| missing(&format!("initrd {i}"))))
                .collect::<Result<_, _>>()?;
            let initrd = match &initrds[..] {
                [one] => one.clone(),
                all => joined(all, &scratch.join("initrds")).map_err(|err| format!("{}: {err}", conf.display()))?,
            };
            return Ok((kernel, initrd));
        }
        let efi = self.uki_file(e).ok_or_else(|| missing("UKI"))?;
        crate::open_file(&efi, 0)
            .and_then(|mut f| uki::split_at(&mut f, scratch, e.profile))
            .map_err(|err| format!("{}: {err}", efi.display()))
    }

    /// The entry's UKI, when that is what it boots.
    pub fn uki_file(self, e: &Entry) -> Option<PathBuf> {
        if !e.linux.is_empty() {
            return None;
        }
        e.file.clone().or_else(|| self.resolve(e.efi.as_ref()?))
    }

    /// The same entry after updates: as a [`Layout`] knows it, else the file name; a UKI in EFI/Linux whose name
    /// one in boot/EFI/Linux has too, as EFI/Linux/<name>.
    pub fn entry_id(self, conf: &Path, e: &Entry) -> String {
        let args: Vec<&str> = words(e).collect();
        let name = counter(&conf.file_name().unwrap_or_default().to_string_lossy()).0;
        let stem = || {
            if let Some(id) = &e.id {
                return id.clone();
            }
            let dir = if self.namesake(conf) { format!("{}/", UKI_DIRS[1]) } else { String::new() };
            dir + &Path::new(&name).file_stem().unwrap_or_default().to_string_lossy() + &profile(conf, e)
        };
        layout(|l| l.id(self.0, &args)).unwrap_or_else(stem)
    }

    /// Whether `file` is a UKI in EFI/Linux, and boot/EFI/Linux has another by its name, which systemd-boot names
    /// as it does (an ESP's and an XBOOTLDR's).
    fn namesake(self, file: &Path) -> bool {
        let plain = |p: &Path| counter(&p.file_name().unwrap_or_default().to_string_lossy()).0.to_lowercase();
        let id = |p: &Path| self.uki(p).as_deref().and_then(file_id);
        let [boot, top] = UKI_DIRS.map(|d| self.real(d));
        file.parent().is_some_and(|d| Some(d) == top.as_deref())
            && files(&boot.unwrap_or_default(), "efi").iter().any(|o| plain(o) == plain(file) && id(o) != id(file))
    }

    /// psboot.entry=: the entry of `list`, the root's, that `want` names ([`named`]); else the first.
    pub fn pick<'l>(self, list: &'l [(PathBuf, Entry)], want: Option<&str>) -> Result<&'l (PathBuf, Entry), String> {
        let Some(want) = want else { return list.first().ok_or_else(|| "no BLS entries".to_string()) };
        match list.iter().find(|(p, e)| named(&self.entry_id(p, e), &loader_id(p, e), want)) {
            Some(x) => Ok(x),
            None => {
                log!("no BLS entry {want}; booting the default one");
                list.first().ok_or_else(|| "no BLS entries".to_string())
            }
        }
    }

    /// The entry's tree: the root itself, unless a [`Layout`] says otherwise.
    pub fn tree(self, args: &[String]) -> PathBuf {
        self.0.join(tree_of(args).unwrap_or_default().trim_start_matches('/'))
    }

    /// A file an entry names, relative to /boot, which may be a directory of the root, as it is or as the
    /// root's btrfs subvolume moves it ([`crate::fslayout`]); found as the root sees it ([`rooted::real`]), never
    /// out of it.
    pub fn resolve(self, p: &str) -> Option<PathBuf> {
        self.resolve_in(p, crate::disk::subvolume(self.0).as_deref())
    }

    fn resolve_in(self, p: &str, subvolume: Option<&str>) -> Option<PathBuf> {
        let p = p.trim_start_matches('/');
        if Path::new(p).components().any(|c| c == std::path::Component::ParentDir) {
            return None;
        }
        let at = |p: &str| [Path::new("boot").join(p), p.into()];
        crate::fslayout::paths(p, subvolume).flat_map(at).filter_map(|p| self.real(p)).find(|f| f.is_file())
    }
}

/// The headers of profile `n` of the UKI `file`.
fn info_of(file: &Path, n: u32) -> Option<uki::Info> {
    uki::info_at(&mut crate::open_file(file, 0).ok()?, n).ok()
}

/// A file's device and inode: the same file by two names has the one.
fn file_id(p: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(p).ok().map(|m| (m.dev(), m.ino()))
}

/// `files` one after the other in `to`, each padded to 4 bytes, as the kernel reads concatenated cpio archives;
/// none is an empty archive, which kexec_file_load takes for no initrd.
pub fn joined(files: &[PathBuf], to: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(to.parent().unwrap_or(to))?;
    let mut out = fs::File::create(to)?;
    if files.is_empty() {
        out.write_all(crate::cpio::EMPTY)?;
    }
    for f in files {
        let n = io::copy(&mut crate::open_file(f, 0)?, &mut out)?;
        out.write_all(&[0; 3][..(n.next_multiple_of(4) - n) as usize])?;
    }
    Ok(to.to_path_buf())
}

/// How a system lays out what an entry boots on its root, as a plugin knows it.
pub trait Layout: Sync {
    /// The same entry after updates, from its kernel arguments.
    fn id(&self, root: &Path, args: &[&str]) -> Option<String>;
    /// The entry's tree, relative to the root.
    fn tree(&self, args: &[&str]) -> Option<String>;
    /// The entry's tree when it is an image file and no directory: the image, and the directory its files' data are
    /// in, relative to the root.
    fn image(&self, _args: &[&str]) -> Option<(String, String)> {
        None
    }
    /// The trees on the root `top`, besides the root itself.
    fn trees(&self, _top: &Path) -> Vec<PathBuf> {
        vec![]
    }
    /// Calls `read` with the entry's tree on the root at `top` when the layout must mount the tree to read it, and
    /// unmounts the tree after. None when the tree is a directory or the layout does not know the entry.
    fn read_tree(&self, _top: &Path, _args: &[&str], _read: &mut dyn FnMut(&Path)) -> Option<io::Result<()>> {
        None
    }
    /// The entry's /var, relative to the root, when it is not the root's own.
    fn var(&self, _args: &[&str]) -> Option<String> {
        None
    }
}

static LAYOUTS: Mutex<Vec<&'static dyn Layout>> = Mutex::new(Vec::new());

pub fn add_layout(l: &'static dyn Layout) {
    LAYOUTS.lock().unwrap().push(l);
}

fn layout<T>(f: impl Fn(&dyn Layout) -> Option<T>) -> Option<T> {
    LAYOUTS.lock().unwrap().iter().find_map(|l| f(*l))
}

/// [`Layout::trees`] of every layout.
pub fn trees(top: &Path) -> Vec<PathBuf> {
    LAYOUTS.lock().unwrap().iter().flat_map(|l| l.trees(top)).collect()
}

/// The entry's tree relative to its root, as a [`Layout`] knows it.
pub fn tree_of(args: &[String]) -> Option<String> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    layout(|l| l.tree(&args))
}

/// The entry's tree as an image file, as a [`Layout`] knows it.
pub fn image_of(args: &[String]) -> Option<(String, String)> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    layout(|l| l.image(&args))
}

/// The entry's /var relative to its root, as a [`Layout`] knows it.
pub fn var_of(args: &[String]) -> Option<String> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    layout(|l| l.var(&args))
}

/// [`Layout::read_tree`] of the first layout that mounts the entry's tree.
pub fn read_tree(top: &Path, args: &[String], read: &mut dyn FnMut(&Path)) -> Option<io::Result<()>> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let layouts = LAYOUTS.lock().unwrap().clone();
    layouts.iter().find_map(|l| l.read_tree(top, &args, read))
}

pub fn title(conf: &Path, e: &Entry) -> String {
    e.title.clone().unwrap_or_else(|| conf.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_file_names() {
        let d = root(
            "names",
            &[
                ("loader/entries/a.CONF", "linux /k\n"),
                ("loader/entries/.hidden.conf", "linux /k\n"),
                ("loader/entries/auto-windows.conf", "linux /k\n"),
                ("loader/entries/Auto-x.conf", "linux /k\n"),
                ("loader/entries/conf", "linux /k\n"),
                ("loader/entries/b.conf", "linux /k\n"),
            ],
        );
        let mut names: Vec<_> = Root(&d).entries().iter().map(|(p, e)| loader_id(p, e)).collect();
        names.sort();
        assert_eq!(names, ["a.conf", "b.conf"]);
        fs::remove_dir_all(d).unwrap();
    }

    /// psboot's own ESP with a system's entry beside psboot's files: the entry is its one, its kernel and initrd
    /// in a directory under EFI/Linux; psboot's files are no entries.
    #[test]
    fn an_esp_beside_psboot() {
        let entry =
            "title Fedora\nlinux /EFI/Linux/os-ab/vmlinuz\ninitrd /EFI/Linux/os-ab/initrd\noptions root=UUID=2a52 rw\n";
        let d = root(
            "psboot-esp",
            &[
                ("EFI/BOOT/BOOTAA64.EFI", "psboot"),
                ("m1n1/boot.bin", "m1n1"),
                ("psboot/config", "x"),
                ("loader/entries/os-ab.conf", entry),
                ("EFI/Linux/os-ab/vmlinuz", "K"),
                ("EFI/Linux/os-ab/initrd", "I"),
            ],
        );
        assert!(Root(&d).found());
        let list = Root(&d).entries();
        assert_eq!(list.iter().map(|(c, e)| loader_id(c, e)).collect::<Vec<_>>(), ["os-ab.conf"]);
        let (conf, e) = &list[0];
        let (k, i) = files(&d, conf, e).unwrap();
        assert_eq!((fs::read(k).unwrap(), fs::read(i).unwrap()), (b"K".to_vec(), b"I".to_vec()));
        fs::remove_dir_all(d).unwrap();
    }

    /// What the root `d` boots an entry with, written inside it.
    fn files(d: &Path, conf: &Path, e: &Entry) -> Result<(PathBuf, PathBuf), String> {
        Root(d).boot_files(conf, e, &d.join("scratch"))
    }

    /// A root in the temp directory: its files with their text, or the link one is (`-> <target>`).
    fn root(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let d = std::env::temp_dir().join(format!("psboot-bls-{name}-{}", std::process::id()));
        for (f, text) in files {
            fs::create_dir_all(d.join(f).parent().unwrap()).unwrap();
            match text.strip_prefix("-> ") {
                Some(to) => std::os::unix::fs::symlink(to, d.join(f)).unwrap(),
                None => fs::write(d.join(f), text).unwrap(),
            }
        }
        d
    }

    #[test]
    fn entries_of_a_root() {
        let d = root(
            "type1",
            &[
                ("boot/loader/entries/a.conf", "title A\nversion 6.2\nlinux /vmlinuz-6.2\ninitrd /initrd-6.2\n"),
                ("boot/loader/entries/b.conf", "version 6.10\nlinux /vmlinuz-6.10\noptions root=LABEL=os rw\n"),
                ("boot/loader/entries/c.conf", "version 6.1\nlinux /none\ninitrd /none\noptions quiet\n"),
                ("boot/loader/entries/neither.conf", "title Neither\n"),
                ("boot/loader/entries/link.conf", "-> a.conf"),
                ("boot/loader/entries/a.txt", "linux /vmlinuz-6.2\n"),
                // An ESP's place, when /boot has none.
                ("loader/entries/esp.conf", "linux /vmlinuz-6.2\n"),
                ("boot/vmlinuz-6.2", "kernel"),
                ("boot/initrd-6.2", "initrd"),
                ("boot/ucode", "UC"),
                ("vmlinuz-6.10", "kernel"),
            ],
        );
        let list = Root(&d).entries();
        let names: Vec<_> = list.iter().map(|(p, _)| p.strip_prefix(&d).unwrap().to_str().unwrap()).collect();
        let dir = "boot/loader/entries";
        // c's kernel is not there: systemd-boot leaves it out, psboot puts it last.
        assert_eq!(names, [format!("{dir}/b.conf"), format!("{dir}/a.conf"), format!("{dir}/c.conf")]);
        assert!(Root(&d).found());
        let [(b, eb), (a, ea), (c, ec)] = &list[..] else { panic!("{list:?}") };
        assert_eq!([ea.missing, eb.missing, ec.missing], [false, false, true]);
        assert_eq!((title(a, ea), title(b, eb)), ("A".to_string(), b.display().to_string()));
        // Without a Layout (a plugin's), by file name.
        let ids = [Root(&d).entry_id(a, ea), Root(&d).entry_id(b, eb), Root(&d).entry_id(c, ec)];
        assert_eq!(ids, ["a", "b", "c"]);
        // /boot is a directory of the root, or the root itself.
        assert_eq!(files(&d, a, ea), Ok((d.join("boot/vmlinuz-6.2"), d.join("boot/initrd-6.2"))));
        assert_eq!(Root(&d).resolve("/vmlinuz-6.10"), Some(d.join("vmlinuz-6.10")));
        // From a btrfs top level, the root mounted as its subvolume.
        assert_eq!(Root(&d).resolve_in("/root/boot/vmlinuz-6.2", Some("/root")), Some(d.join("boot/vmlinuz-6.2")));
        assert_eq!(Root(&d).resolve("/root/boot/vmlinuz-6.2"), None, "no subvolume: the path is as it says");
        let above = format!("/../../{}/vmlinuz-6.10", d.file_name().unwrap().display());
        assert_eq!(Root(&d).resolve(&above), None, "a path that climbs out, even back in");
        // Every initrd, in order, each padded to 4 bytes; none is an empty one.
        let two = Entry { initrd: vec!["/initrd-6.2".into(), "/ucode".into()], ..ea.clone() };
        let (_, joined) = files(&d, a, &two).unwrap();
        assert_eq!(fs::read(joined).unwrap(), b"initrd\0\0UC\0\0");
        let (k, none) = files(&d, b, eb).unwrap();
        assert_eq!((k, fs::read(none).unwrap()), (d.join("vmlinuz-6.10"), crate::cpio::EMPTY.to_vec()));
        let gone = Entry { initrd: vec!["/initrd-6.2".into(), "/gone".into()], ..two };
        assert_eq!(files(&d, a, &gone), Err(format!("initrd /gone of {} not found", a.display())));
        assert_eq!(files(&d, c, ec), Err(format!("kernel of {} not found", c.display())));
        // An id, its file's name; the first for none, or for one that is not there: a number is no place in the list.
        let pick = |want| Root(&d).pick(&list, want).map(|(p, _)| p);
        assert_eq!([pick(Some("a")), pick(Some("b.conf")), pick(Some("c"))], [Ok(a), Ok(b), Ok(c)]);
        assert_eq!([pick(None), pick(Some("gone")), pick(Some("2"))], [Ok(b), Ok(b), Ok(b)]);
        assert_eq!(Root(&d).pick(&[], Some("gone")).map(|(p, _)| p), Err("no BLS entries".into()));
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn grub_variables() {
        let env = "# GRUB Environment Block\nsaved_entry=f\ntuned_params=mitigations=off\ntuned_initrd=/t.img\n####";
        let d = root(
            "grubenv",
            &[
                ("boot/grub2/grubenv", env),
                (
                    "boot/loader/entries/f.conf",
                    "linux /k\ninitrd /i.img $tuned_initrd\noptions ro $tuned_params ${none}x\n",
                ),
                ("boot/k", "K"),
            ],
        );
        let [(_, e)] = &Root(&d).entries()[..] else { panic!() };
        assert_eq!(e.initrd, ["/i.img", "/t.img"]);
        assert_eq!(options(e), ["ro", "mitigations=off", "x"]);
        // Without a grubenv, as systemd-boot: the line as it is.
        fs::remove_file(d.join("boot/grub2/grubenv")).unwrap();
        let [(_, e)] = &Root(&d).entries()[..] else { panic!() };
        assert_eq!(e.initrd, ["/i.img $tuned_initrd"]);
        assert_eq!(
            (expand("$", &[]), expand("a$b-c ${d}e", &[("d".into(), "D".into())])),
            ("$".into(), "a-c De".into())
        );
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn efi_programs_that_are_not_linux() {
        let d = root(
            "programs",
            &[
                ("loader/entries/shell.conf", "title Shell\nefi /tools/shell.efi\noptions -nostartup\n"),
                ("loader/entries/uki.conf", "efi /EFI/Linux/test.efi\n"),
                ("loader/entries/next.conf", "efi-next-boot /EFI/Linux/test.efi\n"),
                ("loader/entries/gone.conf", "efi /tools/gone.efi\n"),
                ("loader/entries/text.conf", "efi /tools/text.efi\n"),
                ("tools/text.efi", "not a PE"),
                ("EFI/Linux/junk", ""),
            ],
        );
        fs::rename(uki::tests::fake(&d.join("tools"), &[(".text", b"code")]), d.join("tools/shell.efi")).unwrap();
        uki::tests::fake(&d.join("EFI/Linux"), &[(".osrel", b"NAME=Fedora"), (".linux", b"KERNEL")]);
        let list = Root(&d).type1(&d.join("loader/entries"));
        let of = |name: &str| &list.iter().find(|(p, _)| p.ends_with(name)).unwrap().1;
        // A PE without a .linux, and what efi-next-boot names; a UKI, a file that is no PE and none are not.
        let programs = ["shell.conf", "next.conf", "uki.conf", "gone.conf", "text.conf"].map(|n| of(n).program);
        assert_eq!(programs, [true, true, false, false, false]);
        let shell = of("shell.conf");
        assert_eq!((shell.title.as_deref(), options(shell)), (Some("Shell"), vec!["-nostartup".to_string()]));
        assert_eq!((of("uki.conf").title.as_deref(), &of("next.conf").title), (Some("Fedora"), &None));
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn unified_kernel_images_of_a_root() {
        let d = root(
            "type2",
            &[
                ("loader/entries/named.conf", "title By its entry\nuki /EFI/Linux/test.efi\noptions from=entry\n"),
                ("loader/entries/gone.conf", "efi /EFI/Linux/gone.efi\n"),
                ("EFI/Linux/junk.efi", "not one"),
            ],
        );
        let rel = "PRETTY_NAME=\"Fedora Linux 44\"\nID=fedora\nVERSION_ID=44";
        let parts: [(&str, &[u8]); 3] =
            [(".osrel", rel.as_bytes()), (".cmdline", b"root=LABEL=os rw\n\0"), (".linux", b"KERNEL")];
        let uki = uki::tests::fake(&d.join("EFI/Linux"), &parts);
        let list = Root(&d).entries();
        // The one found on its own has its ID for a sort-key, so it is first; then the one with a version.
        let [(found, ef), (named, en), (gone, eg)] = &list[..] else { panic!("{list:?}") };
        assert_eq!(
            (found, named, gone),
            (&uki, &d.join("loader/entries/named.conf"), &d.join("loader/entries/gone.conf"))
        );
        let made = Entry {
            title: Some("Fedora Linux 44".into()),
            version: Some("44".into()),
            sort_key: Some("fedora".into()),
            efi: Some("/EFI/Linux/test.efi".into()),
            file: Some(uki.clone()),
            options: vec!["root=LABEL=os rw".into()],
            osrel: Some(rel.into()),
            ..Default::default()
        };
        assert_eq!(*ef, made);
        assert_eq!(
            (Root(&d).entry_id(found, ef), entry_files(ef)),
            ("test".to_string(), vec!["/EFI/Linux/test.efi".to_string()])
        );
        // An entry that names it keeps its own title and options.
        let kept = Entry {
            title: Some("By its entry".into()),
            sort_key: None,
            file: None,
            options: vec!["from=entry".into()],
            ..made
        };
        assert_eq!(*en, kept);
        assert_eq!((eg.title.as_deref(), &eg.osrel, eg.options.len()), (None, &None, 0));
        assert_eq!(files(&d, gone, eg), Err(format!("UKI of {} not found", gone.display())));
        fs::remove_file(d.join("loader/entries/named.conf")).unwrap();
        fs::remove_file(d.join("loader/entries/gone.conf")).unwrap();
        assert!(Root(&d).found());
        fs::remove_file(uki).unwrap();
        assert!(!Root(&d).found() && Root(&d).entries().is_empty());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn never_a_file_out_of_the_root() {
        let out = root("out", &[("vmlinuz", "OUT"), ("entries/x.conf", "linux /vmlinuz\n")]);
        uki::tests::fake(&out, &[(".osrel", b"NAME=Out"), (".linux", b"OUT")]);
        let link = |to: &str| format!("-> {}", out.join(to).display());
        let d = root(
            "in",
            &[
                ("boot/vmlinuz-1", "IN"),
                ("boot/vmlinuz-out", &link("vmlinuz")),
                ("boot/vmlinuz-up", "-> ../../../../../../../../../vmlinuz"),
                // An absolute link is the root's own path, not psboot's.
                ("boot/vmlinuz-abs", "-> /boot/vmlinuz-1"),
                ("boot/loader/entries/out.conf", "linux /vmlinuz-out\n"),
                ("boot/loader/entries/abs.conf", "linux /vmlinuz-abs\n"),
                ("EFI/Linux/out.efi", &link("test.efi")),
            ],
        );
        let r = Root(&d);
        assert_eq!([r.resolve("/vmlinuz-out"), r.resolve("vmlinuz-up")], [None, None]);
        assert_eq!(r.resolve("/vmlinuz-abs"), Some(d.join("boot/vmlinuz-1")));
        let list = r.entries();
        let got: Vec<_> = list.iter().map(|(p, e)| (loader_id(p, e), files(&d, p, e).map(|(k, _)| k))).collect();
        let conf = d.join("boot/loader/entries/out.conf");
        assert_eq!(
            got,
            [
                ("abs.conf".to_string(), Ok(d.join("boot/vmlinuz-1"))),
                ("out.conf".into(), Err(format!("kernel of {} not found", conf.display())))
            ],
            "no UKI by a link out"
        );
        // Entries in a directory out of the root, by a link: none.
        fs::remove_dir_all(d.join("boot/loader")).unwrap();
        std::os::unix::fs::symlink(&out, d.join("boot/loader")).unwrap();
        assert!(r.entries().is_empty() && !r.found());
        fs::remove_dir_all(d).unwrap();
        fs::remove_dir_all(out).unwrap();
    }

    #[test]
    fn a_unified_kernel_image_by_one_name_in_two_places() {
        let d = root("namesake", &[]);
        let (boot, top) = (d.join("boot/EFI/Linux"), d.join("EFI/Linux"));
        fs::create_dir_all(&boot).unwrap();
        fs::create_dir_all(&top).unwrap();
        uki::tests::fake(&boot, &[(".osrel", b"NAME=Boot\nID=a"), (".linux", b"BOOT")]);
        uki::tests::fake(&top, &[(".osrel", b"NAME=Top\nID=a"), (".linux", b"TOP")]);
        // Two entries, each booting its own file; systemd-boot's id is the file's name for both, psboot's differs.
        let list = Root(&d).entries();
        let got: Vec<_> = list
            .iter()
            .map(|(p, e)| {
                let k = fs::read(files(&d, p, e).unwrap().0).unwrap();
                (e.title.clone().unwrap(), loader_id(p, e), Root(&d).entry_id(p, e), k)
            })
            .collect();
        let want = |t: &str, id: &str, k: &[u8]| (t.to_string(), "test.efi".to_string(), id.to_string(), k.to_vec());
        assert_eq!(got, [want("Boot", "test", b"BOOT"), want("Top", "EFI/Linux/test", b"TOP")]);
        assert_eq!(Root(&d).pick(&list, Some("EFI/Linux/test")).unwrap().1.title.as_deref(), Some("Top"));
        // The one file by both names (boot/ a link to the root, as on a /boot of its own): one entry.
        fs::remove_dir_all(d.join("boot")).unwrap();
        std::os::unix::fs::symlink(".", d.join("boot")).unwrap();
        let list = Root(&d).entries();
        let got: Vec<_> = list.iter().map(|(p, e)| (e.title.clone().unwrap(), Root(&d).entry_id(p, e))).collect();
        assert_eq!(got, [("Top".to_string(), "test".to_string())]);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn boot_counting() {
        assert_eq!(counter("a+3.conf"), ("a.conf".into(), Some((3, 0))));
        assert_eq!(counter("a-b+0-4.efi"), ("a-b.efi".into(), Some((0, 4))));
        assert_eq!([counter("a+x.conf").1, counter("a+3-.conf").1, counter("a.conf").1], [None, None, None]);
        assert_eq!(
            [next("a+3.conf"), next("a+1-2.conf"), next("a+0-3.conf")].map(Option::unwrap),
            ["a+2-1.conf", "a+0-3.conf", "a+0-4.conf"]
        );
        let d = root(
            "count",
            &[
                ("boot/loader/entries/old+0-3.conf", "title Bad\nversion 9\nlinux /k\n"),
                ("boot/loader/entries/new+2-1.conf", "title New\nversion 2\nlinux /k\n"),
                ("boot/loader/entries/plain.conf", "title Plain\nversion 1\nlinux /k\n"),
            ],
        );
        let list = Root(&d).entries();
        let ids: Vec<_> = list.iter().map(|(p, e)| (loader_id(p, e), Root(&d).entry_id(p, e), e.tries)).collect();
        assert_eq!(
            ids,
            [
                ("plain.conf".to_string(), "plain".to_string(), None),
                ("new.conf".into(), "new".into(), Some((2, 1))),
                ("old.conf".into(), "old".into(), Some((0, 3))),
            ]
        );
        let to = count_boot(&list[1].0).unwrap().unwrap();
        assert_eq!(loader_path(&d, &to).unwrap(), "\\loader\\entries\\new+1-2.conf");
        assert!(d.join("boot/loader/entries/new+1-2.conf").is_file());
        assert!(count_boot(&list[0].0).is_none());
        // Never over an entry there already.
        fs::write(d.join("boot/loader/entries/new+0-3.conf"), "linux /other\n").unwrap();
        assert_eq!(count_boot(&to).unwrap().unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert!(to.is_file() && fs::read(d.join("boot/loader/entries/new+0-3.conf")).unwrap() == b"linux /other\n");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn names_and_versions_of_a_unified_kernel_image() {
        let made = |osrel: &str| {
            let i = uki::Info { cmdline: String::new(), osrel: osrel.into(), profiles: 1, profile: String::new() };
            let e = with_uki(Entry::default(), Some(i));
            (e.title, e.version)
        };
        let some = |t: &str, v: &str| (Some(t.to_string()), Some(v.to_string()));
        assert_eq!(made("ID=os\nBUILD_ID=7\nNAME=N\nVERSION_ID=1"), some("N", "1"));
        assert_eq!(made("ID=os\nIMAGE_ID=img\nVERSION=2 (two)\nIMAGE_VERSION=3"), some("img", "3"));
        assert_eq!(made("ID=os\nBUILD_ID=7"), some("os", "7"));
        assert_eq!(made("ID=a\nID=b"), (Some("b".into()), None), "the last of a key");
        // One that its os-release does not name is not found on its own.
        let d = root("unnamed", &[]);
        fs::create_dir_all(d.join("EFI/Linux")).unwrap();
        uki::tests::fake(&d.join("EFI/Linux"), &[(".osrel", b"VERSION_ID=1"), (".linux", b"K")]);
        assert!(Root(&d).entries().is_empty());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn profiles_of_a_unified_kernel_image() {
        let d = root("profiles", &[("loader/entries/p.conf", "uki /EFI/Linux/test.efi\nprofile 1\n")]);
        let parts: [(&str, &[u8]); 9] = [
            (".osrel", b"NAME=Fedora\nID=fedora"),
            (".cmdline", b"base"),
            (".linux", b"KERNEL"),
            (".profile", b"ID=default"),
            (".profile", b"ID=rescue\nTITLE=Rescue"),
            (".cmdline", b"rescue"),
            (".initrd", b"CPIO"),
            (".profile", b"ID=hidden\nCONDITION_TPM=yes\nCONDITION_SECUREBOOT=yes"),
            (".profile", b""),
        ];
        fs::create_dir_all(d.join("EFI/Linux")).unwrap();
        let uki = uki::tests::fake(&d.join("EFI/Linux"), &parts);
        let list = Root(&d).entries();
        let got: Vec<_> = list
            .iter()
            .map(|(p, e)| (loader_id(p, e), e.title.clone().unwrap_or_default(), options(e).join(" ")))
            .collect();
        let want = [
            ("test.efi", "Fedora", "base"),
            ("test.efi@rescue", "Fedora (Rescue)", "rescue"),
            ("test.efi@3", "Fedora (Profile #4)", "base"),
            ("p.conf", "Fedora (Rescue)", "rescue"),
        ];
        assert_eq!(got, want.map(|(a, b, c)| (a.to_string(), b.to_string(), c.to_string())));
        let (k, i) = files(&d, &uki, &list[1].1).unwrap();
        assert_eq!((fs::read(k).unwrap(), fs::read(i).unwrap()), (b"KERNEL".to_vec(), b"CPIO".to_vec()));
        let (_, i) = files(&d, &uki, &list[0].1).unwrap();
        assert_eq!(fs::read(i).unwrap(), crate::cpio::EMPTY);
        fs::remove_dir_all(d).unwrap();
    }
}
