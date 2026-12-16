//! psboot.remote=1: an SSH server on the network (dropbear, the remote set's) with the shell the command line's
//! `sh` gives, for the keys in authorized_keys in psboot's directory and no password; none where there is no such
//! shell (Secure Boot, loader.conf's `editor no`). Its host key is made in memory as it starts: the menu shows its
//! fingerprint.
use crate::{Picked, Place, Plugin, log, network, policy, scratch, title, ui};
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::thread;

const DROPBEAR: &str = "/usr/sbin/dropbear";
/// A distribution's, where dropbear is not also dropbearkey.
const KEYGEN: &str = "/usr/bin/dropbearkey";
/// psboot's directory's, as the plugins' loader copies it.
const KEYS: &str = "/etc/psboot/authorized_keys";
const KEYS_MAX: u64 = 64 << 10;
const PASSWD: &str = "/etc/passwd";
/// The shell's user where the initramfs has none.
const ROOT: &str = "root:x:0:0:root:/:/bin/sh\n";

struct State {
    /// psboot.remote=1 as last seen: it starts once each time that is set.
    on: bool,
    server: Option<Child>,
    /// The host key's SHA256 fingerprint, and the keys that may log in.
    fingerprint: String,
    keys: usize,
    /// Why there is no server.
    not: Option<String>,
}

pub struct Remote(Mutex<State>);

pub static REMOTE: Remote =
    Remote(Mutex::new(State { on: false, server: None, fingerprint: String::new(), keys: 0, not: None }));

fn wanted() -> bool {
    psboot_core::option("remote").as_deref() == Some("1")
}

/// The keys in an authorized_keys.
fn keys(text: &str) -> usize {
    text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).count()
}

/// The fingerprint in what dropbearkey says of a key.
fn fingerprint(said: &str) -> Option<&str> {
    said.lines().find_map(|l| l.strip_prefix("Fingerprint: ")).map(str::trim)
}

fn address() -> Option<String> {
    psboot_net::lease().map(|(_, l)| l.ip.to_string())
}

