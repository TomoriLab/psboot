//! Boot Loader Specification type 1 entries (loader/entries/*.conf) as systemd-boot reads them, and the order
//! it boots them in; the files they are in, and what else a system has, are psboot-core's to read.
mod pattern;
mod version;

use pattern::glob;
use std::cmp::Ordering;
use std::path::{Path, PathBuf};
pub use version::vercmp;

/// An entry: the keys psboot uses, as its file has them, and what its unified kernel image says of itself.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub title: Option<String>,
    pub version: Option<String>,
    pub machine_id: Option<String>,
    pub sort_key: Option<String>,
    /// Empty when it boots a unified kernel image, `efi`.
    pub linux: String,
    pub initrd: Vec<String>,
    pub efi: Option<String>,
    /// A line each.
    pub options: Vec<String>,
    /// The os-release in its UKI, when that is what it boots.
    pub osrel: Option<String>,
    /// The UKI's profile it boots, from 0, and that profile's ID=.
    pub profile: u32,
    pub profile_id: Option<String>,
    /// Its file's boot counter: tries left, and done.
    pub tries: Option<(u32, u32)>,
    /// The UKI it boots from a URL (`uki-url`).
    pub uki_url: Option<String>,
    /// The UKI file it boots, when that is known without looking `efi` up: one found on its own, or fetched.
    pub file: Option<PathBuf>,
    /// A DeviceTree for its kernel, and overlays over it.
    pub devicetree: Option<String>,
    pub overlays: Vec<String>,
    /// Its id, when its file's name is not it: one found without an entry file (psboot-core's `unlisted`).
    pub id: Option<String>,
    /// An EFI program that is not Linux (`efi` that names no UKI, `efi-next-boot`): the firmware starts it.
    pub program: bool,
    /// Its kernel or EFI program is not on its root: systemd-boot leaves such an entry out; psboot sorts it last
    /// and leaves it out of a disk's menu.
    pub missing: bool,
}

/// A file name's boot counter, `+LEFT[-DONE]` before its extension, as systemd-boot reads it: the name
/// without it, and the two.
pub fn counter(name: &str) -> (String, Option<(u32, u32)>) {
    let none = || (name.to_string(), None);
    let Some((stem, ext)) = name.rsplit_once('.') else { return none() };
    let Some((base, c)) = stem.rsplit_once('+') else { return none() };
    let num = |s: &str| s.bytes().all(|b| b.is_ascii_digit()).then(|| s.parse::<u32>().ok()).flatten();
    let tries = match c.split_once('-') {
        Some((l, d)) => num(l).zip(num(d)),
        None => num(c).map(|l| (l, 0)),
    };
    match tries {
        Some(t) => (format!("{base}.{ext}"), Some(t)),
        None => none(),
    }
}

/// The name its file is renamed to when it boots: a try fewer left, one more done.
pub fn next(name: &str) -> Option<String> {
    let (plain, (left, done)) = match counter(name) {
        (p, Some(t)) => (p, t),
        _ => return None,
    };
    let (base, ext) = plain.rsplit_once('.')?;
    Some(format!("{base}+{}-{}.{ext}", left.saturating_sub(1), done.saturating_add(1)))
}

/// This machine's architecture as UEFI names it, which an entry's `architecture` must be for it to be shown.
pub const ARCH: &str = if cfg!(target_arch = "x86_64") {
    "x64"
} else if cfg!(target_arch = "x86") {
    "ia32"
} else if cfg!(target_arch = "aarch64") {
    "aa64"
} else if cfg!(target_arch = "arm") {
    "arm"
} else if cfg!(target_arch = "riscv64") {
    "riscv64"
} else if cfg!(target_arch = "riscv32") {
    "riscv32"
} else if cfg!(target_arch = "loongarch64") {
    "loongarch64"
} else {
    "loongarch32"
};

/// The keys that say what an entry boots: an entry has one of them, maybe more than once.
const LOADERS: [&str; 5] = ["linux", "uki", "uki-url", "efi", "efi-next-boot"];

/// [`parse_with`] without LoaderDeviceURL, and nothing said of a key it ignores.
pub fn parse(text: &str) -> Result<Option<Entry>, String> {
    parse_with(text, || None, |_| {})
}

