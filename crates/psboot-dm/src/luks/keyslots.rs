//! A LUKS2 header's key slots, digests and segments, read from its JSON.
use super::crypto::{Hash, Secret, material};
use super::{KEY, MEMORY, ROUNDS, WORK, bad, hex, within, word};
use crate::dm;
use base64ct::{Base64, Encoding};
use psboot_json::Json;
use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::ops::RangeInclusive;
use std::path::Path;

/// The whole numbers below this are exact in a JSON number, which psboot-json has as a float.
const EXACT: f64 = (1u64 << 53) as f64;

/// A whole number: a JSON one below EXACT, or one in a string, as LUKS2 writes those of 64 bits.
fn num(v: &Json) -> Option<u64> {
    match v {
        Json::Num(n) if n.fract() == 0.0 && (0.0..EXACT).contains(n) => Some(*n as u64),
        Json::Str(s) => s.parse().ok(),
        _ => None,
    }
}

/// A number at `v`, within `r`.
fn number(v: Option<&Json>, what: &str, r: RangeInclusive<u64>) -> io::Result<u64> {
    within(v.and_then(num).ok_or_else(|| bad(what))?, r, what)
}

/// One that may not be there; one that is there and no number is an error, with nothing put in its place.
fn given(v: Option<&Json>, what: &str) -> io::Result<Option<u64>> {
    v.map(|v| num(v).ok_or_else(|| bad(what))).transpose()
}

fn b64(v: Option<&str>) -> io::Result<Vec<u8>> {
    Base64::decode_vec(v.unwrap_or_default()).map_err(|_| bad("base64"))
}

pub(super) fn unlock2(j: &Json, f: &File, pass: &[u8], sectors: u64, dev: &Path) -> io::Result<Option<dm::Target>> {
    let slots = j.obj("keyslots").ok_or_else(|| bad("keyslots"))?;
    // A keyslot that cannot be tried (its Argon2 wants more memory than there is) is passed over for the next.
    let mut failed = None;
    // LUKS2 has 32 at most.
    for (id, s) in order(slots).into_iter().take(32) {
        if s.str("type") != Some("luks2") {
            continue;
        }
        let Some(digest) = j
            .obj("digests")
            .and_then(|d| d.values().find(|d| d.list("keyslots").iter().any(|k| k.as_str() == Some(id.as_str()))))
        else {
            continue;
        };
        let mk = match keyslot(s, f, pass) {
            Ok(mk) => mk,
            Err(e) => {
                failed.get_or_insert(io::Error::other(format!("keyslot {id}: {e}")));
                continue;
            }
        };
        if is_key(digest, &mk)? {
            return segment(j, digest, &mk, sectors, dev).map(Some);
        }
    }
    failed.map_or(Ok(None), Err)
}

/// The keyslots as cryptsetup tries them: priority 2 (prefer) before 1 (normal, the default), each by number (in
/// cryptsetup the header's order, mostly that); 0 (ignore) only when asked for by number, as psboot never is.
fn order(slots: &BTreeMap<String, Json>) -> Vec<(&String, &Json)> {
    let mut o: Vec<_> = slots.iter().filter(|(_, s)| s.num("priority") != Some(0.0)).collect();
    o.sort_by_key(|(id, s)| (s.num("priority") != Some(2.0), id.parse::<u64>().unwrap_or(u64::MAX)));
    o
}

/// What the keyslot `s` holds, decrypted with `pass`: the volume key if that is its passphrase.
fn keyslot(s: &Json, f: &File, pass: &[u8]) -> io::Result<Secret> {
    let part = |k: &str| s.get(k).unwrap_or(&Json::Null);
    let (area, af) = (part("area"), part("af"));
    let k = kdf(part("kdf"), pass, number(area.get("key_size"), "area key_size", KEY)? as usize)?;
    let len = number(s.get("key_size"), "key_size", KEY)? as usize;
    let stripes = af.get("stripes").and_then(num).ok_or_else(|| bad("stripes"))?;
    let at = area.get("offset").and_then(num).ok_or_else(|| bad("area offset"))?;
    let cipher = area.str("encryption").unwrap_or_default();
    material(f, at, &k, cipher, len, stripes, Hash::named(af.str("hash").unwrap_or_default())?)
}

