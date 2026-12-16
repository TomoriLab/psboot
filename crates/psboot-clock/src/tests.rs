extern crate std;
use super::*;
use alloc::format;
use rustls::pki_types::pem::PemObject;
use std::time::Duration;

/// test/: a root and another (2020 to 2120); under the root an intermediate (to 2120) and an old one (to 2028);
/// leaf.pem for later.test, 2090 to 2100, under the intermediate, old.pem the same under the old one, and early.pem
/// from 2020.
fn cert(pem: &[u8]) -> CertificateDer<'static> {
    CertificateDer::from_pem_slice(pem).unwrap()
}

const Y2027: u64 = 1_798_761_600;
const Y2090: u64 = 3_786_912_000;
const Y2100: u64 = 4_102_444_800;

fn checked(lenient: bool, root: &[u8], leaf: &[u8], mid: &[u8], name: &str, now: u64) -> Result<(), Error> {
    let mut roots = RootCertStore::empty();
    roots.add(cert(root)).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let usual = WebPkiServerVerifier::builder_with_provider(Arc::new(roots.clone()), provider.clone()).build().unwrap();
    let v: Arc<dyn ServerCertVerifier> =
        if lenient { Arc::new(NotYetValid::new(roots, provider).unwrap()) } else { usual };
    let name = ServerName::try_from(name).unwrap();
    let now = UnixTime::since_unix_epoch(Duration::from_secs(now));
    v.verify_server_cert(&cert(leaf), &[cert(mid)], &name, &[], now).map(|_| ())
}

#[test]
fn only_not_valid_yet_is_let_through() {
    let (root, other) = (&include_bytes!("../test/root.pem")[..], &include_bytes!("../test/other.pem")[..]);
    let (mid, oldmid) = (&include_bytes!("../test/mid.pem")[..], &include_bytes!("../test/oldmid.pem")[..]);
    let (leaf, old) = (&include_bytes!("../test/leaf.pem")[..], &include_bytes!("../test/old.pem")[..]);
    let early = &include_bytes!("../test/early.pem")[..];
    let is = |r: Result<(), Error>, want: &str| {
        let e = format!("{:?}", r.unwrap_err());
        assert!(e.contains(want), "{e}: not {want}");
    };
    // As rustls checks it: not valid yet in 2027, fine in 2090.
    is(checked(false, root, leaf, mid, "later.test", Y2027), "NotValidYet");
    checked(false, root, leaf, mid, "later.test", Y2090).unwrap();
    // The one request: from a clock at the build's time, and from one that is right.
    checked(true, root, leaf, mid, "later.test", Y2027).unwrap();
    checked(true, root, leaf, mid, "later.test", Y2090 + 86400).unwrap();
    checked(true, root, early, mid, "later.test", Y2027).unwrap();
    // Everything else is checked as ever: the name, the chain, the end of the leaf's validity and of the
    // intermediate's, which is over when its leaf begins.
    is(checked(true, root, leaf, mid, "other.test", Y2027), "NotValidForName");
    is(checked(true, other, leaf, mid, "later.test", Y2027), "UnknownIssuer");
    is(checked(true, root, leaf, oldmid, "later.test", Y2027), "UnknownIssuer");
    is(checked(true, root, leaf, mid, "later.test", Y2100 + 1), "Expired");
    is(checked(true, root, old, oldmid, "later.test", Y2027), "Expired");
    is(checked(true, root, early, mid, "later.test", Y2100 + 1), "Expired");
}

const BUILT: u64 = 1_790_000_000;

#[test]
fn only_a_clock_before_the_build_is_set_and_never_back() {
    assert_eq!(decide(76, BUILT, None), Some(BUILT));
    assert_eq!(decide(76, BUILT, Some(BUILT + 600)), Some(BUILT + 600));
    // The server's time before the build: not believed.
    assert_eq!(decide(76, BUILT, Some(BUILT - 600)), Some(BUILT));
    assert_eq!(decide(76, BUILT, Some(0)), Some(BUILT));
    for now in [BUILT, BUILT + 1, u64::MAX] {
        assert_eq!(decide(now, BUILT, Some(BUILT + 600)), None);
        assert_eq!(decide(now, BUILT, Some(now - 1)), None);
    }
    assert_eq!(decide(BUILT - 1, BUILT, None), Some(BUILT));
}

#[test]
fn the_date_header() {
    let head = ["HTTP/1.1 401 Unauthorized", "Content-Length: 0", "date:  Sun, 13 Dec 2026 23:30:00 GMT ", "X: y"];
    assert_eq!(date_header(head).as_deref(), Some("Sun, 13 Dec 2026 23:30:00 GMT"));
    assert_eq!(date_header(["HTTP/1.1 200 OK", "Update: x", "X-Date: y"]), None);
}

#[test]
fn http_dates() {
    assert_eq!(http_date("Sun, 06 Nov 1994 08:49:37 GMT"), Some(784111777));
    assert_eq!(http_date("Sun, 13 Dec 2026 23:30:00 GMT"), Some(1797204600));
    assert_eq!(http_date("Thu, 31 Dec 2026 23:59:59 GMT"), Some(1798761599));
    assert_eq!(http_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
    assert_eq!(http_date("Sat, 31 Dec 2016 23:59:60 GMT"), Some(1483228800));
    // The day's name is not checked against the date.
    assert_eq!(http_date("Mon, 06 Nov 1994 08:49:37 GMT"), Some(784111777));
    let firsts = [
        1767225600, 1769904000, 1772323200, 1775001600, 1777593600, 1780272000, 1782864000, 1785542400, 1788220800,
        1790812800, 1793491200, 1796083200,
    ];
    for (m, t) in MONTHS.iter().zip(firsts) {
        assert_eq!(http_date(&format!("Thu, 01 {m} 2026 00:00:00 GMT")), Some(t), "{m}");
    }
    assert_eq!(http_date("Thu, 29 Feb 2024 00:00:00 GMT"), Some(1709164800));
    assert_eq!(http_date("Tue, 29 Feb 2000 00:00:00 GMT"), Some(951782400));
    for bad in [
        "Wed, 29 Feb 2023 00:00:00 GMT",
        "Mon, 29 Feb 2100 00:00:00 GMT",
        "Thu, 31 Apr 2026 00:00:00 GMT",
        "Thu, 00 Jan 2026 00:00:00 GMT",
        "Sun, 06 nov 1994 08:49:37 GMT",
        "sun, 06 Nov 1994 08:49:37 GMT",
        "Sun, 06 Nov 1994 08:49:37 UTC",
        "Sun, 6 Nov 1994 08:49:37 GMT",
        "Sun, 06 Nov 94 08:49:37 GMT",
        "Sun, 06 Nov 1994 24:00:00 GMT",
        "Sun, 06 Nov 1994 08:60:00 GMT",
        "Sun, 06 Nov 1994 08:49:61 GMT",
        "Sun, 06 Nov 1994 8:49:37 GMT",
        "Sun, 06 Nov 1994 08:49 GMT",
        "Sun, 06 Nov 1994 08:49:37 GMT x",
        "Sun, 06  Nov 1994 08:49:37 GMT",
        "Sun, +6 Nov 1994 08:49:37 GMT",
        "Wed, 31 Dec 1969 23:59:59 GMT",
        "Sunday, 06-Nov-94 08:49:37 GMT",
        "Sun Nov  6 08:49:37 1994",
        "",
    ] {
        assert_eq!(http_date(bad), None, "{bad}");
    }
}
