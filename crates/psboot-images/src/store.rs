//! The image store: `psboot/images/` at the top of a partition (FAT, exFAT or ext4) of a USB drive, holding, in
//! directories of any name, OCI image layouts as `skopeo copy --preserve-digests docker://<image>@<digest> oci:<dir>`
//! writes them. A layout holds an image when its index.json names that image's manifest digest. Beside its
//! index.json a layout has the catalog as it was when its image was stored: what names the image by that digest, and
//! the runtime that installs it. Images stored on different days are each found by their own. A runtime named by an
//! image index's digest is kept with its index: index.json names the index, then the index's manifest for each
//! architecture stored there, with its platform ([`Plan::through`]).
use crate::oci::{self, CONFIG, Descriptor, INDEX, ImagePlatform, MANIFEST, Manifest, Platform, REF_NAME};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use psboot_json::{Json, quote};

pub const DIR: &str = "psboot/images";
/// In a layout's directory: the catalog its image was stored by.
pub const CATALOG: &str = "catalog.json";
/// A layout's files besides its blobs.
pub const OCI_LAYOUT: &str = "oci-layout";
pub const INDEX_JSON: &str = "index.json";
/// `oci-layout`'s bytes, as skopeo writes them.
pub const LAYOUT_VERSION: &str = r#"{"imageLayoutVersion":"1.0.0"}"#;

/// Whether a layout's `oci-layout` is one of version 1.
pub fn layout(oci_layout: &str) -> Result<(), String> {
    let v = Json::parse(oci_layout).and_then(|j| j.str("imageLayoutVersion").map(String::from));
    match v {
        Some(v) if v.split('.').next() == Some("1") => Ok(()),
        Some(v) => Err(format!("an image layout of version {v}, not 1")),
        None => Err("not an image layout's oci-layout".into()),
    }
}

/// The manifests a layout's index.json names.
pub fn manifests(index_json: &str) -> Result<Vec<Descriptor>, String> {
    match Manifest::parse(index_json) {
        Some(Manifest::Index(m)) => Ok(m),
        _ => Err("not an image layout's index.json".into()),
    }
}

/// Whether the layout whose index.json is this holds the manifest `digest`.
pub fn holds(index_json: &str, digest: &str) -> Result<bool, String> {
    Ok(manifests(index_json)?.iter().any(|m| m.digest == digest))
}

/// Whether it holds the manifest `digest` for `p`: as [`holds`] when that is an image's manifest; when it is an
/// index ([`Plan::through`]), only with the index's manifest for `p` beside it in index.json (or, in an index without
/// platforms, any manifest).
pub fn holds_for(index_json: &str, digest: &str, p: &Platform) -> Result<bool, String> {
    let m = manifests(index_json)?;
    let Some(e) = m.iter().find(|m| m.digest == digest) else { return Ok(false) };
    if e.media_type != INDEX {
        return Ok(true);
    }
    let beside: Vec<Descriptor> = m.iter().filter(|m| m.media_type != INDEX).cloned().collect();
    if beside.iter().all(|m| m.platform.is_none()) {
        return Ok(!beside.is_empty());
    }
    Ok(oci::pick(&beside, p).is_some())
}

/// Of the layouts `(directory, its index.json)`, the first that holds `digest`; one that cannot be read is passed.
pub fn find<'a>(layouts: impl IntoIterator<Item = (&'a str, &'a str)>, digest: &str) -> Option<&'a str> {
    layouts.into_iter().find(|(_, i)| holds(i, digest) == Ok(true)).map(|(d, _)| d)
}

/// A directory's name for an image: its name and tag, in letters FAT keeps (lowercase, digits, `.`, `_`, `-`).
pub fn layout_name(name: &str, tag: &str) -> String {
    let safe = |c: char| if c.is_ascii_alphanumeric() || "._-".contains(c) { c.to_ascii_lowercase() } else { '-' };
    let n: String = format!("{name}-{tag}").chars().map(safe).collect();
    n.trim_start_matches('.').into()
}

/// The file system a store is on, by the largest file it holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileSystem {
    /// FAT12, 16, 32: 4 GiB less a byte.
    Fat,
    ExFat,
    /// 16 TiB with 4 KiB blocks.
    Ext4,
}

