//! The lines as JSON: each message written and parsed, and a hook line run on a plugin.
use crate::{
    Answer, Boot, Disk, Drive, FromPlugin, GetError, Hook, Item, Part, Picked, Place, Plugin, Root, Status, ToPlugin,
};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use psboot_json::{Json, quote};

fn fields(pairs: &[(&str, String)]) -> String {
    let v: Vec<String> = pairs.iter().map(|(k, v)| format!("{}:{v}", quote(k))).collect();
    format!("{{{}}}", v.join(","))
}

/// A message's one key, which says what it is, and the object.
fn message(line: &str) -> Option<(String, Json)> {
    let j = Json::parse(line)?;
    let Json::Obj(m) = &j else { return None };
    let k = (m.len() == 1).then(|| m.keys().next().cloned())??;
    Some((k, j))
}

fn q(s: &str) -> String {
    quote(s)
}

impl Item {
    fn json(&self) -> String {
        let mut f = vec![("id", q(&self.id)), ("title", q(&self.title))];
        for (k, v) in [("sub", &self.sub), ("icon", &self.icon)] {
            if !v.is_empty() {
                f.push((k, q(v)));
            }
        }
        if self.off {
            f.push(("off", "true".into()));
        }
        fields(&f)
    }

    fn from(j: &Json) -> Item {
        let s = |k| j.str(k).unwrap_or_default().to_string();
        Item {
            id: s("id"),
            title: s("title"),
            sub: s("sub"),
            icon: s("icon"),
            off: j.get("off") == Some(&Json::Bool(true)),
        }
    }
}

fn str_of(j: &Json, k: &str) -> String {
    j.str(k).unwrap_or_default().to_string()
}

fn list<T>(v: &[T], f: impl Fn(&T) -> String) -> String {
    format!("[{}]", v.iter().map(f).collect::<Vec<_>>().join(","))
}

fn words(j: &Json, k: &str) -> Vec<String> {
    j.list(k).iter().filter_map(|w| if let Json::Str(s) = w { Some(s.clone()) } else { None }).collect()
}

fn get_json(url: &str, to: &str, max: u64, headers: &[String]) -> String {
    let mut f = vec![("url", q(url)), ("to", q(to)), ("max", max.to_string())];
    if !headers.is_empty() {
        f.push(("headers", list(headers, |h| q(h))));
    }
    fields(&f)
}

fn get_from(v: &Json) -> (String, String, u64, Vec<String>) {
    (str_of(v, "url"), str_of(v, "to"), v.num("max").unwrap_or(0.0) as u64, words(v, "headers"))
}

impl Root {
    fn json(&self) -> String {
        fields(&[("dev", q(&self.dev)), ("spec", q(&self.spec)), ("name", q(&self.name)), ("icon", q(&self.icon))])
    }

    fn from(j: &Json) -> Root {
        Root { dev: str_of(j, "dev"), spec: str_of(j, "spec"), name: str_of(j, "name"), icon: str_of(j, "icon") }
    }
}

impl Boot {
    fn json(&self) -> String {
        fields(&[
            ("dev", q(&self.dev)),
            ("spec", q(&self.spec)),
            ("id", q(&self.id)),
            ("title", q(&self.title)),
            ("kernel", q(&self.kernel)),
            ("initrd", q(&self.initrd)),
            ("options", list(&self.options, |w| q(w))),
            ("extra", list(&self.extra, |w| q(w))),
        ])
    }

    fn from(j: &Json) -> Boot {
        let s = |k| str_of(j, k);
        Boot {
            dev: s("dev"),
            spec: s("spec"),
            id: s("id"),
            title: s("title"),
            kernel: s("kernel"),
            initrd: s("initrd"),
            options: words(j, "options"),
            extra: words(j, "extra"),
        }
    }
}

