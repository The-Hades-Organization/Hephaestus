//! State of the TLS certificate of each host, as the proxy serves it. Caddy issues and renews the
//! certificates; its admin API does not list them, so the daemon does a handshake and reads the
//! certificate that comes back. This module has the contract and the reading; the handshake is in
//! the daemon.

use std::time::Duration;

use hephaestus_api::{CertificateState, CertificateView};
use time::{Date, Month, PrimitiveDateTime, Time};

use crate::app::Domain;
use crate::iso_utc;

/// A certificate with less than `1 / RENEWAL_LATE_FRACTION` of its lifetime left should already
/// have been renewed: Caddy renews when a third is left, whatever the lifetime is.
const RENEWAL_LATE_FRACTION: i64 = 5;
const MAX_ISSUER_CHARS: usize = 120;

/// What the verification against the public authorities said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Trusted,
    Expired,
    NotYetValid,
    WrongHost,
    Untrusted,
}

/// Behind a trait to test without a proxy.
pub trait CertificateProbe: Send + Sync {
    /// An answer about one host, even if that is "no certificate", is `Ok`.
    fn probe(&self, host: &Domain, timeout: Duration) -> Result<CertificateView, ProxyDown>;
}

/// Nothing accepts connections at the proxy's address, whatever the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProxyDown;

/// For a runtime with no proxy: every host is unreachable.
pub struct NoCertificateProbe;

impl CertificateProbe for NoCertificateProbe {
    fn probe(&self, _host: &Domain, _timeout: Duration) -> Result<CertificateView, ProxyDown> {
        Err(ProxyDown)
    }
}

pub const fn without_certificate(state: CertificateState) -> CertificateView {
    CertificateView {
        state,
        not_after: None,
        issuer: None,
    }
}

/// Turns the certificate that came in the handshake (DER) and the verdict on it into the view.
pub fn describe(der: &[u8], verdict: Verdict, now_ms: i64) -> CertificateView {
    let facts = read_facts(der);
    let state = match verdict {
        Verdict::Trusted if facts.as_ref().is_some_and(|f| f.renewal_is_late(now_ms)) => {
            CertificateState::Expiring
        }
        Verdict::Trusted => CertificateState::Valid,
        Verdict::Expired => CertificateState::Expired,
        Verdict::NotYetValid => CertificateState::NotYetValid,
        Verdict::WrongHost => CertificateState::WrongHost,
        // The chain is checked before the dates, so an expired private certificate gets here.
        Verdict::Untrusted if facts.as_ref().is_some_and(|f| f.not_after_ms <= now_ms) => {
            CertificateState::Expired
        }
        Verdict::Untrusted if facts.as_ref().is_some_and(|f| f.not_before_ms > now_ms) => {
            CertificateState::NotYetValid
        }
        Verdict::Untrusted => CertificateState::Untrusted,
    };
    CertificateView {
        state,
        not_after: facts.as_ref().map(|f| iso_utc(f.not_after_ms)),
        issuer: facts.and_then(|f| f.issuer),
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Facts {
    issuer: Option<String>,
    not_before_ms: i64,
    not_after_ms: i64,
}

impl Facts {
    fn renewal_is_late(&self, now_ms: i64) -> bool {
        let lifetime = self.not_after_ms.saturating_sub(self.not_before_ms);
        self.not_after_ms.saturating_sub(now_ms) < lifetime / RENEWAL_LATE_FRACTION
    }
}

const TAG_INTEGER: u8 = 0x02;
const TAG_OID: u8 = 0x06;
const TAG_UTC_TIME: u8 = 0x17;
const TAG_GENERALIZED_TIME: u8 = 0x18;
const TAG_SEQUENCE: u8 = 0x30;
const TAG_SET: u8 = 0x31;
const TAG_VERSION: u8 = 0xa0;
const OID_COMMON_NAME: [u8; 3] = [0x55, 0x04, 0x03];
const OID_ORGANIZATION: [u8; 3] = [0x55, 0x04, 0x0a];

/// Reads the elements of a DER sequence, one after the other. Every access is checked: a truncated
/// or odd certificate ends in `None`, never in a panic.
struct Der<'a>(&'a [u8]);

impl<'a> Der<'a> {
    fn next(&mut self) -> Option<(u8, &'a [u8])> {
        let (&tag, rest) = self.0.split_first()?;
        let (&first, mut rest) = rest.split_first()?;
        let len = if first < 0x80 {
            usize::from(first)
        } else {
            let count = usize::from(first & 0x7f);
            if count == 0 || count > 4 {
                return None;
            }
            let (bytes, after) = rest.split_at_checked(count)?;
            rest = after;
            bytes
                .iter()
                .fold(0_usize, |len, byte| (len << 8) | usize::from(*byte))
        };
        let (content, after) = rest.split_at_checked(len)?;
        self.0 = after;
        Some((tag, content))
    }

    fn expect(&mut self, tag: u8) -> Option<&'a [u8]> {
        self.next()
            .filter(|(found, _)| *found == tag)
            .map(|(_, content)| content)
    }
}

/// Issuer and validity, the first fields of `TBSCertificate` (RFC 5280, section 4.1).
fn read_facts(der: &[u8]) -> Option<Facts> {
    let certificate = Der(der).expect(TAG_SEQUENCE)?;
    let mut tbs = Der(Der(certificate).expect(TAG_SEQUENCE)?);
    if tbs.0.first() == Some(&TAG_VERSION) {
        tbs.next()?;
    }
    tbs.expect(TAG_INTEGER)?;
    tbs.expect(TAG_SEQUENCE)?;
    let issuer = tbs.expect(TAG_SEQUENCE)?;
    let mut validity = Der(tbs.expect(TAG_SEQUENCE)?);
    Some(Facts {
        issuer: issuer_name(issuer),
        not_before_ms: read_time(validity.next()?)?,
        not_after_ms: read_time(validity.next()?)?,
    })
}