/// Type 1, as systemd-boot reads it (boot_entry_add_type1): `uki` is read as `efi`, `efi-next-boot` is an `efi` that
/// is not Linux whatever it names, the last of a key that is given twice counts, `initrd`, `options` and
/// `devicetree-overlay` add up. Two of `LOADERS` (`linux` and
/// `uki`, say) make a bad entry. A `uki-url` of ":<name>" is <name> beside the URL psboot came from
/// (LoaderDeviceURL, from `device_url`). None: an entry for another architecture, or one beside a URL when psboot
/// came from none. A value it ignores goes to `warn`.
pub fn parse_with(
    text: &str,
    mut device_url: impl FnMut() -> Option<String>,
    mut warn: impl FnMut(String),
) -> Result<Option<Entry>, String> {
    let mut e = Entry::default();
    let mut boots: Option<&str> = None;
    for (k, v) in key_values(text) {
        if LOADERS.contains(&k) {
            if let Some(was) = boots.filter(|was| *was != k) {
                return Err(format!("both {was} and {k}"));
            }
            boots = Some(k);
        }
        let v = v.to_string();
        match k {
            "title" => e.title = Some(v),
            "version" => e.version = Some(v),
            "machine-id" => e.machine_id = Some(v),
            "sort-key" => e.sort_key = Some(v),
            "linux" => e.linux = v,
            "initrd" => e.initrd.push(v),
            "efi" | "uki" | "efi-next-boot" => {
                e.program = k == "efi-next-boot";
                e.efi = Some(v);
            }
            "options" => e.options.push(v),
            "profile" => match number(&v) {
                Some(n) => e.profile = n,
                None => warn(format!("profile {v}: not a number, ignored")),
            },
            "uki-url" => match beside(&v, device_url().as_deref()) {
                Some(u) => e.uki_url = Some(u),
                None => return Ok(None),
            },
            "devicetree" => e.devicetree = Some(v),
            "devicetree-overlay" => e.overlays.extend(v.split_whitespace().map(String::from)),
            "architecture" if !v.eq_ignore_ascii_case(ARCH) => return Ok(None),
            _ => {}
        }
    }
    match boots {
        None => Err("neither linux nor uki nor efi nor uki-url".into()),
        Some(_) => Ok(Some(e)),
    }
}

/// An entry file's keys and values as systemd-boot's line_get_key_value reads them: lines end at a CR or LF;
/// the key ends at a space or tab; a value is what follows those, without the quotes around it.
fn key_values(text: &str) -> impl Iterator<Item = (&str, &str)> {
    let blank = |c: char| c == ' ' || c == '\t';
    text.split(['\n', '\r']).map(move |l| l.trim_matches(blank)).filter(|l| !l.starts_with('#')).filter_map(move |l| {
        let (k, v) = l.split_once(blank)?;
        let v = v.trim_start_matches(blank);
        Some((k, unquote(v)))
    })
}

fn unquote(v: &str) -> &str {
    match v.chars().next() {
        Some(q @ ('"' | '\'')) if v.ends_with(q) => v.get(1..v.len() - 1).unwrap_or_default(),
        _ => v,
    }
}

/// A `profile`: digits only, below u32::MAX.
fn number(v: &str) -> Option<u32> {
    let digits = !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit());
    digits.then(|| v.parse().ok()).flatten().filter(|n| *n < u32::MAX)
}

/// `url`, or for ":<name>" <name> beside `origin`; None without one.
fn beside(url: &str, origin: Option<&str>) -> Option<String> {
    let Some(name) = url.strip_prefix(':') else { return Some(url.into()) };
    let origin = origin?;
    let dir = &origin[..origin.rfind('/').map_or(origin.len(), |i| i + 1)];
    Some(format!("{dir}{name}"))
}

/// Whether a file of a directory of entries is one as systemd-boot takes them, by its `name` (lowercase): ending
/// in .`ext`, and not hidden or `auto-` (its own entries' names).
pub fn entry_file(name: &str, ext: &str) -> bool {
    name.strip_suffix(ext).is_some_and(|s| s.ends_with('.')) && !name.starts_with('.') && !name.starts_with("auto-")
}

