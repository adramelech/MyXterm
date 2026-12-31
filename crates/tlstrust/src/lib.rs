//! TLS server trust shared by FTPS and RDP (FTP_COMMANDER_R1 B4, RDP_EMBED_R1 B2).
//!
//! - rustls on the aws-lc-rs provider (already in the build through russh), TLS 1.2 minimum.
//! - Default trust is the **platform verifier** (OS trust store, so enterprise CAs work); the name checked is the
//!   host the session names (an IP needs an IP SAN). Through a tunnel the caller still passes the *session's* host,
//!   never `127.0.0.1` (RDP_EMBED_R1 Q3.12).
//! - Self-signed / private CA: the host-key model. An untrusted certificate fails as [`CertFailure::Untrusted`]
//!   carrying subject, SANs, validity and the SHA-256 of the certificate, so the UI can offer "Trust this certificate
//!   for host:port". A caller-supplied [`CertPin`] for that host:port then accepts exactly that certificate; a
//!   different certificate is a hard stop ([`CertFailure::Changed`]) **even if it would otherwise validate**. A pin
//!   is only ever applied to the one session it was given for, so it cannot widen to other hosts.
//! - The verifier runs inside the TLS handshake, so a refused certificate ends the connection before the
//!   application protocol sends a single byte (no FTP `USER`/`PASS`, no CredSSP).
//!
//! Certificate parsing here (x509-parser) only describes a certificate for the card; it never decides trust.

#![forbid(unsafe_code)]

use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use sha2::{Digest, Sha256};
use std::fmt;
use std::sync::{Arc, Mutex};

pub mod pins;

/// Which roots decide whether a certificate is trusted.
#[derive(Clone, Default)]
pub enum Trust {
    /// The operating system's verifier and trust store (default).
    #[default]
    Platform,
    /// Only these root certificates, no OS store (a private CA; tests).
    Roots(Vec<CertificateDer<'static>>),
}

impl fmt::Debug for Trust {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Trust::Platform => f.write_str("Platform"),
            Trust::Roots(r) => write!(f, "Roots({} certificates)", r.len()),
        }
    }
}

/// SHA-256 of a certificate (DER) the user chose to trust for one host:port.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct CertPin(pub [u8; 32]);

impl fmt::Debug for CertPin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CertPin({})", fingerprint_hex(&self.0))
    }
}

/// What the "untrusted certificate" card shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CertInfo {
    pub subject: String,
    pub issuer: String,
    /// DNS names and IP addresses the certificate is valid for.
    pub sans: Vec<String>,
    /// Validity, seconds since the Unix epoch (UTC); `None` if the certificate could not be parsed.
    pub not_before: Option<i64>,
    pub not_after: Option<i64>,
    /// SHA-256 of the DER certificate: the value to pin.
    pub sha256: [u8; 32],
    /// Why validation failed (the verifier's message).
    pub error: String,
}

/// Why the verifier refused a certificate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CertFailure {
    /// Not trusted by the OS (self-signed, private CA, wrong name, expired): the first-use card.
    Untrusted(CertInfo),
    /// A pin exists for this host:port and the presented certificate is a different one: a hard stop.
    Changed {
        pinned: [u8; 32],
        presented: CertInfo,
    },
}

pub fn sha256_fingerprint(der: &[u8]) -> [u8; 32] {
    Sha256::digest(der).into()
}

/// `AB:CD:…` (the form browsers and `openssl x509 -fingerprint` print).
pub fn fingerprint_hex(fp: &[u8; 32]) -> String {
    let mut s = String::with_capacity(95);
    for (i, b) in fp.iter().enumerate() {
        if i > 0 {
            s.push(':');
        }
        s.push_str(&format!("{b:02X}"));
    }
    s
}

/// Parses `AB:CD:…` (or plain hex) back into a fingerprint.
pub fn parse_fingerprint(s: &str) -> Option<[u8; 32]> {
    let hex: Vec<u8> = s.bytes().filter(|b| *b != b':').collect();
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, pair) in hex.chunks(2).enumerate() {
        let txt = std::str::from_utf8(pair).ok()?;
        out[i] = u8::from_str_radix(txt, 16).ok()?;
    }
    Some(out)
}

