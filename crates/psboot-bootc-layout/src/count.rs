//! Boot counting, as systemd-boot does it, for a deployment not blessed yet: before a reboot its entry gets tries
//! (`x+3.conf`), psboot takes one off at each boot (`x+2-1.conf`) and boots another entry first once none are
//! left, and `psbootctl bless good` (psboot-bless.service), after boot-complete.target, takes the counter off.
//! systemd-bless-boot can't: it leaves kexec boots alone, and ostree's entries are on the root, not an ESP.
//! A platform names its own state files in a [`Counter`].
use crate::next::{self, Deployment, Next};
use psboot_core::bls::{Root, counter};
use psboot_core::log;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The tries without a number set.
pub const TRIES: u32 = 3;
/// psboot's unit that takes the counter off.
const BLESS_UNIT: &str = "usr/lib/systemd/system/psboot-bless.service";

/// A platform's boot counting: where it keeps its lists and binds a read-only entries directory, and its option.
pub struct Counter {
    /// The deployments that had a good boot as the default entry, the latest last.
    pub blessed: &'static str,
    /// The deployments that got tries, the latest last.
    pub tried: &'static str,
    /// Where an entries directory whose mount is read-only is bound to be written.
    pub bind: &'static str,
    /// The psboot.* option, without `psboot.`, that sets the tries on the command line.
    pub option: &'static str,
}

/// The option on this boot's command line, else /etc/kernel/tries as kernel-install reads it; 0 turns counting
/// off.
pub fn tries(option: &str) -> u32 {
    tries_of(psboot_core::kernel_option(option), fs::read_to_string("/etc/kernel/tries").ok())
}

pub fn tries_of(option: Option<String>, file: Option<String>) -> u32 {
    let number = |s: String| s.trim().parse().ok();
    option.and_then(number).or(file.and_then(number)).unwrap_or(TRIES)
}

/// Whether entry options boot `d`: ostree= links, under /sysroot, to its checkout; composefs= is its digest.
fn boots(options: &str, d: &Deployment, sysroot: &Path) -> bool {
    match (crate::Deployment::of(options), d) {
        (Some(crate::Deployment::Ostree(link)), Deployment::Ostree(root)) => {
            let real = |p: &Path| fs::canonicalize(p).ok();
            let link = real(&sysroot.join(link.trim_start_matches('/')));
            link.is_some() && link == real(root)
        }
        (Some(crate::Deployment::Composefs(v)), Deployment::Composefs(w)) => &v == w,
        _ => false,
    }
}

/// Whether a deployment's boots are counted: one that had no good boot as the default yet (not one rolled back
/// to, or the default again after another was picked in the menu), with the unit that takes the counter off.
pub fn counts(id: Option<&str>, blessed: &[String], root: &Path) -> bool {
    id.is_some_and(|id| !blessed.iter().any(|b| b == id)) && root.join(BLESS_UNIT).is_file()
}

impl Counter {
    /// The entry of `next` gets its tries, unless it has a counter (it is being counted, or failed) or counting
    /// is off.
    pub fn add_tries(&self, next: &Next) {
        let id = next.deployment.id();
        if !counts(id.as_deref(), &lines(self.blessed), &next.root) {
            return;
        }
        let bind = Path::new(self.bind);
        match add_tries_in(Path::new("/"), &next.deployment, Path::new("/sysroot"), tries(self.option), bind) {
            Ok(Some(to)) => {
                log!("{}: counting its boots", to.display());
                let there = |id: &str| Deployment::named(id).is_some_and(|d| d.there());
                let tried = with(lines(self.tried), &id.unwrap_or_default(), there);
                if let Err(e) = replace(Path::new(self.tried), tried.as_bytes()) {
                    log!("{}: {e}", self.tried);
                }
            }
            Ok(None) => {}
            Err(e) => log!("the next deployment's boots are not counted: {e}"),
        }
    }

    /// ostree keeps an entry's file, counter and all, when another deployment takes its place with the same
    /// kernel, arguments and version: the counter is the earlier one's, and a failed one's would keep the new
    /// deployment from booting. It goes for a deployment that got no tries; before the next deployment is looked
    /// for, which is the default entry's. The first time, the counters there are taken as their deployments' own.
    pub fn forget_inherited(&self) {
        let (top, sysroot) = (Path::new("/"), Path::new("/sysroot"));
        if !Path::new(self.tried).is_file() {
            let ids: Vec<String> = counting(top, sysroot).into_iter().map(|c| c.1 + "\n").collect();
            if let Err(e) = replace(Path::new(self.tried), ids.concat().as_bytes()) {
                log!("{}: {e}", self.tried);
            }
            return;
        }
        for to in forget_in(top, sysroot, &lines(self.tried), Path::new(self.bind)) {
            log!("{}: its counter was another deployment's", to.display());
        }
    }