/// The server, its host key's fingerprint and how many keys may log in; or why not.
fn serve() -> Result<(Child, String, usize), String> {
    let p = policy();
    if p.locked {
        return Err("Secure Boot: no remote shell".into());
    }
    if !p.console {
        return Err("loader.conf's editor no: no remote shell".into());
    }
    if !Path::new(DROPBEAR).exists() {
        return Err("no dropbear: the remote plugin is not there".into());
    }
    let text = psboot_core::read_text(KEYS, KEYS_MAX).unwrap_or_default();
    let n = keys(&text);
    if n == 0 {
        return Err("no keys in psboot/authorized_keys".into());
    }
    let dir = Path::new(scratch::REMOTE);
    let at = |e: io::Error| e.to_string();
    let _ = fs::remove_dir_all(dir);
    let _ = fs::create_dir_all("/run");
    fs::DirBuilder::new().mode(0o700).create(dir).map_err(at)?;
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(dir.join("authorized_keys"))
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .map_err(at)?;
    let passwd = fs::read_to_string(PASSWD).unwrap_or_default();
    if !passwd.lines().any(|l| l.starts_with("root:")) {
        let new = fs::OpenOptions::new().append(true).create(true).mode(0o644).open(PASSWD);
        new.and_then(|mut f| f.write_all(ROOT.as_bytes())).map_err(|e| format!("{PASSWD}: {e}"))?;
    }
    if !Path::new("/dev/pts/ptmx").exists() {
        let _ = fs::create_dir_all("/dev/pts");
        let r = unsafe {
            libc::mount(c"devpts".as_ptr(), c"/dev/pts".as_ptr(), c"devpts".as_ptr(), 0, c"".as_ptr().cast())
        };
        if r != 0 {
            log!("remote: /dev/pts: {}", io::Error::last_os_error());
        }
    }
    let key = dir.join("host_key");
    let mut keygen = Command::new(if Path::new(KEYGEN).exists() { KEYGEN } else { DROPBEAR });
    let made = keygen.arg0("dropbearkey").args(["-t", "ed25519", "-f"]).arg(&key).output();
    let made = made.map_err(|e| format!("dropbearkey: {e}"))?;
    let said = String::from_utf8_lossy(&made.stdout);
    let fp =
        fingerprint(&said).ok_or_else(|| format!("dropbearkey: {}", String::from_utf8_lossy(&made.stderr).trim()))?;
    // Public keys only, no forwarding; its log in psboot's.
    let mut c = Command::new(DROPBEAR)
        .arg0("dropbear")
        .args(["-F", "-E", "-s", "-j", "-k", "-p", "22", "-r"])
        .arg(&key)
        .arg("-D")
        .arg(dir)
        .arg("-P")
        .arg(dir.join("pid"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("dropbear: {e}"))?;
    let said = c.stderr.take().unwrap();
    thread::spawn(move || {
        for l in BufReader::new(said).lines().map_while(Result::ok) {
            log!("remote: {}", l.trim());
        }
    });
    Ok((c, fp.to_string(), n))
}

impl Remote {
    fn begin(&self) {
        network::NET.bring_up();
        let mut s = self.0.lock().unwrap();
        match serve() {
            Ok((c, fp, n)) => {
                log!("remote: SSH on port 22, host key {fp}");
                (s.server, s.fingerprint, s.keys, s.not) = (Some(c), fp, n, None);
            }
            Err(e) => {
                log!("remote: {e}");
                s.not = Some(e);
            }
        }
    }

    fn end(&self) {
        let mut s = self.0.lock().unwrap();
        if let Some(mut c) = s.server.take() {
            unsafe { libc::kill(c.id() as i32, libc::SIGTERM) };
            let _ = c.wait();
            log!("remote: stopped");
        }
        s.not = None;
    }

    /// Starts it once each time psboot.remote=1 is set (on the command line, or by `set`), stops it when that goes.
    fn follow(&self) {
        let w = wanted();
        let was = std::mem::replace(&mut self.0.lock().unwrap().on, w);
        match (was, w) {
            (false, true) => self.begin(),
            (true, false) => self.end(),
            _ => {}
        }
    }
}

impl Plugin for Remote {
    fn name(&self) -> &'static str {
        "remote"
    }

    fn options(&self) -> &'static [&'static str] {
        &["remote"]
    }

    fn start(&self) {
        self.follow();
    }

    fn items(&self, place: Place) -> Vec<ui::Item> {
        if place != Place::Corner {
            return vec![];
        }
        self.follow();
        let s = self.0.lock().unwrap();
        if !s.on {
            return vec![];
        }
        let root = match (&s.not, address()) {
            (Some(why), _) => why.clone(),
            (None, Some(ip)) => format!("ssh root@{ip}"),
            (None, None) => "No address yet".into(),
        };
        vec![ui::Item {
            title: "Remote shell".into(),
            root,
            look: ui::Look::system("terminal", "Remote shell", ui::accent::SYSTEM),
            tool: true,
            off: s.server.is_none() || address().is_none(),
            ..Default::default()
        }]
    }

    fn picked(&self, _place: Place, _n: usize) -> Picked {
        let note = {
            let s = self.0.lock().unwrap();
            match (&s.not, address()) {
                (Some(why), _) => why.clone(),
                (None, ip) => {
                    let ip = ip.unwrap_or_else(|| "<address>".into());
                    format!(
                        "ssh root@{ip}\nHost key {}\n{} keys from psboot/authorized_keys log in.\n\
                         Files: ssh root@{ip} cat <file> > <file>",
                        s.fingerprint, s.keys
                    )
                }
            }
        };
        ui::tell(title(), "Remote shell", &note);
        Picked::Nothing
    }

    fn stop(&self) {
        self.end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn said() {
        let out = "Public key portion is:\nssh-ed25519 AAAAC3Nza root@vm\nFingerprint: SHA256:Qub8eAba7Jx\n";
        assert_eq!(fingerprint(out), Some("SHA256:Qub8eAba7Jx"));
        assert_eq!(fingerprint("Generating 256 bit ed25519 key\n"), None);
        assert_eq!(keys("# mine\n\nssh-ed25519 AAAA a@b\n  ssh-rsa AAAA c@d\n"), 2);
        assert_eq!(keys("# none\n\n"), 0);
    }
}
