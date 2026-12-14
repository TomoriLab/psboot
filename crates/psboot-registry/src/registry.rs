//! An OCI distribution client: anonymous bearer tokens, manifests and image indexes, blobs.
//! Runtimes are artifacts of one zstd layer, boot files one layer per file.
use crate::blob::BlobReader;
use crate::reference::Reference;
use psboot_images::oci::{self, DOCKER_LIST, INDEX};
use psboot_images::registry::MANIFEST_ACCEPT;
use serde_json::Value;
use std::collections::HashMap;
use std::io::Read;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use ureq::http::Response;

pub(crate) fn agent() -> &'static ureq::Agent {
    static A: OnceLock<ureq::Agent> = OnceLock::new();
    A.get_or_init(|| {
        let mut c = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_recv_response(Some(Duration::from_secs(30)));
        if let Some(pem) = crate::test_hook("PSBOOT_REGISTRY_CA").and_then(|p| std::fs::read(p).ok()) {
            let certs = ureq::tls::parse_pem(&pem)
                .filter_map(|i| match i {
                    Ok(ureq::tls::PemItem::Certificate(c)) => Some(c),
                    _ => None,
                })
                .collect::<Vec<_>>();
            let tls = ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::new_with_certs(&certs)).build();
            c = c.tls_config(tls);
        }
        c.build().into()
    })
}

pub fn get_bytes(url: &str) -> Result<Vec<u8>, String> {
    read_url(url, false, CATALOG_MAX)
}

/// As [`get_bytes`], refusing a URL or a redirect that is not https.
pub fn get_https(url: &str) -> Result<Vec<u8>, String> {
    if !url.starts_with("https://") {
        return Err(format!("{url}: not https"));
    }
    read_url(url, true, CATALOG_MAX)
}

/// What [`get_bytes`] and [`get_https`] read at most.
const CATALOG_MAX: u64 = 64 << 20;

/// `url`'s body, up to `limit` bytes: from an https:// URL, no redirect that is not https.
pub fn get_up_to(url: &str, limit: u64) -> Result<Vec<u8>, String> {
    read_url(url, url.starts_with("https://"), limit)
}

fn read_url(url: &str, https_only: bool, limit: u64) -> Result<Vec<u8>, String> {
    agent()
        .get(url)
        .config()
        .https_only(https_only)
        .build()
        .call()
        .and_then(|mut r| r.body_mut().with_config().limit(limit).read_to_vec())
        .map_err(|e| format!("{url}: {e}"))
}

/// What a HEAD request for a file says of it: its Date header, its length.
#[derive(Debug, Default, PartialEq)]
pub struct Head {
    pub date: Option<String>,
    pub length: Option<u64>,
}

/// HEAD `url`, as [`get_up_to`] would GET it.
pub fn head(url: &str) -> Result<Head, String> {
    let r = agent().head(url).config().https_only(url.starts_with("https://")).build().call();
    let r = r.map_err(|e| format!("{url}: {e}"))?;
    let h = |k: &str| r.headers().get(k).and_then(|v| v.to_str().ok()).map(|v| v.trim().to_string());
    Ok(Head { date: h("date"), length: h("content-length").and_then(|l| l.parse().ok()) })
}

/// The Date header of the answer image's registry gives to GET /v2/, whatever its status: its time, for a machine
/// whose clock is not set.
pub fn date(image: &str) -> Result<String, String> {
    date_at(&Repo::of(&Reference::parse(image)?).endpoint)
}

fn date_at(endpoint: &str) -> Result<String, String> {
    let url = format!("{endpoint}/v2/");
    let r = agent().get(&url).config().http_status_as_error(false).build().call().map_err(|e| format!("{url}: {e}"))?;
    let d = r.headers().get("date").and_then(|v| v.to_str().ok()).ok_or_else(|| format!("{url}: no Date"))?;
    Ok(d.trim().to_string())
}

/// One repository's API: https://<registry>, or PSBOOT_REGISTRY for every registry (the tests').
#[derive(Clone, Debug)]
pub(crate) struct Repo {
    endpoint: String,
    name: String,
}