    /// After psboot-bless.service took the counter off (or found none to take): this deployment joins the
    /// blessed list when it is the default entry's (not one picked in the menu while another is).
    pub fn bless(&self) -> Result<(), String> {
        let Some((Some(me), true)) = next::default_entry().map(|(d, running)| (d.id(), running)) else {
            log!("not the default entry's deployment: the boot files stay");
            return Ok(());
        };
        let list = lines(self.blessed);
        if list.last() == Some(&me) {
            return Ok(());
        }
        let there = |id: &str| Deployment::named(id).is_some_and(|d| d.there());
        replace(Path::new(self.blessed), with(list, &me, there).as_bytes())
            .map_err(|e| format!("{}: {e}", self.blessed))
    }
}

/// On the root `top`: bootc's type 1 entries are in ostree's /boot, or on composefs' ESP mounted there.
pub fn add_tries_in(
    top: &Path,
    d: &Deployment,
    sysroot: &Path,
    tries: u32,
    bind: &Path,
) -> std::io::Result<Option<PathBuf>> {
    let entries = Root(top).entries();
    let conf = |f: &Path| f.extension().is_some_and(|x| x == "conf");
    let Some((file, e)) = entries.iter().find(|(f, e)| conf(f) && boots(&e.options.join(" "), d, sysroot)) else {
        return Ok(None);
    };
    let (Some(stem), None, true) = (file.file_stem(), e.tries, tries > 0) else { return Ok(None) };
    let to = file.with_file_name(format!("{}+{tries}.conf", stem.to_string_lossy()));
    rename(file, &to, bind).map(|()| Some(to))
}

/// The type 1 entries with a counter: the name without one, the deployment it boots, and the file.
pub fn counting(top: &Path, sysroot: &Path) -> Vec<(PathBuf, String, PathBuf)> {
    let id = |options: &str| match crate::Deployment::of(options)? {
        crate::Deployment::Ostree(link) => {
            Deployment::Ostree(fs::canonicalize(sysroot.join(link.trim_start_matches('/'))).ok()?).id()
        }
        crate::Deployment::Composefs(v) => Some(v),
    };
    let entries = Root(top).entries().into_iter().filter(|(f, _)| f.extension().is_some_and(|x| x == "conf"));
    entries.filter_map(|(f, e)| Some((good(&f)?, id(&e.options.join(" "))?, f))).collect()
}

pub fn forget_in(top: &Path, sysroot: &Path, tried: &[String], bind: &Path) -> Vec<PathBuf> {
    let stale = counting(top, sysroot).into_iter().filter(|(_, id, _)| !tried.contains(id));
    stale.filter_map(|(to, _, file)| rename(&file, &to, bind).inspect_err(|e| log!("{e}")).ok().map(|()| to)).collect()
}

/// Renames an entry's file; in a directory whose mount is read-only, through a writable bind of it at `bind`.
fn rename(from: &Path, to: &Path, bind: &Path) -> std::io::Result<()> {
    let renamed = match fs::rename(from, to) {
        Err(e) if e.raw_os_error() == Some(libc::EROFS) => rename_bound(from, to, bind).map_err(|_| e),
        r => r,
    };
    renamed.map_err(|e| std::io::Error::new(e.kind(), format!("{}: {e}", from.display())))?;
    let _ = File::open(to.parent().unwrap()).and_then(|d| d.sync_all());
    Ok(())
}

/// The rename in a directory whose mount is read-only while its file system is not, as ostree keeps /sysroot
/// and, from 2026.1, the /boot it binds from there: through a writable bind of the directory at `at`.
fn rename_bound(from: &Path, to: &Path, at: &Path) -> std::io::Result<()> {
    let (Some(dir), Some(from), Some(to)) = (from.parent(), from.file_name(), to.file_name()) else {
        return Err(std::io::ErrorKind::InvalidInput.into());
    };
    fs::create_dir_all(at)?;
    let mount = |args: &[&str]| Command::new("mount").args(args).arg(at).status().is_ok_and(|s| s.success());
    if !mount(&["--bind", &dir.to_string_lossy()]) {
        return Err(std::io::Error::other("not bound"));
    }
    let r = match mount(&["-o", "remount,bind,rw"]) {
        true => fs::rename(at.join(from), at.join(to)),
        false => Err(std::io::Error::other("not writable")),
    };
    let _ = Command::new("umount").arg(at).status();
    r
}

