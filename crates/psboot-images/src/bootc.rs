//! What of a bootc image's files the ones who boot it read: its kernels, by version, and bootc's kernel arguments
//! in usr/lib/bootc/kargs.d. No I/O.
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Ordering;

/// Whether `path` (from the image's root, no `/` first) is a kargs.d file.
pub fn kargs_d(path: &str) -> bool {
    path.starts_with("usr/lib/bootc/kargs.d/") && path.ends_with(".toml")
}

/// Of the paths, the newest kernel version with a usr/lib/modules/<version>/vmlinuz.
pub fn kernel<'a>(paths: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let v = paths.into_iter().filter_map(|k| k.strip_prefix("usr/lib/modules/")?.strip_suffix("/vmlinuz"));
    v.max_by(|a, b| version(a, b)).map(String::from)
}

/// bootc's kernel arguments: `kargs = [...]` of each kargs.d file of `files` (path, bytes) whose
/// match-architectures has `arch` (the kernel's name: x86_64, aarch64), or which has none.
pub fn kargs<'a>(files: impl IntoIterator<Item = (&'a str, &'a [u8])>, arch: &str) -> Vec<String> {
    let mut out = vec![];
    for (k, v) in files {
        if !kargs_d(k) {
            continue;
        }
        let t = String::from_utf8_lossy(v);
        let arches = strings(&t, "match-architectures");
        if arches.is_empty() || arches.iter().any(|a| a == arch) {
            out.extend(strings(&t, "kargs"));
        }
    }
    out
}

/// Version order: digits by their number, so 6.10 is newer than 6.9.
pub fn version(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.as_bytes(), b.as_bytes());
    loop {
        let number = |s: &[u8]| {
            let n = s.iter().take_while(|c| c.is_ascii_digit()).count();
            let zeros = s[..n].iter().take_while(|&&c| c == b'0').count();
            (n, zeros)
        };
        let ((n, zn), (m, zm)) = (number(a), number(b));
        if n > 0 && m > 0 {
            let (x, y) = (&a[zn..n], &b[zm..m]);
            match x.len().cmp(&y.len()).then(x.cmp(y)) {
                Ordering::Equal => (a, b) = (&a[n..], &b[m..]),
                o => return o,
            }
            continue;
        }
        match (a.first(), b.first()) {
            (None, None) => return Ordering::Equal,
            (x, y) if x != y => return x.cmp(&y),
            _ => (a, b) = (&a[1..], &b[1..]),
        }
    }
}

/// The strings of the TOML array `key = [...]` in `t`: basic ones with their escapes, literal ones, comments
/// between them.
pub fn strings(t: &str, key: &str) -> Vec<String> {
    let Some(at) = t.lines().position(|l| l.split('=').next().is_some_and(|k| k.trim() == key)) else {
        return vec![];
    };
    let rest: String = t.lines().skip(at).collect::<Vec<_>>().join("\n");
    let Some(array) = rest.split_once('=').and_then(|(_, v)| v.trim_start().strip_prefix('[')) else { return vec![] };
    let mut c = array.chars();
    let mut out = vec![];
    while let Some(q) = c.next() {
        match q {
            ']' => break,
            '#' => drop(c.by_ref().find(|&x| x == '\n')),
            '"' | '\'' => {
                let mut s = String::new();
                loop {
                    match c.next() {
                        None => return out,
                        Some(x) if x == q => break,
                        Some('\\') if q == '"' => s.extend(c.next().map(|e| match e {
                            'n' => '\n',
                            't' => '\t',
                            e => e,
                        })),
                        Some(x) => s.push(x),
                    }
                }
                out.push(s);
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    #[test]
    fn kernel_arguments() {
        let t = "match-architectures = [\"x86_64\", \"aarch64\"]\nkargs = [\n  \"a=1\",\n  \"b\"\n]\n";
        assert_eq!(strings(t, "kargs"), ["a=1", "b"]);
        assert_eq!(strings(t, "match-architectures"), ["x86_64", "aarch64"]);
        assert!(strings(t, "x").is_empty());
        let t = "kargs = [\"ip=[2001:db8::1]::[2001:db8::fe]\", # ]\n 'a=\\b', \"q=\\\"x y\\\"\"]\nother = [\"o\"]\n";
        assert_eq!(strings(t, "kargs"), ["ip=[2001:db8::1]::[2001:db8::fe]", "a=\\b", "q=\"x y\""]);
        assert!(
            strings("kargs = [\"a\", \"unfinished", "kargs") == ["a"]
                && strings("kargs = 1\nother = [\"o\"]", "kargs").is_empty()
        );
        let files = [
            ("usr/lib/bootc/kargs.d/10-a.toml", &b"kargs = [\"a\"]"[..]),
            ("usr/lib/bootc/kargs.d/20-arm.toml", b"match-architectures = [\"aarch64\"]\nkargs = [\"arm\"]"),
            ("usr/lib/bootc/kargs.d/30-x86.toml", b"match-architectures = [\"x86_64\"]\nkargs = [\"x\", \"y\"]"),
            ("usr/lib/bootc/other", b"kargs = [\"no\"]"),
        ];
        assert_eq!(kargs(files, "x86_64"), ["a", "x", "y"]);
        assert_eq!(kargs(files, "aarch64"), ["a", "arm"]);
    }

    #[test]
    fn kernels() {
        let k = |v: &[&str]| {
            let paths: Vec<String> = v.iter().map(|v| format!("usr/lib/modules/{v}/vmlinuz")).collect();
            kernel(paths.iter().map(String::as_str).chain(["usr/lib/modules/7.0/modules.dep"]))
        };
        assert_eq!(k(&["6.1", "6.9"]).as_deref(), Some("6.9"));
        assert_eq!(k(&["6.1", "6.9", "6.10"]).as_deref(), Some("6.10"));
        assert_eq!(k(&[]), None);
        for (older, newer) in [("6.9.12-200.fc40", "6.10.3-100.fc40"), ("6.9.4-9.x", "6.9.4-10.x"), ("6.9", "6.9.1")] {
            assert_eq!(version(older, newer), Ordering::Less, "{older} {newer}");
            assert_eq!(version(newer, older), Ordering::Greater, "{older} {newer}");
        }
        assert_eq!(version("6.09", "6.9"), Ordering::Equal);
    }
}