impl Hook {
    pub fn line(&self) -> String {
        let roots = |r: &[Root]| list(r, Root::json);
        match self {
            Hook::Early => fields(&[("early", "true".into())]),
            Hook::Scanning { dev, root } => fields(&[("scanning", fields(&[("dev", q(dev)), ("root", q(root))]))]),
            Hook::Scanned(r) => fields(&[("scanned", roots(r))]),
            Hook::Roots => fields(&[("roots", "true".into())]),
            Hook::Arguments(r) => fields(&[("arguments", roots(r))]),
            Hook::Start => fields(&[("start", "true".into())]),
            Hook::Items(p) => fields(&[("items", q(p.name()))]),
            Hook::Picked(p, id) => fields(&[("picked", fields(&[("place", q(p.name())), ("id", q(id))]))]),
            Hook::Prepare(b) => fields(&[("prepare", b.json())]),
            Hook::Stop => fields(&[("stop", "true".into())]),
            Hook::Kexec => fields(&[("kexec", "true".into())]),
            Hook::Thread(id) => fields(&[("thread", q(id))]),
            Hook::Get { url, to, max, headers } => fields(&[("get", get_json(url, to, *max, headers))]),
            Hook::Address(t) => fields(&[("address", q(t))]),
            Hook::Open(f) => fields(&[("open", q(f))]),
        }
    }

    pub fn parse(line: &str) -> Option<Hook> {
        let (k, j) = message(line)?;
        let v = j.get(&k)?;
        let roots = || match v {
            Json::List(l) => l.iter().map(Root::from).collect(),
            _ => vec![],
        };
        let text = || if let Json::Str(t) = v { t.clone() } else { String::new() };
        Some(match k.as_str() {
            "early" => Hook::Early,
            "scanning" => Hook::Scanning { dev: str_of(v, "dev"), root: str_of(v, "root") },
            "scanned" => Hook::Scanned(roots()),
            "roots" => Hook::Roots,
            "arguments" => Hook::Arguments(roots()),
            "start" => Hook::Start,
            "items" => Hook::Items(Place::from(&text())?),
            "picked" => Hook::Picked(Place::from(&str_of(v, "place"))?, str_of(v, "id")),
            "prepare" => Hook::Prepare(Boot::from(v)),
            "stop" => Hook::Stop,
            "kexec" => Hook::Kexec,
            "thread" => Hook::Thread(text()),
            "get" => {
                let (url, to, max, headers) = get_from(v);
                Hook::Get { url, to, max, headers }
            }
            "address" => Hook::Address(text()),
            "open" => Hook::Open(text()),
            _ => return None,
        })
    }

    pub fn call(self, p: &dyn Plugin) -> Answer {
        match self {
            Hook::Early => p.early(),
            Hook::Scanning { dev, root } => p.scanning(&dev, &root),
            Hook::Scanned(r) => p.scanned(&r),
            Hook::Roots => return Answer::Roots(p.roots()),
            Hook::Arguments(r) => return Answer::Words(p.arguments(&r)),
            Hook::Start => p.start(),
            Hook::Items(place) => return Answer::Items(p.items(place)),
            Hook::Picked(place, id) => {
                return match p.picked(place, &id) {
                    Picked::Nothing => Answer::Done,
                    Picked::Roots(r) => Answer::Roots(r),
                    Picked::Rescan => Answer::Rescan,
                };
            }
            Hook::Prepare(mut b) => {
                p.prepare(&mut b);
                return Answer::Boot(b);
            }
            Hook::Stop => p.stop(),
            Hook::Kexec => p.kexec(),
            Hook::Thread(id) => p.thread(&id),
            Hook::Get { url, to, max, headers } => {
                return match p.get(&url, &to, max, &headers) {
                    None => Answer::Done,
                    Some(Ok(n)) => Answer::Size(n),
                    Some(Err(GetError::Status(s))) => Answer::Status(s),
                    Some(Err(GetError::Other(e))) => Answer::Error(e),
                };
            }
            Hook::Address(t) => return taken(p.address(&t)),
            Hook::Open(f) => return taken(p.open(&f)),
        }
        Answer::Done
    }
}

/// What [`Plugin::address`] or [`Plugin::open`] said.
fn taken(p: Option<Picked>) -> Answer {
    match p {
        None => Answer::Done,
        Some(Picked::Nothing) => Answer::Roots(vec![]),
        Some(Picked::Roots(r)) => Answer::Roots(r),
        Some(Picked::Rescan) => Answer::Rescan,
    }
}

