//! "Update psboot…": psboot's new boot files, from where its installer's config says, on the partition it was started
//! from. The installer (psboot-install update) looks first and says what would change; once that is agreed to, it
//! downloads and checks the files, then writes them. The psboot that runs is in memory: nothing of it stops.
use super::{Doing, Installer, Outcome, Screens, line, size, watched};

/// What the installer's check found: the files that differ (`new` or `changed`, their bytes when the host says, their
/// path), the bytes to download, and the version of the psboot on the ESP.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Found {
    pub files: Vec<(String, Option<u64>, String)>,
    pub download: u64,
    pub now: Option<String>,
}

/// psboot-install update's lines in its log: `now VERSION PATH`, `new BYTES PATH`, `changed BYTES PATH`, `download
/// BYTES`; the others are the log's.
pub(crate) fn found(lines: &[String]) -> Found {
    let mut f = Found::default();
    for l in lines {
        let mut w = l.splitn(3, ' ');
        match (w.next(), w.next(), w.next()) {
            (Some(c @ ("new" | "changed")), Some(n), Some(path)) => {
                f.files.push((c.into(), n.parse().ok(), path.into()))
            }
            (Some("download"), Some(n), None) => f.download = n.parse().unwrap_or(0),
            (Some("now"), Some(v), Some(_)) if f.now.is_none() => f.now = Some(v.into()),
            _ => {}
        }
    }
    f
}

/// The versions psboot-install update says it replaced: (old, new) of the first, from `version OLD NEW PATH`.
pub(crate) fn versions(lines: &[String]) -> Option<(String, String)> {
    lines.iter().find_map(|l| {
        let mut w = l.splitn(4, ' ');
        match (w.next(), w.next(), w.next(), w.next()) {
            (Some("version"), Some(old), Some(new), Some(_)) => Some((old.into(), new.into())),
            _ => None,
        }
    })
}

/// Which psboot runs, `this`, and which is on the ESP, where they differ or the ESP's is not known: "This is psboot
/// 0.1.0+b; the one on /dev/nvme0n1p4 is 0.1.0+a."
fn which(f: &Found, esp: &str, this: &str) -> String {
    match &f.now {
        Some(now) if now == this => format!("This is psboot {this}, the one on {esp}."),
        Some(now) => format!("This is psboot {this}; the one on {esp} is {now}."),
        None => format!("This is psboot {this}."),
    }
}

/// The line under the update on the confirmation.
fn about(f: &Found, esp: &str, this: &str) -> String {
    let named = |w: &str| f.files.iter().filter(|x| x.0 == w).map(|x| x.2.as_str()).collect::<Vec<_>>().join(", ");
    let mut v = vec![];
    for (w, title) in [("changed", "Changed"), ("new", "New")] {
        let n = named(w);
        if !n.is_empty() {
            v.push(format!("{title}: {n}."));
        }
    }
    let more = if f.files.iter().any(|x| x.1.is_none()) { " or more" } else { "" };
    v.push(format!("{}{more} to download. Written on {esp}; nothing else on it changes.", size(f.download)));
    v.push(which(f, esp, this));
    v.join(" ")
}

/// The partition psboot was started from, as a device.
pub(crate) fn esp() -> Option<String> {
    let spec = psboot_core::home::started_on()?;
    Some(psboot_core::disk::node(&spec)?.display().to_string())
}

/// The screens: the check, the confirmation of what changes, the update, and the restart; `this` is the running
/// psboot's version ([`crate::version`]).
pub(crate) fn flow(
    s: &mut dyn Screens,
    i: &dyn Installer,
    esp: Option<&str>,
    net: Option<&str>,
    this: &str,
) -> Outcome {
    let from = i.updates_from().unwrap_or_default().to_string();
    let Some(esp) = esp else {
        s.tell(
            "Cannot update psboot",
            "psboot does not know the partition it was started from: no stub or loader said.",
        );
        return Outcome::Nothing;
    };
    let started = |s: &mut dyn Screens, check| match i.update(esp, check, net) {
        Ok(c) => Some(c),
        Err(e) => {
            s.tell("The installer did not start", &e);
            None
        }
    };
    let Some(child) = started(s, true) else { return Outcome::Nothing };
    let Some(lines) = watched(s, i, child, &format!("Looking for an update from {from}"), Doing::Check) else {
        return Outcome::Nothing;
    };
    let f = found(&lines);
    if f.files.is_empty() {
        let restart = match &f.now {
            Some(now) if now != this => " Restart to start it.",
            _ => "",
        };
        let which = which(&f, esp, this);
        s.tell("psboot is up to date", &format!("Its files on {esp} are those {from} has. {which}{restart}"));
        return Outcome::Nothing;
    }
    let confirm =
        [line("Back", "", "advanced"), line(format!("Update psboot from {from}"), about(&f, esp, this), "network")];
    if s.choose("Update psboot?", &confirm, 0) != Some(1) {
        return Outcome::Nothing;
    }
    let Some(child) = started(s, false) else { return Outcome::Nothing };
    let Some(lines) = watched(s, i, child, &format!("Updating psboot on {esp}"), Doing::Update) else {
        return Outcome::Nothing;
    };
    let restart = match versions(&lines) {
        Some((_, new)) => format!("To start psboot {new}; this is {this}"),
        None => format!("To start the new psboot; this is {this}"),
    };
    let lines = [line("Restart", restart, "power"), line("Later", "The new psboot starts the next time", "advanced")];
    match s.choose("psboot was updated: restart to use it", &lines, 0) {
        Some(0) => Outcome::Restart,
        _ => Outcome::Nothing,
    }
}
