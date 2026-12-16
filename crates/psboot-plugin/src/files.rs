//! Files a plugin reads itself.
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// The file at `path`, `max` bytes at most: a bigger one is an error.
pub fn read_file(path: &str, max: usize) -> Result<Vec<u8>, String> {
    let err = |e: rustix::io::Errno| format!("{path}: {e}");
    let flags = rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::CLOEXEC;
    let fd = rustix::fs::open(path, flags, rustix::fs::Mode::empty()).map_err(err)?;
    let (mut b, mut chunk) = (Vec::new(), vec![0u8; 64 << 10]);
    loop {
        let n = rustix::io::read(&fd, &mut chunk).map_err(err)?;
        if n == 0 {
            return Ok(b);
        }
        if b.len() + n > max {
            return Err(format!("{path}: too big"));
        }
        b.extend_from_slice(&chunk[..n]);
    }
}

/// psboot's own console= arguments, so that a kernel it boots writes where psboot does.
pub fn consoles() -> Vec<String> {
    let own = read_file("/proc/cmdline", 1 << 16).ok().and_then(|b| String::from_utf8(b).ok());
    console_arguments(&own.unwrap_or_default())
}

fn console_arguments(cmdline: &str) -> Vec<String> {
    cmdline.split_whitespace().filter(|a| a.starts_with("console=")).map(String::from).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files() {
        extern crate std;
        use alloc::format;
        let dir = std::env::temp_dir().join(format!("psboot-plugin-{}", std::process::id()));
        std::fs::write(&dir, [7u8; 70_000]).unwrap();
        let p = dir.to_str().unwrap();
        assert_eq!(read_file(p, 70_000).map(|b| b.len()), Ok(70_000));
        assert_eq!(read_file(p, 69_999), Err(format!("{p}: too big")));
        std::fs::remove_file(&dir).unwrap();
        assert!(read_file(p, 1).is_err());
        let args = console_arguments("root=x console=tty0 quiet console=ttyS0,115200 xconsole=y");
        assert_eq!(args, ["console=tty0", "console=ttyS0,115200"]);
    }
}
