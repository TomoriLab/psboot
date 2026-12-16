//! The image catalog, version 3 (https://images.psboot.dev/catalog.json, the images repository's catalog.yml
//! writes it): by platform (ps5, asahi) the method that installs its images, the runtime that method runs in, and
//! the images, each by a reference with a tag and, once pushed, the digest of the manifest that tag named.
use crate::oci;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use psboot_json::Json;

pub const URL: &str = "https://images.psboot.dev/catalog.json";
pub const VERSION: u64 = 3;

#[derive(Debug, PartialEq)]
pub struct Catalog {
    pub platforms: BTreeMap<String, List>,
}

/// One platform's list.
#[derive(Debug, Default, PartialEq)]
pub struct List {
    /// How its images install: "bootc".
    pub method: Option<String>,
    /// `<repository>@sha256:<hex>`
    pub runtime: Option<String>,
    pub images: Vec<Entry>,
    pub per_release: Vec<PerRelease>,
}

/// An image at its base's tag.
#[derive(Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    pub base: String,
    pub kernel: Option<String>,
    /// `ghcr.io/<owner>/<platform>-<name>:<tag>`
    pub image: String,
    pub tag: String,
    /// Its image's other tags that named the same manifest when the catalog was made.
    pub aliases: Vec<String>,
    pub digest: Option<String>,
}

/// An image built for each of its base's releases.
#[derive(Debug, PartialEq)]
pub struct PerRelease {
    pub name: String,
    pub base: String,
    pub image: String,
    /// latest first, then the newest.
    pub releases: Vec<Release>,
}

#[derive(Debug, PartialEq)]
pub struct Release {
    pub tag: String,
    pub image: String,
    pub digest: Option<String>,
}

/// One line of a chooser: an image entry, or one release of a per_release entry.
#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    pub name: String,
    pub image: String,
    pub tag: String,
    pub aliases: Vec<String>,
    /// None: not pushed yet.
    pub digest: Option<String>,
}

/// A version as written, for saying which one was found.
fn shown(v: Option<&Json>) -> String {
    match v {
        None | Some(Json::Null) => "none".into(),
        Some(Json::Num(n)) => format!("{n}"),
        Some(Json::Str(s)) => psboot_json::quote(s),
        Some(_) => "not a number".into(),
    }
}

/// The digest under "digest", which must be sha256 when there is one.
fn digest(j: &Json, what: &str) -> Result<Option<String>, String> {
    match j.get("digest") {
        None | Some(Json::Null) => Ok(None),
        Some(d) => {
            let d = d.as_str().unwrap_or_default();
            oci::sha256(d).map(|d| Some(d.into())).map_err(|e| format!("{what}: {e}"))
        }
    }
}

impl List {
    fn read(j: &Json) -> Result<List, String> {
        let s = |j: &Json, k| j.str(k).map(String::from);
        let mut images = Vec::new();
        for i in j.list("images") {
            // As the payload read them: an entry without these is left out.
            let (Some(name), Some(image), Some(tag)) = (s(i, "name"), s(i, "image"), s(i, "tag")) else { continue };
            let aliases = i.list("aliases").iter().filter_map(|a| a.as_str().map(String::from)).collect();
            let digest = digest(i, &image)?;
            images.push(Entry {
                name,
                base: s(i, "base").unwrap_or_default(),
                kernel: s(i, "kernel"),
                image,
                tag,
                aliases,
                digest,
            });
        }
        let mut per_release = Vec::new();
        for p in j.list("per_release") {
            let Some(name) = s(p, "name") else { continue };
            let mut releases = Vec::new();
            for r in p.list("releases") {
                let (Some(tag), Some(image)) = (s(r, "tag"), s(r, "image")) else { continue };
                releases.push(Release { digest: digest(r, &image)?, tag, image });
            }
            releases.sort_by_key(|r| order(&r.tag));
            per_release.push(PerRelease {
                name,
                base: s(p, "base").unwrap_or_default(),
                image: s(p, "image").unwrap_or_default(),
                releases,
            });
        }
        let runtime = s(j, "runtime");
        if let Some(r) = &runtime {
            let d = r.split_once('@').map(|(_, d)| d).unwrap_or_default();
            oci::sha256(d).map_err(|_| format!("the runtime {r} is not named by a sha256 digest"))?;
        }
        Ok(List { method: s(j, "method"), runtime, images, per_release })
    }

    /// The runtime's manifest digest.
    pub fn runtime_digest(&self) -> Option<&str> {
        self.runtime.as_deref()?.split_once('@').map(|(_, d)| d)
    }