/// Control and bidi/zero-width characters escaped, so a certificate field can't make a card read differently than
/// it is (the same rule as FTP server text).
pub fn escape(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            if c.is_control()
                || matches!(c as u32, 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2069 | 0xFEFF)
            {
                out.push_str(&format!("\\u{{{:x}}}", c as u32));
            } else {
                out.push(c);
            }
        }
        for b in chunk.invalid() {
            out.push_str(&format!("\\x{b:02X}"));
        }
    }
    out
}

/// Why the system refused a certificate, in words for the card's "Why" line (not the verifier's debug text).
/// Platform messages that map to nothing known are kept, escaped, after a plain lead.
pub fn reason(e: &rustls::Error) -> String {
    use rustls::CertificateError as C;
    const UNTRUSTED: &str =
        "Not signed by an authority this computer trusts (self-signed, or a private CA).";
    const EXPIRED: &str = "Expired.";
    let cert = match e {
        rustls::Error::InvalidCertificate(c) => c,
        other => return platform_reason(&other.to_string()),
    };
    #[allow(deprecated)]
    match cert {
        C::UnknownIssuer => UNTRUSTED.into(),
        C::Expired | C::ExpiredContext { .. } => EXPIRED.into(),
        C::NotValidYet | C::NotValidYetContext { .. } => {
            "Not valid yet (or this computer's clock is wrong).".into()
        }
        C::NotValidForName | C::NotValidForNameContext { .. } => {
            "Not issued for this host name.".into()
        }
        C::Revoked => "Revoked by its issuer.".into(),
        C::BadSignature
        | C::UnsupportedSignatureAlgorithm
        | C::UnsupportedSignatureAlgorithmContext { .. }
        | C::UnsupportedSignatureAlgorithmForPublicKeyContext { .. } => {
            "Its signature can't be checked.".into()
        }
        C::BadEncoding => "Not a valid certificate.".into(),
        C::Other(o) => platform_reason(&o.to_string()),
        other => platform_reason(&format!("{other:?}")),
    }
}

/// The platform verifier's own message (macOS: `"<name>" certificate is not trusted: -67843`). Known macOS trust
/// codes get the same words as rustls' errors; the rest keep the message, escaped (it can quote the certificate's
/// name, which the server chose).
fn platform_reason(msg: &str) -> String {
    let code = msg
        .rsplit_once(": ")
        .and_then(|(_, c)| c.trim().parse::<i32>().ok());
    match code {
        // errSecNotTrusted (errSecCreateChainFailed already arrives as UnknownIssuer)
        Some(-67843) => {
            "Not signed by an authority this computer trusts (self-signed, or a private CA).".into()
        }
        // errSecCertificateExpired
        Some(-67818) => "Expired.".into(),
        // errSecCertificateNotValidYet
        Some(-67819) => "Not valid yet (or this computer's clock is wrong).".into(),
        // errSecHostNameMismatch
        Some(-67602) => "Not issued for this host name.".into(),
        _ => format!("The system refused it: {}", escape(msg.as_bytes())),
    }
}

