//! The root file system, which the image list's runtime makes with its method.
use crate::auto::Step;
use crate::config::config;
use crate::runtime::{self, Esp};
use crate::store::{self, Found};
use crate::{Dev, Res, confirm, log};
use psboot_bootc_layout::Bootc;
use psboot_core::bls::Layout;
use psboot_images::settings::{Backend, EXT4, Filesystem};
use psboot_registry::find_layer;
use std::path::{Path, PathBuf};

/// psboot as an image ships it, relative to its root: the UKI of psboot's kernel and stage-1, with U-Boot
/// (uboot-shim) beside it where a platform starts it so.
pub const PSBOOT_EFI: &str = "usr/lib/psboot/psboot.efi";

/// The root to make: its file system, label and bootc backend, the runtime that makes it, and what of the image
/// and the runtime is taken from image stores.
pub struct Root {
    pub fs: &'static Filesystem,
    pub label: String,
    pub backend: Backend,
    pub runtime: Option<String>,
    pub stored: Found,
}

impl Root {
    pub fn new(fs: &'static Filesystem, label: &str, backend: Backend, runtime: Option<String>) -> Res<Root> {
        fs.check_label(label)?;
        let runtime = runtime.or_else(|| config().runtime.clone());
        Ok(Root { fs, label: label.into(), backend, runtime, stored: Found::default() })
    }

    /// From settings, where empty means the default.
    pub fn parse(fs: &str, label: &str, backend: &str, runtime: Option<String>) -> Res<Root> {
        let fs = if fs.is_empty() { &EXT4 } else { Filesystem::named(fs)? };
        let backend = if backend.is_empty() { Backend::default() } else { backend.parse()? };
        Root::new(fs, label, backend, runtime)
    }
}

impl Root {
    /// image and the runtime in the image stores on drives but `skip`'s ([`store::find`]); with the image in one,
    /// the runtime its catalog names.
    pub fn look_in_stores(&mut self, image: &str, skip: &[String]) -> Res {
        self.stored = store::find(image, self.runtime.as_deref(), skip)?;
        self.runtime = self.stored.runtime.clone();
        Ok(())
    }

    /// What no store has looked up where it comes from, before anything is written: (what, the lookup's error).
    pub fn look_up_the_rest(&self, image: &str) -> Vec<(String, String)> {
        let mut failed = vec![];
        if self.stored.image.is_none()
            && let Err(e) = find_layer(image)
        {
            failed.push((format!("the image {image}"), e));
        }
        if self.stored.runtime_layout.is_none()
            && let Err(e) = find_runtime(self)
        {
            failed.push((format!("the installer runtime {}", self.runtime.as_deref().unwrap_or("")), e));
        }
        failed
    }
}

/// The runtime, where the registry has it, or in a store.
pub fn find_runtime(r: &Root) -> Res {
    let runtime = r.runtime.as_deref().ok_or("no runtime named (runtime= in the settings)")?;
    if r.stored.runtime_layout.is_none() {
        crate::runtime::by_digest(runtime)?;
        find_layer(runtime)?;
    }
    log(&format!("{runtime}: there"));
    Ok(())
}

/// image's root on part as root says, through the runtime, which formats esp first when it is one to format. then
/// runs with the installed tree mounted (see [`image_root`]).
pub fn write_root(
    image: &str,
    part: &str,
    p: Dev,
    root: &Root,
    esp: Option<&Esp>,
    yes: bool,
    then: impl FnOnce(&Path) -> Res,
) -> Res {
    let _step = Step::start("writing the image")?;
    let (fs, backend) = (root.fs.name, root.backend.name());
    log(&format!("installs {image} as {fs} on {backend} to {part} ({} MiB)", p.size >> 20));
    let what = match esp {
        Some(Esp::Format(e)) => format!("{part} and {e}"),
        _ => part.to_string(),
    };
    confirm(yes, &format!("This erases {what}."))?;
    drop(p);
    runtime::install(image, part, esp, root, then)
}

/// Where the image's /usr is: an ostree root's one deployment, else dir itself.
pub fn image_root(dir: &Path) -> Res<PathBuf> {
    if !dir.join("ostree").is_dir() {
        return Ok(dir.to_path_buf());
    }
    Bootc.trees(dir).into_iter().find(|p| p.is_dir()).ok_or_else(|| "no deployment in the new root".into())
}

/// The psboot.efi the image ships, in the deployment under dir.
pub fn image_psboot(dir: &Path) -> Res<PathBuf> {
    let efi = image_root(dir)?.join(PSBOOT_EFI);
    if !efi.is_file() {
        return Err(format!("{}: the image has no psboot ({PSBOOT_EFI})", efi.display()));
    }
    Ok(efi)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// image_root as it was before psboot-bootc-layout listed the deployments.
    fn old_image_root(dir: &Path) -> Option<PathBuf> {
        if !dir.join("ostree").is_dir() {
            return Some(dir.to_path_buf());
        }
        fs::read_dir(dir.join("ostree/deploy"))
            .into_iter()
            .flatten()
            .flatten()
            .flat_map(|os| fs::read_dir(os.path().join("deploy")).into_iter().flatten().flatten())
            .map(|d| d.path())
            .find(|p| p.is_dir())
    }

    #[test]
    fn image_root_as_before() {
        let t = std::env::temp_dir().join(format!("psboot-install-image-root-{}", std::process::id()));
        let same = |want: Option<PathBuf>| {
            assert_eq!(image_root(&t).ok(), old_image_root(&t));
            assert_eq!(image_root(&t).ok(), want);
        };
        fs::create_dir_all(&t).unwrap();
        same(Some(t.clone()));
        fs::create_dir_all(t.join("ostree/deploy/default/deploy")).unwrap();
        same(None);
        fs::write(t.join("ostree/deploy/default/deploy/ab.0.origin"), "").unwrap();
        same(None);
        fs::create_dir_all(t.join("ostree/deploy/default/deploy/ab.0")).unwrap();
        same(Some(t.join("ostree/deploy/default/deploy/ab.0")));
        fs::remove_dir_all(&t).unwrap();
    }
}
