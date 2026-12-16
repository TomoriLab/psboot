//! The passphrases that opened volumes, handed on to an entry's initrd.
use super::crypto::Secret;
use psboot_core::cpio::{self, Entry};
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// A passphrase that opened a volume, with the volume's name and the device it is open as (its name in sysfs).
pub(super) struct Key {
    pub(super) name: String,
    pub(super) mapped: String,
    pub(super) pass: Secret,
}

pub(super) static KEYS: Mutex<Vec<Key>> = Mutex::new(vec![]);

/// The block device `name` and those it is on, through mapped devices' "slaves" in `sys`, down to the disks.
fn beneath(name: &str, sys: &Path) -> Vec<String> {
    let mut all = vec![name.to_string()];
    let mut at = 0;
    // A device mapper stack is a few deep; the bound is for a sysfs that is not one.
    while at < all.len() && all.len() < 64 {
        let under = fs::read_dir(sys.join(&all[at]).join("slaves")).into_iter().flatten().flatten();
        all.extend(under.map(|e| e.file_name().to_string_lossy().into_owned()));
        at += 1;
    }
    all
}

/// Whether the volume open as `mapped` holds the file system on `dev`: it is that device, or one `dev` is on.
fn holds(mapped: &str, dev: &str, sys: &Path) -> bool {
    beneath(dev, sys).iter().any(|n| n == mapped)
}

/// The initrd with the passphrases of the volumes that hold the file system on `dev` (the entry's root) added as
/// /etc/cryptsetup-keys.d/<name>.key, where systemd-cryptsetup looks before it asks; the same when there are none.
/// An entry from elsewhere (another file system on the disk, another disk, the network) gets none.
pub fn with_keys(initrd: &Path, dev: &Path) -> io::Result<PathBuf> {
    let sys = Path::new("/sys/class/block");
    let on = fs::canonicalize(dev).ok().and_then(|d| Some(d.file_name()?.to_string_lossy().into_owned()));
    let Some(on) = on else { return Ok(initrd.into()) };
    let keys = KEYS.lock().unwrap();
    let keys: Vec<_> = keys.iter().filter(|k| holds(&k.mapped, &on, sys)).collect();
    if keys.is_empty() {
        return Ok(initrd.into());
    }
    let names: Vec<String> = keys.iter().map(|k| format!("etc/cryptsetup-keys.d/{}.key", k.name)).collect();
    let dirs = [Entry::new("etc", cpio::DIR | 0o755, &[]), Entry::new("etc/cryptsetup-keys.d", cpio::DIR | 0o700, &[])];
    let files = names.iter().zip(&keys).map(|(n, k)| Entry::new(n, cpio::FILE | 0o400, &k.pass));
    let archive = Secret(cpio::write(dirs.into_iter().chain(files))?);
    // A file of psboot's alone: one there before, a link say, is replaced.
    let out = PathBuf::from("/tmp/psboot-initrd");
    fs::create_dir_all("/tmp")?;
    let _ = fs::remove_file(&out);
    let mut o = File::options().write(true).create_new(true).mode(0o600).open(&out)?;
    let len = io::copy(&mut File::open(initrd)?, &mut o)?;
    // An archive starts at a multiple of 4.
    o.write_all(&[0; 3][..(len.next_multiple_of(4) - len) as usize])?;
    o.write_all(&archive)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::luks::wipe;

    /// LVM in LUKS on sda2, /boot on sda1: the passphrase goes to the roots in the volume only.
    #[test]
    fn a_passphrase_goes_to_its_volume_s_roots() {
        let sys = std::env::temp_dir().join(format!("psboot-luks-sys-{}", std::process::id()));
        for (dev, under) in [("dm-1", "dm-0"), ("dm-0", "sda2")] {
            fs::create_dir_all(sys.join(dev).join("slaves").join(under)).unwrap();
        }
        fs::create_dir_all(sys.join("sda1")).unwrap();
        assert_eq!(beneath("dm-1", &sys), ["dm-1", "dm-0", "sda2"]);
        assert!(holds("dm-0", "dm-1", &sys) && holds("dm-0", "dm-0", &sys));
        assert!(!holds("dm-0", "sda1", &sys) && !holds("dm-0", "sda2", &sys) && !holds("dm-0", "sdb1", &sys));
        fs::remove_dir_all(&sys).unwrap();
        let mut s = Secret::new(b"psboot test".to_vec());
        wipe(&mut s);
        assert!(s.iter().all(|&b| b == 0));
    }
}
