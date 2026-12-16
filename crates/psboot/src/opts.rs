use crate::{Plugin, bli, cmdline, kexec, log, plugins};
use std::fs;

/// What may change what boots. Locked down (Secure Boot) kexec takes only signed kernels, which boot as they
/// are, and there is no editor or command line; loader.conf's `editor no` takes those two away, as in systemd-boot.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Policy {
    pub locked: bool,
    /// `e`: an entry changed for this boot.
    pub edit: bool,
    /// `c`: the command line.
    pub console: bool,
    /// psboot.shell, sh, and modules loaded by hand.
    pub shell: bool,
    /// Kernel arguments from psboot's command line, psboot/config and PsbootOptionsOneShot.
    pub extra_args: bool,
    /// A kernel typed at the command line or handed over by a plugin.
    pub typed_boot: bool,
}

impl Policy {
    pub const fn new(locked: bool, editor: bool) -> Policy {
        let free = !locked;
        Policy {
            locked,
            edit: editor && free,
            console: editor && free,
            shell: free,
            extra_args: free,
            typed_boot: free,
        }
    }
}

pub(crate) fn policy() -> Policy {
    Policy::new(kexec::locked_down(), bli::editor())
}

/// psboot's kernel's own, quiet for its logo (psboot-build's UKI has them): the entry's say how quiet its boot is.
const NOT_PASSED: [&str; 2] = ["quiet", "loglevel"];

/// What psboot-stub adds for psboot's kernel on an arm64 spin-table machine. A stub that does not name it in
/// StubOptionsAdded (psboot-stub 0.1.0) adds it at the end of the line, so psboot drops each such word there.
const ONE_CPU: &str = "nr_cpus=1";

/// An entry asked for: by the id systemd-boot gives it, which may be a glob, or by psboot's.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Want {
    pub name: String,
    /// Not one out of tries (LoaderEntryPreferred).
    pub good: bool,
    /// For this boot only: it may also be to restart or shut down.
    pub once: bool,
}

/// What the command line asks of the boot loader ([`OWN`] names every option); a plugin reads its own with
/// [`psboot_core::option`]. `pass` is for the entry's kernel.
#[derive(Default)]
pub struct Opts {
    pub root: Option<String>,
    pub(crate) entry: Option<String>,
    /// `entry` is for this boot only (LoaderEntryOneShot).
    pub(crate) once: bool,
    /// What the menu starts on, the first of them there is: LoaderEntryPreferred, LoaderEntryDefault and
    /// loader.conf's ([`bli`]).
    pub(crate) default: Vec<Want>,
    /// Seconds the boot menu waits; 0: no menu, [`bli::FOREVER`]: no countdown; none: nothing says yet, and
    /// [`bli::apply`] makes it systemd-boot's own, the hidden menu.
    pub(crate) menu: Option<u64>,
    /// The 0 is systemd-boot's timeout, not psboot.menu=: a key held as psboot starts shows the menu.
    pub(crate) hidden: bool,
    pub wait: Option<u64>,
    pub(crate) shell: bool,
    pub(crate) pass: Vec<String>,
}

impl Opts {
    pub(crate) fn menu_secs(&self) -> u64 {
        self.menu.unwrap_or(0)
    }
}

