//! Access keys. Zeroed on drop; nothing here is ever part of Debug output, an error or a log.
//!
//! The secret access key never leaves this process: SigV4 sends a signature made with it. The session token and the
//! access key ID do go into request headers, so copies of them live in the HTTP library's buffers until those are
//! freed (not zeroed: a known limit, ADR-0017).

use crate::error::Error;
use std::fmt;
use zeroize::Zeroizing;

pub struct Credentials {
    access_key_id: Zeroizing<String>,
    secret_access_key: Zeroizing<String>,
    session_token: Option<Zeroizing<String>>,
}

impl Credentials {
    /// Takes ownership without copying.
    pub fn new(
        access_key_id: Zeroizing<String>,
        secret_access_key: Zeroizing<String>,
        session_token: Option<Zeroizing<String>>,
    ) -> Result<Credentials, Error> {
        // The ID becomes part of the Authorization header's own syntax.
        let id_ok = (1..=128).contains(&access_key_id.len())
            && access_key_id
                .bytes()
                .all(|b| b.is_ascii_graphic() && !b"/,=".contains(&b));
        if !id_ok {
            return Err(Error::Config("the access key ID isn't valid"));
        }
        let secret_ok = (1..=1024).contains(&secret_access_key.len())
            && secret_access_key.bytes().all(|b| b.is_ascii_graphic());
        if !secret_ok {
            return Err(Error::Config(
                "the secret access key isn't valid (is there a space or line break in it?)",
            ));
        }
        if let Some(t) = &session_token
            && !((1..=16 * 1024).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_graphic()))
        {
            return Err(Error::Config("the session token isn't valid"));
        }
        Ok(Credentials {
            access_key_id,
            secret_access_key,
            session_token,
        })
    }

    pub(crate) fn id(&self) -> &str {
        &self.access_key_id
    }

    pub(crate) fn secret(&self) -> &str {
        &self.secret_access_key
    }

    pub(crate) fn token(&self) -> Option<&str> {
        self.session_token.as_ref().map(|t| t.as_str())
    }

    /// Replaces any of the three in a server's text: S3 errors can echo the access key ID, and the canonical request
    /// of a `SignatureDoesNotMatch` contains the session token.
    pub(crate) fn scrub(&self, text: &str) -> String {
        let mut out = text.replace(self.secret(), "<redacted>");
        if let Some(t) = self.token() {
            out = out.replace(t, "<redacted>");
        }
        out.replace(self.id(), "<redacted>")
    }
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Credentials(<redacted>)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn creds(id: &str, secret: &str, token: Option<&str>) -> Result<Credentials, Error> {
        Credentials::new(
            Zeroizing::new(id.into()),
            Zeroizing::new(secret.into()),
            token.map(|t| Zeroizing::new(t.into())),
        )
    }

    #[test]
    fn header_syntax_can_not_be_injected() {
        for id in ["", "a/b", "a,b", "a=b", "a b", "a\r\nX: y", "é"] {
            assert!(creds(id, "s", None).is_err(), "{id:?}");
        }
        assert!(creds("a", "", None).is_err());
        assert!(creds("a", "s\n", None).is_err());
        assert!(creds("a", "s", Some("t\r\nX: y")).is_err());
        assert!(creds("a", "s+/=", Some("t+/=")).is_ok());
    }

    #[test]
    fn nothing_shows_and_everything_is_scrubbed() {
        let c = creds("CANARY-ID", "CANARY-SECRET", Some("CANARY-TOKEN")).unwrap();
        assert_eq!(format!("{c:?}"), "Credentials(<redacted>)");
        let s = c.scrub("id CANARY-ID secret CANARY-SECRET token CANARY-TOKEN.");
        assert_eq!(s, "id <redacted> secret <redacted> token <redacted>.");
    }
}
