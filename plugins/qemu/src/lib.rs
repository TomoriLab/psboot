//! tests/qemu.sh's plugin, in no release: with psboot-test.own on psboot's command line, it offers an item that
//! logs every whole disk and boots the running psboot again, with an archive of its own after psboot's initrd whose
//! file the runs' /init names on the serial port. Picked by psboot.entry=, there is no menu and no start hook.
#![cfg_attr(not(test), no_std)]
extern crate alloc;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use psboot_plugin::{self as host, Item, Picked, Place};
use rustix::fs::{Mode, OFlags};

struct Qemu;

psboot_plugin::plugin!(Qemu);

const ASKED: &str = "psboot-test.own";
const ID: &str = "auto-psboot-test-own";
const MORE: &str = "/tmp/psboot-qemu.cpio";

fn asked() -> bool {
    let own = host::read_file("/proc/cmdline", 1 << 16).unwrap_or_default();
    String::from_utf8_lossy(&own).split_whitespace().any(|w| w == ASKED)
}

impl host::Plugin for Qemu {
    fn items(&self, place: Place) -> Vec<Item> {
        if place != Place::Entries || !asked() {
            return vec![];
        }
        vec![Item { id: ID.into(), title: "psboot again".into(), ..Default::default() }]
    }

    fn picked(&self, _place: Place, id: &str) -> Picked {
        if id == ID {
            host::drives().iter().for_each(|d| host::log(&drive(d)));
            host::log(&format!("psboot-qemu: {}", again()));
        }
        Picked::Nothing
    }
}

/// `psboot-qemu: <name> <size> <sector> <table> <psboot> <fs>:<label> <n>:<start>:<size>:<fs>:<label>...`
fn drive(d: &host::Drive) -> String {
    let table = if d.table.is_empty() { "none" } else { &d.table };
    let mut line =
        format!("psboot-qemu: {} {} {} {table} {}", d.name, d.size, d.sector, if d.psboot { "psboot" } else { "-" });
    line += &format!(" {}:{}", d.fs, d.label);
    for p in &d.parts {
        line += &format!(" {}:{}:{}:{}:{}", p.n, p.start, p.size, p.fs, p.label);
    }
    line
}

/// Boots the running psboot with [`MORE`], to boot the entry `test`; why it did not.
fn again() -> String {
    let own = match host::uki("") {
        Ok(c) => c,
        Err(e) => return e,
    };
    let kept = own.split_whitespace().filter(|w| !w.starts_with("psboot.entry=") && *w != ASKED);
    let cmdline = kept.chain(["psboot.entry=test"]).collect::<Vec<_>>().join(" ");
    if let Err(e) = write(MORE, &newc("psboot-test-more-plugin", b"plugin\n")) {
        return e;
    }
    host::boot("psboot again", "", MORE, &cmdline, "")
}

/// A newc archive of one file.
fn newc(name: &str, data: &[u8]) -> Vec<u8> {
    let mut b = vec![];
    let mut entry = |name: &str, mode: u32, data: &[u8]| {
        let fields = [1, mode, 0, 0, 1, 0, data.len() as u32, 0, 0, 0, 0, name.len() as u32 + 1, 0];
        b.extend(b"070701");
        fields.iter().for_each(|f| b.extend(format!("{f:08x}").as_bytes()));
        b.extend(name.as_bytes());
        b.push(0);
        b.resize(b.len().next_multiple_of(4), 0);
        b.extend(data);
        b.resize(b.len().next_multiple_of(4), 0);
    };
    entry(name, 0o100644, data);
    entry("TRAILER!!!", 0, &[]);
    b
}

fn write(path: &str, mut b: &[u8]) -> Result<(), String> {
    let err = |e: rustix::io::Errno| format!("{path}: {e}");
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::TRUNC | OFlags::CLOEXEC;
    let fd = rustix::fs::open(path, flags, Mode::from_raw_mode(0o600)).map_err(err)?;
    while !b.is_empty() {
        b = &b[rustix::io::write(&fd, b).map_err(err)?..];
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_file_archive() {
        let a = newc("x", b"abcde");
        // Header, "x\0" to 112, 5 bytes to 120, the trailer's header and name to 244.
        assert_eq!(a.len(), 244);
        assert_eq!(&a[..14], b"07070100000001");
        assert_eq!(&a[54..62], b"00000005");
        assert_eq!(&a[110..117], b"x\0abcde");
        assert_eq!(&a[230..240], b"TRAILER!!!");
    }
}
