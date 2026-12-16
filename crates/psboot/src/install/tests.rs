use super::*;
use psboot_blk::drives::{Partition, Table};
use psboot_images::settings::{Filesystem, SharedEsp};
use std::collections::VecDeque;
use std::process::{Command, Stdio};

fn d(c: char) -> String {
    format!("sha256:{}", c.to_string().repeat(64))
}

const O: &str = "ghcr.io/o/ps5-";

/// The runtime [`catalog_json`] names.
fn runtime() -> String {
    format!("{O}install-runtime@sha256:{}", "e".repeat(64))
}

/// A catalog whose ps5 list has bazzite (digest a), bluefin (b), an image not pushed yet, and the runtime (e).
fn catalog_json(bluefin: char) -> String {
    format!(
        r#"{{"version":3,"platforms":{{"ps5":{{"method":"bootc","runtime":"{O}install-runtime@{rt}","images":[
  {{"name":"bazzite","image":"{O}bazzite:stable","tag":"stable","digest":"{a}"}},
  {{"name":"bluefin","image":"{O}bluefin:stable","tag":"stable","digest":"{b}"}},
  {{"name":"aurora","image":"{O}aurora:stable","tag":"stable"}}]}}}}}}"#,
        rt = d('e'),
        a = d('a'),
        b = d(bluefin),
    )
}

fn index(digest: &str) -> String {
    format!(
        r#"{{"schemaVersion":2,"manifests":[{{"mediaType":"application/vnd.oci.image.manifest.v1+json","digest":"{digest}","size":1}}]}}"#
    )
}

fn stored(drive: &str, digest: &str, catalog: Option<&str>) -> Layout {
    Layout {
        drive: drive.into(),
        dev: format!("/dev/{drive}1"),
        index: index(digest),
        catalog: catalog.map(|c| c.as_bytes().to_vec()),
        ..Layout::default()
    }
}

fn ps5(b: &[u8]) -> List {
    catalog::list(b, "ps5").unwrap()
}

#[test]
fn stored_images_first_then_the_catalogs() {
    let cat = catalog_json('b');
    // On sdb: bazzite, stored by the catalog of its day; its runtime (no catalog, as store keeps one); bluefin by an
    // older catalog, whose digest is another (c).
    let layouts = [
        stored("sdb", &d('a'), Some(&cat)),
        stored("sdb", &d('e'), None),
        stored("sdc", &d('c'), Some(&catalog_json('c'))),
        stored("sdc", &d('a'), Some(&cat)),
        // Skopeo's own copy, with no catalog: no image's.
        stored("sdc", &d('b'), None),
    ];
    let got = images(&layouts, Some(&ps5(cat.as_bytes())), "ps5");
    let names: Vec<(&str, Vec<&str>, bool)> =
        got.iter().map(|i| (i.name.as_str(), i.stored.iter().map(String::as_str).collect(), i.offline)).collect();
    // The catalog's bluefin is the same reference as the stored one: offered once, as stored; aurora is not pushed.
    assert_eq!(names, [("bazzite", vec!["sdb", "sdc"], true), ("bluefin", vec!["sdc"], true)]);
    assert_eq!(got[1].image, format!("{O}bluefin:stable"));
    // Without the network: the stores only. Without a runtime stored: the network for it.
    let alone = images(&layouts[..1], None, "ps5");
    assert_eq!((alone.len(), alone[0].offline, alone[0].tag.as_str()), (1, false, "stable"));
    // The catalog alone.
    let net = images(&[], Some(&ps5(cat.as_bytes())), "ps5");
    assert_eq!(net.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["bazzite", "bluefin"]);
    assert!(net.iter().all(|i| i.stored.is_empty() && !i.offline));
    assert!(images(&layouts, None, "asahi").is_empty());
    // A runtime named by its index's digest: offline only with the index's manifest for this machine beside it.
    let by_index = |arch: &str| {
        let index = format!(
            r#"{{"schemaVersion":2,"manifests":[{{"mediaType":"{}","digest":"{}","size":1}},
              {{"mediaType":"{}","digest":"{}","size":1,"platform":{{"architecture":"{arch}","os":"linux"}}}}]}}"#,
            psboot_images::oci::INDEX,
            d('e'),
            psboot_images::oci::MANIFEST,
            d('f')
        );
        Layout { index, ..stored("sdb", &d('e'), None) }
    };
    let other = if psboot_images::oci::ARCH == "arm64" { "amd64" } else { "arm64" };
    for (arch, offline) in [(psboot_images::oci::ARCH, true), (other, false)] {
        let got = images(&[layouts[0].clone(), by_index(arch)], None, "ps5");
        assert_eq!(got[0].offline, offline, "{arch}");
    }
}

fn drive(name: &str, size: u64, usb: bool, model: &str, parts: &[(&str, &str, &str)]) -> Drive {
    let parts = parts
        .iter()
        .enumerate()
        .map(|(n, (label, name, fs))| Partition {
            n: n as u32 + 1,
            label: label.to_string(),
            name: name.to_string(),
            fs: fs.to_string(),
            ..Default::default()
        })
        .collect::<Vec<_>>();
    let table = if parts.is_empty() { Table::None } else { Table::Gpt };
    Drive { name: name.into(), size, usb, model: model.into(), table, parts, ..Default::default() }
}

/// What the stand-in removed: drive, partition, its name, psboot's ESP.
type Removed = (String, u32, String, Option<String>);

/// A platform: the NVMe disk is its "M.2 SSD", USB drives its "USB drive"; sda, where psboot runs from, it installs
/// to as well. With `stores`, a store command.
#[derive(Default)]
pub(crate) struct StandIn {
    started: Mutex<Vec<(String, Option<String>)>>,
    pub cancelled: Mutex<bool>,
    /// The stand-in's shell script, for installs and stores.
    pub script: String,
    pub stores: bool,
    /// What was stored: (image, partition, with live files).
    pub saved: Mutex<Vec<(String, String, bool)>>,
    /// psboot-install's targets in free space, and its remove: what was removed (drive, partition, its name).
    pub free: bool,
    /// As psboot-install, it says why a drive is no target.
    pub reasons: bool,
    pub removed: Mutex<Vec<Removed>>,
    /// The drive whose partition table has a damaged copy, until it is repaired; the drives repaired.
    pub damaged: Mutex<Option<String>>,
    pub repaired: Mutex<Vec<String>>,
    /// psboot-install's update: its host, the check's script, and the updates started (ESP, check, network).
    pub updates_from: Option<&'static str>,
    pub check: String,
    pub updates: Mutex<Vec<(String, bool, Option<String>)>>,
    /// What psboot's ESP is found to hold, for composefs in free space; None: it cannot be read.
    pub shared: Option<SharedEsp>,
}

impl StandIn {
    fn child(&self) -> Result<Child, String> {
        let c = Command::new("sh").args(["-c", &self.script]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
        c.map_err(|e| e.to_string())
    }
}

impl Installer for StandIn {
    fn list(&self) -> &'static str {
        "ps5"
    }