fn issuer_name(name: &[u8]) -> Option<String> {
    let (mut organization, mut common_name) = (None, None);
    let mut sets = Der(name);
    while let Some(set) = sets.expect(TAG_SET) {
        let mut attribute = Der(Der(set).expect(TAG_SEQUENCE)?);
        let oid = attribute.expect(TAG_OID)?;
        let (_, value) = attribute.next()?;
        let text = || Some(String::from_utf8_lossy(value).into_owned());
        if oid == OID_ORGANIZATION {
            organization = text();
        } else if oid == OID_COMMON_NAME {
            common_name = text();
        }
    }
    let parts: Vec<String> = [organization, common_name].into_iter().flatten().collect();
    // The name comes from whoever issued the certificate: no control characters, limited length.
    let text: String = parts
        .join(", ")
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_ISSUER_CHARS)
        .collect();
    (!text.is_empty()).then_some(text)
}

/// `YYMMDDHHMMSSZ` (UTCTime, years 1950 to 2049) or `YYYYMMDDHHMMSSZ` (GeneralizedTime).
fn read_time((tag, content): (u8, &[u8])) -> Option<i64> {
    let digits = content.strip_suffix(b"Z")?;
    if !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let text = std::str::from_utf8(digits).ok()?;
    let (year, rest) = match tag {
        TAG_UTC_TIME => {
            let (year, rest) = text.split_at_checked(2)?;
            let year: i32 = year.parse().ok()?;
            (year + if year < 50 { 2000 } else { 1900 }, rest)
        }
        TAG_GENERALIZED_TIME => {
            let (year, rest) = text.split_at_checked(4)?;
            (year.parse().ok()?, rest)
        }
        _ => return None,
    };
    if rest.len() != 10 {
        return None;
    }
    let field = |at: usize| rest.get(at..at + 2)?.parse::<u8>().ok();
    let date = Date::from_calendar_date(year, Month::try_from(field(0)?).ok()?, field(2)?).ok()?;
    let time = Time::from_hms(field(4)?, field(6)?, field(8)?).ok()?;
    let seconds = PrimitiveDateTime::new(date, time)
        .assume_utc()
        .unix_timestamp();
    seconds.checked_mul(1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Self-signed, `O = Test Authority, CN = Test CA`, valid from 2026-01-01 to 2026-04-01.
    const CERTIFICATE: &[u8] = include_bytes!("../tests/data/certificate.der");
    const DAY_MS: i64 = 24 * 3_600 * 1000;
    /// 2026-01-01T00:00:00Z.
    const START_MS: i64 = 1_767_225_600_000;

    fn on_day(day: i64, verdict: Verdict) -> CertificateState {
        describe(CERTIFICATE, verdict, START_MS + day * DAY_MS).state
    }

    #[test]
    fn issuer_and_end_of_validity_come_from_the_certificate() {
        let view = describe(CERTIFICATE, Verdict::Trusted, START_MS);
        assert_eq!(view.issuer.as_deref(), Some("Test Authority, Test CA"));
        assert!(view.not_after.unwrap().starts_with("2026-04-01T00:00:00"));
        assert_eq!(view.state, CertificateState::Valid);
    }

    #[test]
    fn a_certificate_from_the_future_says_so_whoever_issued_it() {
        for verdict in [Verdict::NotYetValid, Verdict::Untrusted] {
            assert_eq!(on_day(-1, verdict), CertificateState::NotYetValid);
        }
        assert_eq!(on_day(1, Verdict::Untrusted), CertificateState::Untrusted);
    }

    #[test]
    fn a_late_renewal_shows_up_before_the_certificate_expires() {
        // 90 days of lifetime: a fifth is 18 days.
        assert_eq!(on_day(71, Verdict::Trusted), CertificateState::Valid);
        assert_eq!(on_day(73, Verdict::Trusted), CertificateState::Expiring);
        assert_eq!(on_day(91, Verdict::Expired), CertificateState::Expired);
    }

    #[test]
    fn a_private_authority_is_untrusted_until_it_expires() {
        assert_eq!(on_day(1, Verdict::Untrusted), CertificateState::Untrusted);
        assert_eq!(on_day(91, Verdict::Untrusted), CertificateState::Expired);
        assert_eq!(on_day(1, Verdict::WrongHost), CertificateState::WrongHost);
    }

    #[test]
    fn a_damaged_certificate_never_panics() {
        for len in 0..CERTIFICATE.len() {
            let _ = describe(&CERTIFICATE[..len], Verdict::Trusted, START_MS);
        }
        for at in 0..CERTIFICATE.len() {
            let mut bytes = CERTIFICATE.to_vec();
            bytes[at] ^= 0xff;
            let _ = describe(&bytes, Verdict::Trusted, START_MS);
        }
        let unreadable = describe(b"not a certificate", Verdict::Trusted, START_MS);
        assert_eq!(unreadable.state, CertificateState::Valid);
        assert_eq!((unreadable.not_after, unreadable.issuer), (None, None));
    }

    #[test]
    fn both_time_formats_are_read() {
        assert_eq!(read_time((TAG_UTC_TIME, b"260101000000Z")), Some(START_MS));
        assert_eq!(
            read_time((TAG_GENERALIZED_TIME, b"20260101000000Z")),
            Some(START_MS)
        );
        for bad in [
            &b"260101000000"[..],
            b"261301000000Z",
            b"26Z",
            b"Z",
            b"+60101000000Z",
        ] {
            assert_eq!(read_time((TAG_UTC_TIME, bad)), None);
        }
    }
}
