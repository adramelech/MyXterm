//! Explicit FTPS (RFC 4217) TLS set-up (FTP_COMMANDER_R1 B4, Q2).
//!
//! The trust model (platform verifier, per host:port pin, changed = hard stop even when CA-valid, card details)
//! lives in `myxterm-tlstrust`, shared with RDP (RDP_EMBED_R1 B2). This module adds the FTPS parts:
//! - The data connections use the **same** `ClientConfig` (so the same session store, for the TLS session reuse
//!   vsftpd/ProFTPD/FileZilla Server require) and the same server name, and their certificate must equal the
//!   control connection's.
//! - TLS 1.2 is offered first, and 1.3 only to a server that has nothing older. A 1.2 session can be resumed any
//!   number of times; a 1.3 ticket is used up by one connection, and ProFTPD sends no new one with an upload, so
//!   after a few uploads there was none left and it refused every further transfer (seen with 1.3.8c).
//! - The verifier's refusal becomes [`crate::Error::UntrustedCertificate`] / [`crate::Error::CertificateChanged`].

use crate::error::Error;
use myxterm_tlstrust::{CertFailure, TlsTrust};
pub use myxterm_tlstrust::{
    CertInfo, CertPin, Trust, describe, fingerprint_hex, sha256_fingerprint,
};
use rustls::SupportedProtocolVersion;
use rustls::pki_types::ServerName;
use std::sync::Arc;
use tokio_rustls::TlsConnector;

/// One per session: the control connection and every data connection use this connector and name.
pub(crate) struct TlsContext {
    pub(crate) connector: TlsConnector,
    pub(crate) name: ServerName<'static>,
    trust: TlsTrust,
}

impl TlsContext {
    pub(crate) fn new(
        host: &str,
        trust: &Trust,
        pin: Option<CertPin>,
        version: &'static SupportedProtocolVersion,
    ) -> Result<TlsContext, Error> {
        let t =
            TlsTrust::with_versions(host, trust, pin, &[version]).map_err(|e| Error::Tls(e.0))?;
        Ok(TlsContext {
            connector: TlsConnector::from(Arc::clone(&t.config)),
            name: t.name.clone(),
            trust: t,
        })
    }

    /// Turns a failed handshake into the typed certificate error when the verifier refused the certificate.
    pub(crate) fn handshake_error(&self, e: std::io::Error) -> Error {
        match self.trust.take_failure() {
            Some(CertFailure::Untrusted(info)) => Error::UntrustedCertificate(Box::new(info)),
            Some(CertFailure::Changed { pinned, presented }) => Error::CertificateChanged {
                pinned,
                presented: Box::new(presented),
            },
            None if is_version_refusal(&e) => Error::TlsVersion(describe_handshake_io_error(&e)),
            None => Error::Tls(describe_handshake_io_error(&e)),
        }
    }
}

pub(crate) use myxterm_tlstrust::{describe_handshake_io_error, is_version_refusal};

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::version::TLS12;

    #[test]
    fn contexts_build_for_names_and_ips() {
        assert!(TlsContext::new("ftp.example.test", &Trust::Platform, None, &TLS12).is_ok());
        assert!(TlsContext::new("192.0.2.10", &Trust::Platform, None, &TLS12).is_ok());
        assert!(TlsContext::new("2001:db8::1", &Trust::Platform, None, &TLS12).is_ok());
        assert!(TlsContext::new("bad name!", &Trust::Platform, None, &TLS12).is_err());
    }
}
