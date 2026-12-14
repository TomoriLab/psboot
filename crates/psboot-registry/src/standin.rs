//! The unit tests' registry: files by their path under /v2/, served on a thread of its own to the thread that asks.
use psboot_images::oci::{self, INDEX, MANIFEST};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;

pub(crate) type Files = HashMap<String, Vec<u8>>;

/// Serves `files` as every registry of the calling thread.
pub(crate) fn serve(files: Files) {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", server.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut s in server.incoming().flatten() {
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut line = String::new();
            let _ = r.read_line(&mut line);
            let path = line.split(' ').nth(1).unwrap_or_default().trim_start_matches("/v2/").to_string();
            let mut header = String::new();
            while r.read_line(&mut header).is_ok_and(|n| n > 0) && header != "\r\n" {
                header.clear();
            }
            let (status, body) = match files.get(&path) {
                Some(b) => ("200 OK", b.as_slice()),
                None => ("404 Not Found", &[][..]),
            };
            let n = body.len();
            let _ = s
                .write_all(format!("HTTP/1.1 {status}\r\nContent-Length: {n}\r\nConnection: close\r\n\r\n").as_bytes());
            let _ = s.write_all(body);
        }
    });
    crate::registry::STAND_IN.with(|s| *s.borrow_mut() = Some(endpoint));
}

/// One architecture's runtime in `files`, as images publishes it: an artifact manifest of one layer, in repository
/// `name`. Its manifest's bytes and digest.
pub(crate) fn artifact(files: &mut Files, name: &str, layer: &[u8]) -> (Vec<u8>, String) {
    let mut blob = |b: &[u8]| {
        let d = oci::digest(b);
        files.insert(format!("{name}/blobs/{d}"), b.to_vec());
        (d, b.len())
    };
    let ((config, cs), (layer, ls)) = (blob(b"{}"), blob(layer));
    let m = format!(
        r#"{{"schemaVersion":2,"mediaType":"{MANIFEST}","artifactType":"application/vnd.psboot.install-runtime.v1",
          "config":{{"mediaType":"application/vnd.oci.empty.v1+json","digest":"{config}","size":{cs}}},
          "layers":[{{"mediaType":"application/vnd.oci.image.layer.v1.tar+zstd","digest":"{layer}","size":{ls}}}]}}"#
    )
    .into_bytes();
    let d = oci::digest(&m);
    files.insert(format!("{name}/manifests/{d}"), m.clone());
    (m, d)
}

/// An index over `manifests` (architecture, manifest's bytes and digest) in `files`, under its digest and `tag`:
/// its digest.
pub(crate) fn index(files: &mut Files, name: &str, tag: &str, manifests: &[(&str, &[u8], &str)]) -> String {
    let entries: Vec<String> = manifests
        .iter()
        .map(|(arch, m, d)| {
            format!(
                r#"{{"mediaType":"{MANIFEST}","digest":"{d}","size":{},"platform":{{"architecture":"{arch}","os":"linux"}}}}"#,
                m.len()
            )
        })
        .collect();
    let i = format!(r#"{{"schemaVersion":2,"mediaType":"{INDEX}","manifests":[{}]}}"#, entries.join(",")).into_bytes();
    let d = oci::digest(&i);
    files.insert(format!("{name}/manifests/{d}"), i.clone());
    files.insert(format!("{name}/manifests/{tag}"), i);
    d
}