impl Answer {
    pub fn line(&self) -> String {
        match self {
            Answer::Done => "{}".into(),
            Answer::Roots(r) => fields(&[("roots", list(r, Root::json))]),
            Answer::Words(w) => fields(&[("words", list(w, |w| q(w)))]),
            Answer::Items(i) => fields(&[("items", list(i, Item::json))]),
            Answer::Rescan => fields(&[("rescan", "true".into())]),
            Answer::Boot(b) => fields(&[("boot", b.json())]),
            Answer::Size(n) => fields(&[("size", n.to_string())]),
            Answer::Error(e) => fields(&[("error", q(e))]),
            Answer::Status(s) => fields(&[("status", s.json())]),
        }
    }

    pub fn parse(line: &str) -> Option<Answer> {
        if Json::parse(line)? == Json::Obj(BTreeMap::new()) {
            return Some(Answer::Done);
        }
        let (k, j) = message(line)?;
        Some(match k.as_str() {
            "roots" => Answer::Roots(j.list("roots").iter().map(Root::from).collect()),
            "words" => Answer::Words(words(&j, "words")),
            "items" => Answer::Items(j.list("items").iter().map(Item::from).collect()),
            "rescan" => Answer::Rescan,
            "boot" => Answer::Boot(Boot::from(j.get("boot")?)),
            "size" => Answer::Size(j.num("size")? as u64),
            "error" => Answer::Error(j.str("error")?.into()),
            "status" => Answer::Status(Status::from(j.get("status")?)?),
            _ => return None,
        })
    }
}

impl Status {
    fn json(&self) -> String {
        let mut f = vec![("code", self.code.to_string())];
        if let Some(a) = &self.authenticate {
            f.push(("authenticate", q(a)));
        }
        fields(&f)
    }

    fn from(v: &Json) -> Option<Status> {
        Some(Status { code: v.num("code")? as u16, authenticate: v.str("authenticate").map(Into::into) })
    }
}

impl Disk {
    fn json(&self) -> String {
        fields(&[("dev", q(&self.dev)), ("label", q(&self.label)), ("kind", q(&self.kind)), ("uuid", q(&self.uuid))])
    }
}

fn num(j: &Json, k: &str) -> u64 {
    j.num(k).unwrap_or(0.0) as u64
}

fn yes(j: &Json, k: &str) -> bool {
    j.get(k) == Some(&Json::Bool(true))
}

impl Drive {
    fn json(&self) -> String {
        fields(&[
            ("name", q(&self.name)),
            ("size", self.size.to_string()),
            ("sector", self.sector.to_string()),
            ("removable", self.removable.to_string()),
            ("usb", self.usb.to_string()),
            ("model", q(&self.model)),
            ("psboot", self.psboot.to_string()),
            ("table", q(&self.table)),
            ("first", self.first.to_string()),
            ("end", self.end.to_string()),
            ("fs", q(&self.fs)),
            ("label", q(&self.label)),
            ("parts", list(&self.parts, Part::json)),
        ])
    }

    fn from(j: &Json) -> Drive {
        Drive {
            name: str_of(j, "name"),
            size: num(j, "size"),
            sector: num(j, "sector"),
            removable: yes(j, "removable"),
            usb: yes(j, "usb"),
            model: str_of(j, "model"),
            psboot: yes(j, "psboot"),
            table: str_of(j, "table"),
            first: num(j, "first"),
            end: num(j, "end"),
            fs: str_of(j, "fs"),
            label: str_of(j, "label"),
            parts: j.list("parts").iter().map(Part::from).collect(),
        }
    }
}

impl Part {
    fn json(&self) -> String {
        fields(&[
            ("n", self.n.to_string()),
            ("start", self.start.to_string()),
            ("size", self.size.to_string()),
            ("name", q(&self.name)),
            ("type", q(&self.kind)),
            ("fs", q(&self.fs)),
            ("label", q(&self.label)),
        ])
    }