    fn store_how(&self) -> &'static str {
        "store one on a USB drive"
    }

    fn targets(&self, drives: &[Drive]) -> Vec<Target> {
        if self.free {
            return super::free::targets(drives);
        }
        let target = |d: &Drive| {
            let what = match (d.name.starts_with("nvme"), d.usb) {
                (true, _) => "M.2 SSD",
                (false, true) => "USB drive",
                _ => return None,
            };
            let kind = if what == "M.2 SSD" { "m2" } else { "usb" };
            Some(Target {
                drive: d.name.clone(),
                what: what.into(),
                settings: format!("target={kind}\ndrive={}\ndrive_size={}\n", d.name, d.size),
                running: d.name == "sda",
            })
        };
        drives.iter().filter_map(target).collect()
    }

    fn backends(&self, _fs: &Filesystem, drive: &Drive, esp: Option<&str>) -> Vec<(Backend, Option<String>)> {
        if !self.free {
            return vec![(Backend::Ostree, None)];
        }
        let read = |_: &str| self.shared.clone().ok_or_else(|| "it cannot be read".to_string());
        super::free::backends_on(drive, esp, &read)
    }

    fn start(&self, settings: &str, net: Option<&str>) -> Result<Child, String> {
        self.started.lock().unwrap().push((settings.into(), net.map(String::from)));
        self.child()
    }

    fn cancel(&self) {
        *self.cancelled.lock().unwrap() = true;
    }

    fn stores(&self) -> bool {
        self.stores
    }

    fn store(&self, image: &str, dev: &str, live: bool) -> Result<Child, String> {
        self.saved.lock().unwrap().push((image.into(), dev.into(), live));
        self.child()
    }

    fn not_target(&self, drive: &Drive) -> Option<String> {
        if self.free && self.reasons { super::free::not_target(drive) } else { None }
    }

    fn room(&self, drive: &Drive) -> Option<super::Room> {
        if self.free { super::free::room_on(drive).ok() } else { None }
    }

    fn removes(&self) -> bool {
        self.free
    }

    fn remove(&self, drive: &str, n: u32, name: &str, esp: Option<&str>) -> Result<Child, String> {
        self.removed.lock().unwrap().push((drive.into(), n, name.into(), esp.map(String::from)));
        self.child()
    }

    fn damaged(&self, drive: &Drive) -> Option<String> {
        let damaged = self.damaged.lock().unwrap();
        damaged.as_ref().filter(|d| **d == drive.name).map(|_| "The copy at its end is damaged".to_string())
    }

    fn repair(&self, drive: &str) -> Result<Child, String> {
        self.repaired.lock().unwrap().push(drive.into());
        self.damaged.lock().unwrap().take();
        self.child()
    }

    fn updates_from(&self) -> Option<&str> {
        self.updates_from
    }

    fn update(&self, esp: &str, check: bool, net: Option<&str>) -> Result<Child, String> {
        self.updates.lock().unwrap().push((esp.into(), check, net.map(String::from)));
        let script = if check { &self.check } else { &self.script };
        let c = Command::new("sh").args(["-c", script]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
        c.map_err(|e| e.to_string())
    }
}

pub(crate) fn found(cat: Option<&str>) -> Found {
    Found {
        drives: vec![
            drive("nvme0n1", 2_000_398_934_016, false, "WD_BLACK SN850X", &[]),
            drive("sda", 32_017_047_552, true, "SanDisk 3.2Gen1", &[("ps5boot", "", "vfat"), ("", "ps5root", "ext4")]),
            drive("sdb", 64_023_257_088, true, "", &[("STORE", "", "exfat")]),
            drive("sdc", 128_043_712_512, true, "Samsung T7", &[("", "Basic data", "ntfs")]),
            drive("vda", 8 << 30, false, "", &[]),
        ],
        running: vec!["sdc".into()],
        home: vec!["/dev/sdc1".into()],
        layouts: vec![stored("sdb", &d('a'), Some(&catalog_json('b'))), stored("sdb", &d('e'), None)],
        catalog: cat.map(|c| Ok(c.as_bytes().to_vec())),
        esp: None,
    }
}

#[test]
fn drives_as_shown() {
    let f = found(None);
    let i = StandIn::default();
    let shown = targets(&f, &i);
    let lines: Vec<(String, String)> = shown.iter().map(|s| (model(s.drive), about(s))).collect();
    let want = [
        ("WD_BLACK SN850X (nvme0n1)", "M.2 SSD, 2.0 TB: blank"),
        ("SanDisk 3.2Gen1 (sda)", "USB drive, 32 GB: ps5boot, ps5root"),
        ("sdb", "USB drive, 64 GB: STORE. Not this one: it has an image store"),
        ("Samsung T7 (sdc)", "USB drive, 128 GB: Basic data. Not this one: psboot was started from it"),
    ];
    assert_eq!(lines, want.map(|(a, b)| (a.to_string(), b.to_string())));
    // psboot runs from sda, which the platform installs to as well.
    let f = Found { running: vec!["sda".into()], ..found(None) };
    assert_eq!(targets(&f, &i)[1].out, None);
    assert_eq!(
        (size(999_999_999), size(1_500_000_000), size(512 << 20)),
        ("1000 MB".into(), "2 GB".into(), "537 MB".into())
    );
    let mut whole = drive("sdd", 1 << 30, true, "", &[]);
    (whole.fs, whole.label) = ("vfat".into(), "CARD".into());
    assert_eq!(contents(&whole), "CARD");
    whole.table = Table::Mbr;
    whole.fs.clear();
    assert_eq!(contents(&whole), "no partitions");
    assert_eq!(contents(&drive("sde", 1, false, "", &[("", "", "")])), "partition 1");
}

fn image(name: &str) -> Image {
    Image {
        name: name.into(),
        image: format!("{O}{name}:stable"),
        tag: "stable".into(),
        stored: vec![],
        offline: false,
    }
}

#[test]
fn the_settings_for_each_choice() {
    let usb = Target {
        drive: "sda".into(),
        settings: "target=usb\ndrive=sda\ndrive_size=32017047552\n".into(),
        ..Default::default()
    };
    let rt = runtime();
    let text = settings_text(&image("bazzite"), &usb, &settings::BTRFS, Backend::Composefs, Some(&rt)).unwrap();
    assert_eq!(
        text,
        format!(
            "image={O}bazzite:stable\nfilesystem=btrfs\nbackend=composefs\nruntime={rt}\ntarget=usb\ndrive=sda\n\
             drive_size=32017047552\n"
        )
    );
    assert_eq!(settings::drive(&text), Ok(Some(("sda", 32017047552))));
    let m2 = Target { settings: "target=m2\n\ndrive=nvme0n1\ndrive_size=2000398934016".into(), ..Default::default() };
    // No catalog came: the installer's own runtime, or a store's.
    let text = settings_text(&image("bluefin"), &m2, &settings::EXT4, Backend::Ostree, None).unwrap();
    assert!(
        text.ends_with("filesystem=ext4\nbackend=ostree\ntarget=m2\ndrive=nvme0n1\ndrive_size=2000398934016\n"),
        "{text}"
    );
    // What the installer would refuse is refused here.
    let bad = Target { settings: "drive=/dev/sda\n".into(), ..Default::default() };
    assert_eq!(
        settings_text(&image("x"), &bad, &settings::EXT4, Backend::Ostree, None),
        Err("drive /dev/sda: a disk's name, as sda".into())
    );
    let bare = Target { settings: "usb\n".into(), ..Default::default() };
    assert!(settings_text(&image("x"), &bare, &settings::EXT4, Backend::Ostree, None).is_err());
    let mut broken = image("x");
    broken.image = "a\nb".into();
    assert!(settings_text(&broken, &usb, &settings::EXT4, Backend::Ostree, None).is_err());
    assert!(settings_text(&image("x"), &usb, &settings::EXT4, Backend::Ostree, Some("a\nb")).is_err());
}

/// Keys pressed: each screen's answer in turn, and what the screens showed.
#[derive(Default)]
pub(crate) struct Keys {
    pub answers: VecDeque<Option<usize>>,
    pub seen: Vec<String>,
    /// Watching the install: Cancel first, then until it ends.
    pub cancel: bool,
    pub stop: bool,
    /// Watching it: Log first, then until it ends; what it did then.
    pub log: bool,
    pub now: Option<Now>,
}

impl Keys {
    pub fn new(answers: &[Option<usize>]) -> Keys {
        Keys { answers: answers.iter().copied().collect(), ..Default::default() }
    }

    /// Each of `want` in the screens, in that order.
    pub fn saw(&self, want: &[&str]) {
        let seen = self.seen.join("\n");
        let mut at = 0;
        for w in want {
            at += seen[at..].find(w).unwrap_or_else(|| panic!("no {w:?} after {at} in\n{seen}"));
        }
    }
}

impl Screens for Keys {
    fn choose(&mut self, head: &str, items: &[Line], default: usize) -> Option<usize> {
        let lines: Vec<String> =
            items.iter().map(|l| format!("{} | {}{}", l.title, l.sub, if l.off { " (grey)" } else { "" })).collect();
        self.seen.push(format!("{head} [{default}]: {}", lines.join("; ")));
        self.answers.pop_front().unwrap_or(None)
    }

    fn tell(&mut self, label: &str, note: &str) {
        self.seen.push(format!("tell {label}: {note}"));
    }

    fn show(&mut self, head: &str, text: &str) {
        self.seen.push(format!("show {head}: {text}"));
    }

    fn busy(&mut self, text: &str) {
        self.seen.push(format!("busy {text}"));
    }

