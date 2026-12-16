//! The time for a machine that keeps none (an Apple Silicon Mac under psboot reads 1970), learned from an https
//! server: psboot's installer and its https plugin share it. Such a machine starts at the time its psboot was built,
//! and a certificate issued after that is not valid yet by its clock. So the server is asked its time once, on a
//! connection of its own checked by [`NotYetValid`], the clock is set from the answer's Date header ([`http_date`],
//! [`decide`]), and everything else is read on connections checked as usual. No std, so that plugins link it.
#![no_std]
extern crate alloc;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, DigitallySignedStruct, DistinguishedName, Error, RootCertStore, SignatureScheme};

/// How many times a chain is checked again at a later time: more than it has certificates that could each begin
/// later than the one before.
const LATER: usize = 8;

/// Checks a server's certificates as rustls does (the chain to `roots`, the signatures, the name, the end of each
/// one's validity), but where one is not valid yet, at the time it begins to be: only for the connection that asks
/// a server its time.
#[derive(Debug)]
pub struct NotYetValid(Arc<WebPkiServerVerifier>);

impl NotYetValid {
    pub fn new(roots: RootCertStore, provider: Arc<CryptoProvider>) -> Result<NotYetValid, String> {
        use alloc::string::ToString;
        let v = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider).build();
        v.map(NotYetValid).map_err(|e| e.to_string())
    }
}

impl ServerCertVerifier for NotYetValid {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let mut at = now;
        for _ in 0..LATER {
            match self.0.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, at) {
                Err(Error::InvalidCertificate(CertificateError::NotValidYetContext { not_before, .. }))
                    if not_before.as_secs() > at.as_secs() =>
                {
                    at = not_before
                }
                checked => return checked,
            }
        }
        Err(Error::InvalidCertificate(CertificateError::NotValidYet))
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.0.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.0.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_verify_schemes()
    }

    fn root_hint_subjects(&self) -> Option<&[DistinguishedName]> {
        self.0.root_hint_subjects()
    }
}

/// What a clock that reads `now` becomes, with the server's time when it has one: None, left as it is, at or after
/// `built`; else `built`, or the server's time when that is later. Never earlier than `now`.
pub fn decide(now: u64, built: u64, served: Option<u64>) -> Option<u64> {
    (now < built).then(|| served.filter(|&s| s > built).unwrap_or(built))
}

const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// An HTTP date (RFC 9110's IMF-fixdate, `Sun, 06 Nov 1994 08:49:37 GMT`) in seconds since 1970; the obsolete forms
/// and anything before 1970 are None.
pub fn http_date(s: &str) -> Option<u64> {
    let (_, rest) = s.split_once(", ").filter(|(w, _)| DAYS.contains(w))?;
    let [d, mon, y, hms, "GMT"] = rest.split(' ').collect::<Vec<_>>()[..] else { return None };
    let num = |s: &str, len: usize| -> Option<u64> {
        (s.len() == len && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok())?
    };
    let [h, mi, sec] = hms.split(':').collect::<Vec<_>>()[..] else { return None };
    let (d, y, h, mi, sec) = (num(d, 2)?, num(y, 4)?, num(h, 2)?, num(mi, 2)?, num(sec, 2)?);
    let m = MONTHS.iter().position(|&n| n == mon)? as u64 + 1;
    // Second 60: a leap second.
    if y < 1970 || d == 0 || d > month_days(y, m) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    Some(days(y, m, d) * 86400 + h * 3600 + mi * 60 + sec)
}

/// The value of the Date header among an answer's header lines.
pub fn date_header<'a>(lines: impl IntoIterator<Item = &'a str>) -> Option<String> {
    use alloc::string::ToString;
    let value = |l: &'a str| l.split_once(':').filter(|(k, _)| k.trim().eq_ignore_ascii_case("date")).map(|(_, v)| v);
    lines.into_iter().find_map(value).map(|v| v.trim().to_string())
}

fn month_days(y: u64, m: u64) -> u64 {
    match m {
        2 if y.is_multiple_of(4) && (!y.is_multiple_of(100) || y.is_multiple_of(400)) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days from 1970-01-01 to the date, from 1970 on (Howard Hinnant's days_from_civil, years from March).
fn days(y: u64, m: u64, d: u64) -> u64 {
    let y = if m <= 2 { y - 1 } else { y };
    let (era, yoe) = (y / 400, y % 400);
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468
}

#[cfg(test)]
mod tests;
