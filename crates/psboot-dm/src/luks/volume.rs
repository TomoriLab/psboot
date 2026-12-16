//! A LUKS volume's header, read from its device, and opening the volume.
use super::crypto::{Hash, Secret, material, wipe};
use super::keys::{KEYS, Key};
use super::keyslots::unlock2;
use super::{CSUM, JSON_MAX, KEY, MAGIC, MAGIC2, ROUNDS, SECONDARY_AT, bad, hex, within, word};
use crate::dm;
use psboot_blk::root::{Disks, Sysfs};
use psboot_json::Json;
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

pub struct Volume {
    pub dev: PathBuf,
    pub uuid: String,
    pub label: String,
    hdr: Vec<u8>,
    pub(super) json: Option<Json>,
}

fn text(b: &[u8]) -> String {
    let s = String::from_utf8_lossy(b.split(|&c| c == 0).next().unwrap_or_default());
    s.trim().chars().filter(|c| !c.is_control()).collect()
}

pub(super) fn be(b: &[u8], at: usize, n: usize) -> u64 {
    b[at..at + n].iter().fold(0, |a, &x| a << 8 | x as u64)
}

/// The LUKS2 header cryptsetup would use: of the two whose checksums match, the later one.
pub(super) fn luks2(f: &File) -> Option<(Vec<u8>, Json)> {
    let first = luks2_at(f, 0, MAGIC);
    let second = match &first {
        Some((h, _)) => luks2_at(f, be(h, 8, 8), MAGIC2),
        None => SECONDARY_AT.iter().find_map(|&at| luks2_at(f, at, MAGIC2)),
    };
    let mut both: Vec<_> = [first, second].into_iter().flatten().collect();
    both.sort_by_key(|(h, _)| std::cmp::Reverse(be(h, 16, 8)));
    both.into_iter().find_map(|(h, j)| Some((h, Json::parse(&j)?)))
}

/// The LUKS2 header at `at`, its binary part and its JSON, if its checksum matches.
fn luks2_at(f: &File, at: u64, magic: &[u8]) -> Option<(Vec<u8>, String)> {
    let mut hdr = vec![0u8; 4096];
    f.read_exact_at(&mut hdr, at).ok()?;
    if &hdr[..6] != magic || be(&hdr, 6, 2) != 2 || be(&hdr, 256, 8) != at {
        return None;
    }
    let size = be(&hdr, 8, 8) as usize;
    let mut j = vec![0u8; size.checked_sub(4096).filter(|&n| n < JSON_MAX)?];
    f.read_exact_at(&mut j, at + 4096).ok()?;
    let mut zeroed = hdr.clone();
    zeroed[CSUM].fill(0);
    let sum = Hash::named(&text(&hdr[72..104])).ok()?.digest(&[&zeroed, &j]);
    (hdr[CSUM][..sum.len()] == sum[..]).then(|| (hdr, text(&j)))
}

impl Volume {
    pub fn read(dev: &Path) -> Option<Volume> {
        let f = File::open(dev).ok()?;
        let mut hdr = vec![0u8; 4096];
        f.read_exact_at(&mut hdr, 0).ok()?;
        if &hdr[..6] != MAGIC {
            return None;
        }
        let (hdr, json, label) = match be(&hdr, 6, 2) {
            1 => (hdr, None, String::new()),
            2 => {
                let (hdr, json) = luks2(&f)?;
                let label = text(&hdr[24..72]);
                (hdr, Some(json), label)
            }
            _ => return None,
        };
        let uuid = text(&hdr[168..208]);
        word(&uuid).then(|| Volume { dev: dev.into(), uuid, label, hdr, json })
    }

    /// The name systemd-cryptsetup gives it from rd.luks.uuid=.
    pub fn name(&self) -> String {
        format!("luks-{}", self.uuid)
    }

    pub fn is_open(&self) -> bool {
        psboot_core::disk::mapped(&self.name()).is_some()
    }

    /// The volume key and the dm-crypt table, or None for a wrong passphrase.
    fn unlock(&self, pass: &[u8]) -> io::Result<Option<dm::Target>> {
        let f = File::open(&self.dev)?;
        let sectors = dm::sectors(&self.dev)?;
        match &self.json {
            None => self.unlock1(&f, pass, sectors),
            Some(j) => unlock2(j, &f, pass, sectors, &self.dev),
        }
    }

    pub(super) fn unlock1(&self, f: &File, pass: &[u8], sectors: u64) -> io::Result<Option<dm::Target>> {
        let h = &self.hdr;
        let cipher = format!("{}-{}", text(&h[8..40]), text(&h[40..72]));
        let hash = Hash::named(&text(&h[72..104]))?;
        let (payload, len) = (be(h, 104, 4), within(be(h, 108, 4), KEY, "key size")? as usize);
        let rounds = |v: u64| within(v, 1..=ROUNDS, "iterations").map(|v| v as u32);
        let size = sectors.checked_sub(payload).filter(|_| word(&cipher)).ok_or_else(|| bad("payload or cipher"))?;
        for s in h[208..208 + 8 * 48].chunks_exact(48) {
            if be(s, 0, 4) != 0x00ac_71f3 {
                continue;
            }
            let mut k = Secret(vec![0u8; len]);
            hash.pbkdf2(pass, &s[8..40], rounds(be(s, 4, 4))?, &mut k);
            let mk = material(f, be(s, 40, 4) * 512, &k, &cipher, len, be(s, 44, 4), hash)?;
            let mut d = [0u8; 20];
            hash.pbkdf2(&mk, &h[132..164], rounds(be(h, 164, 4))?, &mut d);
            if d == h[112..132] {
                let params = format!("{cipher} {} 0 {} {payload}", hex(&mk), self.dev.display());
                return Ok(Some(dm::Target { start: 0, len: size, kind: "crypt", params }));
            }
        }
        Ok(None)
    }

    /// Opens it read-only; false for a wrong passphrase.
    pub fn open(&self, pass: &[u8]) -> io::Result<bool> {
        // Another with an open one's UUID (a copy, a fake) would pass for it, and its passphrase go to that disk.
        if self.is_open() {
            return Err(io::Error::other(format!("a volume with the UUID {} is open already", self.uuid)));
        }
        let Some(mut t) = self.unlock(pass)? else { return Ok(false) };
        let made = dm::create(&self.name(), std::slice::from_ref(&t));
        // Its key in hex.
        wipe(&mut std::mem::take(&mut t.params).into_bytes());
        let dev = made?;
        psboot_core::log!("{} is open as {}", self.dev.display(), dev.display());
        let mapped = dev.file_name().unwrap_or_default().to_string_lossy().into_owned();
        KEYS.lock().unwrap().push(Key { name: self.name(), mapped, pass: Secret(pass.to_vec()) });
        Ok(true)
    }
}

/// Every LUKS volume not open yet.
pub fn locked() -> Vec<Volume> {
    let all: Vec<Volume> = Sysfs.devices().iter().filter_map(|d| Volume::read(d)).filter(|v| !v.is_open()).collect();
    // Two with one UUID: one has a copy of the other's header, and its passphrase would open either.
    let twice: Vec<String> =
        all.iter().filter(|v| all.iter().filter(|o| o.uuid == v.uuid).count() > 1).map(|v| v.uuid.clone()).collect();
    all.into_iter().filter(|v| !twice.contains(&v.uuid)).collect()
}