    fn watch(&mut self, head: &str, stop: &str, log: &Log) -> Watch {
        if std::mem::take(&mut self.log) {
            while log.lines.lock().unwrap().len() < 2 {
                std::thread::sleep(Duration::from_millis(10));
            }
            return Watch::Log;
        }
        if std::mem::take(&mut self.cancel) {
            self.seen.push(format!("watch {head}: {stop}"));
            return Watch::Cancel;
        }
        while !log.ended() {
            std::thread::sleep(Duration::from_millis(10));
        }
        self.seen.push(format!("watch {head}: {}", log.last(2).join(" / ")));
        self.now = Some(log.now());
        Watch::Ended
    }

    fn confirm(&mut self, label: &str, _note: &str) -> bool {
        self.seen.push(format!("confirm {label}"));
        self.stop
    }
}

fn walk(keys: &[Option<usize>], i: &StandIn, f: Found) -> (Outcome, Keys) {
    walk_on(keys, i, vec![f])
}

/// `looks`: what the drives are found with, first, then after each store; a look without the catalog has none.
pub(crate) fn looks(looks: Vec<Found>) -> impl Fn(bool) -> Found {
    let n = Mutex::new(vec![]);
    let looks = Mutex::new(VecDeque::from(looks));
    move |catalog| {
        n.lock().unwrap().push(catalog);
        let mut f = looks.lock().unwrap().pop_front().expect("no more looks");
        if !catalog {
            f.catalog = None;
        }
        f
    }
}

fn walk_on(keys: &[Option<usize>], i: &StandIn, f: Vec<Found>) -> (Outcome, Keys) {
    let mut k = Keys::new(keys);
    let o = flow(&mut k, i, &looks(f), Some("eth0"));
    (o, k)
}

#[test]
fn an_install_from_the_screens() {
    let i = StandIn { script: "echo ps5-install: installing; echo ps5-install: done".into(), ..Default::default() };
    // bluefin from the network; the M.2 SSD; btrfs; Esc on the confirmation (Back), then the USB drive sda, ext4,
    // Erase; Boot it.
    let keys = [Some(1), Some(0), Some(1), None, Some(1), Some(0), Some(1), Some(0)];
    let (o, k) = walk(&keys, &i, found(Some(&catalog_json('b'))));
    assert_eq!(o, Outcome::Boot);
    let started = i.started.lock().unwrap();
    assert_eq!(started.len(), 1);
    assert_eq!(
        started[0],
        (
            format!(
                "image={O}bluefin:stable\nfilesystem=ext4\nbackend=ostree\nruntime={}\ntarget=usb\ndrive=sda\n\
                 drive_size=32017047552\n",
                runtime()
            ),
            Some("eth0".into())
        )
    );
    let seen = k.seen.join("\n");
    let want = [
        "busy Looking for images",
        "Image [0]: bazzite | stable, stored on sdb; bluefin | stable, from the network",
        "Install bluefin on [0]: WD_BLACK SN850X (nvme0n1) | M.2 SSD, 2.0 TB: blank; SanDisk 3.2Gen1 (sda) | USB drive, 32 GB: ps5boot, ps5root",
        "File system [0]: ext4 | Default; btrfs | ; xfs | ",
        "Erase WD_BLACK SN850X (nvme0n1)? [0]: Back | ; Erase the M.2 SSD WD_BLACK SN850X (nvme0n1), 2.0 TB | It is blank. Then bluefin is installed.",
        "Install bluefin on [0]",
        "Erase SanDisk 3.2Gen1 (sda)? [0]: Back | ; Erase the USB drive SanDisk 3.2Gen1 (sda), 32 GB | All of it goes: ps5boot, ps5root. Then bluefin is installed.",
        "watch Installing bluefin on SanDisk 3.2Gen1 (sda): ps5-install: installing / ps5-install: done",
        "Installed [0]: Boot it | From the menu's entries; Restart | ",
    ];
    let mut at = 0;
    for w in want {
        at += seen[at..].find(w).unwrap_or_else(|| panic!("no {w:?} after {at} in\n{seen}"));
    }
    // The image's line says where it is from; the store's drive is no target.
    assert!(seen.contains("bazzite | stable, stored on sdb"), "{seen}");
    assert!(!seen.contains("(sdb) |") && !seen.contains("\nsdb |"), "{seen}");
}

#[test]
fn a_stored_image_cancelled_and_failed() {
    let i = StandIn {
        script: "echo ps5-install: partitioning; sleep 0.2; echo ps5-install: cancelled >&2; exit 1".into(),
        ..Default::default()
    };
    // No network: bazzite from the store, its runtime there too; the SSD; xfs; Erase. Cancel, which is agreed to.
    let keys = [Some(0), Some(0), Some(2), Some(1)];
    let mut k = Keys { answers: keys.into_iter().collect(), cancel: true, stop: true, ..Default::default() };
    let o = flow(&mut k, &i, &|_| found(None), None);
    // The menu reads the drives again: the installer may have changed their partitions.
    assert_eq!(o, Outcome::Failed);
    assert!(*i.cancelled.lock().unwrap());
    let started = i.started.lock().unwrap();
    assert_eq!(started[0].1, None);
    assert!(started[0].0.starts_with(&format!("image={O}bazzite:stable\nfilesystem=xfs\n")), "{}", started[0].0);
    let seen = k.seen.join("\n");
    assert!(seen.contains("Image [0]: bazzite | stable, stored on sdb\n"), "{seen}");
    assert!(seen.contains("confirm Stop the install?"), "{seen}");
    assert!(
        seen.ends_with(
            "show The install failed: ps5-install: partitioning\nps5-install: cancelled\nthe installer ended: exit status: \
             1\n\nThe whole log: /tmp/psboot-install.log (c, then cat /tmp/psboot-install.log)"
        ),
        "{seen}"
    );
}

#[test]
fn nothing_to_install() {
    let i = StandIn::default();
    let none = Found { layouts: vec![], ..found(None) };
    let (o, k) = walk(&[], &i, none);
    assert_eq!(o, Outcome::Nothing);
    assert_eq!(
        k.seen.last().unwrap(),
        "tell No image to install: No network, and no image stored on a drive here. Connect to a network, or store one on a USB drive."
    );
    // A catalog that cannot be had is as none.
    let failed = Found { layouts: vec![], catalog: Some(Err("no plugin takes it".into())), ..found(None) };
    let (_, k) = walk(&[], &i, failed);
    assert!(k.seen.last().unwrap().starts_with("tell No image to install: None from the catalog"));
    // Only drives it may not erase: said so, then the images again; Esc there.
    let few = Found { drives: found(None).drives[2..].to_vec(), ..found(None) };
    let (o, k) = walk(&[Some(0)], &i, few);
    assert_eq!(o, Outcome::Nothing);
    assert!(
        k.seen.iter().any(|s| s == "tell No drive to install to: Samsung T7 (sdc): psboot was started from it"),
        "{:?}",
        k.seen
    );
    assert!(i.started.lock().unwrap().is_empty());
}

#[test]
fn downloaded_to_a_usb_drive() {
    let i = StandIn { script: "echo ps5-install: stored".into(), stores: true, ..Default::default() };
    let cat = catalog_json('b');
    let mut after = found(Some(&cat));
    after.layouts.push(stored("sdb", &d('b'), Some(&cat)));
    // bluefin, from the network; Download; sdb's STORE; Back on the confirmation; STORE again, Save. The list again,
    // bluefin stored now; Esc.
    let keys = [Some(1), Some(1), Some(1), None, Some(1), Some(1), None];
    let (o, k) = walk_on(&keys, &i, vec![found(Some(&cat)), after]);
    assert_eq!(o, Outcome::Nothing);
    assert!(i.started.lock().unwrap().is_empty());
    assert_eq!(*i.saved.lock().unwrap(), [(format!("{O}bluefin:stable"), "/dev/sdb1".into(), false)]);
    k.saw(&[
        "Image [0]: bazzite | stable, stored on sdb; bluefin | stable, from the network",
        "bluefin [0]: Install | On a drive this erases; Download to a USB drive | Saved in psboot/images/ on it",
        // sda's ext4 is not offered, nor sdc's NTFS.
        "Save bluefin on [0]: ps5boot on SanDisk 3.2Gen1 (sda) | FAT, 0 MB; STORE on sdb | exFAT, 0 MB; it has an image store\n",
        "Save on STORE on sdb? [0]: Back | ; Save bluefin | bluefin is saved in psboot/images/ on STORE on sdb; nothing else on it changes.",
        "Save bluefin on [0]",
        "watch Saving bluefin on STORE on sdb: ps5-install: stored",
        "busy Looking for images",
        "Image [0]: bazzite | stable, stored on sdb; bluefin | stable, stored on sdb",
    ]);
    // Without a store command, the image goes to the drives at once.
    let i = StandIn::default();
    let (_, k) = walk(&[Some(1)], &i, found(Some(&cat)));
    k.saw(&["Image [0]", "Install bluefin on [0]"]);
    assert!(!k.seen.join("\n").contains("Download"));
}

