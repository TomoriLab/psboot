//! OCI image manifests, indexes and their descriptors (image-spec v1.1), and sha256 digests.
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use psboot_json::Json;
use sha2::Digest as _;

pub const MANIFEST: &str = "application/vnd.oci.image.manifest.v1+json";
pub const INDEX: &str = "application/vnd.oci.image.index.v1+json";
pub const CONFIG: &str = "application/vnd.oci.image.config.v1+json";
pub const DOCKER_MANIFEST: &str = "application/vnd.docker.distribution.manifest.v2+json";
pub const DOCKER_LIST: &str = "application/vnd.docker.distribution.manifest.list.v2+json";
/// A descriptor's name in an image layout's index.json: skopeo's `oci:<dir>:<name>`.
pub const REF_NAME: &str = "org.opencontainers.image.ref.name";

/// `d` when it is a SHA-256 digest: nothing else could be checked, so any other algorithm is refused.
pub fn sha256(d: &str) -> Result<&str, String> {
    let hex = d.strip_prefix("sha256:").unwrap_or_default();
    if hex.len() == 64 && hex.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)) {
        Ok(d)
    } else {
        Err(format!("{d}: not a sha256 digest"))
    }
}

/// Where an image layout keeps the blob `d`: `blobs/sha256/<hex>`.
pub fn blob_path(d: &str) -> Result<String, String> {
    Ok(format!("blobs/sha256/{}", &sha256(d)?["sha256:".len()..]))
}

/// "sha256:<hex>" of what is fed to it, a piece at a time.
#[derive(Clone, Default)]
pub struct Sha256(sha2::Sha256);

impl Sha256 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn update(&mut self, b: &[u8]) {
        self.0.update(b);
    }

    pub fn finish(self) -> String {
        format!("sha256:{}", self.0.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>())
    }
}

/// "sha256:<hex>" of `b`.
pub fn digest(b: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(b);
    h.finish()
}

/// A blob checked as it comes: no more than its size, then its digest.
pub struct Check {
    digest: String,
    size: Option<u64>,
    got: u64,
    hash: Sha256,
}

impl Check {
    pub fn new(digest: &str, size: Option<u64>) -> Result<Check, String> {
        Ok(Check { digest: sha256(digest)?.into(), size, got: 0, hash: Sha256::new() })
    }

    pub fn update(&mut self, b: &[u8]) -> Result<(), String> {
        self.got = self.got.saturating_add(b.len() as u64);
        if let Some(s) = self.size.filter(|&s| self.got > s) {
            return Err(format!("{}: more than its {s} bytes", self.digest));
        }
        self.hash.update(b);
        Ok(())
    }

    pub fn finish(self) -> Result<(), String> {
        if let Some(s) = self.size.filter(|&s| self.got != s) {
            return Err(format!("{}: {} bytes, not {s}", self.digest, self.got));
        }
        match self.hash.finish() {
            d if d == self.digest => Ok(()),
            d => Err(format!("{}: the data's digest is {d}", self.digest)),
        }
    }
}

/// An image's or a descriptor's os, architecture and variant, as written.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImagePlatform {
    pub os: Option<String>,
    pub architecture: Option<String>,
    pub variant: Option<String>,
}

impl ImagePlatform {
    fn read(j: &Json) -> ImagePlatform {
        let s = |k| j.str(k).map(String::from);
        ImagePlatform { os: s("os"), architecture: s("architecture"), variant: s("variant") }
    }

    /// What an image's config says it is for; None when it is not JSON or names no architecture.
    pub fn of_config(text: &str) -> Option<ImagePlatform> {
        Some(ImagePlatform::read(&Json::parse(text)?)).filter(|p| p.architecture.is_some())
    }
}

/// The OCI architecture of the machine this is built for, as Go's GOARCH names it.
pub const ARCH: &str = if cfg!(target_arch = "x86_64") {
    "amd64"
} else if cfg!(target_arch = "aarch64") {
    "arm64"
} else if cfg!(target_arch = "x86") {
    "386"
} else if cfg!(target_arch = "arm") {
    "arm"
} else if cfg!(target_arch = "riscv64") {
    "riscv64"
} else if cfg!(target_arch = "loongarch64") {
    "loong64"
} else if cfg!(all(target_arch = "powerpc64", target_endian = "little")) {
    "ppc64le"
} else if cfg!(target_arch = "s390x") {
    "s390x"
} else {
    "unknown"
};

/// An OCI platform's architecture and variant: amd64, arm64/v8.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Platform<'a> {
    pub arch: &'a str,
    pub variant: Option<&'a str>,
}

