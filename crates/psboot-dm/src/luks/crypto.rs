//! The ciphers and hashes of a key slot, and the key material they guard.
use super::{STRIPES, within};
use aes::cipher::{Array, BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use sha2::Digest;
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

#[derive(Clone, Copy)]
pub(super) enum Hash {
    Sha1,
    Sha256,
    Sha512,
}

impl Hash {
    pub(super) fn named(s: &str) -> io::Result<Hash> {
        match s.to_ascii_lowercase().as_str() {
            "sha1" => Ok(Hash::Sha1),
            "sha256" => Ok(Hash::Sha256),
            "sha512" => Ok(Hash::Sha512),
            _ => Err(io::Error::other(format!("hash {s} is not supported"))),
        }
    }

    pub(super) fn pbkdf2(self, pass: &[u8], salt: &[u8], rounds: u32, out: &mut [u8]) {
        match self {
            Hash::Sha1 => pbkdf2::pbkdf2_hmac::<sha1::Sha1>(pass, salt, rounds, out),
            Hash::Sha256 => pbkdf2::pbkdf2_hmac::<sha2::Sha256>(pass, salt, rounds, out),
            Hash::Sha512 => pbkdf2::pbkdf2_hmac::<sha2::Sha512>(pass, salt, rounds, out),
        }
    }

    pub(super) fn digest(self, parts: &[&[u8]]) -> Vec<u8> {
        fn d<D: Digest>(parts: &[&[u8]]) -> Vec<u8> {
            let mut h = D::new();
            parts.iter().for_each(|p| h.update(p));
            h.finalize().to_vec()
        }
        match self {
            Hash::Sha1 => d::<sha1::Sha1>(parts),
            Hash::Sha256 => d::<sha2::Sha256>(parts),
            Hash::Sha512 => d::<sha2::Sha512>(parts),
        }
    }
}

/// Key material: a passphrase, a key. Zeroed when dropped.
pub struct Secret(pub(super) Vec<u8>);

impl Secret {
    pub fn new(b: Vec<u8>) -> Secret {
        Secret(b)
    }
}

impl std::ops::Deref for Secret {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.0
    }
}

impl std::ops::DerefMut for Secret {
    fn deref_mut(&mut self) -> &mut [u8] {
        &mut self.0
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

/// Zeroes `b`, in writes the compiler keeps.
pub fn wipe(b: &mut [u8]) {
    for x in b.iter_mut() {
        unsafe { std::ptr::write_volatile(x, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// The anti-forensic splitter's merge: `stripes` copies of the key, each
/// but the last hashed into the next.
fn af_merge(src: &[u8], len: usize, stripes: usize, h: Hash) -> Vec<u8> {
    let mut buf = vec![0u8; len];
    for s in 0..stripes {
        buf.iter_mut().zip(&src[s * len..(s + 1) * len]).for_each(|(b, x)| *b ^= x);
        if s + 1 < stripes {
            let size = h.digest(&[]).len();
            buf = buf
                .chunks(size)
                .enumerate()
                .flat_map(|(i, c)| h.digest(&[&(i as u32).to_be_bytes(), c])[..c.len()].to_vec())
                .collect();
        }
    }
    buf
}

/// aes-xts-plain64 decryption of 512-byte sectors numbered from 0.
fn xts_decrypt(key: &[u8], data: &mut [u8]) -> io::Result<()> {
    fn run<C: BlockCipherDecrypt + BlockCipherEncrypt + KeyInit>(key: &[u8], data: &mut [u8]) {
        let (k1, k2) = key.split_at(key.len() / 2);
        let (c1, c2) = (C::new_from_slice(k1).unwrap(), C::new_from_slice(k2).unwrap());
        for (n, sector) in data.chunks_mut(512).enumerate() {
            let mut t = [0u8; 16];
            t[..8].copy_from_slice(&(n as u64).to_le_bytes());
            let mut tb = Array::try_from(&t[..]).unwrap();
            c2.encrypt_block(&mut tb);
            t.copy_from_slice(&tb);
            for block in sector.chunks_exact_mut(16) {
                block.iter_mut().zip(&t).for_each(|(b, x)| *b ^= x);
                let mut b = Array::try_from(&*block).unwrap();
                c1.decrypt_block(&mut b);
                block.copy_from_slice(&b);
                block.iter_mut().zip(&t).for_each(|(b, x)| *b ^= x);
                // t *= x in GF(2^128), little-endian.
                let carry = t[15] >> 7;
                for i in (1..16).rev() {
                    t[i] = t[i] << 1 | t[i - 1] >> 7;
                }
                t[0] = t[0] << 1 ^ if carry == 1 { 0x87 } else { 0 };
            }
        }
    }
    match key.len() {
        32 => run::<aes::Aes128>(key, data),
        64 => run::<aes::Aes256>(key, data),
        n => return Err(io::Error::other(format!("{}-byte XTS keys are not supported", n))),
    }
    Ok(())
}

/// A keyslot's key material, decrypted and merged into the volume key.
pub(super) fn material(
    f: &File,
    at: u64,
    key: &[u8],
    cipher: &str,
    len: usize,
    stripes: u64,
    h: Hash,
) -> io::Result<Secret> {
    if cipher != "aes-xts-plain64" {
        return Err(io::Error::other(format!("keyslot cipher {cipher} is not supported")));
    }
    let stripes = within(stripes, STRIPES..=STRIPES, "stripes")? as usize;
    let mut m = Secret(vec![0u8; (len * stripes).next_multiple_of(512)]);
    f.read_exact_at(&mut m, at)?;
    xts_decrypt(key, &mut m)?;
    Ok(Secret(af_merge(&m, len, stripes, h)))
}