#[test]
fn where_images_are_saved() {
    let i = StandIn { stores: true, ..Default::default() };
    let mut f = found(None);
    let mut card =
        drive("sdd", 16 << 30, true, "Card", &[("EFI", "", "vfat"), ("", "", "exfat"), ("ROOT", "", "ext4")]);
    card.parts[0].kind = gpt::ESP.to_uppercase();
    card.parts[1].size = 15 << 30;
    let mut whole = drive("sde", 8_000_000_000, true, "", &[]);
    (whole.fs, whole.label) = ("vfat".into(), "CAM".into());
    f.drives.extend([card, whole]);
    let parts = store_parts(&f, &i);
    let got: Vec<(String, &str, String)> =
        parts.iter().map(|p| (part_title(p), p.dev.as_str(), part_about(&f, p))).collect();
    let want = [
        ("ps5boot on SanDisk 3.2Gen1 (sda)", "/dev/sda1", "FAT, 0 MB"),
        ("STORE on sdb", "/dev/sdb1", "exFAT, 0 MB; it has an image store"),
        ("exfat on Card (sdd)", "/dev/sdd2", "exFAT, 16 GB"),
        ("CAM on sde", "/dev/sde", "FAT, 8 GB"),
    ];
    assert_eq!(got, want.map(|(a, b, c)| (a.to_string(), b, c.to_string())));
    // The partition psboot was started from: said why, and none other left, said so.
    let f = Found { home: vec!["/dev/sdb1".into()], drives: found(None).drives[2..4].to_vec(), ..found(None) };
    assert_eq!(store_parts(&f, &i)[0].out, Some("psboot was started from it"));
    let mut k = Keys::default();
    assert_eq!(download(&mut k, &i, &f, "x", "x", false), None);
    assert_eq!(k.seen, ["tell No USB drive to save on: STORE on sdb: psboot was started from it"]);
    assert!(i.saved.lock().unwrap().is_empty());
}

#[test]
fn a_download_cancelled_or_failing() {
    let cat = catalog_json('b');
    for (cancel, script, last) in [
        (
            true,
            "echo ps5-install: layer 1; sleep 0.2; echo ps5-install: cancelled >&2; exit 1",
            "ps5-install: cancelled",
        ),
        (false, "echo 'ps5-install: STORE has 10 MiB free, 900 MiB are needed' >&2; exit 1", "900 MiB are needed"),
    ] {
        let i = StandIn { script: script.into(), stores: true, ..Default::default() };
        let mut k = Keys { cancel, stop: true, ..Keys::new(&[Some(1), Some(1), Some(1), Some(1), None]) };
        let o = flow(&mut k, &i, &looks(vec![found(Some(&cat))]), None);
        assert_eq!(o, Outcome::Nothing);
        assert_eq!(*i.cancelled.lock().unwrap(), cancel);
        let seen = k.seen.join("\n");
        assert_eq!(seen.contains("confirm Stop the download?"), cancel, "{seen}");
        assert!(seen.contains("show The download failed: "), "{seen}");
        assert!(seen.contains(&format!("{last}\nthe installer ended: exit status: 1\n\nThe whole log: ")), "{seen}");
    }
}

#[cfg(feature = "live")]
mod try_linux {
    use super::*;
    use crate::live::{Offer, Try, flow, offers};
    use psboot_images::live::Description;

    fn ready(mut l: Layout, image: &str, digest: &str) -> Layout {
        l.live = Some(Description {
            image: image.into(),
            digest: digest.into(),
            kernel: "6.9".into(),
            squashfs: vec!["root.0.squashfs".into()],
            ..Description::default()
        });
        l
    }

    /// The flow's screens with the keys, and the images it booted.
    fn walk(keys: &[Option<usize>], i: Option<&StandIn>, f: Vec<Found>) -> (Keys, Vec<String>) {
        let mut k = Keys::new(keys);
        let mut booted = vec![];
        let mut boot = |t: &Try| {
            booted.push(format!("{} from {}", t.live.image, t.layout.dev));
            "no kexec here".to_string()
        };
        flow(&mut k, i.map(|i| i as &dyn Installer), &looks(f), &mut boot);
        (k, booted)
    }

    #[test]
    fn ready_ones_only_without_a_store_command() {
        let cat = catalog_json('b');
        let mut f = found(Some(&cat));
        f.layouts[0] = ready(f.layouts[0].clone(), &format!("{O}bazzite:stable"), &d('a'));
        let (k, booted) = walk(&[Some(0), None], None, vec![f]);
        assert_eq!(booted, [format!("{O}bazzite:stable from /dev/sdb1")]);
        assert_eq!(
            k.seen,
            [
                "busy Looking for images",
                "Try Linux… [0]: Try bazzite | stable, on sdb",
                "tell Cannot try bazzite: no kexec here",
                "Try Linux… [0]: Try bazzite | stable, on sdb",
            ]
        );
        let (k, _) = walk(&[], None, vec![found(Some(&cat))]);
        assert_eq!(
            k.seen.last().unwrap(),
            "tell No image to try: No image stored on a drive here has live files: its installer's store --live makes them."
        );
        // An installer without a store command is as none.
        let i = StandIn::default();
        assert!(offers(&found(Some(&cat)), Some(&i).filter(|i| i.stores()).map(|i| i as &dyn Installer)).is_empty());
    }

    #[test]
    fn made_ready_then_tried() {
        let i = StandIn { script: "echo ps5-install: live files made".into(), stores: true, ..Default::default() };
        let cat = catalog_json('b');
        let mut after = found(None);
        after.layouts[0] = ready(after.layouts[0].clone(), &format!("{O}bazzite:stable"), &d('a'));
        // bazzite stored on sdb without live files: made ready, on Back first; then booted, which fails here; Esc.
        let keys = [Some(0), None, Some(0), Some(1), None];
        let (k, booted) = walk(&keys, Some(&i), vec![found(Some(&cat)), after]);
        assert_eq!(*i.saved.lock().unwrap(), [(format!("{O}bazzite:stable"), "/dev/sdb1".into(), true)]);
        assert_eq!(booted, [format!("{O}bazzite:stable from /dev/sdb1")]);
        k.saw(&[
            "Try Linux… [0]: Make bazzite ready to try | stable, stored on sdb; its live files are made there; \
             Download and try bluefin | stable, from the network; saved on a USB drive",
            "Save on STORE on sdb? [0]: Back | ; Make bazzite ready to try | bazzite's live files are saved in \
             psboot/images/ on STORE on sdb; nothing else on it changes.",
            "Try Linux… [0]: Make bazzite",
            "Save on STORE on sdb?",
            "watch Making bazzite ready to try on STORE on sdb: ps5-install: live files made",
            "busy Looking for images",
            "tell Cannot try bazzite: no kexec here",
            "Try Linux… [0]: Try bazzite | stable, on sdb; Download and try bluefin",
        ]);
    }

