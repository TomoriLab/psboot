//! A server's time, for a machine whose clock is not set: the Date header of one answer. Over https it is asked on a
//! connection of its own that nothing else is read from, its server checked by psboot_clock::NotYetValid: the
//! clock of such a machine is its build's time, when a certificate issued since is not valid yet.
use crate::registry::{agent, test_roots};
use psboot_clock::{NotYetValid, date_header};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore};
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;
use ureq::http::Uri;

const CONNECT: Duration = Duration::from_secs(20);
const ANSWER: Duration = Duration::from_secs(30);
/// The most of an answer's status line and headers that is read.
const HEAD_MAX: usize = 64 << 10;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// The Date header of what `url`'s server answers to `method` (GET or HEAD), whatever its status; no redirect is
/// followed over https.
pub(crate) fn asked(method: &str, url: &str) -> Result<String, String> {
    let uri: Uri = url.parse().map_err(|e| format!("{url}: {e}"))?;
    let date = match uri.scheme_str() {
        Some("https") => {
            let roots = test_roots().unwrap_or_else(|| webpki_roots::TLS_SERVER_ROOTS.to_vec());
            over_tls(method, &uri, RootCertStore { roots })
        }
        _ => plain(method, url),
    };
    date.map_err(|e| format!("{url}: {e}"))
}

/// Without TLS there is no certificate to check: the agent's answer.
fn plain(method: &str, url: &str) -> Result<String, String> {
    let ask = if method == "HEAD" { agent().head(url) } else { agent().get(url) };
    let r = ask.config().http_status_as_error(false).build().call().map_err(err)?;
    let d = r.headers().get("date").and_then(|v| v.to_str().ok()).ok_or("no Date")?;
    Ok(d.trim().to_string())
}

fn connect(host: &str, port: u16) -> Result<TcpStream, String> {
    let mut last = format!("{host}: no address");
    for a in (host.trim_matches(['[', ']']), port).to_socket_addrs().map_err(|e| format!("{host}: {e}"))? {
        match TcpStream::connect_timeout(&a, CONNECT) {
            Ok(s) => {
                s.set_read_timeout(Some(ANSWER)).and_then(|_| s.set_write_timeout(Some(ANSWER))).map_err(err)?;
                return Ok(s);
            }
            Err(e) => last = format!("{a}: {e}"),
        }
    }
    Err(last)
}