/// What systemd-boot orders an entry by (boot_entry_compare), worked out once.
struct Rank<'a> {
    missing: bool,
    dead: bool,
    sort_key: Option<&'a str>,
    machine_id: Option<&'a str>,
    version: &'a str,
    profile: u32,
    /// Its id without a profile: the file name, lowercase, without a boot counter.
    id: String,
    /// A UKI's profile after the first, found on its own.
    profiled: bool,
    tries: Option<(u32, u32)>,
}

impl<'a> Rank<'a> {
    fn of(file: &Path, e: &'a Entry) -> Self {
        Rank {
            missing: e.missing,
            dead: e.tries.is_some_and(|(left, _)| left == 0),
            sort_key: e.sort_key.as_deref(),
            machine_id: e.machine_id.as_deref(),
            version: e.version.as_deref().unwrap_or_default(),
            profile: e.profile,
            id: counter(&file.file_name().unwrap_or_default().to_string_lossy()).0.to_lowercase(),
            profiled: !profile(file, e).is_empty(),
            tries: e.tries,
        }
    }

    /// Entries whose kernel is not there last, then those without tries left; those with a sort-key first, by it, machine-id, newest version and
    /// profile; then by id, newest first; a UKI's profiles in order; then the most tries left, the fewest done.
    fn cmp(&self, o: &Self) -> Ordering {
        let keyed = || match (self.sort_key, o.sort_key) {
            (Some(a), Some(b)) => a
                .cmp(b)
                .then(self.machine_id.cmp(&o.machine_id))
                .then_with(|| vercmp(o.version, self.version))
                .then(self.profile.cmp(&o.profile)),
            _ => Ordering::Equal,
        };
        let tries = || match (self.tries, o.tries) {
            (Some((la, da)), Some((lb, db))) => lb.cmp(&la).then(da.cmp(&db)),
            _ => Ordering::Equal,
        };
        self.missing
            .cmp(&o.missing)
            .then(self.dead.cmp(&o.dead))
            .then(self.sort_key.is_none().cmp(&o.sort_key.is_none()))
            .then_with(keyed)
            .then_with(|| vercmp(&o.id, &self.id))
            .then_with(|| if self.profiled && o.profiled { self.profile.cmp(&o.profile) } else { Ordering::Equal })
            .then_with(tries)
    }
}

/// Entries, each with its file, in boot order: the first boots unless another is picked.
pub fn sort(v: &mut Vec<(PathBuf, Entry)>) {
    let order = {
        let ranks: Vec<Rank> = v.iter().map(|(p, e)| Rank::of(p, e)).collect();
        let mut order: Vec<usize> = (0..v.len()).collect();
        order.sort_by(|&a, &b| ranks[a].cmp(&ranks[b]));
        order
    };
    *v = order.into_iter().map(|i| std::mem::take(&mut v[i])).collect();
}

/// The entries of a directory's files, by name and text, in boot order, as psboot takes them when it has no more
/// to go on: no kernel looked up (none is `missing`), no UKI read, no GRUB variables, no LoaderDeviceURL. The
/// first boots unless another is picked.
pub fn ordered<'a>(files: impl IntoIterator<Item = (&'a str, &'a str)>) -> Vec<(PathBuf, Entry)> {
    let mut v: Vec<(PathBuf, Entry)> = files
        .into_iter()
        .filter(|(name, _)| entry_file(&name.to_lowercase(), "conf"))
        .filter_map(|(name, text)| {
            let mut e = parse(text).ok()??;
            e.tries = counter(name).1;
            Some((PathBuf::from(name), e))
        })
        .collect();
    sort(&mut v);
    v
}

/// The files an entry boots, as it names them; none for one it fetches.
pub fn entry_files(e: &Entry) -> Vec<String> {
    if e.uki_url.is_some() {
        return vec![];
    }
    if e.linux.is_empty() {
        return e.efi.iter().cloned().collect();
    }
    [&e.linux].into_iter().chain(&e.initrd).chain(e.devicetree.as_ref()).cloned().collect()
}

/// Its kernel arguments, its `options` lines split.
pub fn words(e: &Entry) -> impl Iterator<Item = &str> {
    e.options.iter().flat_map(|v| v.split_whitespace())
}