impl Repo {
    fn of(r: &Reference) -> Repo {
        let endpoint = crate::test_hook("PSBOOT_REGISTRY").unwrap_or_else(|| match r.registry.as_str() {
            "docker.io" => "https://registry-1.docker.io".into(),
            h => format!("https://{h}"),
        });
        Repo { endpoint: endpoint.trim_end_matches('/').to_string(), name: r.repository.clone() }
    }

    fn url(&self, path: &str) -> String {
        format!("{}/v2/{}/{path}", self.endpoint, self.name)
    }
}

/// The challenges in WWW-Authenticate values, as `Bearer realm="…",service="…",scope="…"`:
/// scheme, then parameters with lowercase names.
pub(crate) fn challenges(h: &str) -> Vec<(String, Vec<(String, String)>)> {
    fn quoted(s: &str) -> (String, &str) {
        let mut v = String::new();
        let mut it = s.char_indices();
        while let Some((i, c)) = it.next() {
            match c {
                '"' => return (v, &s[i + 1..]),
                '\\' => v.extend(it.next().map(|n| n.1)),
                c => v.push(c),
            }
        }
        (v, "")
    }
    let stop = |c: char| c == ',' || c.is_whitespace();
    let mut out: Vec<(String, Vec<(String, String)>)> = vec![];
    let mut s = h;
    loop {
        s = s.trim_start_matches(stop);
        if s.is_empty() {
            return out;
        }
        let (word, rest) = s.split_at(s.find(|c| stop(c) || c == '=').unwrap_or(s.len()));
        if word.is_empty() {
            s = &s[1..];
            continue;
        }
        match (rest.trim_start().strip_prefix('='), out.last_mut()) {
            (Some(v), Some(c)) if !v.starts_with('=') => {
                let v = v.trim_start();
                let (value, rest) = match v.strip_prefix('"') {
                    Some(q) => quoted(q),
                    None => {
                        let (a, b) = v.split_at(v.find(stop).unwrap_or(v.len()));
                        (a.to_string(), b)
                    }
                };
                c.1.push((word.to_ascii_lowercase(), value));
                s = rest;
            }
            // token68, as in `Negotiate abc==`
            (Some(_), Some(_)) => s = rest.trim_start_matches(|c: char| c == '=' || c.is_whitespace()),
            _ => {
                out.push((word.to_string(), vec![]));
                s = rest;
            }
        }
    }
}

/// An anonymous token from the challenge's realm.
fn token(params: &[(String, String)], name: &str) -> Result<String, String> {
    let p = |k: &str| params.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    let realm = p("realm").filter(|r| r.starts_with("https://") || r.starts_with("http://")).ok_or("no realm")?;
    let scope = p("scope").map_or_else(|| format!("repository:{name}:pull"), str::to_string);
    let mut req = agent().get(realm).query("scope", &scope);
    if let Some(s) = p("service") {
        req = req.query("service", s);
    }
    let body = req
        .call()
        .and_then(|mut r| r.body_mut().with_config().limit(1 << 20).read_to_string())
        .map_err(|e| format!("{realm}: {e}"))?;
    let v: Value = serde_json::from_str(&body).map_err(|e| format!("{realm}: {e}"))?;
    let t = v["token"].as_str().or(v["access_token"].as_str()).filter(|t| !t.is_empty());
    t.map(|t| format!("Bearer {t}")).ok_or_else(|| format!("{realm}: no token"))
}

/// Bearer tokens by endpoint and repository.
static TOKENS: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

