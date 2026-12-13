//! What a registry (OCI distribution API) is asked, and how its answers about tokens read; the HTTP is the
//! caller's.
use crate::oci;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use psboot_json::Json;

/// The Accept header's value for a manifest: an image's, or an index of them.
pub const MANIFEST_ACCEPT: &str = "application/vnd.oci.image.index.v1+json, application/vnd.oci.image.manifest.v1+json, \
application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.docker.distribution.manifest.v2+json";

#[derive(Debug, PartialEq)]
pub struct Ref {
    /// The API's root: https://host/v2/name.
    pub base: String,
    /// A tag or a digest.
    pub reference: String,
}

/// Docker Hub, the registry of names without one, its API's host and the namespace of names without one.
const DOCKER_HUB: &str = "docker.io";
const DOCKER_HUB_API: &str = "registry-1.docker.io";
const OFFICIAL: &str = "library";
const DEFAULT_TAG: &str = "latest";

/// `[http://]registry/name[:tag][@digest]`, as Docker reads one: alpine is docker.io/library/alpine:latest.
/// http:// is for a registry without TLS (one on the LAN).
pub fn parse(s: &str) -> Result<Ref, String> {
    let s = s.trim();
    let (scheme, s) = match s.strip_prefix("http://") {
        Some(rest) => ("http", rest),
        None => ("https", s.strip_prefix("https://").unwrap_or(s)),
    };
    let (name, digest) = s.split_once('@').map_or((s, None), |(n, d)| (n, Some(d)));
    if let Some(d) = digest {
        oci::sha256(d)?;
    }
    let mut parts: Vec<&str> = name.split('/').collect();
    let first = parts[0];
    let registry = if parts.len() > 1 && (first.contains(['.', ':']) || first == "localhost") {
        parts.remove(0)
    } else {
        DOCKER_HUB
    };
    let last = parts.pop().filter(|l| !l.is_empty()).ok_or("no image name")?;
    let (last, tag) = last.split_once(':').unwrap_or((last, DEFAULT_TAG));
    let mut repo: Vec<&str> = parts;
    if registry == DOCKER_HUB && repo.is_empty() {
        repo.push(OFFICIAL);
    }
    repo.push(last);
    let host = if registry == DOCKER_HUB { DOCKER_HUB_API } else { registry };
    Ok(Ref { base: format!("{scheme}://{host}/v2/{}", repo.join("/")), reference: digest.unwrap_or(tag).into() })
}

impl Ref {
    /// The manifest a tag or digest names.
    pub fn manifest_url(&self, reference: &str) -> String {
        format!("{}/manifests/{reference}", self.base)
    }

    pub fn blob_url(&self, digest: &str) -> String {
        format!("{}/blobs/{digest}", self.base)
    }

    /// Where to ask for an anonymous pull's token, from the Bearer challenge `c` of a 401.
    pub fn token_url(&self, c: &str) -> Result<String, String> {
        let realm = challenge(c, "realm").ok_or_else(|| format!("the registry asks for {c}"))?;
        if self.base.starts_with("https://") && !realm.starts_with("https://") {
            return Err(format!("the registry's token server {realm} is not https:// as it is"));
        }
        let mut url = realm.clone();
        for k in ["service", "scope"] {
            if let Some(v) = challenge(c, k) {
                url += &format!("{}{k}={}", if url.contains('?') { '&' } else { '?' }, encoded(&v));
            }
        }
        Ok(url)
    }
}

/// The value of `k` in a Bearer challenge: `Bearer realm="...",service="...",scope="..."`.
pub fn challenge(c: &str, k: &str) -> Option<String> {
    let (scheme, mut rest) = c.trim_start().split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("Bearer") {
        return None;
    }
    loop {
        let (key, value) = rest.trim_start_matches([',', ' ']).split_once('=')?;
        let (v, after) = match value.strip_prefix('"') {
            Some(q) => q.split_once('"')?,
            None => value.split_at(value.find(',').unwrap_or(value.len())),
        };
        if key.trim_end().eq_ignore_ascii_case(k) {
            return Some(v.to_string());
        }
        rest = after;
    }
}