pub fn options(e: &Entry) -> Vec<String> {
    words(e).map(String::from).collect()
}

/// The entry's id as systemd-boot gives it, in LoaderEntries: its file's name, lowercase, and a UKI's profile
/// after the first, as `@<ID=>` or `@<number>`.
pub fn loader_id(file: &Path, e: &Entry) -> String {
    if let Some(id) = &e.id {
        return id.clone();
    }
    (counter(&file.file_name().unwrap_or_default().to_string_lossy()).0 + &profile(file, e)).to_lowercase()
}

/// A UKI's profile after the first, as its id has it: `@<ID=>` or `@<number>`; empty for any other.
pub fn profile(file: &Path, e: &Entry) -> String {
    if e.profile == 0 || file.extension().is_none_or(|x| !x.eq_ignore_ascii_case("efi")) {
        return String::new();
    }
    format!("@{}", e.profile_id.clone().unwrap_or_else(|| e.profile.to_string()))
}

/// Whether the entry with psboot's `id` and systemd-boot's [`loader_id`] is `want`: the one, or the other
/// case aside, which may be a glob.
pub fn named(id: &str, loader_id: &str, want: &str) -> bool {
    id == want || glob(want.to_lowercase().as_bytes(), loader_id.as_bytes())
}

/// What an entry of bootc's boots, from its options.
#[derive(Debug, PartialEq)]
pub enum Deployment {
    /// `ostree=`: a link, from the root, to ostree/deploy/<stateroot>/deploy/<checksum>.<serial>, whose
    /// origin file is beside it.
    Ostree(String),
    /// `composefs=` or `composefs.digest=v1-sha512-12:<digest>`: the image's verity digest; its state, and
    /// origin, are in state/deploy/<digest>/.
    Composefs(String),
}

