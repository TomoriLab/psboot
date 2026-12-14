//! `live-store`: an image of the tests' registry (PSBOOT_REGISTRY) stored as psboot-install's `store --live` stores
//! one, into a directory that then becomes a drive's FAT file system, by a catalog of its own naming it "Test".
use psboot_images::store::FileSystem;
use std::path::Path;

const PLATFORM: &str = "test";
/// What each squashfs file keeps for its tables when it is split small: a test image's take some KiB.
const RESERVE: u64 = 1 << 20;

/// `image` (`<registry>/<name>:<tag>`) at `digest` into the store at `top`, with live files; split into squashfs
/// files of at most `split` bytes, when given. `runtime` is the digest of the image's index.
pub fn store(top: &str, image: &str, digest: &str, runtime: &str, split: Option<&str>) -> crate::Result {
    let (repo, tag) = image.rsplit_once(':').ok_or_else(|| format!("{image}: no tag"))?;
    // The runtime the catalog must name: the image itself by its index, as images names the installer's runtime,
    // which the store keeps a second time, the index's manifest for this machine with it.
    let catalog = format!(
        r#"{{"version":3,"platforms":{{"{PLATFORM}":{{"method":"bootc","runtime":"{repo}@{runtime}",
           "images":[{{"name":"Test","image":"{image}","tag":"{tag}","digest":"{digest}"}}]}}}}}}"#
    );
    let fs = FileSystem::Fat;
    let layout = psboot_registry::store::store(Path::new(top), PLATFORM, fs, None, catalog.as_bytes(), image)?;
    match split {
        None => psboot_install::live::make(&layout, image, digest, fs, None),
        Some(s) => {
            let most: u64 = s.parse().map_err(|_| format!("{s}: not a number of bytes"))?;
            psboot_install::live::make_split(&layout, image, digest, None, (most, RESERVE))
        }
    }
}