/// The token in a token server's answer.
pub fn token(text: &str) -> Result<String, String> {
    let j = Json::parse(text).ok_or("the registry's token is not JSON")?;
    j.str("token").or(j.str("access_token")).map(String::from).ok_or_else(|| "the registry sent no token".into())
}

/// `s` as a query's value.
fn encoded(s: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-._~".contains(&b);
    s.bytes().map(|b| if plain(b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oci::{DOCKER_LIST, DOCKER_MANIFEST, INDEX, MANIFEST};

    #[test]
    fn refs() {
        let r = |s| parse(s).unwrap();
        assert_eq!(r("alpine").base, "https://registry-1.docker.io/v2/library/alpine");
        assert_eq!(r("alpine").reference, "latest");
        assert_eq!(r("quay.io/fedora/fedora-bootc:42").base, "https://quay.io/v2/fedora/fedora-bootc");
        assert_eq!(r("quay.io/fedora/fedora-bootc:42").reference, "42");
        let d = format!("sha256:{}", "0a".repeat(32));
        assert_eq!(parse(&format!("ghcr.io/a/b@{d}")).unwrap().reference, d);
        assert!(parse("ghcr.io/a/b@sha256:ab").is_err());
        assert!(parse(&format!("ghcr.io/a/b@sha512:{}", "0a".repeat(64))).is_err());
        assert_eq!(r("http://10.0.2.2:5000/test").base, "http://10.0.2.2:5000/v2/test");
        assert_eq!(r("localhost/x:1").base, "https://localhost/v2/x");
        assert!(parse("ghcr.io/").is_err());
        let g = r("ghcr.io/o/ps5-bazzite:stable");
        assert_eq!(g.manifest_url(&g.reference), "https://ghcr.io/v2/o/ps5-bazzite/manifests/stable");
        assert_eq!(g.blob_url(&d), format!("https://ghcr.io/v2/o/ps5-bazzite/blobs/{d}"));
        assert_eq!(MANIFEST_ACCEPT, [INDEX, MANIFEST, DOCKER_LIST, DOCKER_MANIFEST].join(", "));
    }

    #[test]
    fn challenges() {
        let c = r#"Bearer realm="https://ghcr.io/token",service="ghcr.io",scope="repository:a/b:pull""#;
        assert_eq!(challenge(c, "realm").unwrap(), "https://ghcr.io/token");
        assert_eq!(challenge(c, "scope").unwrap(), "repository:a/b:pull");
        assert_eq!(challenge(c, "service").unwrap(), "ghcr.io");
        let g = parse("ghcr.io/a/b").unwrap();
        assert_eq!(g.token_url(c).unwrap(), "https://ghcr.io/token?service=ghcr.io&scope=repository%3Aa%2Fb%3Apull");
        let c = r#"bearer Realm="https://r/t?service=x", error_scope="no", scope=plain,service="a b&c=d""#;
        assert_eq!(challenge(c, "realm").unwrap(), "https://r/t?service=x");
        assert_eq!(
            (challenge(c, "scope").unwrap(), challenge(c, "service").unwrap()),
            ("plain".into(), "a b&c=d".into())
        );
        assert_eq!(g.token_url(c).unwrap(), "https://r/t?service=x&service=a%20b%26c%3Dd&scope=plain");
        assert_eq!(challenge(r#"Basic realm="r""#, "realm"), None);
        assert_eq!(g.token_url(r#"Basic realm="r""#), Err(r#"the registry asks for Basic realm="r""#.into()));
        let http = r#"Bearer realm="http://r/t""#;
        assert!(g.token_url(http).is_err() && parse("http://r:5000/a").unwrap().token_url(http).is_ok());
        assert_eq!(encoded("repository:a/b:pull a&b=c"), "repository%3Aa%2Fb%3Apull%20a%26b%3Dc");
        assert_eq!(token(r#"{"token":"t","access_token":"a"}"#), Ok("t".into()));
        assert_eq!(token(r#"{"access_token":"a"}"#), Ok("a".into()));
        assert_eq!(token("{}"), Err("the registry sent no token".into()));
        assert_eq!(token("<html>"), Err("the registry's token is not JSON".into()));
    }
}
