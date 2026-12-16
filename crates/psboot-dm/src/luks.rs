//! LUKS1 and LUKS2 volumes opened read-only with a passphrase, as `cryptsetup open --readonly` would; the
//! passphrases go on to the entry's initrd so that systemd-cryptsetup does not ask again.
use std::io;
use std::ops::RangeInclusive;

mod crypto;
mod keys;
mod keyslots;
mod volume;

pub use crypto::{Secret, wipe};
pub use keys::with_keys;
pub use volume::{Volume, locked};

const MAGIC: &[u8] = b"LUKS\xba\xbe";
/// A LUKS2 secondary header's, and where cryptsetup looks for one when the first header gives no size.
const MAGIC2: &[u8] = b"SKUL\xba\xbe";
const SECONDARY_AT: [u64; 9] = [0x4000, 0x8000, 0x10000, 0x20000, 0x40000, 0x80000, 0x100000, 0x200000, 0x400000];
/// A LUKS2 header's checksum.
const CSUM: std::ops::Range<usize> = 448..512;
/// What LUKS splits a key into; with none, the key would be the same whatever the passphrase.
const STRIPES: u64 = 4000;
/// What a real volume keeps to: a key's bytes, PBKDF2's rounds, Argon2's memory (KiB) and memory × passes.
const KEY: RangeInclusive<u64> = 16..=64;
const ROUNDS: u64 = 1 << 28;
const MEMORY: u64 = 4 << 20;
const WORK: u64 = 1 << 30;
/// The most of a LUKS2 header's JSON area read.
const JSON_MAX: usize = 4 << 20;

fn bad(what: &str) -> io::Error {
    io::Error::other(format!("LUKS header: {what}"))
}

fn within(v: u64, r: RangeInclusive<u64>, what: &str) -> io::Result<u64> {
    if r.contains(&v) { Ok(v) } else { Err(bad(what)) }
}

