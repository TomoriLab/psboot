//! ostree origin files.

/// The registry image an origin's container-image-reference pulls: ostree-rs-ext's
/// `<signature policy>:<transport>:<image>`, without the first two.
pub fn image_ref(origin: &str) -> Option<String> {
    // composefs's origin writes `key = value`.
    let r = origin.lines().find_map(|l| {
        let (k, v) = l.split_once('=')?;
        (k.trim() == "container-image-reference").then_some(v.trim())
    })?;
    let (policy, rest) = r.split_once(':')?;
    let image = match policy {
        "ostree-unverified-registry" => Some(rest),
        "ostree-remote-registry" => rest.split_once(':').map(|(_, i)| i),
        "ostree-unverified-image" | "ostree-image-signed" => from_registry(rest),
        "ostree-remote-image" => rest.split_once(':').and_then(|(_, i)| from_registry(i)),
        _ => from_registry(r),
    };
    image.filter(|i| !i.is_empty()).map(String::from)
}

/// The image of a registry transport's reference; none for the other transports (oci:, containers-storage:).
fn from_registry(r: &str) -> Option<&str> {
    r.strip_prefix("registry:").or_else(|| r.strip_prefix("docker://"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_refs() {
        let o = |v: &str| image_ref(&format!("[origin]\ncontainer-image-reference={v}\n"));
        assert_eq!(o("ostree-unverified-registry:ghcr.io/a/b:latest").as_deref(), Some("ghcr.io/a/b:latest"));
        assert_eq!(o("ostree-unverified-image:docker://ghcr.io/a/b").as_deref(), Some("ghcr.io/a/b"));
        assert_eq!(o("ostree-unverified-image:registry:ghcr.io/a/b").as_deref(), Some("ghcr.io/a/b"));
        assert_eq!(o("ostree-image-signed:docker://quay.io/x:1").as_deref(), Some("quay.io/x:1"));
        assert_eq!(o("ostree-remote-registry:fedora:quay.io/x").as_deref(), Some("quay.io/x"));
        assert_eq!(o("ostree-remote-image:fedora:registry:quay.io/x").as_deref(), Some("quay.io/x"));
        assert_eq!(o("ostree-unverified-image:oci:/tmp/x"), None);
        assert_eq!(o("ostree-unverified-registry:"), None);
        assert_eq!(image_ref("[origin]\nrefspec=fedora:fedora/x\n"), None);
        let spaced = "[origin]\ncontainer-image-reference = ostree-unverified-image:docker://ghcr.io/a/b\n";
        assert_eq!(image_ref(spaced).as_deref(), Some("ghcr.io/a/b"));
    }
}