    #[test]
    fn downloaded_then_tried() {
        let i = StandIn { script: "echo ps5-install: stored".into(), stores: true, ..Default::default() };
        let cat = catalog_json('b');
        let mut after = found(None);
        after.layouts.push(ready(stored("sda", &d('b'), Some(&cat)), &format!("{O}bluefin:stable"), &d('b')));
        // Download and try bluefin, on sda's FAT partition.
        let (k, booted) = walk(&[Some(1), Some(0), Some(1), None], Some(&i), vec![found(Some(&cat)), after]);
        assert_eq!(*i.saved.lock().unwrap(), [(format!("{O}bluefin:stable"), "/dev/sda1".into(), true)]);
        assert_eq!(booted, [format!("{O}bluefin:stable from /dev/sda1")]);
        k.saw(&[
            "Save bluefin on [0]: ps5boot on SanDisk 3.2Gen1 (sda) | FAT, 0 MB; STORE on sdb",
            "Save on ps5boot on SanDisk 3.2Gen1 (sda)?",
            "watch Saving bluefin on ps5boot on SanDisk 3.2Gen1 (sda): ps5-install: stored",
            "tell Cannot try bluefin: no kexec here",
        ]);
        // Without the network: what is stored only.
        let (k, _) = walk(&[None], Some(&i), vec![found(None)]);
        assert_eq!(
            k.seen[1],
            "Try Linux… [0]: Make bazzite ready to try | stable, stored on sdb; its live files are made there"
        );
    }

    #[test]
    fn a_store_that_fails_boots_nothing() {
        let i =
            StandIn { script: "echo 'ps5-install: no room' >&2; exit 1".into(), stores: true, ..Default::default() };
        let cat = catalog_json('b');
        let (k, booted) = walk(&[Some(1), Some(1), Some(1), None], Some(&i), vec![found(Some(&cat))]);
        assert!(booted.is_empty());
        k.saw(&["show The download failed: ps5-install: no room", "Try Linux… [0]"]);
        // Cancelled.
        let i = StandIn { script: "sleep 0.2; exit 1".into(), stores: true, ..Default::default() };
        let mut k = Keys { cancel: true, stop: true, ..Keys::new(&[Some(0), Some(1), None]) };
        let mut boot = |_: &Try| -> String { panic!("nothing to boot") };
        flow(&mut k, Some(&i), &looks(vec![found(Some(&cat))]), &mut boot);
        assert!(*i.cancelled.lock().unwrap());
        k.saw(&["watch Making bazzite ready to try on STORE on sdb: Stop the download", "confirm Stop the download?"]);
        // A store on the partition psboot was started from is not made ready there.
        let f = Found { home: vec!["/dev/sdb1".into()], ..found(None) };
        assert!(!offers(&f, Some(&i)).iter().any(|o| matches!(o, Offer::Make { .. })));
    }
}

#[test]
fn locked_down_none_of_it() {
    assert!(offered(Place::Advanced, true, true));
    assert!(!offered(Place::Advanced, true, false));
    assert!(!offered(Place::Advanced, false, true));
    assert!(!offered(Place::Entries, true, true));
    #[cfg(feature = "live")]
    {
        assert!(crate::live::offered(Place::Advanced, true, true));
        assert!(!crate::live::offered(Place::Advanced, false, true));
        assert!(!crate::live::offered(Place::Advanced, true, false));
    }
}

const MIB: u64 = 1 << 20;

/// A drive with a GPT, 512-byte sectors: (first MiB, MiB after the last, type, GPT name) of each partition.
fn gpt_drive(name: &str, size: u64, usb: bool, parts: &[(u64, u64, &str, &str)]) -> Drive {
    let parts = parts
        .iter()
        .enumerate()
        .map(|(i, (from, to, kind, name))| Partition {
            n: i as u32 + 1,
            start: from * MIB,
            size: (to - from) * MIB,
            kind: kind.to_string(),
            name: name.to_string(),
            ..Default::default()
        })
        .collect();
    let usable = (34 * 512, size - 33 * 512);
    let table = Table::Gpt;
    Drive { name: name.into(), size, sector: 512, usb, table, usable, slots: 128, parts, ..Default::default() }
}

/// A Mac's SSD as the Asahi installer leaves it, 296 GiB free between its ESP and its recovery; a PC's disk with
/// 156 GiB free after its partitions; a USB drive with less than the least offered; a blank one.
fn free_drives() -> Vec<Drive> {
    use psboot_blk::free::{APFS, APPLE_ISC, APPLE_RECOVERY};
    let gib = 1u64 << 30;
    vec![
        gpt_drive(
            "nvme0n1",
            500 * gib,
            false,
            &[
                (1, 513, APPLE_ISC, "iBootSystemContainer"),
                (513, 200_000, APFS, "Container"),
                (200_000, 202_560, APFS, "Container"),
                (202_560, 203_060, gpt::ESP, "EFI"),
                (500 * 1024 - 5 * 1024, 500 * 1024 - 1, APPLE_RECOVERY, "RecoveryOSContainer"),
            ],
        ),
        gpt_drive("sda", 256 * gib, false, &[(1, 513, gpt::ESP, "esp"), (513, 100 * 1024, gpt::LINUX_DATA, "home")]),
        gpt_drive("sdb", 32 * gib, true, &[(1, 22 * 1024, gpt::LINUX_DATA, "data")]),
        drive("sdc", 64 * gib, true, "", &[]),
    ]
}

#[test]
fn free_space_where_it_can_be_used() {
    let drives = free_drives();
    let t = free::targets(&drives);
    let settings = |d: &str, b: u64| format!("target=free\ndrive={d}\ndrive_size={b}\n");
    let target =
        |d: &str, b: u64| Target { drive: d.into(), what: "Drive".into(), settings: settings(d, b), running: true };
    assert_eq!(t, [target("nvme0n1", 500 << 30), target("sda", 256 << 30)]);
    let mac = free::room_on(&drives[0]).unwrap();
    assert_eq!((mac.slot, mac.before, mac.after), (5, Some(4), Some(5)));
    assert_eq!(free::renumbered(&drives[0], 5, true), "Partition 5 (Apple recovery) becomes partition 6. ");
    assert_eq!(free::renumbered(&drives[1], 3, true), "");
    assert!(free::room_on(&drives[2]).unwrap().bytes(512) < free::MIN);
    // The slots the table has: none left.
    let full = Drive { slots: 2, ..drives[1].clone() };
    assert_eq!(free::room_on(&full).unwrap_err(), "all 2 slots of its table are used");
    let f = Found { drives: free_drives(), running: vec!["sda".into()], ..Found::default() };
    let i = StandIn { free: true, ..Default::default() };
    // psboot was started from it: free space is free all the same.
    let shown = targets(&f, &i);
    assert_eq!(shown.iter().map(|s| s.out.clone()).collect::<Vec<_>>(), [None, None]);
    assert_eq!(
        about(&shown[0]),
        "Drive, 537 GB: 319 GB free between partition 4 (EFI system) and partition 5 (Apple recovery)"
    );
    assert_eq!(about(&shown[1]), "Drive, 275 GB: 168 GB free after partition 2 (Linux)");
    let free = shown[1].room.unwrap().bytes(512);
    assert_eq!(free, (256 * 1024 - 100 * 1024 - 1) * MIB);
    let sizes: Vec<(String, String, Option<u64>)> = free::sizes(free);
    let got: Vec<(&str, &str, Option<u64>)> = sizes.iter().map(|(a, b, g)| (a.as_str(), b.as_str(), *g)).collect();
    assert_eq!(
        got,
        [
            ("All of it", "168 GB", None),
            ("Half of it", "83 GB", Some(77)),
            ("34 GB", "", Some(32)),
            ("69 GB", "", Some(64)),
            ("137 GB", "", Some(128))
        ]
    );
    assert_eq!(free::sizes(20 << 30).len(), 1);
    // Labels: the image's name, another where a partition has it.
    let mut d = free_drives();
    assert_eq!(free::label("Bluefin DX", &d), "bluefindx");
    assert_eq!(free::label("…", &d), "linux");
    d[1].parts[1].name = "psboot:bluefindx".into();
    d[1].parts[0].label = "bluefindx-2".into();
    assert_eq!(free::label("Bluefin DX", &d), "bluefindx-3");
    assert_eq!(free::label("a-very-long-name", &d), "a-very-long");
    assert_eq!(free::label("almalinux-base", &d), "almalinux");
    assert_eq!(free::label("averyverylongname", &d), "averyverylon");
    assert_eq!(free::label("-_-_-_-_-_-_-_", &d), "-_-_-_-_-_-_");
    d[1].parts[1].name = "psboot:a-very-long".into();
    assert_eq!(free::label("a-very-long-name", &d), "a-very-2");
    assert_eq!(free::settings("image=x\n".into(), "a", Some(64), None), Ok("image=x\nlabel=a\nsize_gib=64\n".into()));
    assert!(free::settings(String::new(), "a b", None, None).is_err());
    let esp = Some("/dev/nvme0n1p4");
    assert_eq!(free::settings(String::new(), "a", None, esp), Ok("label=a\nesp=/dev/nvme0n1p4\n".into()));
    assert!(free::settings(String::new(), "a", None, Some("nvme0n1p4")).is_err());
}