    fn from(j: &Json) -> Part {
        Part {
            n: num(j, "n") as u32,
            start: num(j, "start"),
            size: num(j, "size"),
            name: str_of(j, "name"),
            kind: str_of(j, "type"),
            fs: str_of(j, "fs"),
            label: str_of(j, "label"),
        }
    }
}

impl ToPlugin {
    pub fn line(&self) -> String {
        match self {
            ToPlugin::Chose(n) => fields(&[("chose", n.to_string())]),
            ToPlugin::Typed(t) => fields(&[("typed", q(t))]),
            ToPlugin::Back => fields(&[("back", "true".into())]),
            ToPlugin::Ok => fields(&[("ok", "true".into())]),
            ToPlugin::Error(e) => fields(&[("error", q(e))]),
            ToPlugin::Status(s) => fields(&[("status", s.json())]),
            ToPlugin::Disks(d) => {
                let list: Vec<String> = d.iter().map(Disk::json).collect();
                fields(&[("disks", format!("[{}]", list.join(",")))])
            }
            ToPlugin::Drives(d) => fields(&[("drives", list(d, Drive::json))]),
            ToPlugin::Text(t) => fields(&[("text", q(t))]),
        }
    }

    pub fn parse(line: &str) -> Option<ToPlugin> {
        let (k, j) = message(line)?;
        let disk = |v: &Json| Disk {
            dev: str_of(v, "dev"),
            label: str_of(v, "label"),
            kind: str_of(v, "kind"),
            uuid: str_of(v, "uuid"),
        };
        Some(match k.as_str() {
            "chose" => ToPlugin::Chose(j.num("chose")? as usize),
            "typed" => ToPlugin::Typed(j.str("typed")?.into()),
            "error" => ToPlugin::Error(j.str("error")?.into()),
            "status" => ToPlugin::Status(Status::from(j.get("status")?)?),
            "text" => ToPlugin::Text(j.str("text")?.into()),
            "disks" => ToPlugin::Disks(j.list("disks").iter().map(disk).collect()),
            "drives" => ToPlugin::Drives(j.list("drives").iter().map(Drive::from).collect()),
            "back" => ToPlugin::Back,
            "ok" => ToPlugin::Ok,
            _ => return None,
        })
    }
}

impl FromPlugin {
    pub fn line(&self) -> String {
        match self {
            FromPlugin::Spawn(id) => fields(&[("spawn", q(id))]),
            FromPlugin::Resolve(h) => fields(&[("resolve", q(h))]),
            FromPlugin::Disks => fields(&[("disks", "true".into())]),
            FromPlugin::Drives => fields(&[("drives", "true".into())]),
            FromPlugin::Mount(d) => fields(&[("mount", q(d))]),
            FromPlugin::Uki(p) => fields(&[("uki", q(p))]),
            FromPlugin::Panic(t) => fields(&[("panic", q(t))]),
            FromPlugin::Choose { head, items, default } => {
                let list: Vec<String> = items.iter().map(Item::json).collect();
                let c = fields(&[
                    ("head", q(head)),
                    ("items", format!("[{}]", list.join(","))),
                    ("default", default.to_string()),
                ]);
                fields(&[("choose", c)])
            }
            FromPlugin::Ask { label, note, text, secret } => {
                let a = fields(&[
                    ("label", q(label)),
                    ("note", q(note)),
                    ("text", q(text)),
                    ("secret", secret.to_string()),
                ]);
                fields(&[("ask", a)])
            }
            FromPlugin::Busy { text, note } => fields(&[("busy", fields(&[("text", q(text)), ("note", q(note))]))]),
            FromPlugin::Tell { label, note } => fields(&[("tell", fields(&[("label", q(label)), ("note", q(note))]))]),
            FromPlugin::Show { head, text } => fields(&[("show", fields(&[("head", q(head)), ("text", q(text))]))]),
            FromPlugin::Boot { title, kernel, initrd, cmdline, root } => {
                let b = fields(&[
                    ("title", q(title)),
                    ("kernel", q(kernel)),
                    ("initrd", q(initrd)),
                    ("cmdline", q(cmdline)),
                    ("root", q(root)),
                ]);
                fields(&[("boot", b)])
            }
            FromPlugin::Get { url, to, max, headers } => fields(&[("get", get_json(url, to, *max, headers))]),
            FromPlugin::Log(t) => fields(&[("log", q(t))]),
            FromPlugin::Restart => fields(&[("restart", "true".into())]),
            FromPlugin::Open(f) => fields(&[("open", q(f))]),
        }
    }

