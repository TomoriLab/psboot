//! The Linux entries of a SYSLINUX/PXELINUX configuration: LABEL, KERNEL or LINUX, INITRD, APPEND, MENU LABEL,
//! DEFAULT, IPAPPEND and INCLUDE. COM32 modules (menu.c32) and LOCALBOOT are no kernels and are left out.
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

#[derive(Debug, Default, PartialEq)]
pub struct Entry {
    pub label: String,
    pub title: String,
    pub kernel: String,
    pub initrd: Vec<String>,
    pub append: String,
    /// IPAPPEND 2: BOOTIF=, the booting interface's MAC address.
    pub bootif: bool,
}

/// An APPEND line: its words but `-`, and the initrds an `initrd=` among them names.
fn appended(v: &str) -> (String, Option<Vec<String>>) {
    let (mut words, mut initrd): (Vec<&str>, _) = (vec![], None);
    for w in v.split_whitespace().filter(|&w| w != "-") {
        match w.strip_prefix("initrd=") {
            Some(i) => initrd = Some(i.split(',').map(Into::into).collect()),
            None => words.push(w),
        }
    }
    (words.join(" "), initrd)
}

/// The entries in order, the default one first; `include` reads a file INCLUDE names.
pub fn entries(cfg: &str, include: &mut dyn FnMut(&str) -> Option<String>) -> Vec<Entry> {
    let mut list: Vec<Entry> = vec![];
    let mut default = String::new();
    let mut lines: Vec<String> = cfg.lines().rev().map(String::from).collect();
    let (mut text, mut included) = (false, 0);
    // APPEND and IPAPPEND before the first LABEL are for every entry that has none of its own.
    let (mut all, mut all_bootif) = ((String::new(), None), false);
    // The entries with an APPEND of their own.
    let mut own: Vec<bool> = vec![];
    while let Some(line) = lines.pop() {
        let line = line.trim();
        let (k, v) = line.split_once(char::is_whitespace).map_or((line, ""), |(k, v)| (k, v.trim()));
        let k = k.to_ascii_lowercase();
        if text || k == "text" {
            text = k != "endtext";
            continue;
        }
        let mut more = |f: &str| {
            included += 1;
            if included <= 32
                && let Some(t) = include(f)
            {
                lines.extend(t.lines().rev().map(String::from));
            }
        };
        let e = list.last_mut();
        match (k.as_str(), e) {
            ("include", _) => more(v.split_whitespace().next().unwrap_or_default()),
            ("label", _) => {
                list.push(Entry { label: v.into(), bootif: all_bootif, ..Default::default() });
                own.push(false);
            }
            ("default", _) => default = v.split_whitespace().next().unwrap_or_default().into(),
            ("menu", e) => {
                let (w, rest) = v.split_once(char::is_whitespace).map_or((v, ""), |(w, r)| (w, r.trim()));
                match (w.to_ascii_lowercase().as_str(), e) {
                    ("include", _) => more(rest.split_whitespace().next().unwrap_or_default()),
                    ("label", Some(e)) => e.title = rest.replace('^', ""),
                    ("default", Some(e)) => default = e.label.clone(),
                    _ => {}
                }
            }
            ("kernel" | "linux", Some(e)) => e.kernel = v.into(),
            ("initrd", Some(e)) => e.initrd = v.split(',').map(Into::into).collect(),
            ("append", Some(e)) => {
                let (words, initrd) = appended(v);
                e.append = words;
                if let Some(i) = initrd {
                    e.initrd = i;
                }
                if let Some(o) = own.last_mut() {
                    *o = true;
                }
            }
            ("append", None) => all = appended(v),
            ("ipappend" | "sysappend", Some(e)) => e.bootif = v.parse::<u32>().is_ok_and(|n| n & 2 != 0),
            ("ipappend" | "sysappend", None) => all_bootif = v.parse::<u32>().is_ok_and(|n| n & 2 != 0),
            _ => {}
        }
    }
    for (e, own) in list.iter_mut().zip(own) {
        if !own {
            e.append = all.0.clone();
            if let (true, Some(i)) = (e.initrd.is_empty(), &all.1) {
                e.initrd = i.clone();
            }
        }
        // What follows the kernel's name on its line goes to it, before what APPEND adds.
        if let Some((kernel, args)) = e.kernel.clone().split_once(char::is_whitespace) {
            e.append = format!("{} {}", args.trim(), e.append).trim().into();
            e.kernel = kernel.into();
        }
    }
    list.retain(|e| !e.kernel.is_empty() && !e.kernel.to_ascii_lowercase().ends_with(".c32"));
    for e in &mut list {
        if e.title.is_empty() {
            e.title = e.label.clone();
        }
    }
    if let Some(i) = list.iter().position(|e| e.label.eq_ignore_ascii_case(&default)) {
        let d = list.remove(i);
        list.insert(0, d);
    }
    list
}

