//! The installer's network: the Wi-Fi the settings name, else a cable.
use crate::config::config;
use crate::{log, me, ok, wait_for};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::Command;
use std::thread::sleep;
use std::time::Duration;

const WPA_LOG: &str = "/tmp/wpa.log";
pub const ADDR: &str = "/tmp/psboot-install.addr";
const WPA_CONF: &str = "/tmp/wpa.conf";
/// Seconds for a Wi-Fi device's driver to come up, and for a cable's link.
const WIFI_WAIT: u32 = 15;
const CARRIER_WAIT: u32 = 8;
/// How long wpa_supplicant gets to fail on a bad configuration.
const WPA_START: Duration = Duration::from_secs(1);
/// DHCP: rounds over the interfaces, a pause between rounds, and udhcpc's discover tries and seconds per try.
const DHCP_ROUNDS: u32 = 5;
const DHCP_PAUSE: Duration = Duration::from_secs(3);
const DHCP_TRIES: &str = "5";
const DHCP_TIMEOUT: &str = "3";

/// A new file under a name that is always the same, in a directory others may write to: what has the name is removed
/// first, and a link put there is not followed.
pub(crate) fn fresh(path: &str, mode: u32) -> io::Result<File> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    OpenOptions::new().write(true).create_new(true).mode(mode).open(path)
}

/// Readable by root only: it holds the passphrase.
pub fn write_private(path: &str, text: &str) -> io::Result<()> {
    fresh(path, 0o600)?.write_all(text.as_bytes())
}

fn interfaces() -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir("/sys/class/net")
        .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n != "lo").collect())
        .unwrap_or_default();
    v.sort();
    v
}

/// The interface DHCP gave an address on, and the Wi-Fi device; None: no network.
pub fn network(ssid: Option<&str>, psk: Option<&str>) -> Option<(String, Option<String>)> {
    join(ssid, psk, false)
}

/// [`network`] for an install, which may outlast the lease: udhcpc stays to renew it.
pub(crate) fn network_renewed(ssid: Option<&str>, psk: Option<&str>) -> Option<(String, Option<String>)> {
    join(ssid, psk, true)
}

fn join(ssid: Option<&str>, psk: Option<&str>, renew: bool) -> Option<(String, Option<String>)> {
    if let Some(up) = &config().net {
        return Some((up.clone(), None));
    }
    // Up early: a cable has its link by the first DHCP round.
    for n in interfaces() {
        ok("ip", &["link", "set", &n, "up"]);
    }
    let is_wifi = |n: &String| Path::new(&format!("/sys/class/net/{n}/phy80211")).exists();
    let mut wifi = None;
    let configured = |s: &str| {
        let conf = psboot_net::wpa::network(s.as_bytes(), psk).map_err(|e| e.to_string())?;
        write_private(WPA_CONF, &conf).map_err(|e| format!("{WPA_CONF}: {e}"))
    };
    let joining = ssid.filter(|s| configured(s).map_err(|e| log(&format!("not joining the Wi-Fi {s}: {e}"))).is_ok());
    if let Some(ssid) = joining {
        wait_for(WIFI_WAIT, || interfaces().iter().any(is_wifi));
        wifi = interfaces().into_iter().find(is_wifi);
        match &wifi {
            None => log("no Wi-Fi device; ethernet only"),
            Some(w) => {
                ok("ip", &["link", "set", w, "up"]);
                log(&format!("joining the Wi-Fi {ssid} on {w}"));
                let out = fresh(WPA_LOG, 0o644).and_then(|f| Ok((f.try_clone()?, f)));
                let child = out.and_then(|(o, e)| {
                    Command::new("wpa_supplicant")
                        .args(["-d", "-t", "-D", "nl80211", "-i", w, "-c", WPA_CONF])
                        .stdout(o)
                        .stderr(e)
                        .spawn()
                });
                sleep(WPA_START);
                if !child.is_ok_and(|mut c| matches!(c.try_wait(), Ok(None))) {
                    let text = fs::read_to_string(WPA_LOG).unwrap_or_default();
                    let last: Vec<&str> = text.lines().rev().take(3).collect();
                    log(&format!(
                        "wpa_supplicant failed on {w}: {}",
                        last.into_iter().rev().collect::<Vec<_>>().join(" / ")
                    ));
                }
            }
        }
    }
    // The Wi-Fi joins in the background meanwhile. A cable has its link some
    // seconds after up: wait for it, so that it goes first.
    let me = me();
    let wired: Vec<String> = interfaces().into_iter().filter(|n| Some(n) != wifi.as_ref()).collect();
    let carrier = |n: &String| fs::read_to_string(format!("/sys/class/net/{n}/carrier")).is_ok_and(|c| c.trim() == "1");
    if !wired.is_empty() && !wait_for(CARRIER_WAIT, || wired.iter().any(carrier)) {
        log("no ethernet cable");
    }
    let all: Vec<String> = wired.into_iter().chain(wifi.clone()).collect();
    for round in 1..=DHCP_ROUNDS {
        for n in &all {
            if Some(n) != wifi.as_ref() && !carrier(n) {
                continue;
            }
            log(&format!("DHCP on {n}, try {round} of {DHCP_ROUNDS}"));
            let script = me.to_string_lossy();
            let mut args = vec!["-i", n, "-n", "-t", DHCP_TRIES, "-T", DHCP_TIMEOUT, "-s", &script];
            // Without -q it goes to the background once it has a lease.
            if !renew {
                args.push("-q");
            }
            if ok("udhcpc", &args) {
                return Some((n.clone(), wifi));
            }
        }
        if round < DHCP_ROUNDS {
            sleep(DHCP_PAUSE);
        }
    }
    None
}