fn over_tls(method: &str, uri: &Uri, roots: RootCertStore) -> Result<String, String> {
    let authority = uri.authority().ok_or("no host")?;
    let (host, port) = (authority.host(), authority.port_u16().unwrap_or(443));
    let target = uri.path_and_query().map_or("/", |p| p.as_str());
    let provider = CryptoProvider::get_default()
        .cloned()
        .unwrap_or_else(|| Arc::new(rustls::crypto::aws_lc_rs::default_provider()));
    let verifier = NotYetValid::new(roots, provider.clone())?;
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(err)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    let name = ServerName::try_from(host.trim_matches(['[', ']']).to_string()).map_err(err)?;
    let mut conn = ClientConnection::new(Arc::new(config), name).map_err(err)?;
    let mut tcp = connect(host, port)?;
    let mut tls = rustls::Stream::new(&mut conn, &mut tcp);
    let ask = format!(
        "{method} {target} HTTP/1.1\r\nHost: {authority}\r\nUser-Agent: psboot\r\nAccept: */*\r\nConnection: close\r\n\r\n"
    );
    tls.write_all(ask.as_bytes()).map_err(err)?;
    let mut head = vec![];
    let mut buf = [0; 4096];
    let ended = |h: &[u8]| h.windows(4).any(|w| w == b"\r\n\r\n");
    while !ended(&head) && head.len() <= HEAD_MAX {
        match tls.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => head.extend_from_slice(&buf[..n]),
            // Closed without close_notify: what came is all there is.
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(err(e)),
        }
    }
    let head = String::from_utf8_lossy(&head);
    let mut lines = head.split("\r\n\r\n").next().unwrap_or_default().lines();
    if !lines.next().is_some_and(|status| status.starts_with("HTTP/")) {
        return Err("no HTTP answer".into());
    }
    date_header(lines).ok_or_else(|| "no Date".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    use std::process::Command;

    const CONF: &str = "[ca]\ndefault_ca = d\n[d]\ndir = .\nnew_certs_dir = .\ndatabase = index\nserial = serial\n\
        default_md = sha256\npolicy = p\n[p]\ncommonName = supplied\n[root]\nbasicConstraints = critical,CA:TRUE\n\
        [leaf]\nsubjectAltName = IP:127.0.0.1\n";

    /// In a new directory, a root (ca.pem) and a certificate for 127.0.0.1 under it that begins in 2090
    /// (leaf.pem, leaf.key), and another root (other.pem).
    fn certs() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("psboot-registry-date-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (f, text) in [("ca.cnf", CONF), ("index", ""), ("serial", "01\n")] {
            std::fs::write(dir.join(f), text).unwrap();
        }
        let openssl = |args: &str| {
            let o = Command::new("openssl").args(args.split(' ')).current_dir(&dir).output().unwrap();
            assert!(o.status.success(), "openssl {args}: {}", String::from_utf8_lossy(&o.stderr));
        };
        for n in ["ca", "other", "leaf"] {
            openssl(&format!("ecparam -name prime256v1 -genkey -noout -out {n}.key"));
            openssl(&format!("req -new -key {n}.key -subj /CN={n} -out {n}.csr"));
        }
        let ca = "ca -batch -config ca.cnf -notext -enddate 21000101000000Z";
        for n in ["ca", "other"] {
            openssl(&format!("{ca} -selfsign -keyfile {n}.key -in {n}.csr -out {n}.pem -extensions root"));
        }
        openssl(&format!(
            "{ca} -keyfile ca.key -cert ca.pem -in leaf.csr -out leaf.pem -extensions leaf -startdate 20900101000000Z"
        ));
        dir
    }

    /// A server whose certificate is not valid yet is asked its time, and only that: another root's is refused.
    #[test]
    #[ignore = "needs openssl"]
    fn the_time_of_a_server_whose_certificate_is_not_valid_yet() {
        let dir = certs();
        let cert = |n: &str| CertificateDer::from_pem_file(dir.join(n)).unwrap();
        let key = PrivateKeyDer::from_pem_file(dir.join("leaf.key")).unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let config = rustls::ServerConfig::builder_with_provider(provider).with_safe_default_protocol_versions();
        let config =
            Arc::new(config.unwrap().with_no_client_auth().with_single_cert(vec![cert("leaf.pem")], key).unwrap());
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let uri: Uri = format!("https://{}/v2/", server.local_addr().unwrap()).parse().unwrap();
        std::thread::spawn(move || {
            for mut tcp in server.incoming().flatten() {
                let mut conn = rustls::ServerConnection::new(config.clone()).unwrap();
                let mut tls = rustls::Stream::new(&mut conn, &mut tcp);
                let mut asked = vec![];
                let mut buf = [0; 1024];
                while !asked.ends_with(b"\r\n\r\n") {
                    match tls.read(&mut buf) {
                        Ok(n) if n > 0 => asked.extend_from_slice(&buf[..n]),
                        _ => break,
                    }
                }
                let _ = tls.write_all(b"HTTP/1.1 401 Unauthorized\r\ndate: Sun, 13 Dec 2026 23:30:00 GMT\r\n\r\nbody");
                tls.conn.send_close_notify();
                let _ = tls.flush();
            }
        });
        let roots = |n: &str| {
            let mut r = RootCertStore::empty();
            r.add(cert(n)).unwrap();
            r
        };
        assert_eq!(over_tls("GET", &uri, roots("ca.pem")).as_deref(), Ok("Sun, 13 Dec 2026 23:30:00 GMT"));
        let e = over_tls("HEAD", &uri, roots("other.pem")).unwrap_err();
        assert!(e.contains("UnknownIssuer"), "{e}");
        // As every other connection checks it: not valid yet.
        let ca = ureq::tls::Certificate::from_der(&cert("ca.pem")).to_owned();
        let usual = ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::new_with_certs(&[ca])).build();
        let agent: ureq::Agent = ureq::Agent::config_builder().tls_config(usual).proxy(None).build().into();
        let e = agent.get(uri.to_string()).call().unwrap_err().to_string();
        assert!(e.contains("not valid yet"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