/// GETs url in repo, with a token from the registry's challenge after a 401.
pub(crate) fn get(repo: &Repo, url: &str, headers: &[(&str, &str)]) -> Result<Response<ureq::Body>, String> {
    let key = format!("{}/{}", repo.endpoint, repo.name);
    let cached = || TOKENS.lock().unwrap().get_or_insert_default().get(&key).cloned();
    let mut fresh = false;
    loop {
        let mut req = agent().get(url);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        if let Some(a) = cached() {
            req = req.header("Authorization", a);
        }
        let r = req.config().http_status_as_error(false).build().call().map_err(|e| format!("{url}: {e}"))?;
        match r.status().as_u16() {
            200..=299 => return Ok(r),
            401 if !fresh => {
                let values = r.headers().get_all("www-authenticate");
                let mut all = values.iter().filter_map(|v| v.to_str().ok()).flat_map(challenges);
                let (_, params) = all
                    .find(|c| c.0.eq_ignore_ascii_case("bearer"))
                    .ok_or_else(|| format!("{url}: HTTP 401 without a Bearer challenge"))?;
                let t = token(&params, &repo.name).map_err(|e| format!("{url}: token: {e}"))?;
                TOKENS.lock().unwrap().get_or_insert_default().insert(key.clone(), t);
                fresh = true;
            }
            401 => return Err(format!("{url}: HTTP 401 with a new token")),
            s => return Err(format!("{url}: HTTP {s}")),
        }
    }
}

/// A manifest or an index as the registry sent it, checked against reference when that is a digest; and its
/// Content-Type.
fn fetch_raw(repo: &Repo, reference: &str) -> Result<(Vec<u8>, String), String> {
    let url = repo.url(&format!("manifests/{reference}"));
    let mut r = get(repo, &url, &[("Accept", MANIFEST_ACCEPT)])?;
    let header = r.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("");
    let header = header.split(';').next().unwrap_or("").trim().to_string();
    let body = r.body_mut().with_config().limit(4 << 20).read_to_vec().map_err(|e| format!("{url}: {e}"))?;
    if oci::sha256(reference).is_ok() && oci::digest(&body) != reference {
        return Err(format!("{url}: the manifest's digest is {}", oci::digest(&body)));
    }
    Ok((body, header))
}

/// A manifest or an index, and whether it is an index.
fn fetch_manifest(repo: &Repo, reference: &str) -> Result<(bool, Value), String> {
    let url = repo.url(&format!("manifests/{reference}"));
    let (body, header) = fetch_raw(repo, reference)?;
    let v: Value = serde_json::from_slice(&body).map_err(|e| format!("{url}: {e}"))?;
    let kind = v["mediaType"].as_str().unwrap_or(&header);
    let index = kind == INDEX || kind == DOCKER_LIST || (v["manifests"].is_array() && v["layers"].is_null());
    Ok((index, v))
}

/// The digest of an index's linux/amd64 manifest; in an index without platforms (artifacts), the first.
pub(crate) fn select(index: &Value) -> Result<String, String> {
    let entries: Vec<&Value> = (index["manifests"].as_array().into_iter().flatten())
        .filter(|m| m["annotations"]["vnd.docker.reference.type"].is_null() && m["platform"]["os"] != "unknown")
        .collect();
    let pick = if entries.iter().all(|m| m["platform"].is_null()) {
        entries.first()
    } else {
        entries.iter().find(|m| m["platform"]["os"] == "linux" && m["platform"]["architecture"] == "amd64")
    };
    let d = pick.ok_or("the index has no linux/amd64 manifest")?["digest"].as_str().unwrap_or("");
    if oci::sha256(d).is_err() {
        return Err(format!("index entry digest {d:?} is not sha256"));
    }
    Ok(d.to_string())
}

/// The manifest r names, through an index if it names one.
fn manifest(r: &Reference) -> Result<(Repo, Value), String> {
    let repo = Repo::of(r);
    let (index, v) = fetch_manifest(&repo, r.reference())?;
    if !index {
        return Ok((repo, v));
    }
    let (index, v) = fetch_manifest(&repo, &select(&v).map_err(|e| format!("{r}: {e}"))?)?;
    if index {
        return Err(format!("{r}: an index in an index"));
    }
    Ok((repo, v))
}

/// The manifest `digest` names in image's repository, byte for byte as the registry has it.
pub fn manifest_bytes(image: &str, digest: &str) -> Result<Vec<u8>, String> {
    oci::sha256(digest)?;
    let r = Reference::parse(image)?;
    fetch_raw(&Repo::of(&r), digest).map(|(b, _)| b)
}

