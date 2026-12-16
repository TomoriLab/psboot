//! What psboot does for the entry it boots in place of systemd-stub and systemd-boot's last steps, which a kexec
//! runs neither of: [`Stub::entry`] picks the [`Step`]s once, from what the entry is, and each runs at its point of
//! the boot.
use crate::{bli, log, measure};
use psboot_core::extras;
use std::fs;
use std::io::{self, Write as _};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// One of them, in the order they run.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Step {
    /// A UKI's addons ([`extras::addons`]): their kernel arguments at the end of its command line, their
    /// DeviceTree in place of its own.
    Addons,
    /// The SMBIOS OEM string's kernel arguments, at the end of a UKI's command line.
    SmbiosCmdline,
    /// A UKI's initrd as systemd-stub lays it out ([`beside`]), then the initrds a plugin added.
    Extras,
    /// The boot counted, the random seed of its boot partition used and replaced ([`bli::before_boot`]).
    Seed,
    /// What boots measured into the TPM once it is loaded ([`measure`]); an error refuses it.
    Measure,
}

const UKI: &[Step] = &[Step::Addons, Step::SmbiosCmdline, Step::Extras, Step::Seed, Step::Measure];
/// A plugin's: its boot is not counted, nor the random seed of a partition used.
#[cfg_attr(not(feature = "plugins"), allow(dead_code))]
const PLUGIN_UKI: &[Step] = &[Step::Addons, Step::SmbiosCmdline, Step::Extras, Step::Measure];
const ENTRY: &[Step] = &[Step::Seed, Step::Measure];
const OTHER: &[Step] = &[Step::Measure];

pub struct Stub {
    steps: &'static [Step],
    uki: Option<measure::Uki>,
    /// A signed UKI's own command line, locked down: psboot adds nothing to it, as systemd-stub.
    pub sealed: bool,
    /// The entry's own DeviceTree for its kernel.
    pub tree: Option<Vec<u8>>,
}

impl Stub {
    /// A disk's entry: a UKI (its file, the copy [`measure::staged`] made of it, its profile) gets what
    /// systemd-stub adds; else a Type #1 entry, or one edited.
    pub fn entry(uki: Option<(PathBuf, PathBuf, u32)>) -> Stub {
        let uki = uki.map(|(path, image, profile)| measure::Uki {
            path,
            image,
            profile,
            sets: vec![],
            addons: extras::Addons::default(),
            smbios: None,
            more: vec![],
        });
        Stub { steps: if uki.is_some() { UKI } else { ENTRY }, uki, sealed: false, tree: None }
    }

    /// A UKI a plugin handed over (its file, the copy [`measure::staged`] made of it), with initrds of its own
    /// for the end of the UKI's, copies [`measure::staged`] made too.
    #[cfg_attr(not(feature = "plugins"), allow(dead_code))]
    pub fn plugin(path: PathBuf, image: PathBuf, more: Vec<PathBuf>) -> Stub {
        let u = measure::Uki { more, ..Stub::entry(Some((path, image, 0))).uki.unwrap() };
        Stub { steps: PLUGIN_UKI, uki: Some(u), sealed: false, tree: None }
    }

    /// It boots a UKI, which locked down was checked whole.
    pub fn is_uki(&self) -> bool {
        self.uki.is_some()
    }

    /// A kernel typed or handed over by a plugin.
    #[cfg_attr(not(any(feature = "commands", feature = "plugins", feature = "live")), allow(dead_code))]
    pub fn other() -> Stub {
        Stub { steps: OTHER, uki: None, sealed: false, tree: None }
    }

    /// The entry's files are read: its initrd and options, as the steps change them.
    pub fn files(&mut self, mut initrd: PathBuf, mut options: Vec<String>) -> (PathBuf, Vec<String>) {
        let Some(u) = &mut self.uki else { return (initrd, options) };
        let words = |s: &String| s.split_whitespace().map(String::from).collect::<Vec<_>>();
        for s in self.steps {
            match s {
                Step::Addons => {
                    u.addons = extras::addons(&u.path, u.profile, psboot_core::chid::Machine::this(), &trusted);
                    options.extend(words(&u.addons.cmdline));
                    if !(cfg!(target_arch = "aarch64") && !crate::policy().locked) && !u.addons.trees.is_empty() {
                        log!(
                            "the addons' DeviceTrees are left out: only arm64 kernels take one, and not when locked down"
                        );
                        u.addons.trees.clear();
                    }
                    self.tree = u.addons.trees.last().cloned().or(self.tree.take());
                }
                Step::SmbiosCmdline => {
                    u.smbios = extras::smbios_cmdline();
                    options.extend(u.smbios.iter().flat_map(words));
                }
                Step::Extras => {
                    u.sets = extras::initrd(&u.path);
                    initrd = beside(u, initrd);
                }
                Step::Seed | Step::Measure => {}
            }
        }
        (initrd, options)
    }

    /// It is about to boot from root `dev` on /mnt, its entry in `file`: a kernel argument for it, naming the
    /// entry whose boot was counted; none for a sealed command line. A UKI counted is measured under its new name.
    pub fn before(&mut self, dev: &Path, file: &Path) -> Option<String> {
        if !self.steps.contains(&Step::Seed) {
            return None;
        }
        let id = |p: &Path| fs::metadata(p).ok().map(|m| (m.dev(), m.ino()));
        let entry = self.uki.as_mut().filter(|u| id(&u.path).is_some_and(|i| Some(i) == id(file)));
        let counted = bli::before_boot(dev, file, !self.sealed)?;
        if let Some(u) = entry {
            if u.image == u.path {
                u.image = counted.file.clone();
            }
            u.path = counted.file;
        }
        counted.arg
    }

