//! psboot-install as the copy a method runs in the runtime for the platform's steps.
use psboot_install::runtime::PLATFORM;
use std::fs;
use std::path::Path;
use std::process::Command;

/// `devices DEV`, which every install asks for before bootc, succeeds with no configuration there; `devices DEV ESP`
/// refuses an ESP that is not a partition of DEV's disk; another step is refused by name.
#[test]
#[ignore = "needs root"]
fn the_copy_in_the_runtime_does_the_steps() {
    if unsafe { libc::geteuid() } != 0 {
        return;
    }
    let dir = Path::new(PLATFORM).parent().unwrap();
    let made = !dir.exists();
    fs::create_dir_all(dir).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_psboot-install"), PLATFORM).unwrap();
    let run = |step: &[&str]| Command::new(PLATFORM).args(step).env_clear().output().unwrap();
    let (devices, esp) = (run(&["devices", "/dev/null"]), run(&["esp"]));
    let shared = run(&["devices", "/dev/null", "/dev/null"]);
    fs::remove_file(PLATFORM).unwrap();
    if made {
        fs::remove_dir(dir).unwrap();
    }
    assert!(devices.status.success(), "{}", String::from_utf8_lossy(&devices.stderr));
    assert_eq!(esp.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&esp.stderr), "psboot-install: unknown step: esp\n");
    assert_eq!(shared.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&shared.stderr),
        "psboot-install: /dev/null is not a partition of /dev/null, where /dev/null is\n"
    );
}
