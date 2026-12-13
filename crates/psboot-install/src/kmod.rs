//! The initramfs' kernel modules: /modules/<name>.ko, loaded in the order of a list there.
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

pub const DIR: &str = "/modules";

/// insmod reads neither modprobe.d nor the command line.
pub fn args(module: &str, modprobe: &str, cmdline: &str) -> Vec<String> {
    let mut args = vec![];
    for l in modprobe.lines() {
        if let Some((m, opts)) = l.split_once(char::is_whitespace)
            && m == module
        {
            args.extend(opts.split_whitespace().map(String::from));
        }
    }
    let prefix = format!("{}.", module.replace('-', "_"));
    args.extend(cmdline.split_whitespace().filter_map(|a| a.strip_prefix(&prefix)).map(String::from));
    args
}

/// Loads the modules in /modules/<list> that are not loaded yet; returns the ones that failed.
pub fn load(list: &str) -> Vec<String> {
    let read = |f: &str| fs::read_to_string(Path::new(DIR).join(f)).unwrap_or_default();
    let (modprobe, cmdline) = (read("modprobe.conf"), fs::read_to_string("/proc/cmdline").unwrap_or_default());
    let mut failed = vec![];
    let loaded = |m: &str| Path::new("/sys/module").join(m.replace('-', "_")).exists();
    for m in read(list).split_whitespace() {
        if loaded(m) {
            continue;
        }
        let ok = Command::new("insmod")
            .arg(format!("{DIR}/{m}.ko"))
            .args(args(m, &modprobe, &cmdline))
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        // Another thread may have loaded it meanwhile.
        if !ok && !loaded(m) {
            failed.push(m.to_string());
        }
    }
    failed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_args() {
        let a = args("amdgpu", "amdgpu dpm=0  dc=1\nmoal x=1\n", "quiet amdgpu.dpm=1 amdgpux.y=1");
        assert_eq!(a, ["dpm=0", "dc=1", "dpm=1"]);
        assert_eq!(args("snd-hda", "", "snd_hda.a=b"), ["a=b"]);
        assert_eq!(args("btusb", "", "btusb.enable_autosuspend=1"), ["enable_autosuspend=1"]);
    }
}