impl FileSystem {
    /// By blkid's TYPE.
    pub fn of(kind: &str) -> Option<FileSystem> {
        match kind {
            "vfat" | "msdos" => Some(FileSystem::Fat),
            "exfat" => Some(FileSystem::ExFat),
            "ext4" => Some(FileSystem::Ext4),
            _ => None,
        }
    }

    pub fn max_file(self) -> u64 {
        match self {
            FileSystem::Fat => u32::MAX as u64,
            FileSystem::ExFat => u64::MAX,
            FileSystem::Ext4 => 16 << 40,
        }
    }
}

/// A file of a layout: a blob, where it goes and how big it is.
#[derive(Debug, PartialEq, Eq)]
pub struct Blob {
    pub digest: String,
    pub size: u64,
    /// In the layout's directory: blobs/sha256/<hex>.
    pub path: String,
}

/// How an image manifest goes into a layout of its own: the blobs, written first (the manifest's own last), then the
/// catalog to [`CATALOG`], [`LAYOUT_VERSION`] to [`OCI_LAYOUT`] and `index_json` to [`INDEX_JSON`], so that a layout
/// cut short holds nothing.
#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    pub digest: String,
    pub blobs: Vec<Blob>,
    pub index_json: String,
    /// The index it is reached through ([`Plan::through`]), its blob one of `blobs`.
    pub index: Option<String>,
}