impl Platform<'static> {
    /// The machine's: [`ARCH`], any variant.
    pub const NATIVE: Platform<'static> = Platform { arch: ARCH, variant: None };
}

impl Platform<'_> {
    /// Whether an index's platform or an image's config is for it; a variant missing on either side fits, as in
    /// containerd.
    pub fn fits(&self, p: &ImagePlatform) -> bool {
        let variant = match (p.variant.as_deref(), self.variant) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        };
        p.architecture.as_deref() == Some(self.arch) && variant
    }
}

impl core::fmt::Display for Platform<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        match self.variant {
            Some(v) => write!(f, "{}/{v}", self.arch),
            None => f.write_str(self.arch),
        }
    }
}

/// A descriptor as written: what is missing is empty or None, for [`Descriptor::checked`] to refuse where it
/// matters.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Descriptor {
    pub media_type: String,
    pub digest: String,
    pub size: Option<u64>,
    /// [`REF_NAME`]
    pub ref_name: Option<String>,
    pub platform: Option<ImagePlatform>,
}

impl Descriptor {
    pub fn read(j: &Json) -> Descriptor {
        Descriptor {
            media_type: j.str("mediaType").unwrap_or_default().into(),
            digest: j.str("digest").unwrap_or_default().into(),
            size: j
                .num("size")
                .filter(|&n| (0.0..=(1u64 << 53) as f64).contains(&n) && n as u64 as f64 == n)
                .map(|n| n as u64),
            ref_name: j.get("annotations").and_then(|a| a.str(REF_NAME)).map(String::from),
            platform: j.get("platform").map(ImagePlatform::read),
        }
    }

    /// Its digest and size, when it has both and the digest is sha256.
    pub fn checked(&self) -> Result<(&str, u64), String> {
        let d = sha256(&self.digest)?;
        Ok((d, self.size.ok_or_else(|| format!("{d}: no size"))?))
    }
}

/// An image manifest: its config, when it names one, and its layers, bottom first.
#[derive(Debug, PartialEq, Eq)]
pub struct Image {
    pub media_type: Option<String>,
    pub config: Option<Descriptor>,
    pub layers: Vec<Descriptor>,
}

/// What a registry or a layout names by a manifest's digest.
#[derive(Debug, PartialEq, Eq)]
pub enum Manifest {
    /// An image index or a Docker manifest list: its manifests, one per platform and the like.
    Index(Vec<Descriptor>),
    Image(Image),
}

impl Manifest {
    /// None when it is not JSON.
    pub fn parse(text: &str) -> Option<Manifest> {
        let m = Json::parse(text)?;
        if m.get("manifests").is_some() {
            return Some(Manifest::Index(m.list("manifests").iter().map(Descriptor::read).collect()));
        }
        let config = m.get("config").filter(|c| c.str("digest").is_some()).map(Descriptor::read);
        let layers = m.list("layers").iter().map(Descriptor::read).collect();
        Some(Manifest::Image(Image { media_type: m.str("mediaType").map(String::from), config, layers }))
    }
}

/// An index's linux manifest for `p`.
pub fn pick<'a>(manifests: &'a [Descriptor], p: &Platform) -> Option<&'a Descriptor> {
    manifests.iter().find(|d| d.platform.as_ref().is_some_and(|x| x.os.as_deref() == Some("linux") && p.fits(x)))
}

impl core::fmt::Display for ImagePlatform {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        Platform { arch: self.architecture.as_deref().unwrap_or_default(), variant: self.variant.as_deref() }.fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use alloc::vec;

    pub const EMPTY: &str = "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    #[test]
    fn digests() {
        assert_eq!(digest(b""), EMPTY);
        let mut h = Sha256::new();
        h.update(b"a");
        h.update(b"bc");
        assert_eq!(h.finish(), "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let d = format!("sha256:{}", "0a".repeat(32));
        assert_eq!(blob_path(&d).unwrap(), format!("blobs/sha256/{}", "0a".repeat(32)));
        assert!(sha256(&format!("sha256:{}/../x", "0a".repeat(30))).is_err());
        assert!(sha256(&format!("sha512:{}", "0a".repeat(64))).is_err());
        assert!(sha256(&d.to_uppercase().replace("SHA256", "sha256")).is_err());
        assert!(blob_path("sha256:../../x").is_err());
    }

    #[test]
    fn checks() {
        let abc = "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let run = |d: &str, size, parts: &[&[u8]]| {
            let mut c = Check::new(d, size)?;
            parts.iter().try_for_each(|p| c.update(p))?;
            c.finish()
        };
        assert_eq!(run(abc, Some(3), &[b"a", b"bc"]), Ok(()));
        assert_eq!(run(abc, None, &[b"abc"]), Ok(()));
        assert_eq!(run(abc, Some(3), &[b"ab", b"cd"]), Err(format!("{abc}: more than its 3 bytes")));
        assert_eq!(run(abc, Some(3), &[b"ab"]), Err(format!("{abc}: 2 bytes, not 3")));
        let other = format!("sha256:{}", "0".repeat(64));
        assert_eq!(run(&other, Some(3), &[b"abc"]), Err(format!("{other}: the data's digest is {abc}")));
        assert!(Check::new("sha256:abc", None).is_err());
    }