/// The name a counted entry's file gets once its boot is good: without the counter.
fn good(file: &Path) -> Option<PathBuf> {
    let (plain, tries) = counter(file.file_name()?.to_str()?);
    tries.map(|_| file.with_file_name(plain))
}

/// A list's lines; none when the file is not there.
pub fn lines(file: &str) -> Vec<String> {
    fs::read_to_string(file).unwrap_or_default().lines().map(String::from).collect()
}

/// A list of deployments (blessed, tried) with `me` the latest: without those that are gone.
pub fn with(list: Vec<String>, me: &str, there: impl Fn(&str) -> bool) -> String {
    let mut list: Vec<String> = list.into_iter().filter(|id| id != me && there(id)).collect();
    list.push(me.into());
    list.join("\n") + "\n"
}

/// psboot's replace, in a directory made first when it is not there.
fn replace(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    psboot_core::config::replace(path, data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    // The fixtures and answers of psboot-ps5's count.rs as of 9738176.

    fn tmp(name: &str) -> PathBuf {
        let t = std::env::temp_dir().join(format!("psboot-bootc-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        fs::create_dir_all(&t).unwrap();
        t
    }

    fn bind(t: &Path) -> PathBuf {
        t.join("bind")
    }

    #[test]
    fn tries_for_the_next_one() {
        let t = tmp("tries");
        let (entries, deploy) = (t.join("boot/loader/entries"), t.join("ostree/deploy/default/deploy/ab.0"));
        let entry = |name: &str, text: &str| fs::write(entries.join(name), format!("linux /vmlinuz\n{text}")).unwrap();
        let b = bind(&t);
        fs::create_dir_all(&entries).unwrap();
        fs::create_dir_all(&deploy).unwrap();
        fs::create_dir_all(t.join("ostree/boot.1/default/cd")).unwrap();
        std::os::unix::fs::symlink("../../../deploy/default/deploy/ab.0", t.join("ostree/boot.1/default/cd/0"))
            .unwrap();
        entry("ostree-1.conf", "options root=x ostree=/ostree/boot.1/default/cd/1\n");
        entry("ostree-2.conf", "options root=x ostree=/ostree/boot.1/default/cd/0\n");
        let d = Deployment::Ostree(deploy.clone());
        assert_eq!(add_tries_in(&t, &d, &t, 0, &b).unwrap(), None);
        assert_eq!(add_tries_in(&t, &d, &t, 3, &b).unwrap(), Some(entries.join("ostree-2+3.conf")));
        assert!(entries.join("ostree-1.conf").is_file());
        assert_eq!(add_tries_in(&t, &d, &t, 3, &b).unwrap(), None, "counted already");
        let c = Deployment::Composefs("c0ffee".into());
        entry("bootc_x-1.conf", "options composefs=?c0ffee rw\n");
        assert_eq!(add_tries_in(&t, &c, &t, 2, &b).unwrap(), Some(entries.join("bootc_x-1+2.conf")));
        entry("bootc_x-2.conf", "options rw composefs.digest=v1-sha512-12:beef\n");
        let v1 = Deployment::Composefs("beef".into());
        assert_eq!(add_tries_in(&t, &v1, &t, 3, &b).unwrap(), Some(entries.join("bootc_x-2+3.conf")));
        // A /boot that cannot be written (read-only): the file named, nothing renamed.
        entry("bootc_x-3.conf", "options rw composefs=f00d\n");
        let mode = |m| fs::set_permissions(&entries, fs::Permissions::from_mode(m)).unwrap();
        mode(0o555);
        let f00d = Deployment::Composefs("f00d".into());
        if fs::write(entries.join("probe"), "").is_err() {
            let e = add_tries_in(&t, &f00d, &t, 3, &b).unwrap_err().to_string();
            assert!(e.contains("bootc_x-3.conf") && entries.join("bootc_x-3.conf").is_file(), "{e}");
        }
        mode(0o755);
        fs::remove_dir_all(&t).unwrap();
    }

    /// ostree swapped another deployment in under an entry it left as it was.
    #[test]
    fn a_counter_of_the_deployment_before() {
        let t = tmp("inherited");
        let (entries, deploy) = (t.join("boot/loader/entries"), t.join("ostree/deploy/default/deploy"));
        fs::create_dir_all(&entries).unwrap();
        fs::create_dir_all(deploy.join("ab.0")).unwrap();
        fs::create_dir_all(deploy.join("cd.0")).unwrap();
        fs::create_dir_all(t.join("ostree/boot.1/default/ef")).unwrap();
        for (n, d) in [("0", "ab.0"), ("1", "cd.0")] {
            let to = format!("../../../deploy/default/deploy/{d}");
            std::os::unix::fs::symlink(to, t.join("ostree/boot.1/default/ef").join(n)).unwrap();
            let text = format!("linux /vmlinuz\noptions root=x ostree=/ostree/boot.1/default/ef/{n}\n");
            fs::write(entries.join(format!("ostree-{n}+0-3.conf")), text).unwrap();
        }
        let mut ids: Vec<String> = counting(&t, &t).into_iter().map(|c| c.1).collect();
        ids.sort();
        assert_eq!(ids, ["default/ab.0", "default/cd.0"]);
        let tried = ["default/cd.0".to_string()];
        assert_eq!(forget_in(&t, &t, &tried, &bind(&t)), [entries.join("ostree-0.conf")]);
        assert!(entries.join("ostree-1+0-3.conf").is_file(), "its own counter stays");
        assert_eq!(forget_in(&t, &t, &tried, &bind(&t)), [] as [PathBuf; 0]);
        fs::remove_dir_all(&t).unwrap();
    }

    fn mount(args: &[&str]) -> bool {
        Command::new("mount").args(args).status().is_ok_and(|s| s.success())
    }

    /// ostree's /boot from 2026.1: a read-only mount of a file system that is not. Needs root.
    #[test]
    fn tries_on_a_read_only_mount() {
        let t = tmp("ro");
        let entries = t.join("boot/loader/entries");
        fs::create_dir_all(&entries).unwrap();
        fs::write(entries.join("bootc_x-1.conf"), "linux /vmlinuz\noptions rw composefs=f00d\n").unwrap();
        let dir = entries.to_str().unwrap();
        if !(mount(&["--bind", dir, dir]) && mount(&["-o", "remount,bind,ro", dir])) {
            let _ = Command::new("umount").arg(dir).status();
            return;
        }
        let r = add_tries_in(&t, &Deployment::Composefs("f00d".into()), &t, 3, &bind(&t));
        let still = fs::write(entries.join("probe"), "").is_err();
        let _ = Command::new("umount").arg(dir).status();
        assert_eq!(r.unwrap(), Some(entries.join("bootc_x-1+3.conf")));
        assert!(still && entries.join("bootc_x-1+3.conf").is_file() && !entries.join("bootc_x-1.conf").exists());
        fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn counted_deployments() {
        let t = tmp("counts");
        let blessed = ["default/ab.0".to_string()];
        assert!(!counts(Some("default/cd.0"), &blessed, &t), "an image without the unit");
        let old = t.join("usr/lib/systemd/system/psboot-ps5-bless.service");
        fs::create_dir_all(old.parent().unwrap()).unwrap();
        fs::write(&old, "").unwrap();
        assert!(!counts(Some("default/cd.0"), &blessed, &t), "one with a platform's own unit from before psbootctl's");
        fs::create_dir_all(t.join(BLESS_UNIT).parent().unwrap()).unwrap();
        fs::write(t.join(BLESS_UNIT), "").unwrap();
        assert!(counts(Some("default/cd.0"), &blessed, &t));
        assert!(!counts(Some("default/ab.0"), &blessed, &t), "a rollback");
        assert!(!counts(None, &blessed, &t));
        fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn tries_set() {
        let s = |v: &str| Some(v.to_string());
        assert_eq!(tries_of(None, None), TRIES);
        assert_eq!(tries_of(None, s("5\n")), 5);
        assert_eq!(tries_of(s("0"), s("5\n")), 0, "the command line first");
        assert_eq!(tries_of(s("x"), s("")), TRIES);
    }

    #[test]
    fn blessed_list() {
        let list = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(with(vec![], "b", |_| true), "b\n");
        assert_eq!(with(list(&["a", "b", "c"]), "b", |id| id != "a"), "c\nb\n", "a is gone; b the latest");
    }

    #[test]
    fn lists_in_a_directory_made_first() {
        let t = tmp("lists");
        let file = t.join("var/lib/x/tried");
        replace(&file, b"default/ab.0\n").unwrap();
        assert_eq!(lines(file.to_str().unwrap()), ["default/ab.0"]);
        assert!(lines(t.join("none").to_str().unwrap()).is_empty());
        fs::remove_dir_all(&t).unwrap();
    }
}