impl Deployment {
    pub fn of(options: &str) -> Option<Deployment> {
        options.split_whitespace().find_map(|a| match a.split_once('=')? {
            ("ostree", p) => Some(Deployment::Ostree(p.into())),
            ("composefs" | "composefs.digest", d) => {
                Some(Deployment::Composefs(d.trim_start_matches('?').rsplit(':').next()?.into()))
            }
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uki_url_and_devicetree() {
        assert_eq!(beside(":b.efi", Some("http://h/d/a.efi")).unwrap(), "http://h/d/b.efi");
        assert_eq!(beside("https://x/y.efi", None).unwrap(), "https://x/y.efi");
        assert_eq!(beside(":b.efi", None), None);
        assert_eq!(parse("uki-url :b.efi\n"), Ok(None), "hidden, as systemd-boot hides it");
        let e = parse("uki-url http://h/a.efi\ndevicetree /dtb/x.dtb\ndevicetree-overlay /a.dtbo /b.dtbo")
            .unwrap()
            .unwrap();
        assert_eq!(e.uki_url.as_deref(), Some("http://h/a.efi"));
        assert_eq!((e.devicetree.as_deref(), e.overlays.len()), (Some("/dtb/x.dtb"), 2));
        assert!(entry_files(&e).is_empty());
    }

    #[test]
    fn as_systemd_boot_names_them() {
        let f = &loader_id(Path::new("/mnt/loader/entries/os_Fedora-44-1.conf"), &Entry::default());
        assert!(named("abc", f, "os_fedora-44-1.conf") && named("abc", f, "os_*-1.conf"));
        assert!(named("abc", f, "abc") && !named("abc", f, "os_fedora") && !named("abc", f, "*-2.conf"));
        // A UKI's profiles after the first: by their ID=, else their number; not an entry file's.
        let uki = Path::new("/mnt/EFI/Linux/Fedora.efi");
        let p = |n, id: Option<&str>| Entry { profile: n, profile_id: id.map(String::from), ..Default::default() };
        assert_eq!(
            [loader_id(uki, &p(0, Some("a"))), loader_id(uki, &p(1, Some("rescue"))), loader_id(uki, &p(2, None))],
            ["fedora.efi", "fedora.efi@rescue", "fedora.efi@2"]
        );
        assert_eq!(loader_id(Path::new("/l/e.conf"), &p(1, None)), "e.conf");
    }

    #[test]
    fn keys_the_parser_does_not_know() {
        let e = parse("# a comment\ntitle\tA UKI #1\n  # indented\nuki /EFI/os/a.efi\nprofile 1\nsort-key fedora-0\n");
        let e = e.unwrap().unwrap();
        assert_eq!(e.efi.as_deref(), Some("/EFI/os/a.efi"));
        assert_eq!(e.title.as_deref(), Some("A UKI #1"));
        assert_eq!(e.sort_key.as_deref(), Some("fedora-0"));
        assert!(e.linux.is_empty());
        // The last of a key, every initrd and options line; neither linux nor efi is no entry.
        let e = parse("linux /a\nlinux\t/k\ninitrd /i1\ninitrd /i2\noptions a#b\noptions c\nmachine-id m\n")
            .unwrap()
            .unwrap();
        assert_eq!(
            (e.linux.as_str(), e.initrd.len(), options(&e), e.machine_id.as_deref()),
            ("/k", 2, vec!["a#b".to_string(), "c".into()], Some("m"))
        );
        assert!(parse("title x\noptions y\n").is_err() && parse("linux\n").is_err());
        // Only systemd-boot's spellings of a key.
        let e = parse("linux /k\nmachine_id m\nsort_key s\nTitle T\n").unwrap().unwrap();
        assert_eq!((e.machine_id, e.sort_key, e.title), (None, None, None));
        // An entry for another architecture is hidden; one for this one, or for any, is not.
        let other = if ARCH == "x64" { "aa64" } else { "x64" };
        assert_eq!(parse(&format!("linux /k\narchitecture {other}\n")), Ok(None));
        let here = parse(&format!("linux /k\narchitecture {}\n", ARCH.to_uppercase())).unwrap();
        assert!(here.is_some() && parse("linux /k\n").unwrap().is_some());
    }

    #[test]
    fn lines_as_systemd_boot_reads_them() {
        let e = parse("title \"A title\"\r\nversion 'v1'\rlinux \t /k\t \noptions \"a b\" c\"\nsort-key \"\n").unwrap();
        let e = e.unwrap();
        assert_eq!((e.title.as_deref(), e.version.as_deref(), e.linux.as_str()), (Some("A title"), Some("v1"), "/k"));
        // The first and last character go when they are the same quote, inner ones or not; one alone is empty.
        assert_eq!((options(&e), e.sort_key.as_deref()), (vec!["a".to_string(), "b\"".into(), "c".into()], Some("")));
        assert_eq!(parse("title 'mixed\"\nlinux /k\n").unwrap().unwrap().title.as_deref(), Some("'mixed\""));
        // A key without a value is no line; a profile that is not a number leaves the one before.
        let e = parse("linux /k\ntitle\ntitle   \nprofile 2\nprofile x\nprofile -1\nprofile 4294967295\n").unwrap();
        assert_eq!(e.map(|e| (e.title, e.profile)), Some((None, 2)));
    }

    #[test]
    fn what_boots_it_once() {
        // Two keys that say what boots it: a bad entry, whichever comes first; the same key twice: the last.
        for two in [
            "linux /k\nuki /u.efi\n",
            "uki /u.efi\nlinux /k\n",
            "efi /a.efi\nuki /u.efi\n",
            "linux /k\nuki-url http://h/u.efi\n",
        ] {
            assert!(parse(two).is_err(), "{two}");
        }
        assert_eq!(parse("linux /k\nefi-next-boot /x.efi\n"), Err("both linux and efi-next-boot".into()));
        let next = parse("efi-next-boot /x.efi\n").unwrap().unwrap();
        assert_eq!((next.efi.as_deref(), next.program), (Some("/x.efi"), true));
        assert_eq!(parse("uki /a.efi\nuki /b.efi\n").unwrap().unwrap().efi.as_deref(), Some("/b.efi"));
        // Hidden for another architecture whatever came before; bad when the second loader comes first.
        let other = if ARCH == "x64" { "aa64" } else { "x64" };
        assert_eq!(parse(&format!("linux /k\narchitecture {other}\nuki /u.efi\n")), Ok(None));
        assert!(parse(&format!("linux /k\nuki /u.efi\narchitecture {other}\n")).is_err());
    }

    #[test]
    fn systemd_boot_order() {
        let e = |name: &str, text: &str| {
            let mut e = parse(&format!("linux /k\n{text}")).unwrap().unwrap();
            e.tries = counter(name).1;
            (PathBuf::from(name), e)
        };
        let mut v = vec![
            e("os-9.conf", "version 9"),
            e("dead+0-3.conf", "sort-key a"),
            e("os-10.conf", "version 1"),
            e("b-old.conf", "sort-key b\nversion 1.1"),
            e("b-new.conf", "sort-key b\nversion 1.10"),
            e("b-other.conf", "sort-key b\nmachine-id 2\nversion 9"),
            e("a.conf", "sort-key a\nversion 1"),
            e("t+1-2.conf", ""),
            e("t+1-1.conf", ""),
            e("t+3.conf", ""),
        ];
        sort(&mut v);
        let names: Vec<_> = v.iter().map(|(p, _)| p.to_str().unwrap()).collect();
        assert_eq!(
            names,
            [
                "a.conf",
                "b-new.conf",
                "b-old.conf",
                "b-other.conf",
                "t+3.conf",
                "t+1-1.conf",
                "t+1-2.conf",
                "os-10.conf",
                "os-9.conf",
                "dead+0-3.conf"
            ]
        );
    }

    #[test]
    fn ordered_as_files() {
        let files = [
            ("os-9.conf", "linux /k\nversion 9\n"),
            ("os-10.conf", "linux /k\nversion 1\n"),
            ("dead+0-3.conf", "linux /k\nsort-key a\n"),
            ("bootc_fedora-44-0.conf", "linux /k\nversion 44\nsort-key bootc-fedora-1\n"),
            ("bootc_fedora-44-1.conf", "linux /k\nversion 44\nsort-key bootc-fedora-0\n"),
            ("none.conf", "title no kernel\n"),
            (".hidden.conf", "linux /k\nsort-key 0\n"),
            ("auto-x.conf", "linux /k\nsort-key 0\n"),
            ("x.txt", "linux /k\nsort-key 0\n"),
            ("Upper.CONF", "linux /k\n"),
        ];
        let v = ordered(files);
        let names: Vec<_> = v.iter().map(|(p, e)| (p.to_str().unwrap(), e.tries)).collect();
        assert_eq!(
            names,
            [
                ("bootc_fedora-44-1.conf", None),
                ("bootc_fedora-44-0.conf", None),
                ("Upper.CONF", None),
                ("os-10.conf", None),
                ("os-9.conf", None),
                ("dead+0-3.conf", Some((0, 3)))
            ]
        );
        assert!(ordered([]).is_empty());
    }

    #[test]
    fn deployments() {
        let ostree = "root=LABEL=ps5root rw ostree=/ostree/boot.1/default/ab/0";
        assert_eq!(Deployment::of(ostree), Some(Deployment::Ostree("/ostree/boot.1/default/ab/0".into())));
        assert_eq!(Deployment::of("rw composefs=?c0ffee"), Some(Deployment::Composefs("c0ffee".into())));
        assert_eq!(Deployment::of("composefs.digest=c0ffee"), Some(Deployment::Composefs("c0ffee".into())));
        let v1 = Deployment::of("rw composefs.digest=?v1-sha512-12:c0ffee");
        assert_eq!(v1, Some(Deployment::Composefs("c0ffee".into())));
        assert_eq!(Deployment::of("root=x rw"), None);
    }

    #[test]
    fn boot_counters() {
        assert_eq!(counter("a+3.conf"), ("a.conf".into(), Some((3, 0))));
        assert_eq!(counter("a-b+0-4.efi"), ("a-b.efi".into(), Some((0, 4))));
        assert_eq!([counter("a+x.conf").1, counter("a+3-.conf").1, counter("a.conf").1], [None, None, None]);
        assert_eq!(
            [next("a+3.conf"), next("a+1-2.conf"), next("a+0-3.conf")].map(Option::unwrap),
            ["a+2-1.conf", "a+0-3.conf", "a+0-4.conf"]
        );
    }
}