#[test]
fn an_install_in_free_space() {
    let i = StandIn { script: "echo psboot-install: done".into(), free: true, ..Default::default() };
    let f = Found { drives: free_drives(), catalog: Some(Ok(catalog_json('b').into_bytes())), ..Found::default() };
    // bluefin; sda; Esc on the sizes, sda again, 64 GiB; ext4; ostree; Back on the confirmation, then sda, all of
    // it, xfs, composefs (grey: said why), ostree, install; Boot it.
    let keys = [
        Some(1),
        Some(1),
        None,
        Some(1),
        Some(3),
        Some(0),
        Some(0),
        Some(0),
        Some(1),
        Some(0),
        Some(2),
        Some(1),
        Some(0),
        Some(1),
        Some(0),
    ];
    let (o, k) = walk(&keys, &i, f);
    assert_eq!(o, Outcome::Boot);
    k.saw(&[
        "Install bluefin on [0]: nvme0n1 | Drive, 537 GB: 319 GB free between partition 4 (EFI system) and \
         partition 5 (Apple recovery); sda | Drive, 275 GB: 168 GB free after partition 2 (Linux)",
        "Size of the new partition [0]: All of it | 168 GB; Half of it | 83 GB; 34 GB | ; 69 GB | ; 137 GB | ",
        "Install bluefin on [0]",
        "Size of the new partition",
        "File system [0]",
        "bootc backend [0]: ostree | Default; composefs | psboot does not know the partition it was started from \
         (grey)",
        "Install on sda? [0]: Back | ; Install bluefin in free space | A new partition of 69 GB on sda, in the free \
         space after partition 2 (Linux). Nothing on the drive is erased. Then bluefin is installed.",
        "tell No composefs here: psboot does not know the partition it was started from",
        "Install on sda? [0]: Back | ; Install bluefin in free space | A new partition of 168 GB on sda",
        "watch Installing bluefin on sda: psboot-install: done",
    ]);
    let started = i.started.lock().unwrap();
    assert_eq!(
        started[..],
        [(
            format!(
                "image={O}bluefin:stable\nfilesystem=xfs\nbackend=ostree\nruntime={}\ntarget=free\ndrive=sda\n\
                 drive_size=274877906944\nlabel=bluefin\n",
                runtime()
            ),
            Some("eth0".into())
        )]
    );
}

/// A drive whose partition table a cut write left with a damaged copy: said in its line; picked, the repair is
/// offered and, once done, the install goes on. Back leaves it as it is.
#[test]
fn a_damaged_partition_table_is_repaired_first() {
    let damaged = Mutex::new(Some("sda".to_string()));
    let i = StandIn { script: "echo psboot-install: done".into(), free: true, damaged, ..Default::default() };
    let f = Found { drives: free_drives(), catalog: Some(Ok(catalog_json('b').into_bytes())), ..Found::default() };
    // bluefin; sda, Back on the repair; sda, repaired; all of it; ext4; ostree; install; Boot it.
    let keys = [Some(1), Some(1), Some(0), Some(1), Some(1), Some(0), Some(0), Some(0), Some(1), Some(0)];
    let (o, k) = walk(&keys, &i, f);
    assert_eq!(o, Outcome::Boot);
    assert_eq!(*i.repaired.lock().unwrap(), ["sda"]);
    k.saw(&[
        "sda | Drive, 275 GB: 168 GB free after partition 2 (Linux). Its partition table is repaired first",
        "Repair sda first? [0]: Back | ; Repair the partition table | The copy at its end is damaged: a write of it \
         was cut short. The damaged copy is written again from the whole one.",
        "Install bluefin on [0]",
        "Repair sda first? [0]",
        "watch Repairing the partition table of sda: psboot-install: done",
        "Size of the new partition [0]",
        "watch Installing bluefin on sda: psboot-install: done",
    ]);
}

/// On a Mac: the confirmation says between which partitions it goes and which number changes.
#[test]
fn an_install_on_a_mac() {
    let i = StandIn { script: "echo psboot-install: done".into(), free: true, ..Default::default() };
    let f = Found { drives: free_drives(), catalog: Some(Ok(catalog_json('b').into_bytes())), ..Found::default() };
    // bluefin; the Mac's SSD; 64 GiB; ext4; ostree; install.
    let (o, k) = walk(&[Some(1), Some(0), Some(3), Some(0), Some(0), Some(1), Some(0)], &i, f);
    assert_eq!(o, Outcome::Boot);
    k.saw(&[
        "Install on nvme0n1? [0]: Back | ; Install bluefin in free space | A new partition of 69 GB on nvme0n1, in \
         the free space between partition 4 (EFI system) and partition 5 (Apple recovery). Partition 5 (Apple \
         recovery) becomes partition 6. Nothing on the drive is erased. Then bluefin is installed.",
    ]);
}

/// composefs in free space: offered where psboot's ESP can take its boot files, which go there.
#[test]
fn composefs_beside_psboot() {
    let esp = Some("/dev/nvme0n1p4");
    let mut drives = free_drives();
    drives[0].parts[3].fs = "vfat".into();
    let why = |d: &Drive, esp: Option<&str>, s: SharedEsp| free::backends_on(d, esp, &|_| Ok(s.clone())).remove(1).1;
    let ok = SharedEsp::default();
    assert_eq!(why(&drives[0], esp, ok.clone()), None);
    assert_eq!(why(&drives[1], esp, ok.clone()).unwrap(), "psboot's ESP is on another drive");
    assert_eq!(why(&drives[0], Some("/dev/nvme0n1p3"), ok.clone()).unwrap(), "psboot's partition is not an ESP");
    let full = SharedEsp { entries: true, ..ok.clone() };
    assert!(why(&drives[0], esp, full).unwrap().ends_with("one composefs system per ESP"));
    let mut fat_less = free_drives();
    fat_less[0].parts[3].fs = "apfs".into();
    assert_eq!(why(&fat_less[0], esp, ok.clone()).unwrap(), "psboot's ESP is not FAT");

    let i = StandIn { script: "echo psboot-install: done".into(), free: true, shared: Some(ok), ..Default::default() };
    let catalog = Some(Ok(catalog_json('b').into_bytes()));
    let f = Found { drives, catalog, esp: esp.map(String::from), ..Found::default() };
    // bluefin; the Mac's SSD; all of it; ext4; composefs; install.
    let (o, k) = walk(&[Some(1), Some(0), Some(0), Some(0), Some(1), Some(1), Some(0)], &i, f);
    assert_eq!(o, Outcome::Boot);
    k.saw(&[
        "bootc backend [0]: ostree | Default; composefs | ",
        "Then bluefin is installed. Its boot entries and kernels go on psboot's ESP, /dev/nvme0n1p4, beside \
         psboot's files.",
    ]);
    let started = i.started.lock().unwrap();
    assert!(started[0].0.contains("backend=composefs\n"), "{}", started[0].0);
    assert!(started[0].0.ends_with("label=bluefin\nesp=/dev/nvme0n1p4\n"), "{}", started[0].0);
}

/// psboot-install itself, as a Mac's psboot has it: the backend is asked for whatever the file system, composefs
/// grey with why where psboot's ESP cannot take it (none of these ESPs is read).
#[test]
fn a_macs_installer_asks_for_the_backend() {
    let i = free::Free { list: "ps5", update: Some("https://asahi.psboot.dev/esp") };
    let mut not_fat = free_drives();
    not_fat[0].parts[3].fs = "apfs".into();
    for (esp, drives, why) in [
        (None, free_drives(), "psboot does not know the partition it was started from"),
        (Some("/dev/nvme0n1p4"), not_fat, "psboot's ESP is not FAT"),
        (Some("/dev/sda1"), free_drives(), "psboot's ESP is on another drive"),
    ] {
        for (n, fs) in FILESYSTEMS.iter().enumerate() {
            let catalog = Some(Ok(catalog_json('b').into_bytes()));
            let f = Found { drives: drives.clone(), catalog, esp: esp.map(String::from), ..Found::default() };
            // bluefin, installed; the Mac's SSD; all of it; the file system; Esc back to the images, Esc.
            let mut k = Keys::new(&[Some(1), Some(0), Some(0), Some(0), Some(n), None, None, None, None]);
            assert_eq!(flow(&mut k, &i, &looks(vec![f]), Some("eth0")), Outcome::Nothing);
            k.saw(&[
                "File system [0]: ext4 | Default; btrfs | ; xfs | ",
                &format!("bootc backend [0]: ostree | Default; composefs | {why} (grey)"),
            ]);
            assert!(k.seen.iter().any(|l| l.starts_with("bootc backend")), "{}: {:?}", fs.name, k.seen);
        }
    }
}