pub(crate) fn opts() -> Opts {
    let (mut o, allowed) = (Opts::default(), policy());
    let all = cmdline();
    // Locked down, the disk's words come first ([`cmdline`]) and add no kernel arguments: only psboot's options.
    let unsigned = match allowed.extra_args {
        false => all.split_whitespace().count() - psboot_core::kernel_cmdline().split_whitespace().count(),
        true => 0,
    };
    let kernel = psboot_core::kernel_cmdline();
    let at = match kexec::locked_down() {
        true => all.split_whitespace().count().saturating_sub(kernel.split_whitespace().count()),
        false => 0,
    };
    let added = stub_added(&kernel, stub_added_var().as_deref());
    let one_cpu = unnamed_one_cpu(&kernel, added);
    let stub = at..at + added;
    let mut dashes = false;
    for (n, arg) in all.split_whitespace().enumerate() {
        let (k, v) = psboot_core::config::key_value(arg);
        dashes |= arg == "--";
        match (own(k), v) {
            _ if stub.contains(&n) => {}
            (Some("root"), Some(v)) => o.root = Some(v.into()),
            (Some("entry"), Some(v)) => o.entry = Some(v.into()),
            (Some("menu"), Some(v)) => o.menu = v.parse().ok().or(o.menu),
            (Some("wait"), Some(v)) => o.wait = v.parse().ok(),
            (Some("shell"), None) => o.shell = allowed.shell,
            (Some(_), _) => {}
            // "--" would hand the rest to systemd.
            (None, None) if ["--", "rw", "ro", "rootwait"].contains(&k) => {}
            (None, Some(_))
                if ["root", "rootflags", "rootfstype", "init", "rdinit", "initrd", "BOOT_IMAGE"].contains(&k)
                    || (one_cpu && arg == ONE_CPU) => {}
            // After "--" the system's, whatever a plugin says.
            (None, _)
                if !dashes && (NOT_PASSED.contains(&k) || plugins().iter().any(|p| p.not_passed().contains(&k))) => {}
            (None, _) if n >= unsigned => o.pass.push(arg.into()),
            (None, _) => {}
        }
    }
    o
}

/// How many words at the start of psboot's kernel command line psboot-stub added (`lockdown=integrity` under Secure
/// Boot, [`ONE_CPU`] on an arm64 spin-table machine): those `added` names, when the line starts with them.
fn stub_added(kernel: &str, added: Option<&str>) -> usize {
    let added: Vec<&str> = added.unwrap_or_default().split_whitespace().collect();
    match kernel.split_whitespace().take(added.len()).eq(added.iter().copied()) {
        true => added.len(),
        false => 0,
    }
}

/// Whether [`ONE_CPU`] is dropped wherever it is: on arm64, when the `added` first words of the kernel command line
/// do not have it.
fn unnamed_one_cpu(kernel: &str, added: usize) -> bool {
    cfg!(target_arch = "aarch64") && !kernel.split_whitespace().take(added).any(|w| w == ONE_CPU)
}

/// psboot-stub's StubOptionsAdded, set this boot: volatile, for boot and runtime services.
fn stub_added_var() -> Option<String> {
    use psboot_core::efivar::{PSBOOT, name, path};
    let v = fs::read(path(&name("StubOptionsAdded", PSBOOT))).ok()?;
    let text = v.strip_prefix(&6u32.to_le_bytes()[..])?.as_chunks::<2>().0.iter().map(|&c| u16::from_le_bytes(c));
    Some(String::from_utf16_lossy(&text.take_while(|&c| c != 0).collect::<Vec<_>>()))
}

/// `psboot.<key>=` that says where the boot comes from or goes: locked down, only the kernel's command line's.
#[cfg(any(feature = "net", feature = "handoff"))]
pub(crate) fn signed_option(key: &str) -> Option<String> {
    if policy().locked { psboot_core::kernel_option(key) } else { psboot_core::option(key) }
}

/// `key` without psboot.: one of psboot's own.
fn own(key: &str) -> Option<&str> {
    key.strip_prefix("psboot.")
}

/// psboot's own `psboot.<key>` options and the menu's.
#[cfg_attr(not(feature = "commands"), allow(dead_code))]
pub(crate) const OWN: [&str; 11] =
    ["root", "entry", "menu", "wait", "shell", "count", "theme", "ui", "rotate", "keymap", "kexec_device_timeout"];

/// The ones psboot/config comes too late for: only the kernel's command line sets them.
#[cfg_attr(not(feature = "commands"), allow(dead_code))]
pub(crate) const KERNEL_ONLY: [&str; 4] = ["dir", "quiet", "logo_log", "screen_top_offset"];

