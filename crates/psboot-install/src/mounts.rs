//! /proc/mounts.
use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

/// A mount point as /proc/mounts writes it: space, tab, newline and backslash in octal, as `\040`.
fn decode(field: &str) -> PathBuf {
    let (b, mut out) = (field.as_bytes(), Vec::with_capacity(field.len()));
    let mut i = 0;
    while i < b.len() {
        let octal = b.get(i + 1..i + 4).filter(|o| b[i] == b'\\' && o.iter().all(|c| (b'0'..=b'7').contains(c)));
        match octal {
            Some(o) => {
                out.push(o.iter().fold(0u8, |n, c| n.wrapping_mul(8) + (c - b'0')));
                i += 4;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    PathBuf::from(OsString::from_vec(out))
}

pub fn parse(text: &str) -> Vec<PathBuf> {
    text.lines().filter_map(|l| l.split(' ').nth(1)).map(decode).collect()
}

/// Every mount point, in mount order.
pub fn mount_points() -> Vec<PathBuf> {
    parse(&fs::read_to_string("/proc/mounts").unwrap_or_default())
}

/// Where the block device `dev` is mounted (a bind mount of it too), in mount order.
pub fn of(dev: &str) -> Vec<PathBuf> {
    let canon = |p: PathBuf| fs::canonicalize(&p).unwrap_or(p);
    let want = canon(PathBuf::from(dev));
    let text = fs::read_to_string("/proc/mounts").unwrap_or_default();
    let source = |l: &&str| l.split(' ').next().is_some_and(|d| d.starts_with('/') && canon(decode(d)) == want);
    text.lines().filter(source).flat_map(parse).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes() {
        let m = "/dev/sda1 / ext4 rw 0 0\n/dev/sdb1 /run/media/a\\040b\\134c vfat rw 0 0\n";
        assert_eq!(parse(m), [PathBuf::from("/"), PathBuf::from("/run/media/a b\\c")]);
    }
}