    pub fn parse(line: &str) -> Option<FromPlugin> {
        let (k, j) = message(line)?;
        let v = j.get(&k)?;
        let s = |k| str_of(v, k);
        let text = || match v {
            Json::Str(t) => t.clone(),
            _ => String::new(),
        };
        Some(match k.as_str() {
            "spawn" => FromPlugin::Spawn(text()),
            "resolve" => FromPlugin::Resolve(text()),
            "disks" => FromPlugin::Disks,
            "drives" => FromPlugin::Drives,
            "mount" => FromPlugin::Mount(text()),
            "uki" => FromPlugin::Uki(text()),
            "panic" => FromPlugin::Panic(text()),
            "choose" => FromPlugin::Choose {
                head: s("head"),
                items: v.list("items").iter().map(Item::from).collect(),
                default: v.num("default").unwrap_or(0.0) as usize,
            },
            "ask" => FromPlugin::Ask {
                label: s("label"),
                note: s("note"),
                text: s("text"),
                secret: v.get("secret") == Some(&Json::Bool(true)),
            },
            "busy" => FromPlugin::Busy { text: s("text"), note: s("note") },
            "tell" => FromPlugin::Tell { label: s("label"), note: s("note") },
            "show" => FromPlugin::Show { head: s("head"), text: s("text") },
            "boot" => FromPlugin::Boot {
                title: s("title"),
                kernel: s("kernel"),
                initrd: s("initrd"),
                cmdline: s("cmdline"),
                root: s("root"),
            },
            "get" => {
                let (url, to, max, headers) = get_from(v);
                FromPlugin::Get { url, to, max, headers }
            }
            "log" => FromPlugin::Log(text()),
            "restart" => FromPlugin::Restart,
            "open" => FromPlugin::Open(text()),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn round_trips() {
        let item = Item { id: "a".into(), title: "Browse \"files\"".into(), ..Default::default() };
        let from = [
            FromPlugin::Spawn("scan".into()),
            FromPlugin::Resolve("boot.lan".into()),
            FromPlugin::Disks,
            FromPlugin::Drives,
            FromPlugin::Mount("/dev/vda1".into()),
            FromPlugin::Uki("/a b.efi".into()),
            FromPlugin::Uki(String::new()),
            FromPlugin::Panic("at x".into()),
            FromPlugin::Choose { head: "kroot: /".into(), items: vec![item.clone(), Item::default()], default: 1 },
            FromPlugin::Ask { label: "Arguments".into(), note: String::new(), text: "quiet".into(), secret: true },
            FromPlugin::Busy { text: "x".into(), note: "y".into() },
            FromPlugin::Tell { label: "x".into(), note: String::new() },
            FromPlugin::Show { head: "h".into(), text: "a\nb".into() },
            FromPlugin::Boot {
                title: "t".into(),
                kernel: "/k".into(),
                initrd: String::new(),
                cmdline: "c=1".into(),
                root: "/dev/vda".into(),
            },
            FromPlugin::Boot {
                title: "Install".into(),
                kernel: String::new(),
                initrd: "/usr/lib/a.img\n/tmp/b c.cpio".into(),
                cmdline: String::new(),
                root: String::new(),
            },
            FromPlugin::Get { url: "http://r/v2/".into(), to: "/x".into(), max: 9, headers: vec!["A: b".into()] },
            FromPlugin::Log("hi".into()),
            FromPlugin::Restart,
            FromPlugin::Open("/run/a/b.wim".into()),
        ];
        for m in from {
            assert_eq!(FromPlugin::parse(&m.line()), Some(m));
        }
        let to = [
            ToPlugin::Chose(3),
            ToPlugin::Typed("a b".into()),
            ToPlugin::Back,
            ToPlugin::Ok,
            ToPlugin::Error("no".into()),
            ToPlugin::Status(Status { code: 404, authenticate: None }),
            ToPlugin::Disks(vec![Disk {
                dev: "/dev/vda".into(),
                label: "a".into(),
                kind: "ext4".into(),
                uuid: "u".into(),
            }]),
            ToPlugin::Drives(vec![]),
            ToPlugin::Drives(vec![
                Drive {
                    name: "nvme0n1".into(),
                    size: 2_000_398_934_016,
                    sector: 4096,
                    model: "Disk \"A\"".into(),
                    psboot: true,
                    table: "gpt".into(),
                    first: 24576,
                    end: 2_000_398_913_536,
                    parts: vec![
                        Part {
                            n: 1,
                            start: 1 << 20,
                            size: 512 << 20,
                            name: "EFI system".into(),
                            kind: "c12a7328-f81f-11d2-ba4b-00a0c93ec93b".into(),
                            fs: "vfat".into(),
                            label: "ESP".into(),
                        },
                        Part { n: 3, start: 513 << 20, size: 1 << 30, ..Default::default() },
                    ],
                    ..Default::default()
                },
                Drive {
                    name: "sdb".into(),
                    size: 8 << 30,
                    sector: 512,
                    removable: true,
                    usb: true,
                    fs: "iso9660".into(),
                    label: "LIVE".into(),
                    table: "mbr".into(),
                    parts: vec![Part { n: 5, kind: "0c".into(), ..Default::default() }],
                    ..Default::default()
                },
            ]),
            ToPlugin::Text("/run/x".into()),
        ];
        for m in to {
            assert_eq!(ToPlugin::parse(&m.line()), Some(m));
        }
        assert_eq!(FromPlugin::parse("{\"what\":1}"), None);
        // One key, which says what it is.
        assert_eq!(FromPlugin::parse(r#"{"log":"a","restart":true}"#), None);
        assert_eq!(Hook::parse(r#"{"early":true,"stop":true}"#), None);
        assert_eq!(ToPlugin::parse(r#"{"back":true,"ok":true}"#), None);
        assert_eq!((Answer::parse("{ }"), Answer::parse(r#"{"what":1}"#)), (Some(Answer::Done), None));
        let root = Root { dev: "/run/net".into(), spec: "net".into(), name: "a \"b\"".into(), icon: "net".into() };
        let boot = Boot {
            kernel: "/k".into(),
            options: vec!["quiet".into(), "a=\"b c\"".into()],
            extra: vec![],
            ..Default::default()
        };
        let hooks = [
            Hook::Early,
            Hook::Scanning { dev: "/dev/vda1".into(), root: "/mnt".into() },
            Hook::Scanned(vec![root.clone(), Root::default()]),
            Hook::Roots,
            Hook::Arguments(vec![]),
            Hook::Start,
            Hook::Items(Place::Corner),
            Hook::Picked(Place::Advanced, "browse".into()),
            Hook::Prepare(boot.clone()),
            Hook::Stop,
            Hook::Thread("t".into()),
            Hook::Get { url: "https://a/b".into(), to: "/run/x".into(), max: 1 << 40, headers: vec![] },
            Hook::Get { url: "https://a".into(), to: "/x".into(), max: 1, headers: vec!["Accept: a/b".into()] },
            Hook::Items(Place::Network),
            Hook::Address("quay.io/fedora/fedora-bootc:43".into()),
            Hook::Open("/run/a/b.vhdx".into()),
        ];
        for h in hooks {
            assert_eq!(Hook::parse(&h.line()), Some(h));
        }
        let answers = [
            Answer::Done,
            Answer::Roots(vec![root]),
            Answer::Words(vec!["ip=dhcp".into()]),
            Answer::Items(vec![item]),
            Answer::Rescan,
            Answer::Boot(boot),
            Answer::Size(5 << 30),
            Answer::Error("no".into()),
            Answer::Status(Status { code: 401, authenticate: Some("Bearer realm=\"https://r/t\"".into()) }),
        ];
        for a in answers {
            assert_eq!(Answer::parse(&a.line()), Some(a));
        }
    }
}
