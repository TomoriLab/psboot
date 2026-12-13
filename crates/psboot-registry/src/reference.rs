//! Image references: `registry/name:tag`, `registry/name@sha256:<hex>` or both.
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reference {
    /// As named, e.g. ghcr.io or localhost:5000; docker.io when the name has none.
    pub registry: String,
    pub repository: String,
    pub tag: Option<String>,
    pub digest: Option<String>,
}

fn valid_component(c: &str) -> bool {
    let b = c.as_bytes();
    let alnum = |x: &u8| x.is_ascii_lowercase() || x.is_ascii_digit();
    !b.is_empty()
        && b.first().is_some_and(alnum)
        && b.last().is_some_and(alnum)
        && b.iter().all(|x| alnum(x) || b"._-".contains(x))
}

fn valid_tag(t: &str) -> bool {
    let b = t.as_bytes();
    (1..=128).contains(&b.len())
        && (b[0].is_ascii_alphanumeric() || b[0] == b'_')
        && b.iter().all(|x| x.is_ascii_alphanumeric() || b"_.-".contains(x))
}

impl Reference {
    pub fn parse(s: &str) -> Result<Reference, String> {
        let bad = |why: &str| format!("{s}: {why}");
        let (name, digest) = match s.split_once('@') {
            Some((n, d)) if psboot_images::oci::sha256(d).is_ok() => (n, Some(d.to_string())),
            Some(_) => return Err(bad("the digest is not sha256:<64 hex digits>")),
            None => (s, None),
        };
        let (name, tag) = match name.rsplit_once(':') {
            Some((n, t)) if !t.contains('/') => (n, Some(t)),
            _ => (name, None),
        };
        if let Some(t) = tag.filter(|t| !valid_tag(t)) {
            return Err(bad(&format!("bad tag {t:?}")));
        }
        let (registry, repository) = match name.split_once('/') {
            Some((h, r)) if h.contains(['.', ':']) || h == "localhost" => (h, r.to_string()),
            _ if name.contains('/') => ("docker.io", name.to_string()),
            _ => ("docker.io", format!("library/{name}")),
        };
        if registry.is_empty() || registry.contains(|c: char| !c.is_ascii_alphanumeric() && !".-:[]".contains(c)) {
            return Err(bad("bad registry"));
        }
        if !repository.split('/').all(valid_component) {
            return Err(bad("bad repository name (lowercase letters, digits and ._- between them)"));
        }
        let tag = tag.map(str::to_string).or_else(|| digest.is_none().then(|| "latest".into()));
        Ok(Reference { registry: registry.to_string(), repository, tag, digest })
    }

    /// What /v2/<name>/manifests/ takes: the digest if there is one.
    pub fn reference(&self) -> &str {
        self.digest.as_deref().or(self.tag.as_deref()).unwrap_or("latest")
    }

    /// The same reference in another repository of the registry.
    pub fn with_repository(&self, repository: String) -> Reference {
        Reference { repository, ..self.clone() }
    }
}

impl fmt::Display for Reference {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}/{}", self.registry, self.repository)?;
        if let Some(t) = &self.tag {
            write!(f, ":{t}")?;
        }
        if let Some(d) = &self.digest {
            write!(f, "@{d}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const D: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn r(s: &str) -> (String, String, Option<String>, Option<String>) {
        let r = Reference::parse(s).unwrap();
        (r.registry, r.repository, r.tag, r.digest)
    }

    #[test]
    fn parses() {
        let s = |x: &str| Some(x.to_string());
        assert_eq!(r("ghcr.io/o/ps5-bazzite:latest"), ("ghcr.io".into(), "o/ps5-bazzite".into(), s("latest"), None));
        assert_eq!(r("ghcr.io/o/ps5-bazzite"), ("ghcr.io".into(), "o/ps5-bazzite".into(), s("latest"), None));
        assert_eq!(r(&format!("ghcr.io/o/x@{D}")), ("ghcr.io".into(), "o/x".into(), None, s(D)));
        assert_eq!(r(&format!("ghcr.io/o/x:43@{D}")), ("ghcr.io".into(), "o/x".into(), s("43"), s(D)));
        assert_eq!(r("localhost:5000/a/b/c:t"), ("localhost:5000".into(), "a/b/c".into(), s("t"), None));
        assert_eq!(r("localhost/x"), ("localhost".into(), "x".into(), s("latest"), None));
        assert_eq!(r("fedora:43"), ("docker.io".into(), "library/fedora".into(), s("43"), None));
        assert_eq!(r("o/x"), ("docker.io".into(), "o/x".into(), s("latest"), None));
        assert_eq!(Reference::parse(&format!("ghcr.io/o/x:43@{D}")).unwrap().reference(), D);
        for s in [&format!("ghcr.io/o/x:43@{D}"), "ghcr.io/o/x:latest", &format!("ghcr.io/o/x@{D}")] {
            assert_eq!(Reference::parse(s).unwrap().to_string(), *s);
        }
    }

    #[test]
    fn refuses() {
        for s in [
            "",
            "ghcr.io/O/x",
            "ghcr.io/o/x:",
            "ghcr.io/o/x:-t",
            "ghcr.io/o//x",
            "ghcr.io/o/x@sha256:abc",
            "ghcr.io/o/x@sha512:00",
            &format!("ghcr.io/o/x@{}", D.replace('a', "A")),
            "ghcr.io/o/x/",
            "ghcr.io/o/x?a",
        ] {
            assert!(Reference::parse(s).is_err(), "{s}");
        }
    }
}
