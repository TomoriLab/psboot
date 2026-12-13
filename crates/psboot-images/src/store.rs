//! The image store: `psboot/images/` at the top of a partition (FAT, exFAT or ext4) of a USB drive, holding, in
//! directories of any name, OCI image layouts as `skopeo copy --preserve-digests docker://<image>@<digest> oci:<dir>`
//! writes them. A layout holds an image when its index.json names that image's manifest digest. Beside its
//! index.json a layout has the catalog as it was when its image was stored: what names the image by that digest, and
//! the runtime that installs it. Images stored on different days are each found by their own.
use crate::oci::{self, CONFIG, Descriptor, MANIFEST, Manifest, REF_NAME};
use alloc::format;
use alloc::string::String;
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
        let annotations = name.map(|n| format!(r#","annotations":{{{}:{}}}"#, quote(REF_NAME), quote(n)));
        let index_json = format!(
            r#"{{"schemaVersion":2,"mediaType":"{}","manifests":[{{"mediaType":"{MANIFEST}","digest":"{digest}","size":{}{}}}]}}"#,
            oci::INDEX,
            manifest.len(),
            annotations.unwrap_or_default()
        );
        Ok(Plan { digest: digest.into(), blobs, index_json })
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
                r#"{{"schemaVersion":2,"mediaType":"application/vnd.oci.image.index.v1+json","manifests":[{{"mediaType":"application/vnd.oci.image.manifest.v1+json","digest":"{digest}","size":{},"annotations":{{"org.opencontainers.image.ref.name":"stable"}}}}]}}"#,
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
}
