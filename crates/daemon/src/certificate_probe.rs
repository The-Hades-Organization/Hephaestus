//! TLS handshake with the local proxy, to read the certificate that it serves for a host. Nothing is
//! sent besides the handshake, and the connection goes only to the configured loopback address.

use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hephaestus_api::{CertificateState, CertificateView};
use hephaestus_core::app::Domain;
use hephaestus_core::certificates::{CertificateProbe, Verdict, describe, without_certificate};
use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    CertificateError, ClientConfig, ClientConnection, DigitallySignedStruct, RootCertStore,
    SignatureScheme,
};

pub struct TlsProbe {
    addr: SocketAddr,
    provider: Arc<CryptoProvider>,
    verifier: Arc<WebPkiServerVerifier>,
}

#[derive(Debug, thiserror::Error)]
#[error("could not prepare the TLS verification: {0}")]
pub struct TlsProbeError(#[from] rustls::client::VerifierBuilderError);

impl TlsProbe {
    pub fn new(addr: SocketAddr) -> Result<Self, TlsProbeError> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let roots = RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        let verifier =
            WebPkiServerVerifier::builder_with_provider(Arc::new(roots), Arc::clone(&provider))
                .build()?;
        Ok(Self {
            addr,
            provider,
            verifier,
        })
    }

    fn handshake(&self, host: &Domain, timeout: Duration) -> Result<Seen, Failure> {
        let name = ServerName::try_from(host.to_string()).map_err(|_| Failure::NoAnswer)?;
        let recorder = Arc::new(Recorder {
            inner: Arc::clone(&self.verifier),
            seen: Mutex::new(None),
        });
        let config = ClientConfig::builder_with_provider(Arc::clone(&self.provider))
            .with_safe_default_protocol_versions()
            .map_err(|_| Failure::NoAnswer)?
            .dangerous()
            .with_custom_certificate_verifier(Arc::<Recorder>::clone(&recorder))
            .with_no_client_auth();
        let mut connection =
            ClientConnection::new(Arc::new(config), name).map_err(|_| Failure::NoAnswer)?;
        let mut stream = TcpStream::connect_timeout(&self.addr, timeout)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        let outcome = connection.complete_io(&mut stream);
        // The certificate counts even if the handshake fails after it.
        if let Some(seen) = recorder.take() {
            return Ok(seen);
        }
        outcome?;
        Err(Failure::NoAnswer)
    }
}

impl CertificateProbe for TlsProbe {
    fn probe(&self, host: &Domain, timeout: Duration) -> CertificateView {
        match self.handshake(host, timeout) {
            Ok(seen) => describe(&seen.der, seen.verdict, now_ms()),
            Err(Failure::Refused) => without_certificate(CertificateState::Missing),
            Err(Failure::NoAnswer) => without_certificate(CertificateState::Unreachable),
        }
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .unwrap_or_default()
}

enum Failure {
    /// The proxy speaks TLS and ended the handshake with an alert: it has nothing for this name.
    Refused,
    NoAnswer,
}

impl From<std::io::Error> for Failure {
    fn from(error: std::io::Error) -> Self {
        let alert = error.kind() == ErrorKind::InvalidData
            && error
                .get_ref()
                .and_then(|inner| inner.downcast_ref::<rustls::Error>())
                .is_some_and(|inner| matches!(inner, rustls::Error::AlertReceived(_)));
        if alert { Self::Refused } else { Self::NoAnswer }
    }
}

struct Seen {
    der: Vec<u8>,
    verdict: Verdict,
}

/// Keeps the certificate and what the real verification said, and lets the handshake go on: a bad
/// certificate is what the probe came to find.
#[derive(Debug)]
struct Recorder {
    inner: Arc<WebPkiServerVerifier>,
    seen: Mutex<Option<Seen>>,
}

impl std::fmt::Debug for Seen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Seen")
            .field("verdict", &self.verdict)
            .finish_non_exhaustive()
    }
}

impl Recorder {
    fn take(&self) -> Option<Seen> {
        self.seen
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }
}

fn verdict_of(result: Result<ServerCertVerified, rustls::Error>) -> Verdict {
    match result {
        Ok(_) => Verdict::Trusted,
        Err(rustls::Error::InvalidCertificate(
            CertificateError::Expired | CertificateError::ExpiredContext { .. },
        )) => Verdict::Expired,
        Err(rustls::Error::InvalidCertificate(
            CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. },
        )) => Verdict::WrongHost,
        Err(_) => Verdict::Untrusted,
    }
}

impl ServerCertVerifier for Recorder {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let result = self.inner.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        );
        *self
            .seen
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Seen {
            der: end_entity.to_vec(),
            verdict: verdict_of(result),
        });
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn probe(addr: SocketAddr) -> CertificateState {
        let host = Domain::parse("app.example.com").unwrap();
        TlsProbe::new(addr)
            .unwrap()
            .probe(&host, Duration::from_millis(500))
            .state
    }

    /// Accepts one connection, reads the client's hello and answers `reply`.
    fn server(reply: &'static [u8]) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut hello = [0_u8; 4096];
            let _ = stream.read(&mut hello);
            let _ = stream.write_all(reply);
            // Keeps the connection open until the client gives up.
            let _ = stream.read(&mut hello);
        });
        addr
    }

    #[test]
    fn an_alert_means_that_the_proxy_has_no_certificate() {
        // Alert record, TLS 1.2, fatal (2), internal_error (80): what Caddy sends.
        assert_eq!(
            probe(server(&[21, 3, 3, 0, 2, 2, 80])),
            CertificateState::Missing
        );
    }

    #[test]
    fn silence_plain_http_and_a_closed_port_are_unreachable() {
        assert_eq!(probe(server(b"")), CertificateState::Unreachable);
        assert_eq!(
            probe(server(b"HTTP/1.1 400 Bad Request\r\n\r\n")),
            CertificateState::Unreachable
        );
        let closed = {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap()
        };
        assert_eq!(probe(closed), CertificateState::Unreachable);
    }
}