/// The `len`-byte key `kdf` makes of `pass`.
fn kdf(kdf: &Json, pass: &[u8], len: usize) -> io::Result<Secret> {
    let mut k = Secret(vec![0u8; len]);
    let salt = b64(kdf.str("salt"))?;
    match kdf.str("type").unwrap_or_default() {
        "pbkdf2" => {
            let rounds = number(kdf.get("iterations"), "iterations", 1..=ROUNDS)? as u32;
            Hash::named(kdf.str("hash").unwrap_or_default())?.pbkdf2(pass, &salt, rounds, &mut k)
        }
        t @ ("argon2i" | "argon2id") => {
            let algo = if t == "argon2i" { argon2::Algorithm::Argon2i } else { argon2::Algorithm::Argon2id };
            // A header asking for more than there is free would have the kernel kill psboot.
            let free = psboot_core::meminfo("MemAvailable").unwrap_or_else(psboot_core::room);
            let memory = number(kdf.get("memory"), "memory", 8..=MEMORY.min(free >> 10))?;
            let time = number(kdf.get("time"), "time", 1..=WORK / memory)?;
            let cpus = number(kdf.get("cpus"), "cpus", 1..=64)?;
            let params = argon2::Params::new(memory as u32, time as u32, cpus as u32, Some(len))
                .map_err(|e| bad(&e.to_string()))?;
            argon2::Argon2::new(algo, argon2::Version::V0x13, params)
                .hash_password_into(pass, &salt, &mut k)
                .map_err(|e| bad(&e.to_string()))?;
        }
        t => return Err(bad(&format!("KDF {t} is not supported"))),
    }
    Ok(k)
}

/// Whether `mk` is the volume key `digest` is of.
fn is_key(digest: &Json, mk: &[u8]) -> io::Result<bool> {
    // An empty digest would match whatever the key.
    let want = b64(digest.str("digest"))?;
    within(want.len() as u64, 20..=64, "digest")?;
    let mut d = vec![0u8; want.len()];
    let rounds = number(digest.get("iterations"), "digest iterations", 1..=ROUNDS)? as u32;
    Hash::named(digest.str("hash").unwrap_or_default())?.pbkdf2(mk, &b64(digest.str("salt"))?, rounds, &mut d);
    Ok(d == want)
}

/// The dm-crypt target of the segment `digest` names, `mk` its key, on `dev` of `sectors`.
fn segment(j: &Json, digest: &Json, mk: &[u8], sectors: u64, dev: &Path) -> io::Result<dm::Target> {
    let seg = digest
        .list("segments")
        .first()
        .and_then(Json::as_str)
        .and_then(|id| j.get("segments")?.get(id))
        .ok_or_else(|| bad("segment"))?;
    let off = seg.get("offset").and_then(num).ok_or_else(|| bad("segment offset"))? / 512;
    let sector = given(seg.get("sector_size"), "segment sector_size")?.unwrap_or(512);
    let cipher = seg.str("encryption").filter(|c| word(c) && [512, 1024, 2048, 4096].contains(&sector));
    let cipher = cipher.ok_or_else(|| bad("segment encryption or sector_size"))?;
    let len = match seg.str("size") {
        Some("dynamic") => {
            sectors.checked_sub(off).ok_or_else(|| bad("segment offset"))? / (sector / 512) * (sector / 512)
        }
        _ => seg.get("size").and_then(num).ok_or_else(|| bad("segment size"))? / 512,
    };
    let tweak = given(seg.get("iv_tweak"), "segment iv_tweak")?.unwrap_or(0);
    let mut params = format!("{cipher} {} {tweak} {} {off}", hex(mk), dev.display());
    if sector != 512 {
        params += &format!(" 1 sector_size:{sector}");
    }
    Ok(dm::Target { start: 0, len, kind: "crypt", params })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyslot_order() {
        let j = Json::parse(
            r#"{"10": {}, "2": {"priority": 1}, "1": {"priority": 2}, "0": {"priority": 0}, "3": {"priority": 2}}"#,
        )
        .unwrap();
        let Json::Obj(slots) = j else { panic!() };
        let ids: Vec<&str> = order(&slots).into_iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["1", "3", "2", "10"]);
    }
}
