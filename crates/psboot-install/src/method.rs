//! `method ARGS`: the image list's method at the terminal, for the list's own commands (converting a root in place,
//! for one). `--target T` in ARGS names a drive by the platform's name for it, which the method gets as devices
//! ([`crate::platform::Platform::drive`]); the platform's steps it asks for while it runs are its `step`'s.
use crate::Res;
use crate::config::config;
use crate::platform::{names, platform};
use crate::runtime::{METHOD, TREE, bind_source, inside_code, with_runtime};
use crate::store::{self, Found};
use std::fs;

/// The IMAGE `convert` installs: its last word, when that reads as an image reference (not an option or a path, with
/// a `/`, one that parses) and no word is `--source`.
fn convert_image(args: &[String]) -> Option<String> {
    let source = |a: &String| a == "--source" || a.starts_with("--source=");
    if args.first().is_none_or(|a| a != "convert") || args.iter().any(source) {
        return None;
    }
    let last = args.last().filter(|l| !l.starts_with(['-', '/']) && l.contains('/'))?;
    psboot_registry::Reference::parse(last).is_ok().then(|| last.clone())
}

pub fn run(args: &[&str]) -> Res {
    let (mut args, target) = take_target(args)?;
    let mut d = target.as_deref().map(|t| platform().drive(t)).transpose()?;
    let cmd = names().command;
    let again = match &target {
        Some(t) => format!("sudo {cmd} method {} --target {t}", args[0]),
        None => format!("sudo {cmd} method {}", args[0]),
    };
    if let Some(d) = &d {
        args.splice(1..1, d.args.iter().cloned());
    }
    let (mut found, mut runtime) = (Found::default(), config().runtime.clone());
    if let Some(image) = convert_image(&args) {
        found = store::find(&image, runtime.as_deref(), d.as_ref().map_or(&[][..], |d| &d.parts))?;
        runtime = found.runtime.clone();
    }
    let mut code = 0;
    with_runtime(runtime.as_deref(), found.runtime_layout.as_ref(), |root| {
        if let Some(l) = &found.image {
            args.splice(1..1, ["--source".to_string(), bind_source(root, l)?]);
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        code = inside_code(root, METHOD, &args, true, &[("METHOD_COMMAND", &again)])?;
        let tree = root.join(TREE.trim_start_matches('/'));
        if let (0, Ok(tree)) = (code, fs::read_to_string(&tree)) {
            let tree = root.join(tree.trim().trim_start_matches('/'));
            if let Some(then) = d.as_mut().and_then(|d| d.then.take()) {
                then(&tree)?;
            }
            crate::kernel::for_install(&tree)?;
        }
        Ok(())
    })?;
    match code {
        0 => Ok(()),
        c => Err(format!("{METHOD} {} failed (exit status: {c})", args.join(" "))),
    }
}

/// args without `--target T` (before `--`), and T.
fn take_target(args: &[&str]) -> Res<(Vec<String>, Option<String>)> {
    let (mut rest, mut target) = (vec![], None);
    let mut it = args.iter();
    while let Some(&a) = it.next() {
        match a.split_once('=') {
            _ if a == "--" => {
                rest.push(a.to_string());
                rest.extend(it.map(|a| a.to_string()));
                break;
            }
            _ if a == "--target" => target = Some(it.next().ok_or("--target needs a value")?.to_string()),
            Some(("--target", t)) => target = Some(t.to_string()),
            _ => rest.push(a.to_string()),
        }
    }
    if rest.is_empty() {
        return Err("no command for the method".into());
    }
    Ok((rest, target))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets() {
        let t = |v: &[&str]| take_target(v);
        let s = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(t(&["convert", "--target", "m2", "-y"]), Ok((s(&["convert", "-y"]), Some("m2".into()))));
        assert_eq!(t(&["convert", "--target=usb", "img"]), Ok((s(&["convert", "img"]), Some("usb".into()))));
        assert_eq!(t(&["x", "--", "--target", "m2"]), Ok((s(&["x", "--", "--target", "m2"]), None)));
        assert_eq!(t(&["convert", "--target"]).err().as_deref(), Some("--target needs a value"));
        let image = |v: &[&str]| convert_image(&s(v));
        let i = Some("ghcr.io/o/x:1".to_string());
        assert_eq!(image(&["convert", "--root", "r", "--backend", "composefs", "-y", "ghcr.io/o/x:1"]), i);
        assert_eq!(image(&["convert", "--backend=composefs", "--label", "l", "ghcr.io/o/x:1"]), i);
        assert_eq!(image(&["convert", "--root", "r", "--filesystem", "btrfs", "ghcr.io/o/x:1"]), i);
        assert_eq!(image(&["convert", "o/x"]), Some("o/x".into()));
        assert_eq!(image(&["convert", "--backend", "composefs", "--source", "oci:/s", "ghcr.io/o/x:1"]), None);
        assert_eq!(image(&["convert", "--source=oci:/s", "ghcr.io/o/x:1"]), None);
        assert_eq!(image(&["convert", "--backend", "composefs"]), None);
        assert_eq!(image(&["convert", "--root", "/dev/sda1"]), None);
        assert_eq!(image(&["convert", "--label", "x"]), None);
        assert_eq!(image(&["convert", "-y", "--esp=a/b"]), None);
        assert_eq!(image(&["convert", "Ghcr.io/O/X:1"]), None);
        assert_eq!(image(&["convert"]), None);
        assert_eq!(image(&["install", "--backend", "composefs", "ghcr.io/o/x:1"]), None);
    }
}
