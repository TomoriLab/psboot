//! What a helper in the booted OS reads as systemd goes down to a reboot, to load psboot's kernel for a warm
//! reboot: the reboot parameter, whether the shutdown is a poweroff, and whether the firmware's setup was asked
//! for.
use crate::{efivar, log};
use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;

/// Where systemd keeps the parameter of `systemctl reboot <param>`.
pub const PARAM: &str = "/run/systemd/reboot-param";

/// `reboot <param>` on top of psboot's arguments `args`: `entry=`, `root=` and `menu=` become psboot.* for that
/// start, psboot.*= words go on as they are. None for a word of `firmware`, which asks for a firmware reboot.
/// A word of `own` is the caller's to act on.
pub fn with_param(args: &str, param: &str, firmware: &[&str], own: &[&str]) -> Option<String> {
    let mut args = args.to_string();
    for w in param.split_whitespace() {
        match w.split_once('=') {
            None if firmware.contains(&w) => return None,
            None if own.contains(&w) => {}
            Some((k @ ("entry" | "root" | "menu"), v)) => args = set(&args, &format!("psboot.{k}"), v),
            Some((k, v)) if k.starts_with("psboot.") => args = set(&args, k, v),
            _ => log!("reboot parameter {w} not known"),
        }
    }
    Some(args)
}

/// One line with `key=value` in place of any other `key=`.
fn set(text: &str, key: &str, value: &str) -> String {
    let arg = format!("{key}={value}");
    let old = text.split_whitespace().filter(|a| a.split_once('=').is_none_or(|(k, _)| k != key));
    old.chain([arg.as_str()]).collect::<Vec<_>>().join(" ")
}

/// The targets a shutdown ends in.
pub const OFF: [&str; 2] = ["poweroff.target", "halt.target"];
pub const AGAIN: [&str; 2] = ["reboot.target", "kexec.target"];

/// Whether systemd is going down to a poweroff or halt, not a reboot, from `systemctl show -p Id -p Job` of
/// those targets: a unit's properties on a line each, an empty line between units, Job= a number when one is
/// queued for it.
pub fn powering_off(show: &str) -> bool {
    let queued = |names: &[&str]| {
        show.split("\n\n").any(|unit| {
            let value = |key: &str| unit.lines().find_map(|l| l.strip_prefix(key));
            value("Job=").is_some_and(|j| !j.is_empty()) && value("Id=").is_some_and(|id| names.contains(&id))
        })
    };
    queued(&OFF) && !queued(&AGAIN)
}

/// [`powering_off`] of this system, as systemctl tells it.
pub fn shutdown_powers_off() -> bool {
    let targets = Command::new("systemctl").args(["show", "-p", "Id", "-p", "Job"]).args(OFF).args(AGAIN).output();
    targets.is_ok_and(|o| powering_off(&String::from_utf8_lossy(&o.stdout)))
}

/// OsIndications' boot into the firmware's setup.
pub const BOOT_TO_FW_UI: u64 = 1;

/// Whether the OS asked for the firmware's setup (`systemctl reboot --firmware-setup`): OsIndications, at `var`,
/// with BOOT_TO_FW_UI, which is cleared so that the next boot does not ask again.
pub fn firmware_setup(var: &Path) -> bool {
    let Some((attr, value)) = fs::read(var).ok().and_then(|v| Some((v.get(..4)?.to_vec(), v.get(4..12)?.to_vec())))
    else {
        return false;
    };
    let asked = u64::from_le_bytes(value.try_into().unwrap_or_default());
    if asked & BOOT_TO_FW_UI == 0 {
        return false;
    }
    let rest = asked & !BOOT_TO_FW_UI;
    let cleared =
        if rest == 0 { efivar::unset(var) } else { efivar::set(var, &[attr, rest.to_le_bytes().to_vec()].concat()) };
    if let Err(e) = cleared {
        log!("cannot clear OsIndications: {e}");
    }
    true
}

/// [`firmware_setup`] of this system's OsIndications.
pub fn firmware_setup_asked() -> bool {
    firmware_setup(&efivar::path(&efivar::name("OsIndications", efivar::GLOBAL)))
}

/// Drops a kernel loaded earlier, so the reboot is the firmware's.
pub fn unload() -> io::Result<()> {
    const KEXEC_FILE_UNLOAD: libc::c_ulong = 1;
    let r = unsafe {
        libc::syscall(crate::kexec::SYS_KEXEC_FILE_LOAD, -1, -1, 0, std::ptr::null::<u8>(), KEXEC_FILE_UNLOAD)
    };
    if r == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The fixtures and answers of psboot-ps5's reboot.rs as of 9738176: param, firmware_setup_asked, poweroff.

    #[test]
    fn param() {
        let p = |args, param| with_param(args, param, &["ps5"], &["psboot-shim"]);
        assert_eq!(p("a psboot.root=X", ""), Some("a psboot.root=X".into()));
        let want = "a psboot.entry=2 psboot.menu=0";
        assert_eq!(p("a psboot.entry=1", "entry=2 menu=0"), Some(want.into()));
        assert_eq!(p("a", " ps5\n"), None);
        let shim = "psboot-shim psboot.ps5.shim_mode=1080p120 psboot.ps5.shim_hdcp=none";
        assert_eq!(
            p("a psboot.ps5.shim_mode=2160p60", shim),
            Some("a psboot.ps5.shim_mode=1080p120 psboot.ps5.shim_hdcp=none".into())
        );
        assert_eq!(with_param("a", "ps5", &[], &[]), Some("a".into()), "a word no one named");
    }

    #[test]
    fn firmware_setup_asked() {
        let d = std::env::temp_dir().join(format!("psboot-efivars-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let var = d.join(format!("OsIndications-{}", efivar::GLOBAL));
        let value = |n: u64| [&efivar::NV_BS_RT.to_le_bytes()[..], &n.to_le_bytes()].concat();
        assert!(!firmware_setup(&var), "no variable");
        fs::write(&var, value(4)).unwrap();
        assert!(!firmware_setup(&var));
        assert_eq!(fs::read(&var).unwrap(), value(4), "other indications stay");
        fs::write(&var, value(BOOT_TO_FW_UI | 4)).unwrap();
        assert!(firmware_setup(&var));
        assert_eq!(fs::read(&var).unwrap(), value(4), "only the setup's bit cleared");
        fs::write(&var, value(BOOT_TO_FW_UI)).unwrap();
        assert!(firmware_setup(&var));
        assert!(!var.exists(), "nothing else asked: removed");
        fs::write(&var, [7, 0, 0, 0, 1]).unwrap();
        assert!(!firmware_setup(&var), "too short");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn poweroff() {
        let show = |jobs: [&str; 4]| {
            let unit = |(id, job): (&&str, &str)| format!("Id={id}\nJob={job}\n");
            OFF.iter().chain(&AGAIN).zip(jobs).map(unit).collect::<Vec<_>>().join("\n")
        };
        assert!(powering_off(&show(["1203", "", "", ""])));
        assert!(powering_off(&show(["", "7", "", ""])));
        assert!(!powering_off(&show(["", "", "1180", ""])));
        assert!(!powering_off(&show(["", "", "", "90"])));
        assert!(!powering_off(&show(["12", "", "13", ""])));
        // `systemctl stop` by hand, or no systemd: loaded as before.
        assert!(!powering_off(&show(["", "", "", ""])));
        assert!(!powering_off(""));
        assert!(powering_off("Job=5\nId=halt.target\n\nId=reboot.target\n"), "no Job= line for none");
    }
}