/// A UUID or a cipher: nothing that adds words to a device mapper table or leaves a directory.
fn word(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric() || b":_-()".contains(&c))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::crypto::{Hash, material};
    use super::keyslots::unlock2;
    use super::volume::{be, luks2};
    use super::*;
    use base64ct::{Base64, Encoding};
    use psboot_json::Json;
    use std::fs::{self, File};
    use std::process::{Command, Stdio};

    /// Headers made to open with any passphrase, or to ask for more than there is.
    #[test]
    fn fakes() {
        let img = std::env::temp_dir().join(format!("psboot-luks-fake-{}", std::process::id()));
        let mut h = vec![0u8; 1 << 20];
        let put = |h: &mut [u8], at: usize, b: &[u8]| h[at..at + b.len()].copy_from_slice(b);
        put(&mut h, 0, b"LUKS\xba\xbe\0\x01aes");
        put(&mut h, 40, b"xts-plain64");
        put(&mut h, 72, b"sha256");
        put(&mut h, 104, &[0, 0, 0, 8, 0, 0, 0, 64]);
        // The digest of a key of zeros, which is what no stripes make.
        let mut d = [0u8; 20];
        Hash::Sha256.pbkdf2(&[0; 64], &[0; 32], 1, &mut d);
        put(&mut h, 112, &d);
        put(&mut h, 164, &[0, 0, 0, 1, b'a', b'-', b'1']);
        put(&mut h, 208, &[0, 0xac, 0x71, 0xf3, 0, 0, 0, 1]);
        put(&mut h, 208 + 40, &[0, 0, 0, 1, 0, 0, 0, 0]);
        let unlock1 = |h: &[u8]| {
            fs::write(&img, h).unwrap();
            Volume::read(&img).unwrap().unlock1(&File::open(&img).unwrap(), b"any", 2048)
        };
        assert!(unlock1(&h).is_err(), "no stripes");
        put(&mut h, 208 + 44, &4000u32.to_be_bytes());
        assert!(unlock1(&h).unwrap().is_none());
        for (at, bad) in [(108, [0xff; 4]), (108, [0; 4]), (104, [0xff; 4]), (208 + 4, [0xff; 4]), (40, *b"a b\0")] {
            let mut h = h.clone();
            put(&mut h, at, &bad);
            assert!(unlock1(&h).is_err(), "{at}");
        }
        put(&mut h, 168, b"../x");
        fs::write(&img, &h).unwrap();
        assert!(Volume::read(&img).is_none());

        let key = Base64::encode_string(&[0; 32]);
        let header = HEADER.replace("SALT", &key).replace("DIGEST", &key);
        let f = File::open(&img).unwrap();
        let unlock2 = |at: &str, v: &str| {
            let mut j = Json::parse(&header).unwrap();
            set(&mut j, at, Some(v));
            unlock2(&j, &f, b"any", 2048, &img)
        };
        assert!(unlock2("keyslots/0/type", r#""luks2""#).unwrap().is_none());
        let argon = |memory: u64, time: u64| {
            format!(r#"{{"type": "argon2id", "salt": "{key}", "memory": {memory}, "time": {time}, "cpus": 1}}"#)
        };
        for (at, bad) in [
            ("keyslots/0/af/stripes", "0"),
            ("digests/0/digest", r#""""#),
            ("keyslots/0/key_size", "0"),
            ("keyslots/0/area/key_size", "65"),
            ("keyslots/0/area/key_size", "18446744073709551615"),
            ("keyslots/0/kdf/iterations", "268435457"),
            ("keyslots/0/kdf/iterations", "18446744073709551615"),
            ("keyslots/0/kdf", &argon(1 << 40, 1)),
            ("keyslots/0/kdf", &argon(64, 1 << 40)),
        ] {
            assert!(unlock2(at, bad).is_err(), "{at}");
        }
        fs::remove_file(&img).unwrap();
    }

    /// A LUKS2 header's JSON with one keyslot, less its salt and digest.
    const HEADER: &str = r#"{
        "keyslots": {"0": {"type": "luks2", "key_size": 64, "af": {"hash": "sha256", "stripes": 4000},
            "area": {"encryption": "aes-xts-plain64", "key_size": 64, "offset": "32768"},
            "kdf": {"type": "pbkdf2", "hash": "sha256", "iterations": 1, "salt": "SALT"}}},
        "digests": {"0": {"keyslots": ["0"], "segments": ["0"], "hash": "sha256", "iterations": 1, "salt": "SALT",
            "digest": "DIGEST"}},
        "segments": {"0": {"offset": "0", "size": "dynamic", "encryption": "aes-xts-plain64"}}
    }"#;

    /// `j` with `v` at `path`, its keys with a / between; None takes what is there out.
    fn set(j: &mut Json, path: &str, v: Option<&str>) {
        let mut keys: Vec<&str> = path.split('/').collect();
        let last = keys.pop().unwrap();
        let mut at = j;
        for k in keys {
            let Json::Obj(m) = at else { panic!("{path}") };
            at = m.get_mut(k).expect(path);
        }
        let Json::Obj(m) = at else { panic!("{path}") };
        match v {
            Some(v) => m.insert(last.into(), Json::parse(v).expect(v)),
            None => m.remove(last),
        };
    }

    /// A LUKS2 header of 512 KiB at `at` in `h`, its checksum as cryptsetup makes it.
    fn put_luks2(h: &mut [u8], at: usize, magic: &[u8], seqid: u64, json: &str) {
        let (h, size) = (&mut h[at..], 1usize << 19);
        h[..6].copy_from_slice(magic);
        h[6..8].copy_from_slice(&2u16.to_be_bytes());
        h[8..16].copy_from_slice(&(size as u64).to_be_bytes());
        h[16..24].copy_from_slice(&seqid.to_be_bytes());
        h[72..78].copy_from_slice(b"sha256");
        h[168..171].copy_from_slice(b"a-1");
        h[256..264].copy_from_slice(&(at as u64).to_be_bytes());
        h[4096..4096 + json.len()].copy_from_slice(json.as_bytes());
        let sum = Hash::Sha256.digest(&[&h[..size]]);
        h[CSUM][..sum.len()].copy_from_slice(&sum);
    }

    /// As cryptsetup: a header whose checksum does not match is not used, the other is; of two, the later.
    #[test]
    fn primary_and_secondary_headers() {
        let img = std::env::temp_dir().join(format!("psboot-luks-two-{}", std::process::id()));
        let two = |first: u64, second: u64, json2: &str, spoil: &dyn Fn(&mut Vec<u8>)| {
            let mut h = vec![0u8; 1 << 20];
            put_luks2(&mut h, 0, MAGIC, first, "{}");
            put_luks2(&mut h, 1 << 19, MAGIC2, second, json2);
            spoil(&mut h);
            fs::write(&img, h).unwrap();
            luks2(&File::open(&img).unwrap()).map(|(h, _)| (be(&h, 256, 8), be(&h, 16, 8)))
        };
        let none = &|_: &mut Vec<u8>| {};
        assert_eq!(two(1, 1, "{}", none), Some((0, 1)));
        assert_eq!(two(1, 2, "{}", none), Some((1 << 19, 2)));
        assert_eq!(two(2, 1, "{}", none), Some((0, 2)));
        assert_eq!(two(1, 2, "{", none), Some((0, 1)), "the later one's JSON does not parse");
        assert_eq!(two(2, 1, "{}", &|h| h[4096] = b' '), Some((1 << 19, 1)), "the first one's JSON changed");
        assert_eq!(two(2, 1, "{}", &|h| h[8] = 0xff), Some((1 << 19, 1)), "the first one's size changed");
        assert_eq!(two(1, 2, "{}", &|h| h[(1 << 19) + 16] = 9), Some((0, 1)), "the second one's seqid changed");
        assert_eq!(two(1, 1, "{}", &|h| h[256] = 1), Some((1 << 19, 1)), "the first one is elsewhere");
        assert_eq!(
            two(1, 1, "{}", &|h| [CSUM.start, (1 << 19) + CSUM.start].into_iter().for_each(|i| h[i] ^= 1)),
            None
        );
        fs::remove_file(&img).unwrap();
    }

    /// JSON that cryptsetup would not write: a field missing or of another type, a number that is no u64, keys
    /// that are no numbers, more nesting than there is stack for. An error or no keyslot, and nothing guessed.
    #[test]
    fn json() {
        let img = std::env::temp_dir().join(format!("psboot-luks-json-{}", std::process::id()));
        let read = |json: &str| {
            let mut h = vec![0u8; 1 << 20];
            put_luks2(&mut h, 0, MAGIC, 1, json);
            fs::write(&img, h).unwrap();
            Volume::read(&img)
        };
        let nest = |open: &str, close: &str, n: usize| format!("{}1{}", open.repeat(n), close.repeat(n));
        assert!(read(&nest("[", "]", 64)).is_some());
        for bad in [
            &nest("[", "]", 65),
            &nest("[", "]", 100_000),
            &nest("{\"a\":", "}", 100_000),
            "",
            "{",
            "{} x",
            "\"\\ud800\"",
        ] {
            assert!(read(bad).is_none(), "{:.20}", bad);
        }

        // What "any" makes of a keyslot of zeros is the volume key.
        let salt = Base64::encode_string(&[0; 32]);
        fs::write(&img, vec![0u8; 1 << 20]).unwrap();
        let f = File::open(&img).unwrap();
        let (mut k, mut d) = ([0u8; 64], [0u8; 32]);
        Hash::Sha256.pbkdf2(b"any", &[0; 32], 1, &mut k);
        let mk = material(&f, 32768, &k, "aes-xts-plain64", 64, 4000, Hash::Sha256).unwrap();
        Hash::Sha256.pbkdf2(&mk, &[0; 32], 1, &mut d);
        let header = HEADER.replace("SALT", &salt).replace("DIGEST", &Base64::encode_string(&d));
        for n in ["1e999", "-1e999", "1e-999"] {
            assert!(read(&header.replace("4000", n)).is_none(), "{n}");
        }
        let v = read(&header).unwrap();
        let f = File::open(&img).unwrap();
        let unlock = |j: &Json| unlock2(j, &f, b"any", 2048, &img);
        let params = |tweak: u64, off: u64, more: &str| {
            format!("aes-xts-plain64 {} {tweak} {} {off}{more}", hex(&mk), img.display())
        };
        let t = unlock(v.json.as_ref().unwrap()).unwrap().unwrap();
        assert_eq!((t.len, t.params), (2048, params(0, 0, "")));
        assert!(unlock2(v.json.as_ref().unwrap(), &f, b"other", 2048, &img).unwrap().is_none());
        let with = |at: &str, v: Option<&str>| {
            let mut j = Json::parse(&header).unwrap();
            set(&mut j, at, v);
            unlock(&j)
        };

        for (at, bad) in [
            ("keyslots", &[None, Some("[]"), Some("1")][..]),
            ("keyslots/0/area", &[None, Some(r#""x""#)]),
            ("keyslots/0/area/key_size", &[None, Some("true"), Some("null"), Some("-1"), Some("1.5"), Some("[64]")]),
            ("keyslots/0/area/key_size", &[Some("1e3"), Some(r#""x""#)]),
            ("keyslots/0/key_size", &[None, Some(r#""""#), Some("15"), Some("6.4e9"), Some("{}")]),
            ("keyslots/0/kdf", &[None, Some("[]")]),
            ("keyslots/0/kdf/type", &[None, Some("1"), Some(r#""scrypt""#)]),
            ("keyslots/0/kdf/hash", &[None, Some("256"), Some(r#""md5""#)]),
            ("keyslots/0/kdf/iterations", &[None, Some("0"), Some("-1"), Some("0.5"), Some("null"), Some(r#""x""#)]),
            ("keyslots/0/kdf/iterations", &[Some("1e300"), Some("4294967297")]),
            ("keyslots/0/kdf/salt", &[Some(r#""*""#)]),
            ("keyslots/0/af", &[None, Some("4000")]),
            ("keyslots/0/af/stripes", &[None, Some("3999"), Some("4000.5"), Some("true"), Some(r#""x""#)]),
            ("keyslots/0/af/hash", &[None, Some("1")]),
            ("keyslots/0/area/offset", &[None, Some("true"), Some("-32768"), Some("32768.5"), Some(r#""x""#)]),
            ("keyslots/0/area/offset", &[Some("9007199254740993"), Some("1e300"), Some(r#""18446744073709551616""#)]),
            ("keyslots/0/area/encryption", &[None, Some("1"), Some(r#""aes-cbc-essiv:sha256""#)]),
            ("digests/0/digest", &[None, Some("1"), Some(r#""""#), Some(r#""*""#)]),
            ("digests/0/iterations", &[None, Some("0"), Some("1.5"), Some(r#""x""#)]),
            ("digests/0/hash", &[None, Some("1")]),
            ("digests/0/salt", &[Some(r#""*""#)]),
            ("digests/0/segments", &[None, Some("[]"), Some("[0]"), Some(r#""0""#), Some(r#"["1"]"#)]),
            ("segments", &[None, Some("[]")]),
            ("segments/0", &[Some("null"), Some(r#""x""#)]),
            ("segments/0/offset", &[None, Some("true"), Some("-512"), Some("512.5"), Some(r#""x""#)]),
            ("segments/0/offset", &[Some("9007199254740993"), Some("1e300"), Some(r#""2097152""#)]),
            ("segments/0/size", &[None, Some("true"), Some("512.5"), Some("1e300"), Some(r#""x""#)]),
            ("segments/0/sector_size", &[Some("0"), Some("513"), Some("8192"), Some("-512"), Some("512.5")]),
            ("segments/0/sector_size", &[Some("true"), Some("null"), Some("1e300"), Some(r#""x""#)]),
            ("segments/0/iv_tweak", &[Some("true"), Some("null"), Some("-1"), Some("1.5"), Some(r#""x""#)]),
            ("segments/0/iv_tweak", &[Some("9007199254740993"), Some("1e300")]),
            ("segments/0/encryption", &[None, Some("1"), Some(r#""""#), Some(r#""aes-xts-plain64 0 /dev/sda 0""#)]),
        ] {
            for &bad in bad {
                assert!(with(at, bad).is_err(), "{at} {bad:?}");
            }
        }

        for (at, bad) in [
            ("keyslots", &[Some("{}")][..]),
            ("keyslots/0", &[Some("1"), Some("{}")]),
            ("keyslots/0/type", &[None, Some("1"), Some(r#""reencrypt""#)]),
            ("keyslots/0/priority", &[Some("0")]),
            ("keyslots/0/kdf/salt", &[None, Some("1")]),
            ("digests", &[None, Some("[]"), Some("{}")]),
            ("digests/0", &[Some("1")]),
            ("digests/0/keyslots", &[None, Some("[]"), Some("[0]"), Some(r#""0""#), Some(r#"["1"]"#)]),
            ("digests/0/salt", &[None, Some("1")]),
            ("digests/0/digest", &[Some(&format!("\"{salt}\""))]),
        ] {
            for &bad in bad {
                assert!(with(at, bad).unwrap().is_none(), "{at} {bad:?}");
            }
        }

        for (at, good, len, want) in [
            ("keyslots/0/priority", "2", 2048, params(0, 0, "")),
            ("keyslots/0/area/key_size", r#""64""#, 2048, params(0, 0, "")),
            ("keyslots/0/area/offset", "32768", 2048, params(0, 0, "")),
            ("segments/0/offset", r#""4096""#, 2040, params(0, 8, "")),
            ("segments/0/offset", "1048576", 0, params(0, 2048, "")),
            ("segments/0/size", r#""4096""#, 8, params(0, 0, "")),
            ("segments/0/size", "9007199254740991", (1 << 44) - 1, params(0, 0, "")),
            ("segments/0/size", r#""18446744073709551615""#, u64::MAX / 512, params(0, 0, "")),
            ("segments/0/sector_size", "512", 2048, params(0, 0, "")),
            ("segments/0/sector_size", "4096", 2048, params(0, 0, " 1 sector_size:4096")),
            ("segments/0/iv_tweak", r#""18446744073709551615""#, 2048, params(u64::MAX, 0, "")),
            ("segments/0/iv_tweak", "7", 2048, params(7, 0, "")),
        ] {
            let t = with(at, Some(good)).unwrap().expect(at);
            assert_eq!((t.len, t.params), (len, want), "{at} {good}");
        }

        // A keyslot whose Argon2 asks for more memory than there is does not keep the next from opening.
        let heavy = r#""keyslots": {"0": {"type": "luks2", "area": {"key_size": 64}, "kdf": {"type": "argon2id",
            "salt": "", "memory": 1099511627776, "time": 1, "cpus": 1}}, "1""#;
        let two =
            header.replace(r#""keyslots": {"0""#, heavy).replace(r#""keyslots": ["0"]"#, r#""keyslots": ["0", "1"]"#);
        let two = Json::parse(&two).unwrap();
        assert!(unlock(&two).unwrap().is_some());
        let e = unlock2(&two, &f, b"other", 2048, &img).err().unwrap();
        assert_eq!(e.to_string(), "keyslot 0: LUKS header: memory");

        // A keyslot or a segment is the one its digest names, whatever the name; of keyslots, the first 32.
        let named = |slot: &str, by: &str, more: usize| {
            let more: String = (0..more).map(|i| format!(r#""{i:02}": {{"type": "luks2"}}, "#)).collect();
            let h = header
                .replace(r#""keyslots": {"0""#, &format!(r#""keyslots": {{{more}"{slot}""#))
                .replace(r#""keyslots": ["0"]"#, &format!(r#""keyslots": ["{by}"]"#))
                .replace(r#""0": {"offset""#, r#""": {"offset""#)
                .replace(r#""segments": ["0"]"#, r#""segments": [""]"#);
            unlock(&Json::parse(&h).unwrap()).unwrap().is_some()
        };
        assert!(named("x", "x", 0) && named("-1", "-1", 0) && !named("x", "0", 0) && !named("0", "00", 0));
        assert!(named("x", "x", 31) && !named("x", "x", 32));
        fs::remove_file(&img).unwrap();
    }

    /// cryptsetup makes the volumes; their volume keys must match.
    #[test]
    #[ignore = "needs cryptsetup"]
    fn volume_keys() {
        let dir = std::env::temp_dir().join(format!("psboot-luks-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let pass = "psboot test";
        for (name, args) in [
            ("luks1", &["--type", "luks1", "--hash", "sha256"][..]),
            ("luks2-pbkdf2", &["--type", "luks2", "--pbkdf", "pbkdf2"][..]),
            ("luks2-argon2id", &["--type", "luks2", "--pbkdf", "argon2id", "--pbkdf-memory", "65536"][..]),
            ("luks2-argon2i-4k", &["--type", "luks2", "--pbkdf", "argon2i", "--sector-size", "4096"][..]),
        ] {
            let img = dir.join(name);
            File::create(&img).unwrap().set_len(32 << 20).unwrap();
            let fmt = |extra: &[&str]| {
                let mut c = Command::new("cryptsetup")
                    .args(["luksFormat", "-q", "--key-file", "-", "--iter-time", "100"])
                    .args(args)
                    .args(extra)
                    .arg(&img)
                    .stdin(Stdio::piped())
                    .spawn()
                    .unwrap();
                use std::io::Write;
                c.stdin.take().unwrap().write_all(pass.as_bytes()).unwrap();
                assert!(c.wait().unwrap().success(), "{name}");
            };
            fmt(&[]);
            let dump = Command::new("cryptsetup")
                .args(["luksDump", "--dump-volume-key", "-q", "--key-file", "-"])
                .arg(&img)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            use std::io::Write;
            let mut dump = dump;
            dump.stdin.take().unwrap().write_all(pass.as_bytes()).unwrap();
            let out = String::from_utf8(dump.wait_with_output().unwrap().stdout).unwrap();
            let key: String = out
                .split_once("Volume key:")
                .or_else(|| out.split_once("MK dump:"))
                .unwrap()
                .1
                .split_whitespace()
                .take_while(|w| w.len() == 2 && w.chars().all(|c| c.is_ascii_hexdigit()))
                .collect();
            let v = Volume::read(&img).unwrap();
            let f = File::open(&img).unwrap();
            let sectors = (32 << 20) / 512;
            let t = match &v.json {
                None => v.unlock1(&f, pass.as_bytes(), sectors),
                Some(j) => unlock2(j, &f, pass.as_bytes(), sectors, &img),
            }
            .unwrap()
            .expect(name);
            assert!(t.params.contains(&format!(" {key} ")), "{name}: {} vs {key}", t.params);
            if name.ends_with("4k") {
                assert!(t.params.ends_with(" 1 sector_size:4096"), "{}", t.params);
            }
            let wrong = match &v.json {
                None => v.unlock1(&f, b"wrong", sectors),
                Some(j) => unlock2(j, &f, b"wrong", sectors, &img),
            };
            assert!(wrong.unwrap().is_none(), "{name}");
            for (key, bad) in [("sector_size", r#""0""#), ("encryption", r#""aes-xts-plain64 0 /dev/sda 0""#)] {
                let Some(mut j) = Volume::read(&img).unwrap().json.filter(|_| name == "luks2-pbkdf2") else { continue };
                set(&mut j, &format!("segments/0/{key}"), Some(bad));
                assert!(unlock2(&j, &f, pass.as_bytes(), sectors, &img).is_err(), "{name}: {key}");
            }
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