/// Describes `der` for the card. Never fails: unparseable parts are left empty.
pub fn describe(der: &[u8], error: String) -> CertInfo {
    let mut info = CertInfo {
        subject: String::new(),
        issuer: String::new(),
        sans: Vec::new(),
        not_before: None,
        not_after: None,
        sha256: sha256_fingerprint(der),
        error,
    };
    if let Ok((_, cert)) = x509_parser::parse_x509_certificate(der) {
        info.subject = escape(cert.subject().to_string().as_bytes());
        info.issuer = escape(cert.issuer().to_string().as_bytes());
        info.not_before = Some(cert.validity().not_before.timestamp());
        info.not_after = Some(cert.validity().not_after.timestamp());
        if let Ok(Some(san)) = cert.subject_alternative_name() {
            use x509_parser::extensions::GeneralName;
            for name in san.value.general_names.iter().take(64) {
                match name {
                    GeneralName::DNSName(d) => info.sans.push(escape(d.as_bytes())),
                    GeneralName::IPAddress(ip) => {
                        if let Ok(v4) = <[u8; 4]>::try_from(*ip) {
                            info.sans.push(std::net::Ipv4Addr::from(v4).to_string());
                        } else if let Ok(v6) = <[u8; 16]>::try_from(*ip) {
                            info.sans.push(std::net::Ipv6Addr::from(v6).to_string());
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    info
}

/// The decision the verifier makes before any other check: a pin decides alone.
#[derive(Debug, PartialEq, Eq)]
pub enum PinDecision {
    /// No pin: ask the platform (or the configured roots).
    NoPin,
    /// The presented certificate is the pinned one.
    Match,
    /// A pin exists and the certificate differs: hard stop, whatever the OS thinks.
    Mismatch,
}

pub fn pin_decision(pin: Option<CertPin>, end_entity_der: &[u8]) -> PinDecision {
    match pin {
        None => PinDecision::NoPin,
        Some(CertPin(p)) if sha256_fingerprint(end_entity_der) == p => PinDecision::Match,
        Some(_) => PinDecision::Mismatch,
    }
}

/// Wraps the real verifier: applies the pin, and remembers why a certificate was refused so the handshake error
/// can become a typed failure. Also keeps the accepted end-entity certificate (RDP needs its public key for CredSSP).
struct Verifier {
    inner: Arc<dyn ServerCertVerifier>,
    provider: Arc<CryptoProvider>,
    pin: Option<CertPin>,
    failure: Mutex<Option<CertFailure>>,
    accepted: Mutex<Option<Vec<u8>>>,
}

impl fmt::Debug for Verifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Verifier")
            .field("pin", &self.pin)
            .finish_non_exhaustive()
    }
}

impl Verifier {
    fn record(&self, failure: CertFailure) {
        if let Ok(mut slot) = self.failure.lock() {
            *slot = Some(failure);
        }
    }

    fn accept(&self, der: &[u8]) {
        if let Ok(mut slot) = self.accepted.lock() {
            *slot = Some(der.to_vec());
        }
    }
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        match pin_decision(self.pin, end_entity) {
            // The host-key model: the pinned certificate is accepted for this host:port as it is; anything else is
            // a hard stop, even a certificate the OS would accept.
            PinDecision::Match => {
                self.accept(end_entity);
                return Ok(ServerCertVerified::assertion());
            }
            PinDecision::Mismatch => {
                let pinned = self.pin.map(|p| p.0).unwrap_or_default();
                let presented =
                    describe(end_entity, "does not match the pinned certificate".into());
                self.record(CertFailure::Changed { pinned, presented });
                return Err(rustls::Error::General(
                    "certificate does not match the pinned certificate".into(),
                ));
            }
            PinDecision::NoPin => {}
        }
        match self.inner.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        ) {
            Ok(v) => {
                self.accept(end_entity);
                Ok(v)
            }
            Err(e) => {
                self.record(CertFailure::Untrusted(describe(end_entity, reason(&e))));
                Err(e)
            }
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[derive(Debug)]
pub struct BuildError(pub String);

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BuildError {}

/// One per connection (FTPS: per session, shared by its data connections). Holds the rustls config with MyXterm's
/// verifier and reports why a handshake failed.
pub struct TlsTrust {
    pub config: Arc<ClientConfig>,
    pub name: ServerName<'static>,
    verifier: Arc<Verifier>,
}

impl TlsTrust {
    /// `host` is the name the certificate is checked against: the session's host, never a tunnel's loopback end.
    pub fn new(host: &str, trust: &Trust, pin: Option<CertPin>) -> Result<TlsTrust, BuildError> {
        let both = [&rustls::version::TLS13, &rustls::version::TLS12];
        TlsTrust::with_versions(host, trust, pin, &both)
    }

    /// [`TlsTrust::new`] with only these protocol versions.
    pub fn with_versions(
        host: &str,
        trust: &Trust,
        pin: Option<CertPin>,
        versions: &[&'static rustls::SupportedProtocolVersion],
    ) -> Result<TlsTrust, BuildError> {
        let usual = rustls::crypto::aws_lc_rs::default_provider();
        TlsTrust::with_provider(host, trust, pin, versions, usual)
    }

    /// [`TlsTrust::with_versions`] with other cipher suites (the RDP engine: old Windows servers). What decides about the
    /// certificate is the same.
    pub fn with_provider(
        host: &str,
        trust: &Trust,
        pin: Option<CertPin>,
        versions: &[&'static rustls::SupportedProtocolVersion],
        provider: CryptoProvider,
    ) -> Result<TlsTrust, BuildError> {
        let provider = Arc::new(provider);
        let inner: Arc<dyn ServerCertVerifier> = match trust {
            Trust::Platform => Arc::new(
                rustls_platform_verifier::Verifier::new(provider.clone())
                    .map_err(|e| BuildError(e.to_string()))?,
            ),
            Trust::Roots(roots) => {
                let mut store = RootCertStore::empty();
                for r in roots {
                    store
                        .add(r.clone())
                        .map_err(|e| BuildError(e.to_string()))?;
                }
                WebPkiServerVerifier::builder_with_provider(Arc::new(store), provider.clone())
                    .build()
                    .map_err(|e| BuildError(e.to_string()))?
            }
        };
        let verifier = Arc::new(Verifier {
            inner,
            provider: provider.clone(),
            pin,
            failure: Mutex::new(None),
            accepted: Mutex::new(None),
        });
        let config = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(versions)
            .map_err(|e| BuildError(e.to_string()))?
            .dangerous()
            .with_custom_certificate_verifier(verifier.clone())
            .with_no_client_auth();
        let name = ServerName::try_from(host.to_string())
            .map_err(|_| BuildError("invalid server name".into()))?;
        Ok(TlsTrust {
            config: Arc::new(config),
            name,
            verifier,
        })
    }

    /// Why the verifier refused the certificate, if it did (taken: a second call returns `None`).
    pub fn take_failure(&self) -> Option<CertFailure> {
        self.verifier.failure.lock().ok().and_then(|mut f| f.take())
    }

    /// The end-entity certificate the verifier accepted (DER). Meaningful only after the handshake **succeeded**:
    /// it is recorded before the handshake signature is checked, so after a failed handshake call
    /// [`TlsTrust::handshake_failed`] (or don't call this).
    pub fn accepted_certificate(&self) -> Option<Vec<u8>> {
        self.verifier.accepted.lock().ok().and_then(|a| a.clone())
    }

    /// The handshake failed: forget the certificate recorded during it.
    pub fn handshake_failed(&self) {
        if let Ok(mut a) = self.verifier.accepted.lock() {
            *a = None;
        }
    }
}

/// Plain words for a handshake the server ended. A bare "received fatal alert: HandshakeFailure" reads like a
/// client bug; in practice (seen on a public server) it means the server offers nothing MyXterm accepts: TLS 1.2+
/// with a modern cipher, or no certificate is set up at all.
pub fn describe_handshake_io_error(e: &std::io::Error) -> String {
    use rustls::AlertDescription as A;
    match e
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>())
    {
        Some(rustls::Error::AlertReceived(
            alert @ (A::HandshakeFailure | A::ProtocolVersion | A::InsufficientSecurity),
        )) => format!(
            "the server ended the TLS handshake ({alert:?}). It offers no TLS version or cipher MyXterm accepts \
             (TLS 1.2 or newer with a current cipher), or it has no certificate set up. No password was sent"
        ),
        // Windows says it this way: no alert, the connection is gone (BUG-323).
        None if matches!(
            e.kind(),
            std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionAborted
                | std::io::ErrorKind::UnexpectedEof
        ) =>
        {
            format!(
                "the server closed the connection during the TLS handshake ({e}). Old servers do that when they have no \
                 TLS version or cipher that MyXterm accepts (TLS 1.2 or newer is needed); a firewall can do it, too. No \
                 password was sent to it"
            )
        }
        _ => e.to_string(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_why_line_is_words_not_debug_text() {
        use rustls::{CertificateError as C, Error, OtherError};
        assert_eq!(
            super::reason(&Error::InvalidCertificate(C::UnknownIssuer)),
            "Not signed by an authority this computer trusts (self-signed, or a private CA)."
        );
        assert_eq!(
            super::reason(&Error::InvalidCertificate(C::Expired)),
            "Expired."
        );
        // What macOS gave for a self-signed lab certificate.
        let mac = Error::InvalidCertificate(C::Other(OtherError(std::sync::Arc::new(
            std::io::Error::other(
                "\u{201c}vnc.example.test\u{201d} certificate is not trusted: -67843",
            ),
        ))));
        let r = super::reason(&mac);
        assert!(r.starts_with("Not signed by an authority"), "{r}");
        assert!(!r.contains("OtherError"), "{r}");
        // Unknown messages are kept, escaped, with no debug wrapper.
        let odd = Error::General("weird\u{202e}thing".into());
        let r = super::reason(&odd);
        assert!(r.starts_with("The system refused it: "), "{r}");
        assert!(!r.contains('\u{202e}'), "{r}");
    }

    use super::*;

    #[test]
    fn a_server_that_ends_the_handshake_is_named_as_the_cause() {
        let alert = std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            rustls::Error::AlertReceived(rustls::AlertDescription::HandshakeFailure),
        );
        let text = describe_handshake_io_error(&alert);
        assert!(
            text.starts_with("the server ended the TLS handshake (HandshakeFailure)"),
            "{text}"
        );
        assert!(text.contains("TLS 1.2 or newer"), "{text}");
        let other = std::io::Error::new(std::io::ErrorKind::ConnectionReset, "reset by peer");
        let text = describe_handshake_io_error(&other);
        assert!(text.contains("handshake (reset by peer)"), "{text}");
        assert!(text.contains("TLS 1.2 or newer"), "{text}");
        let other = std::io::Error::new(std::io::ErrorKind::TimedOut, "timed out");
        assert_eq!(describe_handshake_io_error(&other), "timed out");
    }

    #[test]
    fn fingerprint_format_round_trips() {
        let mut fp = [0xABu8; 32];
        fp[31] = 0x01;
        let s = fingerprint_hex(&fp);
        assert_eq!(s.len(), 95);
        assert!(s.starts_with("AB:AB:") && s.ends_with(":01"));
        assert_eq!(parse_fingerprint(&s), Some(fp));
        assert_eq!(parse_fingerprint(&s.replace(':', "")), Some(fp));
        assert_eq!(parse_fingerprint("AB:CD"), None);
        assert_eq!(parse_fingerprint(&"ZZ".repeat(32)), None);
    }

    #[test]
    fn describe_garbage_is_safe() {
        let info = describe(b"not a certificate", "x".into());
        assert!(info.subject.is_empty());
        assert_eq!(info.sha256, sha256_fingerprint(b"not a certificate"));
    }

    #[test]
    fn escape_neutralises_controls_and_bidi() {
        assert_eq!(escape(b"ok"), "ok");
        assert_eq!(escape("a\u{202E}b\n".as_bytes()), "a\\u{202e}b\\u{a}");
        assert_eq!(escape(&[0x61, 0xFF]), "a\\xFF");
    }

    #[test]
    fn pin_decides_alone() {
        let der = b"certificate A";
        assert_eq!(pin_decision(None, der), PinDecision::NoPin);
        let pin = CertPin(sha256_fingerprint(der));
        assert_eq!(pin_decision(Some(pin), der), PinDecision::Match);
        // A different certificate is a mismatch even if the OS would accept it: the verifier never asks.
        assert_eq!(
            pin_decision(Some(pin), b"certificate B (CA-valid)"),
            PinDecision::Mismatch
        );
    }

    #[test]
    fn contexts_build_for_names_and_ips() {
        assert!(TlsTrust::new("ftp.example.test", &Trust::Platform, None).is_ok());
        assert!(TlsTrust::new("192.0.2.10", &Trust::Platform, None).is_ok());
        assert!(TlsTrust::new("2001:db8::1", &Trust::Platform, None).is_ok());
        assert!(TlsTrust::new("bad name!", &Trust::Platform, None).is_err());
    }

    /// FTPS, S3 and the rest have rustls's own suites: AEAD ciphers only. Others come in by [`TlsTrust::with_provider`].
    #[test]
    fn no_cbc_by_itself() {
        let t = TlsTrust::new("ftp.example.test", &Trust::Platform, None).expect("built");
        for s in &t.config.crypto_provider().cipher_suites {
            let name = format!("{:?}", s.suite());
            assert!(name.contains("GCM") || name.contains("POLY1305"), "{name}");
        }
    }
}