/// The first IPv4 address of iface: psboot's own network, which `--net` names, writes no ADDR.
pub fn address(iface: &str) -> Option<String> {
    let mut all: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut all) } != 0 {
        return None;
    }
    let mut found = None;
    let mut i = all;
    while let Some(a) = unsafe { i.as_ref() } {
        let name = unsafe { std::ffi::CStr::from_ptr(a.ifa_name) };
        let sa = a.ifa_addr;
        if found.is_none()
            && name.to_bytes() == iface.as_bytes()
            && !sa.is_null()
            && unsafe { (*sa).sa_family } as libc::c_int == libc::AF_INET
        {
            let sin = unsafe { &*sa.cast::<libc::sockaddr_in>() };
            found = Some(std::net::Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr)).to_string());
        }
        i = a.ifa_next;
    }
    unsafe { libc::freeifaddrs(all) };
    found
}

/// udhcpc's script.
pub fn dhcp_event(event: &str) {
    let var = |k: &str| std::env::var(k).unwrap_or_default();
    let (iface, ip) = (var("interface"), var("ip"));
    if !matches!(event, "deconfig" | "bound" | "renew") {
        return;
    }
    // A lease renewed for the same address keeps it, and the connections on it.
    if event == "renew" && fs::read_to_string(ADDR).is_ok_and(|a| a == ip) {
        return;
    }
    ok("ip", &["addr", "flush", "dev", &iface]);
    if event == "deconfig" {
        ok("ip", &["link", "set", &iface, "up"]);
        return;
    }
    let _ = fresh(ADDR, 0o644).and_then(|mut f| f.write_all(ip.as_bytes()));
    let (mask, bcast) = (var("mask"), var("broadcast"));
    let addr = format!("{ip}/{}", if mask.is_empty() { "24" } else { &mask });
    let mut args = vec!["addr", "add", &addr];
    if !bcast.is_empty() {
        args.extend(["broadcast", &bcast]);
    }
    args.extend(["dev", &iface]);
    ok("ip", &args);
    if let Some(r) = var("router").split_whitespace().next() {
        ok("ip", &["route", "replace", "default", "via", r, "dev", &iface]);
    }
    let dns: String = var("dns").split_whitespace().map(|d| format!("nameserver {d}\n")).collect();
    let _ = fs::write("/etc/resolv.conf", dns);
}

#[cfg(test)]
mod tests {
    #[test]
    fn address() {
        assert_eq!(super::address("lo").as_deref(), Some("127.0.0.1"));
        assert_eq!(super::address("no-such-interface"), None);
    }

    #[test]
    fn a_link_under_a_fixed_name_is_not_followed() {
        use std::io::Write;
        let d = std::env::temp_dir().join(format!("psboot-install-fresh-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let (kept, log) = (d.join("kept"), d.join("log"));
        std::fs::write(&kept, "kept").unwrap();
        std::os::unix::fs::symlink(&kept, &log).unwrap();
        super::fresh(log.to_str().unwrap(), 0o644).unwrap().write_all(b"new").unwrap();
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "kept");
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "new");
        assert!(!log.is_symlink());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
