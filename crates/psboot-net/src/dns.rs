//! A name's IPv4 address from the DHCP server's DNS servers.
use std::io;
use std::net::{Ipv4Addr, UdpSocket};
use std::time::{Duration, Instant};

fn query(id: u16, name: &str) -> Vec<u8> {
    let mut q = id.to_be_bytes().to_vec();
    q.extend([1, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
    for l in name.trim_end_matches('.').split('.') {
        q.push(l.len() as u8);
        q.extend(l.bytes());
    }
    q.extend([0, 0, 1, 0, 1]);
    q
}

/// Whether `b` is a response to the query `q`: its id and its one question.
fn replies(b: &[u8], q: &[u8]) -> bool {
    let question = b.get(12..q.len()).is_some_and(|n| n.eq_ignore_ascii_case(&q[12..]));
    question && b[..2] == q[..2] && b[2] & 0x80 != 0 && b[4..6] == [0, 1]
}

/// The first A record of an answer to `id`.
fn answer(b: &[u8], id: u16) -> Option<Ipv4Addr> {
    if b.len() < 12 || b[..2] != id.to_be_bytes() || b[3] & 0xf != 0 {
        return None;
    }
    let skip = |mut at: usize| -> Option<usize> {
        loop {
            let l = *b.get(at)? as usize;
            if l == 0 {
                return Some(at + 1);
            }
            if l & 0xc0 == 0xc0 {
                return Some(at + 2);
            }
            at += l + 1;
        }
    };
    let (qd, an) = (u16::from_be_bytes([b[4], b[5]]), u16::from_be_bytes([b[6], b[7]]));
    let mut at = 12;
    for _ in 0..qd {
        at = skip(at)? + 4;
    }
    for _ in 0..an {
        at = skip(at)?;
        let h = b.get(at..at + 10)?;
        let len = u16::from_be_bytes([h[8], h[9]]) as usize;
        if h[..4] == [0, 1, 0, 1] && len == 4 {
            let a = b.get(at + 10..at + 14)?;
            return Some(Ipv4Addr::new(a[0], a[1], a[2], a[3]));
        }
        at += 10 + len;
    }
    None
}

/// What the server `ns` answers within two seconds. The socket takes that server's datagrams only, the id is
/// not to be guessed, and a datagram that is no response to the query is passed over for the next.
fn ask(ns: Ipv4Addr, host: &str) -> io::Result<Option<Ipv4Addr>> {
    ask_at((ns, 53), host)
}

fn ask_at(ns: (Ipv4Addr, u16), host: &str) -> io::Result<Option<Ipv4Addr>> {
    let id = u16::from_ne_bytes(crate::random()?);
    let s = UdpSocket::bind("0.0.0.0:0")?;
    s.connect(ns)?;
    let (q, until) = (query(id, host), Instant::now() + Duration::from_secs(2));
    s.send(&q)?;
    let mut b = [0u8; 1500];
    loop {
        let Some(left) = until.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) else {
            return Ok(None);
        };
        s.set_read_timeout(Some(left))?;
        match s.recv(&mut b) {
            Ok(n) if replies(&b[..n], &q) => return Ok(answer(&b[..n], id)),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return Ok(None),
        }
    }
}

pub fn resolve(host: &str) -> io::Result<Ipv4Addr> {
    if let Ok(a) = host.parse() {
        return Ok(a);
    }
    // A label's length is one byte, and at most 63.
    if host.trim_end_matches('.').split('.').any(|l| l.is_empty() || l.len() > 63) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{host}: not a host's name")));
    }
    let servers: Vec<Ipv4Addr> = std::fs::read_to_string("/etc/resolv.conf")
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.strip_prefix("nameserver")?.trim().parse().ok())
        .collect();
    let mut failed = None;
    for ns in servers.iter().cycle().take(servers.len() * 2) {
        match ask(*ns, host) {
            Ok(Some(a)) => return Ok(a),
            Ok(None) => {}
            // Another server may answer.
            Err(e) => failed = Some(e),
        }
    }
    Err(failed.unwrap_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("{host}: no address"))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record() {
        let q = query(9, "boot.lan");
        assert_eq!(&q[12..], b"\x04boot\x03lan\0\0\x01\0\x01");
        let mut a = q.clone();
        a[2..8].copy_from_slice(&[0x81, 0x80, 0, 1, 0, 1]);
        a.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 192, 168, 7, 2]);
        assert_eq!(answer(&a, 9), Some(Ipv4Addr::new(192, 168, 7, 2)));
        assert_eq!(answer(&a, 10), None);
        // Cut short anywhere, it is no answer.
        for n in 0..a.len() {
            assert_eq!(answer(&a[..n], 9), None);
        }
    }

    /// A server whose datagrams before its answer are for another id, another name and a query: the answer
    /// is still read.
    #[test]
    fn other_datagrams_first() {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let t = std::thread::spawn(move || {
            let mut q = [0u8; 512];
            let (n, from) = server.recv_from(&mut q).unwrap();
            let mut a = q[..n].to_vec();
            a[2..8].copy_from_slice(&[0x81, 0x80, 0, 1, 0, 1]);
            a.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 10, 0, 0, 7]);
            let (mut id, mut name, mut query) = (a.clone(), a.clone(), a.clone());
            (id[1], name[13], query[2]) = (!a[1], b'x', 1);
            for d in [&id, &name, &query, &a] {
                assert!(replies(d, &q[..n]) == std::ptr::eq(d, &a));
                server.send_to(d, from).unwrap();
            }
        });
        let got = ask_at((Ipv4Addr::LOCALHOST, port), "Boot.lan").unwrap();
        t.join().unwrap();
        assert_eq!(got, Some(Ipv4Addr::new(10, 0, 0, 7)));
    }
}