#[test]
fn removed_from_the_menu() {
    let i = StandIn { script: "echo psboot-install: deleted".into(), free: true, ..Default::default() };
    let mut d = free_drives();
    let fedora =
        Partition { n: 5, start: 203_060 * MIB, size: 64 << 30, name: "psboot:fedora".into(), ..Default::default() };
    let blue = Partition {
        n: 6,
        start: 300_000 * MIB,
        size: 32 << 30,
        name: "psboot:bluefin".into(),
        label: "blue".into(),
        ..Default::default()
    };
    d[0].parts[4].n = 7;
    d[0].parts.insert(4, blue);
    d[0].parts.insert(4, fedora);
    let look = |drives: Vec<Drive>| looks(vec![Found { drives, ..Found::default() }]);
    let system = |_: &Drive, p: &Partition| (p.n == 5).then(|| "Fedora Linux 42 (ostree:0)".to_string());
    // The first, not the table's last: Back on the confirmation, Back on the second, then deleted.
    let mut k = Keys::new(&[Some(0), None, Some(0), Some(1), Some(0), Some(0), Some(1), Some(1)]);
    let none = |_: &Drive, _: &Partition| vec![];
    assert_eq!(free::remove_flow(&mut k, &i, &look(d.clone()), &system, &none), Outcome::Boot);
    assert_eq!(*i.removed.lock().unwrap(), [("nvme0n1".to_string(), 5, "psboot:fedora".to_string(), None)]);
    k.saw(&[
        "busy Looking for systems",
        "Remove [0]: fedora on nvme0n1 | Partition 5 of nvme0n1, 69 GB, Fedora Linux 42 (ostree:0); blue on nvme0n1 \
         | Partition 6 of nvme0n1, 34 GB\n",
        "Remove fedora on nvme0n1? [0]: Back | ; Delete partition 5 of nvme0n1 | Partition 5 of nvme0n1, 69 GB, \
         Fedora Linux 42 (ostree:0). All on it is deleted. Partitions 6 to 7 become partitions 5 to 6. Nothing else \
         on the drive changes.",
        "Remove [0]",
        "Remove fedora on nvme0n1? [0]",
        "Delete partition 5 of nvme0n1 for good? [0]: Back | ; Delete it | This cannot be undone.",
        "Remove [0]",
        "Remove fedora on nvme0n1? [0]",
        "Delete partition 5 of nvme0n1 for good? [0]",
        "watch Removing fedora on nvme0n1: psboot-install: deleted",
    ]);
    // A damaged copy of the drive's partition table: repaired first, once agreed to.
    *i.damaged.lock().unwrap() = Some("nvme0n1".into());
    let mut k = Keys::new(&[Some(0), Some(0), Some(0), Some(1), Some(0), None]);
    assert_eq!(free::remove_flow(&mut k, &i, &look(d.clone()), &system, &none), Outcome::Nothing);
    k.saw(&["Remove [0]", "Repair nvme0n1 first? [0]", "Remove [0]", "Repair nvme0n1 first? [0]", "watch Repairing"]);
    k.saw(&["watch Repairing", "Remove fedora on nvme0n1? [0]"]);
    assert_eq!((i.repaired.lock().unwrap().len(), i.removed.lock().unwrap().len()), (1, 1));
    // One that fails: the drives are read again.
    let failing = StandIn { script: "exit 1".into(), free: true, ..Default::default() };
    let mut k = Keys::new(&[Some(0), Some(1), Some(1)]);
    assert_eq!(free::remove_flow(&mut k, &failing, &look(d.clone()), &system, &none), Outcome::Failed);
    // None: said so.
    let mut k = Keys::default();
    free::remove_flow(&mut k, &i, &look(free_drives()), &system, &none);
    assert_eq!(k.seen[1], "tell Nothing to remove: No partition here was made by Install Linux… in free space.");
    assert_eq!(i.removed.lock().unwrap().len(), 1);
    // A composefs system: its entries on psboot's ESP, which go too, and which name it.
    let esp = Some("/dev/nvme0n1p4".to_string());
    let look = |drives: Vec<Drive>| looks(vec![Found { drives, esp: esp.clone(), ..Found::default() }]);
    let on_esp = |_: &Drive, p: &Partition| match p.n {
        5 => vec!["Fedora Linux 43 (composefs)".to_string(), "Fedora Linux 42 (composefs)".to_string()],
        _ => vec![],
    };
    let unread = |_: &Drive, _: &Partition| None;
    let mut k = Keys::new(&[Some(0), Some(1), Some(1)]);
    assert_eq!(free::remove_flow(&mut k, &i, &look(d.clone()), &unread, &on_esp), Outcome::Boot);
    k.saw(&[
        "Remove [0]: fedora on nvme0n1 | Partition 5 of nvme0n1, 69 GB, Fedora Linux 43 (composefs); blue",
        "Delete partition 5 of nvme0n1 | Partition 5 of nvme0n1, 69 GB, Fedora Linux 43 (composefs). All on it is \
         deleted. Its 2 boot entries on psboot's ESP go too, with the kernels only they name. Partitions 6 to 7",
    ]);
    let removed = i.removed.lock().unwrap();
    assert_eq!(removed[1], ("nvme0n1".to_string(), 5, "psboot:fedora".to_string(), esp.clone()));
}

#[test]
fn the_menus_items_of_an_installer() {
    let mut i = StandIn::default();
    assert_eq!(shown(&i), [Item::Install]);
    i.updates_from = Some("asahi.psboot.dev");
    assert_eq!(shown(&i), [Item::Install, Item::Update]);
    i.free = true;
    assert_eq!(shown(&i), [Item::Install, Item::Remove, Item::Update]);
    assert_eq!(
        update_note(&i, "0.1.0+20261214050521-g78a93b37ae51"),
        "Its new files from asahi.psboot.dev. This is psboot 0.1.0+20261214050521-g78a93b37ae51"
    );
}