/// Every `psboot.<key>` option psboot/config takes: [`OWN`], then `plugins`'.
#[cfg_attr(not(feature = "commands"), allow(dead_code))]
pub(crate) fn options_of(plugins: &[&'static dyn Plugin]) -> Vec<&'static str> {
    OWN.into_iter().chain(plugins.iter().flat_map(|p| p.options().iter().copied())).collect()
}

#[cfg_attr(not(feature = "commands"), allow(dead_code))]
pub(crate) fn options() -> Vec<&'static str> {
    options_of(plugins())
}

/// PsbootOptionsOneShot's words ([`bli`]): psboot's join its command line for this boot, so the options and the
/// plugins see them; returns the others, kernel arguments for the entry booted: locked down, none.
pub(crate) fn one_shot(args: &str) -> Vec<String> {
    log!("{} for this boot: {args}", psboot_core::efivar::OPTIONS_ONE_SHOT);
    let key = psboot_core::config::key;
    let (mine, more): (Vec<&str>, Vec<&str>) = args.split_whitespace().partition(|a| own(key(a)).is_some());
    mine.into_iter().for_each(psboot_core::config::once);
    let more: Vec<String> = more.into_iter().map(String::from).collect();
    if !policy().extra_args && !more.is_empty() {
        log!("Secure Boot: {} left out", more.join(" "));
        return vec![];
    }
    more
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policies() {
        let p = |locked, editor| {
            let p = Policy::new(locked, editor);
            (p.edit, p.console, p.shell, p.extra_args, p.typed_boot)
        };
        assert_eq!(p(false, true), (true, true, true, true, true));
        assert_eq!(p(false, false), (false, false, true, true, true));
        assert_eq!(p(true, true), (false, false, false, false, false), "locked down: no command line");
        assert_eq!(p(true, false), (false, false, false, false, false));
    }

    #[test]
    fn the_stubs_words_are_not_passed_on() {
        let added = Some("lockdown=integrity");
        assert_eq!(stub_added("lockdown=integrity quiet psboot.menu=5", added), 1);
        // A UKI's own .cmdline has it, not first, or it is the only one: the stub added nothing.
        assert_eq!(stub_added("quiet lockdown=integrity", added), 0);
        assert_eq!(stub_added("lockdown=integrity quiet", None), 0);
        assert_eq!(stub_added("lockdown=integrity quiet", Some("")), 0);
        assert_eq!(stub_added("lockdown=integrity", Some("lockdown=integrity nr_cpus=1")), 0);
        let both = Some("lockdown=integrity nr_cpus=1");
        assert_eq!(stub_added("lockdown=integrity nr_cpus=1 quiet nr_cpus=1", both), 2);
        assert_eq!(stub_added("nr_cpus=1 quiet", Some("nr_cpus=1")), 1);
    }

    #[test]
    fn a_users_nr_cpus_is_passed_on_when_the_stub_names_its_own() {
        let arm = cfg!(target_arch = "aarch64");
        assert!(!unnamed_one_cpu("lockdown=integrity nr_cpus=1 quiet nr_cpus=1", 2));
        assert!(!unnamed_one_cpu("nr_cpus=1 quiet", 1));
        // A stub that does not name it: on arm64 each nr_cpus=1 is dropped.
        assert_eq!(unnamed_one_cpu("quiet nr_cpus=1", 0), arm);
        assert_eq!(unnamed_one_cpu("lockdown=integrity quiet nr_cpus=1", 1), arm);
    }

    #[test]
    fn one_shot_words() {
        let more = one_shot("psboot.hop=0 quiet psboot.uefi=0 loglevel=7");
        if policy().extra_args {
            assert_eq!(more, ["quiet", "loglevel=7"]);
        }
        let line = psboot_core::config::once_words().join(" ");
        assert_eq!(line, "psboot.hop=0 psboot.uefi=0");
        // Locked down, the kernel's own words win.
        let kernel = psboot_core::kernel_cmdline();
        match policy().locked {
            true => assert!(cmdline().starts_with(&line) && cmdline().ends_with(&kernel)),
            false => assert!(cmdline().starts_with(&kernel) && cmdline().ends_with(&line)),
        }
        assert_eq!(psboot_core::option("uefi").as_deref(), Some("0"));
    }
}