/// The blob `digest` of `size` bytes in image's repository.
pub fn blob(image: &str, digest: &str, size: u64) -> Result<Blob, String> {
    oci::sha256(digest)?;
    let repo = Repo::of(&Reference::parse(image)?);
    Ok(Blob { url: repo.url(&format!("blobs/{digest}")), title: digest.into(), digest: digest.into(), size, repo })
}

pub struct Blob {
    pub(crate) repo: Repo,
    pub title: String,
    pub digest: String,
    pub size: u64,
    pub url: String,
}

fn layers(image: &str) -> Result<Vec<Blob>, String> {
    let r = Reference::parse(image)?;
    let (repo, m) = manifest(&r)?;
    let mut blobs = vec![];
    for l in m["layers"].as_array().into_iter().flatten() {
        let (Some(digest), Some(size)) = (l["digest"].as_str(), l["size"].as_u64()) else {
            return Err(format!("{r}: a layer without a digest or size"));
        };
        if oci::sha256(digest).is_err() {
            return Err(format!("{r}: layer digest {digest} is not sha256"));
        }
        blobs.push(Blob {
            title: l["annotations"]["org.opencontainers.image.title"]
                .as_str()
                .map_or_else(|| r.to_string(), str::to_string),
            url: repo.url(&format!("blobs/{digest}")),
            digest: digest.to_string(),
            repo: repo.clone(),
            size,
        });
    }
    if blobs.is_empty() {
        return Err(format!("{r} has no layers"));
    }
    Ok(blobs)
}

/// The first layer of image.
pub fn find_layer(image: &str) -> Result<Blob, String> {
    layers(image)?.into_iter().next().ok_or_else(|| format!("{image} has no layers"))
}

/// The files of image with these names, each read whole; the others are not downloaded.
pub fn files(image: &str, names: &[&str]) -> Result<Vec<(String, Vec<u8>)>, String> {
    layers(image)?
        .into_iter()
        .filter(|b| names.contains(&b.title.as_str()))
        .map(|b| {
            let mut r = BlobReader::new(&b);
            if b.size > 256 << 20 {
                return Err(format!("{}: {} MiB is too big for a boot file", b.title, b.size >> 20));
            }
            let mut data = Vec::with_capacity(b.size as usize);
            r.read_to_end(&mut data).map_err(|e| format!("{}: {e}", b.title))?;
            r.verify().map_err(|e| format!("{}: {e}", b.title))?;
            Ok((b.title.clone(), data))
        })
        .collect()
}

/// What image names now: its layers' digests, which change with any file in it.
pub fn digests(image: &str) -> Result<String, String> {
    Ok(layers(image)?.iter().map(|b| b.digest.as_str()).collect::<Vec<_>>().join(" "))
}