/// Where PXELINUX looks for its configuration, in order: by MAC address, by the address in hex with fewer and
/// fewer digits, then `default`.
pub fn pxe_names(mac: [u8; 6], ip: [u8; 4]) -> Vec<String> {
    let mac: Vec<String> = mac.iter().map(|b| format!("{b:02x}")).collect();
    let hex: String = ip.iter().map(|b| format!("{b:02X}")).collect();
    let mut v = vec![format!("01-{}", mac.join("-"))];
    v.extend((1..=8).rev().map(|n| hex[..n].to_string()));
    v.push("default".into());
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pxelinux() {
        let cfg = "DEFAULT vesamenu.c32\nPROMPT 0\nMENU TITLE Boot\n\
            LABEL local\n  MENU LABEL Boot from ^disk\n  LOCALBOOT 0\n\
            label linux\n  menu label ^Install\n  kernel images/vmlinuz\n  append initrd=images/initrd.img,extra.img ip=dhcp -\n  ipappend 2\n\
            LABEL rescue\n  MENU DEFAULT\n  LINUX /rescue/vmlinuz\n  INITRD /rescue/initrd\n  APPEND rescue\n\
            LABEL menu\n  KERNEL menu.c32\n";
        let e = entries(cfg, &mut |_| None);
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].label, "rescue");
        assert_eq!(
            (e[0].kernel.as_str(), e[0].initrd.clone(), e[0].append.as_str()),
            ("/rescue/vmlinuz", vec!["/rescue/initrd".to_string()], "rescue")
        );
        assert_eq!(e[0].title, "rescue");
        assert_eq!(e[1].title, "Install");
        assert_eq!(e[1].initrd, ["images/initrd.img", "extra.img"]);
        assert_eq!(e[1].append, "ip=dhcp");
        assert!(e[1].bootif && !e[0].bootif);
        assert_eq!(entries("default b\nlabel a\nkernel a\nlabel b\nkernel b\n", &mut |_| None)[0].label, "b");
        // APPEND and IPAPPEND before the first LABEL, and what follows a kernel's name; a menu of another file
        // is no kernel.
        let cfg = "ipappend 2\nappend initrd=all.img console=ttyS0\nlabel a\n kernel a quiet\n\
            label b\n kernel b\n append -\n ipappend 0\nlabel c\n kernel c single\n append rw\n initrd c.img\n\
            label more\n kernel vesamenu.c32 more.cfg\n";
        let e = entries(cfg, &mut |_| None);
        let got: Vec<_> =
            e.iter().map(|e| (e.kernel.as_str(), e.append.as_str(), e.initrd.join(","), e.bootif)).collect();
        let want =
            [("a", "quiet console=ttyS0", "all.img", true), ("b", "", "", false), ("c", "single rw", "c.img", true)];
        assert_eq!(got, want.map(|(k, a, i, b)| (k, a, i.to_string(), b)));
        // Debian's: menu.cfg includes live.cfg; help text is no keywords.
        let read = &mut |f: &str| {
            (f == "live.cfg")
                .then(|| "label live\n linux /live/vmlinuz\n initrd /live/initrd.img\n append boot=live\n".to_string())
        };
        let e = entries("menu include live.cfg Live\nlabel x\n text help\n kernel no\n endtext\n", read);
        assert_eq!(e.len(), 1);
        assert_eq!((e[0].kernel.as_str(), e[0].append.as_str()), ("/live/vmlinuz", "boot=live"));
    }

    #[test]
    fn names() {
        let n = pxe_names([0x52, 0x54, 0, 0x12, 0x34, 0x56], [10, 0, 2, 15]);
        assert_eq!(n[0], "01-52-54-00-12-34-56");
        assert_eq!(&n[1..3], ["0A00020F", "0A00020"]);
        assert_eq!(n[8], "0");
        assert_eq!(n[9], "default");
    }
}