    /// What a chooser offers, in its order: the `images` entries as listed; then the releases of a `per_release`
    /// name that `images` has not, latest first, then the newest. An image is offered once.
    pub fn offered(&self) -> Vec<Offer> {
        let mut out: Vec<Offer> = Vec::new();
        for i in &self.images {
            if !out.iter().any(|o| o.image == i.image) {
                out.push(Offer {
                    name: i.name.clone(),
                    image: i.image.clone(),
                    tag: i.tag.clone(),
                    aliases: i.aliases.clone(),
                    digest: i.digest.clone(),
                });
            }
        }
        for p in &self.per_release {
            if self.images.iter().any(|i| i.name == p.name) || out.iter().any(|o| o.name == p.name) {
                continue;
            }
            out.extend(p.releases.iter().map(|r| Offer {
                name: p.name.clone(),
                image: r.image.clone(),
                tag: r.tag.clone(),
                aliases: Vec::new(),
                digest: r.digest.clone(),
            }));
        }
        out
    }

    /// The offer `image` names: by its reference, or as `<repository>:<alias>` of one.
    pub fn find(&self, image: &str) -> Option<Offer> {
        let offered = self.offered();
        if let Some(o) = offered.iter().find(|o| o.image == image) {
            return Some(o.clone());
        }
        let (repo, tag) = image.rsplit_once(':').filter(|(_, t)| !t.contains('/'))?;
        offered
            .into_iter()
            .find(|o| o.image.rsplit_once(':').is_some_and(|(r, _)| r == repo) && o.aliases.iter().any(|a| a == tag))
    }
}

/// latest, then releases by number, newest first.
fn order(t: &str) -> (bool, i64) {
    (t != "latest", -t.parse::<i64>().unwrap_or(0))
}

impl Catalog {
    /// Version 3 only.
    pub fn parse(b: &[u8]) -> Result<Catalog, String> {
        let t = core::str::from_utf8(b).map_err(|_| "the catalog is not text")?;
        let j = Json::parse(t).ok_or("the catalog is not JSON")?;
        if j.num("version") != Some(VERSION as f64) {
            return Err(format!("catalog version {}, this reads version {VERSION}", shown(j.get("version"))));
        }
        let mut platforms = BTreeMap::new();
        for (p, l) in j.obj("platforms").into_iter().flatten() {
            platforms.insert(p.clone(), List::read(l).map_err(|e| format!("{p}: {e}"))?);
        }
        Ok(Catalog { platforms })
    }

    /// The list for `platform`.
    pub fn platform(&self, platform: &str) -> Result<&List, String> {
        self.platforms.get(platform).ok_or_else(|| format!("no {platform} images"))
    }
}