    /// `kernel`, `initrd` and `cmdline` are loaded: an error refuses them.
    pub fn loaded(&self, kernel: &Path, initrd: &Path, cmdline: &str) -> io::Result<()> {
        match self.steps.contains(&Step::Measure) {
            true => measure::boot(kernel, initrd, cmdline, self.uki.as_ref()),
            false => Ok(()),
        }
    }
}

/// An addon as the firmware would load it for systemd-stub: under Secure Boot, only one a trusted key signed.
fn trusted(addon: &Path, b: &[u8]) -> bool {
    let refused = crate::policy()
        .locked
        .then(|| psboot_sig::pe::verify(b).and_then(|()| psboot_sig::sbat::verify(b)).err())
        .flatten();
    if let Some(e) = &refused {
        log!("Secure Boot refused {}: {e}", addon.display());
    }
    refused.is_none()
}

/// The UKI's `initrd` as systemd-stub lays it out: the addons' microcode before it, the last first; after it
/// what is beside the UKI, the sections of its own that go to /.extra, and the addons' initrds; then a plugin's.
fn beside(u: &measure::Uki, initrd: PathBuf) -> PathBuf {
    let embedded = extras::embedded(&u.image, u.profile);
    let front: Vec<&[u8]> = u.addons.ucode.iter().rev().map(Vec::as_slice).collect();
    let back = u.sets.iter().map(|(_, b)| b).chain([&embedded]).chain(&u.addons.initrds);
    let back: Vec<&[u8]> = back.map(Vec::as_slice).filter(|b| !b.is_empty()).collect();
    if front.is_empty() && back.is_empty() && u.more.is_empty() {
        return initrd;
    }
    let out = Path::new(psboot_core::SCRATCH).join("initrd-extras");
    match joined(&front, &initrd, &back, &u.more, &out) {
        Ok(()) => {
            if !(u.sets.is_empty() && u.addons.is_empty()) {
                log!("with what is beside {}: {}", u.path.display(), listed(u));
            }
            if initrd.starts_with(psboot_core::SCRATCH) {
                let _ = fs::remove_file(&initrd);
            }
            out
        }
        // Without its own initrds, a plugin's boot is no other.
        Err(e) if !u.more.is_empty() => {
            crate::failed_boot(format!("cannot add the initrds to {}: {e}", u.path.display()))
        }
        Err(e) => {
            log!("cannot add what is beside {} ({e}); booting without it", u.path.display());
            initrd
        }
    }
}

/// What [`beside`] found, for the log.
fn listed(u: &measure::Uki) -> String {
    let a = &u.addons;
    let found = [
        (!u.sets.is_empty(), "credentials or extensions"),
        (!a.cmdline.is_empty(), "addon kernel arguments"),
        (!a.trees.is_empty(), "an addon DeviceTree"),
        (!a.ucode.is_empty(), "addon microcode"),
        (!a.initrds.is_empty(), "addon initrds"),
    ];
    found.iter().filter(|f| f.0).map(|f| f.1).collect::<Vec<_>>().join(", ")
}

/// `front`, the file `initrd`, `back` and the files `more` as the file `out`, each at a multiple of 4, where the
/// kernel looks for the next archive. An error names its file.
fn joined(front: &[&[u8]], initrd: &Path, back: &[&[u8]], more: &[PathBuf], out: &Path) -> io::Result<()> {
    fn at(p: &Path) -> impl Fn(io::Error) -> io::Error + '_ {
        move |e| io::Error::new(e.kind(), format!("{}: {e}", p.display()))
    }
    // A plugin's UKI is split elsewhere: nothing made the directory yet.
    fs::create_dir_all(out.parent().unwrap_or(Path::new("/"))).map_err(at(out))?;
    let mut f = fs::File::create(out).map_err(at(out))?;
    let mut put = |r: &mut dyn io::Read| -> io::Result<()> {
        let n = io::copy(r, &mut f)?;
        f.write_all(&[0; 3][..(n.next_multiple_of(4) - n) as usize])
    };
    let open = |p: &Path| psboot_core::open_file(p, 0).map_err(at(p));
    front.iter().try_for_each(|&(mut b)| put(&mut b)).map_err(at(out))?;
    put(&mut open(initrd)?).map_err(at(out))?;
    back.iter().try_for_each(|&(mut b)| put(&mut b)).map_err(at(out))?;
    more.iter().try_for_each(|m| put(&mut open(m)?).map_err(at(out)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initrd_laid_out() {
        let d = std::env::temp_dir().join(format!("psboot-stub-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("initrd"), b"INITRD").unwrap();
        fs::write(d.join("plugin"), b"PLUGIN").unwrap();
        let more = [d.join("plugin"), d.join("plugin")];
        joined(&[b"U2", b"U1"], &d.join("initrd"), &[b"CRED5", b"MORE"], &more, &d.join("out")).unwrap();
        assert_eq!(fs::read(d.join("out")).unwrap(), b"U2\0\0U1\0\0INITRD\0\0CRED5\0\0\0MOREPLUGIN\0\0PLUGIN\0\0");
        let none = joined(&[], &d.join("none"), &[], &[], &d.join("out")).unwrap_err();
        assert!(none.to_string().starts_with(&format!("{}: ", d.join("none").display())));
        assert!(joined(&[], &d.join("initrd"), &[], &[d.join("none")], &d.join("out")).is_err());
        // Its directory made.
        joined(&[], &d.join("initrd"), &[], &[], &d.join("new/out")).unwrap();
        assert_eq!(fs::read(d.join("new/out")).unwrap(), b"INITRD\0\0");
        fs::remove_dir_all(d).unwrap();
    }
}