/// The bytes a pull of image downloads: its layers, compressed.
pub fn size(image: &str) -> Result<u64, String> {
    Ok(layers(image)?.iter().map(|b| b.size).sum())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn www_authenticate() {
        let c =
            challenges(r#"Bearer realm="https://ghcr.io/token",service="ghcr.io",scope="repository:o/x:pull,push""#);
        let p = |k: &str, v: &str| (k.to_string(), v.to_string());
        assert_eq!(
            c,
            vec![(
                "Bearer".into(),
                vec![
                    p("realm", "https://ghcr.io/token"),
                    p("service", "ghcr.io"),
                    p("scope", "repository:o/x:pull,push")
                ]
            )]
        );
        let c = challenges(r#"Basic realm="a \"b\"", Bearer Realm=https://r/t , error=insufficient_scope"#);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].1, vec![p("realm", "a \"b\"")]);
        assert_eq!(c[1], ("Bearer".into(), vec![p("realm", "https://r/t"), p("error", "insufficient_scope")]));
        let c = challenges("Negotiate abc==, Bearer realm=\"x\"");
        assert_eq!(c.last().unwrap(), &("Bearer".into(), vec![p("realm", "x")]));
        assert!(challenges("").is_empty() && challenges(" , =").is_empty());
    }

    #[test]
    fn https_only() {
        for url in ["http://127.0.0.1:1/catalog.json", "HTTP://x/c", "ftp://x/c", "catalog.json"] {
            assert!(get_https(url).unwrap_err().contains("not https"), "{url}");
        }
        // ureq checks each redirect's URL the same way, before it connects.
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/catalog.json", server.local_addr().unwrap());
        assert!(read_url(&url, true, CATALOG_MAX).unwrap_err().contains("https only"));
        server.set_nonblocking(true).unwrap();
        assert!(server.accept().is_err(), "connected over http");
    }

    /// A stand-in registry that answers each connection with `head` and no body.
    fn answering(head: &'static str) -> String {
        answering_with(head, b"")
    }

    /// One that answers with `body` after `head`.
    fn answering_with(head: &'static str, body: &'static [u8]) -> String {
        use std::io::{BufRead, BufReader, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", server.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut s in server.incoming().flatten() {
                let mut lines = BufReader::new(s.try_clone().unwrap()).lines();
                while lines.next().and_then(Result::ok).is_some_and(|l| !l.is_empty()) {}
                let n = body.len();
                let _ = s.write_all(format!("{head}Content-Length: {n}\r\nConnection: close\r\n\r\n").as_bytes());
                let _ = s.write_all(body);
            }
        });
        endpoint
    }

    #[test]
    fn date_header() {
        let e = answering("HTTP/1.1 401 Unauthorized\r\nDate: Sun, 13 Dec 2026 23:30:00 GMT \r\n");
        assert_eq!(date_at(&e).unwrap(), "Sun, 13 Dec 2026 23:30:00 GMT");
        let e = answering("HTTP/1.1 200 OK\r\n");
        assert!(date_at(&e).unwrap_err().ends_with("/v2/: no Date"));
    }

    #[test]
    fn head_and_a_body_up_to_a_limit() {
        let e = answering("HTTP/1.1 200 OK\r\nDate: Sun, 13 Dec 2026 23:30:00 GMT\r\n");
        let date = Some("Sun, 13 Dec 2026 23:30:00 GMT".to_string());
        assert_eq!(head(&format!("{e}/SHA256SUMS")), Ok(Head { date, length: Some(0) }));
        assert_eq!(get_up_to(&format!("{e}/x"), 1), Ok(vec![]));
        let e = answering("HTTP/1.1 404 Not Found\r\n");
        assert!(head(&format!("{e}/x")).unwrap_err().contains("404"));
        let e = answering_with("HTTP/1.1 200 OK\r\n", b"0123456789");
        assert_eq!(get_up_to(&format!("{e}/x"), 10).unwrap(), b"0123456789");
        assert!(get_up_to(&format!("{e}/x"), 9).is_err());
    }

    #[test]
    fn index() {
        let d = |c: char| format!("sha256:{}", c.to_string().repeat(64));
        let platform = |os: &str, arch: &str| json!({"os": os, "architecture": arch});
        let i = json!({"manifests": [
            {"digest": d('a'), "platform": platform("linux", "arm64")},
            {"digest": d('b'), "platform": platform("unknown", "unknown")},
            {"digest": d('c'), "platform": platform("linux", "amd64")},
        ]});
        assert_eq!(select(&i).unwrap(), d('c'));
        let i = json!({"manifests": [
            {"digest": d('a'), "annotations": {"vnd.docker.reference.type": "attestation-manifest"}},
            {"digest": d('b'), "artifactType": "application/x"},
        ]});
        assert_eq!(select(&i).unwrap(), d('b'));
        assert!(select(&json!({"manifests": [{"digest": d('a'), "platform": platform("linux", "arm64")}]})).is_err());
        assert!(select(&json!({"manifests": []})).is_err());
        assert!(select(&json!({"manifests": [{"digest": "sha256:../x"}]})).is_err());
    }
}
