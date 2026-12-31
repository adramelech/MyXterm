//! TLS as PostgreSQL begins it, and the value that ties the sign-in to the server's certificate.

use crate::fail::Fail;
use crate::wire::Stream;
use myxterm_tlstrust::{CertPin, TlsTrust, Trust, describe_handshake_io_error};
use sha2::{Digest, Sha256, Sha384, Sha512};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// `SSLRequest`.
const ASK: [u8; 8] = [0, 0, 0, 8, 0x04, 0xd2, 0x16, 0x2f];

/// How the server's certificate is checked.
#[derive(Clone)]
pub struct Tls {
    /// The name the certificate must have: the database's host as the user wrote it.
    pub host: String,
    pub trust: Trust,
    pub pin: Option<CertPin>,
}

/// What the sign-in can be bound to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Binding {
    NoTls,
    /// TLS, but the certificate is signed in a way that has no agreed hash.
    Unknown,
    /// `tls-server-end-point` (RFC 5929).
    Point(Vec<u8>),
}

/// Asks for TLS and does the handshake. Gives the stream and the server's certificate. The password isn't here yet, and
/// nothing that came in the clear is read as the server's word later.
pub async fn start(mut s: Box<dyn Stream>, want: &Tls) -> Result<(Box<dyn Stream>, Vec<u8>), Fail> {
    let trust = TlsTrust::new(&want.host, &want.trust, want.pin)
        .map_err(|e| Fail::Handshake(e.to_string()))?;
    s.write_all(&ASK).await?;
    s.flush().await?;
    // One byte is the answer. More at this moment was planted in front of the handshake; what comes later breaks it.
    let mut b = [0u8; 16];
    match (s.read(&mut b).await?, b[0]) {
        (0, _) => return Err(Fail::Lost(std::io::ErrorKind::UnexpectedEof)),
        (1, b'S') => {}
        (_, b'S') => return Err(Fail::Planted),
        (_, b'N') => return Err(Fail::NoTls),
        // A server from before TLS answers with an error; nobody vouches for its text.
        (_, b'E') => return Err(Fail::NoTls),
        _ => return Err(Fail::Protocol("the answer to the wish for TLS")),
    }
    let done = tokio_rustls::TlsConnector::from(trust.config.clone())
        .connect(trust.name.clone(), s)
        .await;
    match done {
        Ok(t) => {
            let cert = (trust.accepted_certificate()).ok_or(Fail::Protocol("no certificate"))?;
            Ok((Box::new(t), cert))
        }
        Err(e) => {
            trust.handshake_failed();
            Err(match trust.take_failure() {
                Some(f) => Fail::Certificate(Box::new(f)),
                None => Fail::Handshake(describe_handshake_io_error(&e)),
            })
        }
    }
}

/// The hash of the certificate with the function of its own signature, SHA-256 instead of MD5 and SHA-1.
pub fn binding(cert: &[u8]) -> Binding {
    let Ok((_, c)) = x509_parser::parse_x509_certificate(cert) else {
        return Binding::Unknown;
    };
    match c.signature_algorithm.algorithm.to_id_string().as_str() {
        // RSA with MD5, SHA-1, SHA-256; ECDSA with SHA-1, SHA-256
        "1.2.840.113549.1.1.4"
        | "1.2.840.113549.1.1.5"
        | "1.2.840.113549.1.1.11"
        | "1.2.840.10045.4.1"
        | "1.2.840.10045.4.3.2" => Binding::Point(Sha256::digest(cert).to_vec()),
        "1.2.840.113549.1.1.12" | "1.2.840.10045.4.3.3" => {
            Binding::Point(Sha384::digest(cert).to_vec())
        }
        "1.2.840.113549.1.1.13" | "1.2.840.10045.4.3.4" => {
            Binding::Point(Sha512::digest(cert).to_vec())
        }
        _ => Binding::Unknown,
    }
}
