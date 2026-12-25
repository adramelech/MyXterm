//! FTP and FTPS sessions (issue #474, PROTO-006): files on a server without an SSH tab, opened in a Commander tab.
//!
//! The protection is a stored, explicit choice (review FABLE FTP_COMMANDER_R1 Q3): explicit TLS (`AUTH TLS`) unless
//! the user picked plain FTP. There is no "FTPS if available". No password is here: `credential` names one in the
//! keychain, and [`crate::Entry::user`] is the login.

use serde::{Deserialize, Serialize};

/// The control port of FTP and of FTPS with explicit TLS.
pub const DEFAULT_PORT: u16 = 21;

/// The longest start folder accepted, in bytes.
pub const MAX_FOLDER_LEN: usize = 4096;

/// How the connection is protected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FtpMode {
    /// FTPS: `AUTH TLS` on the FTP port, files encrypted too. A server that refuses it is not signed in to.
    #[default]
    ExplicitTls,
    /// Plain FTP: the password and the files cross the network unencrypted.
    Plain,
}

impl FtpMode {
    fn is_default(&self) -> bool {
        *self == FtpMode::default()
    }

    /// `ftps` or `ftp`, for labels.
    pub fn scheme(self) -> &'static str {
        match self {
            FtpMode::ExplicitTls => "ftps",
            FtpMode::Plain => "ftp",
        }
    }
}

/// An FTP session's own settings, the `[session.ftp]` table, written only when set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct FtpOptions {
    #[serde(default, skip_serializing_if = "FtpMode::is_default")]
    pub mode: FtpMode,
    /// Sign in as `anonymous`: no password is asked for and none of the user's is sent.
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub anonymous: bool,
    /// The folder shown first, absolute ([`valid_folder`]); `None` = where the server puts the login.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
}

impl FtpOptions {
    pub fn is_default(&self) -> bool {
        *self == FtpOptions::default()
    }
}

/// Whether `f` can be a start folder: absolute, no control character (a line break would end the FTP command), not
/// longer than [`MAX_FOLDER_LEN`].
pub fn valid_folder(f: &str) -> bool {
    f.starts_with('/') && f.len() <= MAX_FOLDER_LEN && !f.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_start_folder_is_absolute_and_has_no_line_break() {
        for ok in ["/", "/srv/www", "/with space/ü"] {
            assert!(valid_folder(ok), "{ok}");
        }
        for bad in ["", "srv", "/a\r\nDELE b", "/a\nb", "/a\0b", "~"] {
            assert!(!valid_folder(bad), "{bad:?}");
        }
        assert!(!valid_folder(&format!("/{}", "a".repeat(MAX_FOLDER_LEN))));
    }
}