    #[test]
    fn manifests() {
        let d = |c: char| format!("sha256:{}", c.to_string().repeat(64));
        let index = format!(
            r#"{{"schemaVersion":2,"mediaType":"{INDEX}","manifests":[
              {{"mediaType":"{MANIFEST}","digest":"{}","size":10,"platform":{{"architecture":"arm64","os":"linux","variant":"v8"}}}},
              {{"mediaType":"{MANIFEST}","digest":"{}","size":11,"platform":{{"architecture":"unknown","os":"unknown"}}}},
              {{"mediaType":"{MANIFEST}","digest":"{}","size":12,"platform":{{"architecture":"amd64","os":"linux"}}}}]}}"#,
            d('a'),
            d('b'),
            d('c')
        );
        let Some(Manifest::Index(m)) = Manifest::parse(&index) else { panic!() };
        let amd64 = Platform { arch: "amd64", variant: None };
        assert_eq!(pick(&m, &amd64).unwrap().digest, d('c'));
        assert_eq!(pick(&m, &Platform { arch: "arm64", variant: Some("v8") }).unwrap().size, Some(10));
        assert!(pick(&m, &Platform { arch: "arm64", variant: Some("v7") }).is_none());
        assert!(pick(&m[..2], &amd64).is_none());
        let image = format!(
            r#"{{"schemaVersion":2,"mediaType":"{MANIFEST}",
              "config":{{"mediaType":"{CONFIG}","digest":"{}","size":7023}},
              "layers":[{{"mediaType":"application/vnd.oci.image.layer.v1.tar+zstd","digest":"{}","size":5000000000,
                "annotations":{{"org.opencontainers.image.title":"x"}}}},
                {{"mediaType":"application/vnd.oci.image.layer.v1.tar+gzip","digest":"{}","size":-1}}]}}"#,
            d('a'),
            d('b'),
            d('c')
        );
        let Some(Manifest::Image(i)) = Manifest::parse(&image) else { panic!() };
        assert_eq!(i.media_type.as_deref(), Some(MANIFEST));
        assert_eq!(i.config.as_ref().unwrap().checked(), Ok((d('a').as_str(), 7023)));
        assert_eq!(i.layers[0].checked(), Ok((d('b').as_str(), 5_000_000_000)));
        assert_eq!(i.layers[1].size, None);
        assert_eq!(i.layers[1].checked(), Err(format!("{}: no size", d('c'))));
        let Some(Manifest::Image(i)) = Manifest::parse(r#"{"config":{"size":1},"layers":[{"digest":"x"}]}"#) else {
            panic!()
        };
        assert_eq!((i.config, i.layers[0].checked()), (None, Err("x: not a sha256 digest".into())));
        assert_eq!(Manifest::parse("not json"), None);
        assert_eq!(Manifest::parse(r#"{"manifests":1}"#), Some(Manifest::Index(vec![])));
    }

    #[test]
    fn platforms() {
        let arm = Platform { arch: "arm64", variant: Some("v8") };
        let fits = |p: &Platform, j: &str| p.fits(&ImagePlatform::of_config(j).unwrap());
        assert!(fits(&arm, r#"{"architecture":"arm64","variant":"v8"}"#));
        assert!(fits(&arm, r#"{"architecture":"arm64"}"#));
        assert!(!fits(&arm, r#"{"architecture":"arm64","variant":"v7"}"#));
        assert!(!fits(&arm, r#"{"architecture":"arm","variant":"v8"}"#));
        assert!(fits(&Platform { arch: "amd64", variant: None }, r#"{"architecture":"amd64","variant":"v3"}"#));
        assert_eq!(ImagePlatform::of_config(r#"{"os":"linux"}"#), None);
        assert_eq!(ImagePlatform::of_config("x"), None);
        assert_eq!(format!("{arm}"), "arm64/v8");
        assert_eq!(ImagePlatform::of_config(r#"{"architecture":"arm","variant":"v7"}"#).unwrap().to_string(), "arm/v7");
        let native = if cfg!(target_arch = "aarch64") { "arm64" } else { "amd64" };
        assert_eq!(Platform::NATIVE, Platform { arch: native, variant: None });
    }
}
