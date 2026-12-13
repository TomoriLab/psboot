use super::*;
use psboot_blk::drives::{Partition, Table};
use std::collections::VecDeque;
use std::process::{Command, Stdio};

fn d(c: char) -> String {
    format!("sha256:{}", c.to_string().repeat(64))
}

const O: &str = "ghcr.io/o/ps5-";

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

/// A platform: the NVMe disk is its "M.2 SSD", USB drives its "USB drive"; sda, where psboot runs from, it installs
/// to as well.
#[derive(Default)]
struct StandIn {
    started: Mutex<Vec<(String, Option<String>)>>,
    cancelled: Mutex<bool>,
    /// The stand-in's shell script.
    script: String,
}

impl Installer for StandIn {
    fn list(&self) -> &'static str {
        "ps5"
    }

    fn store_how(&self) -> &'static str {
        "store one on a USB drive"
    }

    fn targets(&self, drives: &[Drive]) -> Vec<Target> {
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

    fn backends(&self) -> Vec<Backend> {
        vec![Backend::Ostree]
    }

    fn start(&self, settings: &str, net: Option<&str>) -> Result<Child, String> {
        self.started.lock().unwrap().push((settings.into(), net.map(String::from)));
        let c = Command::new("sh").args(["-c", &self.script]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
        c.map_err(|e| e.to_string())
    }

    fn cancel(&self) {
        *self.cancelled.lock().unwrap() = true;
    }
}

fn found(cat: Option<&str>) -> Found {
    Found {
        drives: vec![
            drive("nvme0n1", 2_000_398_934_016, false, "WD_BLACK SN850X", &[]),
            drive("sda", 32_017_047_552, true, "SanDisk 3.2Gen1", &[("ps5boot", "", "vfat"), ("", "ps5root", "ext4")]),
            drive("sdb", 64_023_257_088, true, "", &[("STORE", "", "exfat")]),
            drive("sdc", 128_043_712_512, true, "Samsung T7", &[("", "Basic data", "ntfs")]),
            drive("vda", 8 << 30, false, "", &[]),
        ],
        running: vec!["sdc".into()],
        layouts: vec![stored("sdb", &d('a'), Some(&catalog_json('b'))), stored("sdb", &d('e'), None)],
        catalog: cat.map(|c| Ok(c.as_bytes().to_vec())),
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
    let text = settings_text(&image("bazzite"), &usb, &settings::BTRFS, Backend::Composefs).unwrap();
    assert_eq!(
        text,
        format!(
            "image={O}bazzite:stable\nfilesystem=btrfs\nbackend=composefs\ntarget=usb\ndrive=sda\ndrive_size=32017047552\n"
        )
    );
    assert_eq!(settings::drive(&text), Ok(Some(("sda", 32017047552))));
    let m2 = Target { settings: "target=m2\n\ndrive=nvme0n1\ndrive_size=2000398934016".into(), ..Default::default() };
    let text = settings_text(&image("bluefin"), &m2, &settings::EXT4, Backend::Ostree).unwrap();
    assert!(
        text.ends_with("filesystem=ext4\nbackend=ostree\ntarget=m2\ndrive=nvme0n1\ndrive_size=2000398934016\n"),
        "{text}"
    );
    // What the installer would refuse is refused here.
    let bad = Target { settings: "drive=/dev/sda\n".into(), ..Default::default() };
    assert_eq!(
        settings_text(&image("x"), &bad, &settings::EXT4, Backend::Ostree),
        Err("drive /dev/sda: a disk's name, as sda".into())
    );
    let bare = Target { settings: "usb\n".into(), ..Default::default() };
    assert!(settings_text(&image("x"), &bare, &settings::EXT4, Backend::Ostree).is_err());
    let mut broken = image("x");
    broken.image = "a\nb".into();
    assert!(settings_text(&broken, &usb, &settings::EXT4, Backend::Ostree).is_err());
}

/// Keys pressed: each screen's answer in turn, and what the screens showed.
#[derive(Default)]
struct Keys {
    answers: VecDeque<Option<usize>>,
    seen: Vec<String>,
    /// Watching the install: Cancel first, then until it ends.
    cancel: bool,
    stop: bool,
}

impl Screens for Keys {
    fn choose(&mut self, head: &str, items: &[Line], default: usize) -> Option<usize> {
        let lines: Vec<String> = items.iter().map(|l| format!("{} | {}", l.title, l.sub)).collect();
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

    fn watch(&mut self, head: &str, log: &Log) -> Watch {
        if std::mem::take(&mut self.cancel) {
            self.seen.push(format!("watch {head}: cancel"));
            return Watch::Cancel;
        }
        while !log.ended() {
            std::thread::sleep(Duration::from_millis(10));
        }
        self.seen.push(format!("watch {head}: {}", log.last(2).join(" / ")));
        Watch::Ended
    }

    fn confirm(&mut self, label: &str, _note: &str) -> bool {
        self.seen.push(format!("confirm {label}"));
        self.stop
    }
}

fn walk(keys: &[Option<usize>], i: &StandIn, f: Found) -> (Outcome, Keys) {
    let mut k = Keys { answers: keys.iter().copied().collect(), ..Default::default() };
    let f = Mutex::new(Some(f));
    let o = flow(
        &mut k,
        i,
        &|list| {
            assert_eq!(list, "ps5");
            f.lock().unwrap().take().unwrap()
        },
        Some("eth0"),
    );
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
                "image={O}bluefin:stable\nfilesystem=ext4\nbackend=ostree\ntarget=usb\ndrive=sda\ndrive_size=32017047552\n"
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
    assert_eq!(o, Outcome::Nothing);
    assert!(*i.cancelled.lock().unwrap());
    let started = i.started.lock().unwrap();
    assert_eq!(started[0].1, None);
    assert!(started[0].0.starts_with(&format!("image={O}bazzite:stable\nfilesystem=xfs\n")), "{}", started[0].0);
    let seen = k.seen.join("\n");
    assert!(seen.contains("Image [0]: bazzite | stable, stored on sdb\n"), "{seen}");
    assert!(seen.contains("confirm Stop the install?"), "{seen}");
    assert!(
        seen.ends_with("show The install failed: ps5-install: partitioning\nps5-install: cancelled\nthe installer ended: exit status: 1"),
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