/// A descriptor as index.json has it.
fn entry(media_type: &str, digest: &str, size: u64, platform: Option<&ImagePlatform>, name: Option<&str>) -> String {
    let mut e = format!(r#"{{"mediaType":{},"digest":{},"size":{size}"#, quote(media_type), quote(digest));
    if let Some(p) = platform {
        let field = |k: &str, v: &Option<String>| v.as_deref().map(|v| format!(",{}:{}", quote(k), quote(v)));
        let fields = [("architecture", &p.architecture), ("os", &p.os), ("variant", &p.variant)];
        let fields: String = fields.iter().filter_map(|(k, v)| field(k, v)).collect();
        e += &format!(r#","platform":{{{}}}"#, fields.trim_start_matches(','));
    }
    if let Some(n) = name {
        e += &format!(r#","annotations":{{{}:{}}}"#, quote(REF_NAME), quote(n));
    }
    e + "}"
}

fn index_json(entries: &[String]) -> String {
    format!(r#"{{"schemaVersion":2,"manifests":[{}]}}"#, entries.join(","))
}

impl Plan {
    /// For the manifest `manifest`, which the registry sent for `digest`; `name` is index.json's ref name
    /// (skopeo's `oci:<dir>:<name>`), or none as `oci:<dir>` writes it.
    pub fn new(manifest: &[u8], digest: &str, name: Option<&str>) -> Result<Plan, String> {
        oci::sha256(digest)?;
        if oci::digest(manifest) != digest {
            return Err(format!("{digest}: the manifest is not what it names"));
        }
        let text = core::str::from_utf8(manifest).map_err(|_| format!("{digest}: the manifest is not text"))?;
        let image = match Manifest::parse(text) {
            Some(Manifest::Image(i)) => i,
            Some(Manifest::Index(_)) => return Err(format!("{digest}: an index, not one image's manifest")),
            None => return Err(format!("{digest}: the manifest is not JSON")),
        };
        // An OCI layout keeps only OCI manifests: skopeo would convert another, which changes its digest.
        let config = image.config.as_ref().ok_or_else(|| format!("{digest}: a manifest without a config"))?;
        let oci = match image.media_type.as_deref() {
            Some(m) => m == MANIFEST,
            None => config.media_type == CONFIG,
        };
        if !oci {
            let m = image.media_type.as_deref().unwrap_or(&config.media_type);
            return Err(format!("{digest}: a {m} manifest, which an OCI layout does not keep as it is"));
        }
        if image.layers.is_empty() {
            return Err(format!("{digest}: a manifest without layers"));
        }
        let mut blobs: Vec<Blob> = Vec::new();
        for d in core::iter::once(config).chain(&image.layers) {
            let (digest, size) = d.checked()?;
            if !blobs.iter().any(|b| b.digest == digest) {
                blobs.push(Blob { digest: digest.into(), size, path: oci::blob_path(digest)? });
            }
        }
        blobs.push(Blob { digest: digest.into(), size: manifest.len() as u64, path: oci::blob_path(digest)? });
        let index_json = index_json(&[entry(MANIFEST, digest, manifest.len() as u64, None, name)]);
        Ok(Plan { digest: digest.into(), blobs, index_json, index: None })
    }

    /// The same manifest, reached through the image index `index`, which the registry sent for `index_digest` and
    /// which names it: the index goes into the layout too, and index.json names the index, then the manifest with
    /// its platform, then `also`'s manifests for other platforms (those a layout of this index has already), so
    /// that the layout is found by the index's digest and says which platforms it has ([`holds_for`]).
    pub fn through(mut self, index: &[u8], index_digest: &str, also: &[Descriptor]) -> Result<Plan, String> {
        oci::sha256(index_digest)?;
        if oci::digest(index) != index_digest {
            return Err(format!("{index_digest}: the index is not what it names"));
        }
        let text = core::str::from_utf8(index).map_err(|_| format!("{index_digest}: the index is not text"))?;
        let Some(Manifest::Index(m)) = Manifest::parse(text) else {
            return Err(format!("{index_digest}: not an index"));
        };
        let d = m.iter().find(|m| m.digest == self.digest);
        let d = d.ok_or_else(|| format!("{index_digest}: the index does not name {}", self.digest))?;
        let size = self.blobs.last().map_or(0, |b| b.size);
        let mut entries = vec![
            entry(INDEX, index_digest, index.len() as u64, None, None),
            entry(MANIFEST, &self.digest, size, d.platform.as_ref(), None),
        ];
        for o in also.iter().filter(|o| o.media_type != INDEX && o.digest != self.digest && o.platform.is_some()) {
            if let (Ok(_), Some(size)) = (oci::sha256(&o.digest), o.size) {
                entries.push(entry(MANIFEST, &o.digest, size, o.platform.as_ref(), None));
            }
        }
        self.blobs.push(Blob {
            digest: index_digest.into(),
            size: index.len() as u64,
            path: oci::blob_path(index_digest)?,
        });
        self.index_json = index_json(&entries);
        self.index = Some(index_digest.into());
        Ok(self)
    }

    /// The bytes it writes.
    pub fn total(&self) -> u64 {
        self.blobs.iter().map(|b| b.size).sum::<u64>() + (LAYOUT_VERSION.len() + self.index_json.len()) as u64
    }

    /// Whether `fs` holds each blob: to know before a download starts.
    pub fn fits(&self, fs: FileSystem) -> Result<(), String> {
        match self.blobs.iter().find(|b| b.size > fs.max_file()) {
            Some(b) => Err(format!(
                "{}: {} MiB, more than a file on {fs:?} holds ({} MiB)",
                b.digest,
                b.size.div_ceil(1 << 20),
                fs.max_file() >> 20
            )),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    fn d(c: char) -> String {
        format!("sha256:{}", c.to_string().repeat(64))
    }

    /// An image manifest as podman pushes ours: OCI, a config, zstd or gzip layers.
    fn manifest(big: u64) -> String {
        format!(
            r#"{{
  "schemaVersion": 2,
  "mediaType": "application/vnd.oci.image.manifest.v1+json",
  "config": {{"mediaType": "application/vnd.oci.image.config.v1+json", "digest": "{}", "size": 15210}},
  "layers": [
    {{"mediaType": "application/vnd.oci.image.layer.v1.tar+gzip", "digest": "{}", "size": {big}}},
    {{"mediaType": "application/vnd.oci.image.layer.v1.tar+gzip", "digest": "{}", "size": 1048576}},
    {{"mediaType": "application/vnd.oci.image.layer.v1.tar+gzip", "digest": "{}", "size": 1048576}}
  ],
  "annotations": {{"org.opencontainers.image.created": "2026-12-01T00:00:00Z"}}
}}"#,
            d('c'),
            d('a'),
            d('b'),
            d('b')
        )
    }

    #[test]
    fn plans_a_layout() {
        let m = manifest(2 << 30);
        let digest = oci::digest(m.as_bytes());
        let p = Plan::new(m.as_bytes(), &digest, Some("stable")).unwrap();
        let got: Vec<_> = p.blobs.iter().map(|b| (b.digest.as_str(), b.size)).collect();
        let (a, b, c) = (d('a'), d('b'), d('c'));
        assert_eq!(got, [(c.as_str(), 15210), (a.as_str(), 2 << 30), (b.as_str(), 1 << 20), (&digest, m.len() as u64)]);
        assert_eq!(p.blobs[0].path, format!("blobs/sha256/{}", "c".repeat(64)));
        assert_eq!(
            p.index_json,
            format!(
                r#"{{"schemaVersion":2,"manifests":[{{"mediaType":"application/vnd.oci.image.manifest.v1+json","digest":"{digest}","size":{},"annotations":{{"org.opencontainers.image.ref.name":"stable"}}}}]}}"#,
                m.len()
            )
        );
        assert!(holds(&p.index_json, &digest).unwrap() && !holds(&p.index_json, &a).unwrap());
        let unnamed = Plan::new(m.as_bytes(), &digest, None).unwrap();
        assert_eq!(manifests(&unnamed.index_json).unwrap()[0].ref_name, None);
        assert_eq!(manifests(&p.index_json).unwrap()[0].ref_name.as_deref(), Some("stable"));
        assert_eq!(p.total(), 15210 + (2 << 30) + (1 << 20) + m.len() as u64 + 30 + p.index_json.len() as u64);
        assert_eq!(layout(LAYOUT_VERSION), Ok(()));
        assert!(p.fits(FileSystem::Fat).is_ok());
    }

    #[test]
    fn a_blob_over_4_gib_on_fat() {
        let m = manifest(5 << 30);
        let p = Plan::new(m.as_bytes(), &oci::digest(m.as_bytes()), None).unwrap();
        assert_eq!(
            p.fits(FileSystem::Fat),
            Err(format!("{}: 5120 MiB, more than a file on Fat holds (4095 MiB)", d('a')))
        );
        assert!(p.fits(FileSystem::ExFat).is_ok() && p.fits(FileSystem::Ext4).is_ok());
        let m = manifest(u32::MAX as u64);
        let p = Plan::new(m.as_bytes(), &oci::digest(m.as_bytes()), None).unwrap();
        assert!(p.fits(FileSystem::Fat).is_ok());
        assert_eq!(FileSystem::of("vfat"), Some(FileSystem::Fat));
        assert_eq!(FileSystem::of("ntfs"), None);
    }

    #[test]
    fn refuses() {
        let m = manifest(1);
        let digest = oci::digest(m.as_bytes());
        let e = |m: &str, d: &str| Plan::new(m.as_bytes(), d, None).unwrap_err();
        assert_eq!(e(&m, &d('a')), format!("{}: the manifest is not what it names", d('a')));
        assert_eq!(e(&m, "sha256:x"), "sha256:x: not a sha256 digest");
        let docker = m.replace(
            "application/vnd.oci.image.manifest.v1+json",
            "application/vnd.docker.distribution.manifest.v2+json",
        );
        assert_eq!(
            e(&docker, &oci::digest(docker.as_bytes())),
            format!(
                "{}: a application/vnd.docker.distribution.manifest.v2+json manifest, which an OCI layout does not keep as it is",
                oci::digest(docker.as_bytes())
            )
        );
        let index = format!(r#"{{"schemaVersion":2,"manifests":[{{"digest":"{digest}","size":1}}]}}"#);
        assert!(e(&index, &oci::digest(index.as_bytes())).ends_with("an index, not one image's manifest"));
        let no_size = m.replace(", \"size\": 1}", "}");
        assert_eq!(e(&no_size, &oci::digest(no_size.as_bytes())), format!("{}: no size", d('a')));
        let bare = r#"{"schemaVersion":2,"config":{"mediaType":"application/vnd.oci.image.config.v1+json","digest":"x"},"layers":[]}"#;
        assert!(e(bare, &oci::digest(bare.as_bytes())).ends_with("a manifest without layers"));
        assert!(layout(r#"{"imageLayoutVersion":"2.0.0"}"#).is_err() && layout("{}").is_err());
        assert!(holds("[]", &digest).is_err());
    }

    /// index.json as skopeo writes it, with a name (`oci:<dir>:stable`) and without; the store's layouts found by
    /// digest.
    #[test]
    fn finds_a_layout() {
        let named = format!(
            r#"{{"schemaVersion":2,"mediaType":"application/vnd.oci.image.index.v1+json","manifests":[{{"mediaType":"application/vnd.oci.image.manifest.v1+json","digest":"{}","size":1404,"annotations":{{"org.opencontainers.image.ref.name":"stable"}}}}]}}"#,
            d('a')
        );
        let unnamed = format!(
            r#"{{"schemaVersion":2,"mediaType":"application/vnd.oci.image.index.v1+json","manifests":[{{"mediaType":"application/vnd.oci.image.manifest.v1+json","digest":"{}","size":1404}}]}}"#,
            d('b')
        );
        let layouts = [("broken", "{"), ("bazzite-stable", named.as_str()), ("bluefin-lts", unnamed.as_str())];
        assert_eq!(find(layouts.iter().copied(), &d('a')), Some("bazzite-stable"));
        assert_eq!(find(layouts.iter().copied(), &d('b')), Some("bluefin-lts"));
        assert_eq!(find(layouts.iter().copied(), &d('c')), None);
        assert_eq!(layout_name("bazzite", "stable"), "bazzite-stable");
        assert_eq!(layout_name("Fedora/Kinoite", "4:3"), "fedora-kinoite-4-3");
        assert_eq!(layout_name("..x", "y"), "x-y");
    }

    /// A runtime's manifest reached through its index: index.json names the index, the manifest with its platform,
    /// and the other platforms' a layout had already; it holds the index's digest for those platforms only.
    #[test]
    fn through_an_index() {
        let m = manifest(1);
        let md = oci::digest(m.as_bytes());
        let entry = |d: &str, arch: &str| {
            format!(
                r#"{{"mediaType":"{MANIFEST}","digest":"{d}","size":{},"platform":{{"architecture":"{arch}","os":"linux"}}}}"#,
                m.len()
            )
        };
        let index = format!(
            r#"{{"schemaVersion":2,"mediaType":"{INDEX}","manifests":[{},{}]}}"#,
            entry(&d('9'), "amd64"),
            entry(&md, "arm64")
        );
        let id = oci::digest(index.as_bytes());
        let plan =
            |also: &[Descriptor]| Plan::new(m.as_bytes(), &md, None).unwrap().through(index.as_bytes(), &id, also);
        let p = plan(&[]).unwrap();
        assert_eq!((p.digest.as_str(), p.index.as_deref()), (md.as_str(), Some(id.as_str())));
        assert_eq!(p.blobs.last().map(|b| (b.digest.as_str(), b.size)), Some((id.as_str(), index.len() as u64)));
        assert_eq!(
            p.index_json,
            format!(
                r#"{{"schemaVersion":2,"manifests":[{{"mediaType":"{INDEX}","digest":"{id}","size":{}}},{}]}}"#,
                index.len(),
                entry(&md, "arm64")
            )
        );
        let (amd64, arm64) = (Platform { arch: "amd64", variant: None }, Platform { arch: "arm64", variant: None });
        assert_eq!(
            (holds_for(&p.index_json, &id, &arm64), holds_for(&p.index_json, &id, &amd64)),
            (Ok(true), Ok(false))
        );
        assert_eq!(holds_for(&p.index_json, &d('1'), &arm64), Ok(false));
        assert!(holds(&p.index_json, &id).unwrap());
        // The other platform's, which the layout had: kept; the index and this manifest are not named twice.
        let had = manifests(&p.index_json).unwrap();
        let amd = Descriptor {
            size: Some(7),
            ..Descriptor::read(&psboot_json::Json::parse(&entry(&d('9'), "amd64")).unwrap())
        };
        let both = plan(&[had, vec![amd]].concat()).unwrap();
        assert_eq!(manifests(&both.index_json).unwrap().len(), 3);
        assert_eq!(
            (holds_for(&both.index_json, &id, &arm64), holds_for(&both.index_json, &id, &amd64)),
            (Ok(true), Ok(true))
        );
        // A plain manifest's layout holds it for any platform.
        let plain = Plan::new(m.as_bytes(), &md, None).unwrap();
        assert_eq!(holds_for(&plain.index_json, &md, &amd64), Ok(true));
        // An index that is not what it names, or does not name the manifest.
        assert!(Plan::new(m.as_bytes(), &md, None).unwrap().through(index.as_bytes(), &d('1'), &[]).is_err());
        let other = index.replace(&md, &d('8'));
        let e =
            Plan::new(m.as_bytes(), &md, None).unwrap().through(other.as_bytes(), &oci::digest(other.as_bytes()), &[]);
        assert!(e.unwrap_err().ends_with(&format!("the index does not name {md}")));
    }
}