/// The list for `platform` (ps5, asahi) of the catalog `b`.
pub fn list(b: &[u8], platform: &str) -> Result<List, String> {
    Catalog::parse(b)?.platforms.remove(platform).ok_or_else(|| format!("no {platform} images"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    const O: &str = "ghcr.io/o/ps5-";

    fn d(c: char) -> String {
        format!("sha256:{}", c.to_string().repeat(64))
    }

    /// As catalog.yml writes it, with the digests it is to have.
    pub fn sample() -> String {
        format!(
            r#"{{"version":3,"platforms":{{
  "ps5":{{"method":"bootc","runtime":"ghcr.io/o/psboot-install-runtime@{rt}",
    "images":[
      {{"name":"bazzite","base":"ghcr.io/ublue-os/bazzite:stable","kernel":"ogc","image":"{O}bazzite:stable","tag":"stable","aliases":["latest","stable-43"],"digest":"{a}"}},
      {{"name":"bluefin","base":"ghcr.io/ublue-os/bluefin:stable","image":"{O}bluefin:stable","tag":"stable","aliases":["gts"],"digest":"{b}"}},
      {{"name":"bluefin","base":"ghcr.io/ublue-os/bluefin:lts","image":"{O}bluefin:lts","tag":"lts"}},
      {{"name":"bazzite","base":"ghcr.io/ublue-os/bazzite:stable","image":"{O}bazzite:stable","tag":"stable"}},
      {{"name":"untagged","image":"{O}untagged:latest"}},
      {{"name":"fedora-base","base":"x","image":"{O}fedora-base:latest","tag":"latest"}}],
    "per_release":[
      {{"name":"fedora-kinoite","base":"ghcr.io/blue-build/base-images/fedora-kinoite","image":"{O}fedora-kinoite:latest",
        "releases":[{{"tag":"42","image":"{O}fedora-kinoite:42","digest":"{c}"}},{{"tag":"latest","image":"{O}fedora-kinoite:latest","digest":"{c}"}},{{"tag":"43","image":"{O}fedora-kinoite:43"}}]}},
      {{"name":"fedora-base","base":"ghcr.io/blue-build/base-images/fedora-base","image":"{O}fedora-base:latest","releases":[{{"tag":"43","image":"{O}fedora-base:43"}}]}},
      {{"name":"fedora-cosmic","base":"ghcr.io/blue-build/base-images/fedora-cosmic","image":"{O}fedora-cosmic:latest"}}]}},
  "asahi":{{"method":"bootc","images":[]}}}}}}"#,
            rt = d('e'),
            a = d('a'),
            b = d('b'),
            c = d('c'),
        )
    }

    #[test]
    fn reads_version_3() {
        let c = Catalog::parse(sample().as_bytes()).unwrap();
        let ps5 = c.platform("ps5").unwrap();
        assert_eq!(ps5.method.as_deref(), Some("bootc"));
        assert_eq!(ps5.runtime_digest(), Some(d('e').as_str()));
        assert_eq!(ps5.images.len(), 5);
        assert_eq!(ps5.images[0].kernel.as_deref(), Some("ogc"));
        assert_eq!(c.platform("asahi").unwrap().runtime, None);
        assert_eq!(c.platform("x86"), Err("no x86 images".into()));
        assert_eq!(list(sample().as_bytes(), "ps5").as_ref(), Ok(ps5));
        assert_eq!(list(sample().as_bytes(), "x86"), Err("no x86 images".into()));
        assert_eq!(list(b"{", "ps5"), Err("the catalog is not JSON".into()));
        let k = &ps5.per_release[0];
        assert_eq!(k.releases.iter().map(|r| r.tag.as_str()).collect::<Vec<_>>(), ["latest", "43", "42"]);
        let offered: Vec<_> =
            ps5.offered().into_iter().map(|o| (o.image.replace(O, ""), o.tag, o.digest.is_some())).collect();
        let o = |i: &str, t: &str, d| (i.to_string(), t.to_string(), d);
        assert_eq!(
            offered,
            [
                o("bazzite:stable", "stable", true),
                o("bluefin:stable", "stable", true),
                o("bluefin:lts", "lts", false),
                o("fedora-base:latest", "latest", false),
                o("fedora-kinoite:latest", "latest", true),
                o("fedora-kinoite:43", "43", false),
                o("fedora-kinoite:42", "42", true),
            ]
        );
    }

    /// Keys it does not know, at every level, are left out: a catalog may gain keys without a new version.
    #[test]
    fn ignores_keys_it_does_not_know() {
        let more = sample()
            .replacen(r#"{"version":3,"#, r#"{"version":3,"made":"2026-12-16","#, 1)
            .replacen(r#""method":"bootc","#, &format!(r#""method":"bootc","boot_files":"r@{}","x":{{}},"#, d('f')), 1)
            .replacen(r#""tag":"stable","#, r#""tag":"stable","size":[1,2],"#, 1)
            .replacen(r#""name":"fedora-kinoite","#, r#""name":"fedora-kinoite","signed":true,"#, 1)
            .replacen(r#"{"tag":"42","#, r#"{"tag":"42","arch":"x86_64","#, 1);
        assert_ne!(more, sample());
        assert_eq!(Catalog::parse(more.as_bytes()), Catalog::parse(sample().as_bytes()));
    }

    #[test]
    fn finds_an_image() {
        let c = Catalog::parse(sample().as_bytes()).unwrap();
        let ps5 = c.platform("ps5").unwrap();
        let found = |i: &str| ps5.find(i).map(|o| (o.name, o.tag, o.digest));
        let bazzite = Some(("bazzite".into(), "stable".into(), Some(d('a'))));
        assert_eq!(found(&format!("{O}bazzite:stable")), bazzite);
        assert_eq!(found(&format!("{O}bazzite:stable-43")), bazzite);
        assert_eq!(found(&format!("{O}bazzite:latest")), bazzite);
        assert_eq!(found(&format!("{O}bluefin:gts")).unwrap().2, Some(d('b')));
        assert_eq!(found(&format!("{O}fedora-kinoite:42")).unwrap().2, Some(d('c')));
        assert_eq!(found(&format!("{O}bazzite:stable-42")), None);
        assert_eq!(found(&format!("{O}bluefin")), None);
        assert_eq!(found("bazzite"), None);
    }

    #[test]
    fn refuses() {
        let e = |t: &str| Catalog::parse(t.as_bytes()).unwrap_err();
        assert_eq!(e(r#"{"version":2,"platforms":{}}"#), "catalog version 2, this reads version 3");
        assert_eq!(e(r#"{"version":"3","platforms":{}}"#), r#"catalog version "3", this reads version 3"#);
        assert_eq!(e(r#"{"ps5":{"prefix":"x","images":[]}}"#), "catalog version none, this reads version 3");
        assert_eq!(e("{"), "the catalog is not JSON");
        assert_eq!(Catalog::parse(b"\xff"), Err("the catalog is not text".into()));
        let bad = sample().replace(&d('b'), "sha256:abc");
        assert_eq!(e(&bad), format!("ps5: {O}bluefin:stable: sha256:abc: not a sha256 digest"));
        let bad = sample().replace(&format!("psboot-install-runtime@{}", d('e')), "psboot-install-runtime:latest");
        assert_eq!(e(&bad), "ps5: the runtime ghcr.io/o/psboot-install-runtime:latest is not named by a sha256 digest");
        let none = Catalog::parse(br#"{"version":3}"#).unwrap();
        assert!(none.platforms.is_empty());
        let null = Catalog::parse(
            br#"{"version":3,"platforms":{"ps5":{"images":[{"name":"a","image":"r:t","tag":"t","digest":null}]}}}"#,
        );
        assert_eq!(null.unwrap().platforms["ps5"].images[0].digest, None);
    }
}
