//! An image's manifest and layers from its registry (OCI distribution API), anonymously or with the bearer token
//! it asks for; everything is checked against its sha256 digest.
use crate::files;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
pub use psboot_images::oci::Platform;
use psboot_images::oci::{self, ImagePlatform, Manifest};
pub use psboot_images::registry::parse;
use psboot_images::registry::{self as api, MANIFEST_ACCEPT, Ref};
use psboot_plugin::{self as host, GetError, Status};

/// The largest manifest, config or token taken.
const MAX_JSON: u64 = 4 << 20;
const MAX_TOKEN: u64 = 64 << 10;

pub struct Layer {
    pub digest: String,
    pub size: u64,
    pub media: String,
}

pub struct Client {
    pub r: Ref,
    token: Option<String>,
}

/// `get` with `token`, logged in again once when the registry turns it away: a pull token can run out before the
/// pull ends.
fn authorized(
    url: &str,
    token: &mut Option<String>,
    get: &mut dyn FnMut(Option<&str>) -> Result<u64, GetError>,
    login: &mut dyn FnMut(&str) -> Result<String, String>,
) -> Result<u64, String> {
    let mut renewed = false;
    loop {
        match get(token.as_deref()) {
            Err(GetError::Status(Status { code: 401, authenticate: Some(c) })) if !renewed => {
                *token = Some(login(&c)?);
                renewed = true;
            }
            r => return r.map_err(|e| format!("{url}: {e}")),
        }
    }
}

/// A token for an anonymous pull from the registry of `r`, from where the challenge `c` says.
fn login(r: &Ref, c: &str) -> Result<String, String> {
    let url = r.token_url(c)?;
    let to = files::tmp("token");
    host::get(&url, &to, MAX_TOKEN, &[]).map_err(|e| format!("{url}: {e}"))?;
    let t = files::text(&to)?;
    files::remove(&to);
    api::token(&t)
}

impl Client {
    pub fn new(r: Ref) -> Self {
        Client { r, token: None }
    }

    /// `url` into the file `to`, `max` bytes at most.
    pub fn get(&mut self, url: &str, to: &str, max: u64, accept: Option<&str>) -> Result<u64, String> {
        let r = &self.r;
        let mut get = |token: Option<&str>| {
            let mut headers = Vec::new();
            if let Some(a) = accept {
                headers.push(format!("Accept: {a}"));
            }
            if let Some(t) = token {
                headers.push(format!("Authorization: Bearer {t}"));
            }
            host::get(url, to, max, &headers)
        };
        authorized(url, &mut self.token, &mut get, &mut |c| login(r, c))
    }

    fn manifest(&mut self, reference: &str) -> Result<Manifest, String> {
        let to = files::tmp("manifest");
        self.get(&self.r.manifest_url(reference), &to, MAX_JSON, Some(MANIFEST_ACCEPT))?;
        // A tag has no ':'.
        if reference.contains(':') && files::digest(&to)? != oci::sha256(reference)? {
            return Err(format!("{reference}: the registry sent something else"));
        }
        let t = files::text(&to)?;
        files::remove(&to);
        Manifest::parse(&t).ok_or_else(|| "the manifest is not JSON".into())
    }

    /// The layers of the image for `platform`, bottom first.
    pub fn layers(&mut self, platform: &Platform) -> Result<Vec<Layer>, String> {
        let reference = self.r.reference.clone();
        let image = match self.manifest(&reference)? {
            Manifest::Index(m) => {
                let p = oci::pick(&m, platform).ok_or_else(|| format!("no linux/{platform} image"))?;
                let d = oci::sha256(&p.digest)?.to_string();
                match self.manifest(&d)? {
                    Manifest::Image(i) => i,
                    Manifest::Index(_) => return Err("not an image manifest".into()),
                }
            }
            Manifest::Image(i) => {
                // Without an index, only its config says what an image is for.
                if let Some(c) = &i.config {
                    let c = oci::sha256(&c.digest)?;
                    let to = files::tmp("config");
                    self.get(&self.r.blob_url(c), &to, MAX_JSON, None)?;
                    if files::digest(&to)? != c {
                        return Err(format!("{c}: the registry sent something else"));
                    }
                    let config = ImagePlatform::of_config(&files::text(&to)?);
                    files::remove(&to);
                    if let Some(p) = config.filter(|p| !platform.fits(p)) {
                        return Err(format!("an image for {p}, not {platform}"));
                    }
                }
                i
            }
        };
        let layers: Vec<Layer> = image
            .layers
            .into_iter()
            .map(|l| Layer { digest: l.digest, size: l.size.unwrap_or(0), media: l.media_type })
            .collect();
        if layers.is_empty() {
            return Err("not an image manifest".into());
        }
        for l in &layers {
            oci::sha256(&l.digest)?;
        }
        Ok(layers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The registry takes only the token `valid`; each login hands out the next of `tokens`.
    fn pull(token: Option<&str>, valid: &str, tokens: &[&str]) -> (Result<u64, String>, usize) {
        let mut token = token.map(String::from);
        let (mut logins, mut tries) = (0, 0);
        let mut get = |t: Option<&str>| {
            tries += 1;
            if t == Some(valid) {
                return Ok(1);
            }
            Err(GetError::Status(Status { code: 401, authenticate: Some(r#"Bearer realm="https://t""#.into()) }))
        };
        let mut login = |_: &str| {
            logins += 1;
            Ok(tokens[logins - 1].to_string())
        };
        let r = authorized("u", &mut token, &mut get, &mut login);
        assert!(tries <= 2);
        (r, logins)
    }

    #[test]
    fn tokens_renewed() {
        assert_eq!(pull(None, "a", &["a"]), (Ok(1), 1));
        assert_eq!(pull(Some("a"), "a", &[]), (Ok(1), 0));
        // Run out during the pull.
        assert_eq!(pull(Some("old"), "new", &["new"]), (Ok(1), 1));
        // Turned away again: once is all.
        assert!(matches!(pull(Some("old"), "x", &["new", "newer"]), (Err(_), 1)));
    }
}
