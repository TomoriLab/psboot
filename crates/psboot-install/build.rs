// BUILT: the clock is set to it at least, on machines whose clock is not set (clock.rs).
fn main() {
    let now = std::env::var("SOURCE_DATE_EPOCH").ok().and_then(|s| s.parse().ok()).unwrap_or_else(|| {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
    });
    println!("cargo:rustc-env=BUILT={now}");
    println!("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH");
}