#[test]
fn psboot_updated_from_the_menu() {
    let check = "echo psboot-install: network on eth0; echo now 0.1.0+old EFI/BOOT/BOOTAA64.EFI; \
                 echo changed 41000000 EFI/BOOT/BOOTAA64.EFI; echo new ? m1n1/boot.bin; echo download 41000000";
    let i = StandIn {
        updates_from: Some("asahi.psboot.dev"),
        check: check.into(),
        script: "echo psboot-install: replaced EFI/BOOT/BOOTAA64.EFI; \
                 echo version 0.1.0+old 0.1.0+new EFI/BOOT/BOOTAA64.EFI"
            .into(),
        ..Default::default()
    };
    let esp = Some("/dev/nvme0n1p4");
    // Back on the confirmation: checked only.
    let mut k = Keys::new(&[Some(0)]);
    assert_eq!(update::flow(&mut k, &i, esp, Some("eth0"), "0.1.0+old"), Outcome::Nothing);
    assert_eq!(*i.updates.lock().unwrap(), [("/dev/nvme0n1p4".to_string(), true, Some("eth0".to_string()))]);
    // Agreed to, then Restart.
    let mut k = Keys::new(&[Some(1), Some(0)]);
    assert_eq!(update::flow(&mut k, &i, esp, None, "0.1.0+old"), Outcome::Restart);
    assert_eq!(
        i.updates.lock().unwrap()[1..],
        [("/dev/nvme0n1p4".into(), true, None), ("/dev/nvme0n1p4".into(), false, None)]
    );
    k.saw(&[
        "watch Looking for an update from asahi.psboot.dev: new ? m1n1/boot.bin / download 41000000",
        "Update psboot? [0]: Back | ; Update psboot from asahi.psboot.dev | Changed: EFI/BOOT/BOOTAA64.EFI. New: \
         m1n1/boot.bin. 41 MB or more to download. Written on /dev/nvme0n1p4; nothing else on it changes. This is \
         psboot 0.1.0+old, the one on /dev/nvme0n1p4.",
        "watch Updating psboot on /dev/nvme0n1p4: ",
        "psboot was updated: restart to use it [0]: Restart | To start psboot 0.1.0+new; this is 0.1.0+old; Later",
    ]);
    // Later.
    let mut k = Keys::new(&[Some(1), Some(1)]);
    assert_eq!(update::flow(&mut k, &i, esp, None, "0.1.0+old"), Outcome::Nothing);
    // Up to date; a failed check; no partition known.
    let same =
        StandIn { updates_from: Some("h"), check: "echo now 0.1.0 EFI/BOOT/BOOTAA64.EFI".into(), ..Default::default() };
    let mut k = Keys::default();
    assert_eq!(update::flow(&mut k, &same, esp, None, "0.1.0"), Outcome::Nothing);
    k.saw(&[
        "tell psboot is up to date: Its files on /dev/nvme0n1p4 are those h has. This is psboot 0.1.0, the one on \
         /dev/nvme0n1p4.",
    ]);
    // Up to date, but the psboot running is not the one on the ESP: an update not restarted into yet.
    let mut k = Keys::default();
    update::flow(&mut k, &same, esp, None, "0.0.9");
    k.saw(&[
        "tell psboot is up to date: Its files on /dev/nvme0n1p4 are those h has. This is psboot 0.0.9; the one on \
         /dev/nvme0n1p4 is 0.1.0. Restart to start it.",
    ]);
    // A psboot without .psbver on the ESP: the running one's alone.
    let unknown = StandIn { updates_from: Some("h"), check: "true".into(), ..Default::default() };
    let mut k = Keys::default();
    update::flow(&mut k, &unknown, esp, None, "0.1.0");
    k.saw(&["tell psboot is up to date: Its files on /dev/nvme0n1p4 are those h has. This is psboot 0.1.0."]);
    let failed = StandIn {
        updates_from: Some("h"),
        check: "echo psboot-install: no network; exit 1".into(),
        ..Default::default()
    };
    let mut k = Keys::default();
    assert_eq!(update::flow(&mut k, &failed, esp, None, "0.1.0"), Outcome::Nothing);
    k.saw(&["show The check failed: psboot-install: no network\nthe installer ended: exit status: 1"]);
    let mut k = Keys::default();
    assert_eq!(update::flow(&mut k, &failed, None, None, "0.1.0"), Outcome::Nothing);
    assert_eq!(
        k.seen,
        ["tell Cannot update psboot: psboot does not know the partition it was started from: no stub or loader said."]
    );
    assert!(failed.updates.lock().unwrap().len() == 1);
}

#[test]
fn what_the_update_says() {
    let lines: Vec<String> =
        ["psboot-install: x", "now 1 a", "now 2 b", "changed 5 EFI/a b", "new ? c", "download 5", "same x"]
            .iter()
            .map(|l| l.to_string())
            .collect();
    let f = update::found(&lines);
    assert_eq!(f.now.as_deref(), Some("1"));
    assert_eq!(f.files, [("changed".into(), Some(5), "EFI/a b".into()), ("new".into(), None, "c".into())]);
    assert_eq!(f.download, 5);
    assert_eq!(update::versions(&["version - 2 x".to_string()]), Some(("-".into(), "2".into())));
    assert_eq!(update::versions(&lines), None);
}

/// What it does and how far, on the screen; its progress not in the log.
#[test]
fn steps_and_progress() {
    let log = Log::default();
    let lines = [
        "psboot-install: getting the installer runtime x",
        "psboot-install: step: Downloading the installer",
        "psboot-install: progress: 41.6% 5 of 12 MB · 1.2 MB/s",
        "method: making an ext4 file system on /dev/nvme0n1p5",
        "psboot-install: step: Downloading the image",
        "psboot-install: progress: 3 MB",
    ];
    let logged: Vec<bool> = lines.iter().map(|l| log.add(l)).collect();
    assert_eq!(logged, [true, true, false, true, true, false]);
    assert_eq!(log.now(), Now { step: "Downloading the image".into(), percent: None, detail: "3 MB".into() });
    assert_eq!(log.last(9), [lines[0], lines[1], lines[3], lines[4]]);
    log.add("psboot-install: progress: 7% 1 of 12 MB");
    log.add("psboot-install: step: Writing the boot files");
    assert_eq!(log.now(), Now { step: "Writing the boot files".into(), ..Now::default() });
    // Before it says: what the screen starts with.
    let i =
        StandIn { script: "echo x: step: Writing; echo x: progress: 50%; echo x: done".into(), ..Default::default() };
    let mut k = Keys { log: true, ..Default::default() };
    assert!(run_child(&mut k, &i, i.child().unwrap(), "Saving", Doing::Store));
    k.saw(&["show Saving: the log so far: x: step: Writing\nx: done", "watch Saving: x: step: Writing / x: done"]);
    assert_eq!(k.now, Some(Now { step: "Writing".into(), percent: Some(50.0), detail: String::new() }));
    assert_eq!(Doing::Store.first(), "Getting ready");
}

/// A process the child leaves behind with its pipes does not keep the screen up; bytes that are no UTF-8 are read.
#[test]
fn ends_when_the_child_does() {
    let script = "printf 'x: \\377 said\\n'; sleep 20 & echo x: done";
    let i = StandIn { script: script.into(), ..Default::default() };
    let mut k = Keys::default();
    let start = std::time::Instant::now();
    assert!(run_child(&mut k, &i, i.child().unwrap(), "Saving", Doing::Store));
    assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
    k.saw(&["watch Saving: x: \u{fffd} said / x: done"]);
}

/// Before a shutdown: a running child is asked to stop and waited for; one that does not end in time is said so.
#[test]
fn stopped_and_waited_for() {
    let child = |script: &str| StandIn { script: script.into(), ..Default::default() }.child().unwrap();
    let asked = std::sync::atomic::AtomicUsize::new(0);
    let ask = || {
        asked.fetch_add(1, Ordering::SeqCst);
    };
    let log = Arc::new(Log::default());
    follow(child("sleep 0.3"), log.clone(), "install");
    assert!(stop_with(Duration::from_secs(30), &ask));
    assert!(
        log.ended() || {
            std::thread::sleep(READERS * 2);
            log.ended()
        }
    );
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    follow(child("sleep 3"), Arc::new(Log::default()), "install");
    assert!(!stop_with(Duration::from_millis(100), &ask));
}

/// psboot-install's own screens: Install says that nothing is erased, and the drives it cannot use are listed
/// grey after the others, each with why.
#[test]
fn drives_left_out_say_why() {
    let i = StandIn { free: true, reasons: true, stores: true, ..Default::default() };
    let f = Found { drives: free_drives(), catalog: Some(Ok(catalog_json('b').into_bytes())), ..Found::default() };
    // bluefin; Install; the blank USB drive, which is told why not; Esc to the images, Esc.
    let (o, k) = walk(&[Some(1), Some(0), Some(3), None, None], &i, f);
    assert_eq!(o, Outcome::Nothing);
    k.saw(&[
        "bluefin [0]: Install | In a drive's free space: nothing on it is erased; Download to a USB drive",
        "Install bluefin on [0]: nvme0n1 | Drive, 537 GB",
        "; sdb | USB, 34 GB: data. Not this one: 11 GB free where a partition can go, and one takes 17 GB at least \
         (grey); sdc | USB, 69 GB: blank. Not this one: it has no partition table: Install Linux… adds a partition \
         to a GPT and makes none (grey)",
        "tell Not on sdc: it has no partition table: Install Linux… adds a partition to a GPT and makes none",
    ]);
    // An installer that erases says so.
    let erases = StandIn { stores: true, ..Default::default() };
    let (_, k) = walk(&[Some(1), None, None], &erases, found(Some(&catalog_json('b'))));
    k.saw(&["bluefin [0]: Install | On a drive this erases; Download to a USB drive"]);
}
