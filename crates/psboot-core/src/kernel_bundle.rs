//! A kernel bundle (README, "Another kernel"): a kernel and what an OS needs to start on it, in the OS's /var,
//! which psboot boots in place of the entry's kernel when the entry's own is not one the machine runs. psboot's
//! build/kernel-bundle.sh makes one; psboot-install puts it in /var.
use std::fs;
use std::path::{Path, PathBuf};

/// The bundle, in a root's /var.
pub const DIR: &str = "lib/psboot/kernel";
/// Its files: the kernel, the archive the kernel unpacks after the entry's initramfs (the kernel's modules and
/// firmware, the units that put them in place), the kernel arguments it adds, the kernel's release, and the
/// kernel configuration symbols of a kernel the machine runs, by which an image's own counts as one.
pub const FILES: [&str; 5] = ["vmlinuz", "bundle.img", "cmdline", "release", "native"];
/// Beside them, when the machine has any: files on the ESP psboot was started from to unpack after the archive,
/// one path a line (a Mac's vendorfw/firmware.cpio).
pub const ESP: &str = "esp";

/// The words of a file of kernel arguments or symbols, without its comments.
pub fn words(text: &str) -> Vec<String> {
    let line = |l: &str| l.split('#').next().unwrap_or_default().to_string();
    text.lines().map(line).flat_map(|l| l.split_whitespace().map(String::from).collect::<Vec<_>>()).collect()
}

/// The configurations of a tree's kernels: `release`'s, else every kernel's in usr/lib/modules.
pub fn configs(tree: &Path, release: Option<&str>) -> Vec<PathBuf> {
    let modules = tree.join("usr/lib/modules");
    match release {
        Some(r) => vec![modules.join(r).join("config")],
        None => fs::read_dir(modules).into_iter().flatten().flatten().map(|d| d.path().join("config")).collect(),
    }
}

/// Whether one of `configs` sets one of `symbols` (`CONFIG_X86_PS5`), built in or as a module: the kernel is one the
/// machine runs. None when none can be read.
pub fn native(configs: &[PathBuf], symbols: &[String]) -> Option<bool> {
    let set =
        |l: &str| l.split_once('=').is_some_and(|(k, v)| (v == "y" || v == "m") && symbols.iter().any(|s| s == k));
    let read: Vec<String> = configs.iter().filter_map(|c| fs::read_to_string(c).ok()).collect();
    (!read.is_empty()).then(|| read.iter().any(|c| c.lines().any(set)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_without_comments() {
        assert_eq!(words("# kargs\na b=1 # c\n\n  d\n"), ["a", "b=1", "d"]);
    }

    #[test]
    fn a_trees_kernel() {
        let t = std::env::temp_dir().join(format!("psboot-kernel-bundle-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        let m = t.join("usr/lib/modules");
        for (kver, config) in
            [("7.3.8-300.fc45.aarch64", "CONFIG_ARCH_APPLE=y\n"), ("7.3.4-401.asahi", "CONFIG_DRM_ASAHI=m\n")]
        {
            fs::create_dir_all(m.join(kver)).unwrap();
            fs::write(m.join(kver).join("config"), config).unwrap();
        }
        let asahi = ["CONFIG_DRM_ASAHI".to_string()];
        assert_eq!(native(&configs(&t, Some("7.3.8-300.fc45.aarch64")), &asahi), Some(false));
        assert_eq!(native(&configs(&t, Some("7.3.4-401.asahi")), &asahi), Some(true));
        assert_eq!(native(&configs(&t, None), &asahi), Some(true));
        assert_eq!(native(&configs(&t, Some("gone")), &asahi), None);
        assert_eq!(native(&configs(&t, None), &["CONFIG_ARCH_APPLE_X".into()]), Some(false));
        fs::remove_dir_all(&t).unwrap();
    }
}
