//! Why something didn't work. Nothing here prints the server's text through `Debug`: errors hold data of the tables
//! ("Key (email)=(…) already exists"), and `{:?}` ends in logs.

use myxterm_tlstrust::CertFailure;
use std::fmt;

/// The way a server wanted the password.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// As it is, readable for the server.
    Clear,
    /// A value that is as good as the password.
    Md5,
    /// Something else (Kerberos, GSS, SSPI, an unknown SASL mechanism): its number.
    Other(i32),
}

/// What the server said about a failed statement or sign-in. Bounded; not cleaned, so show it through
/// [`crate::text::shown`].
#[derive(Clone, PartialEq, Eq, Default)]
pub struct ServerError {
    /// `ERROR`, `FATAL` or `PANIC`, never translated by the server (field `V`), or what it sent.
    pub severity: String,
    /// SQLSTATE.
    pub code: String,
    pub message: String,
    pub detail: String,
    pub hint: String,
    /// Where in the statement, counted in characters from 1.
    pub position: Option<u32>,
}

impl ServerError {
    /// The server ends the connection after these.
    pub fn is_fatal(&self) -> bool {
        matches!(self.severity.as_str(), "FATAL" | "PANIC")
    }
    /// A cancel request or a timeout of the server.
    pub fn is_cancelled(&self) -> bool {
        self.code == "57014"
    }
    /// Refused because the transaction only reads.
    pub fn is_read_only(&self) -> bool {
        self.code == "25006"
    }
    /// Wrong password, or no such account.
    pub fn is_refused_login(&self) -> bool {
        self.code == "28P01" || self.code == "28000"
    }
}

impl fmt::Debug for ServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ServerError({} …)", crate::text::code(&self.code))
    }
}

#[derive(Debug)]
pub enum Fail {
    /// The stream ended or broke. A statement may still run on the server.
    Lost(std::io::ErrorKind),
    /// The server has no TLS, and TLS is wanted. Nothing was sent.
    NoTls,
    /// Its certificate isn't trusted, or isn't the one that was trusted.
    Certificate(Box<CertFailure>),
    /// The TLS handshake failed for another reason, in words.
    Handshake(String),
    /// Bytes came in the clear before the TLS handshake.
    Planted,
    /// It offers the sign-in that is bound to a certificate, but this side has no TLS: somebody between ended it.
    Between,
    /// It wants the password in a way that this client doesn't do. Nothing was sent.
    Method(Method),
    /// It wants a password and none was given.
    PasswordWanted,
    /// The server couldn't show that it knows the password, too.
    NotProven,
    /// It refused the sign-in or the statement.
    Server(Box<ServerError>),
    /// A message that doesn't belong here, or a broken one.
    Protocol(&'static str),
    /// A message, or all of them together, over the limit.
    TooBig,
    /// No answer in time.
    Timeout,
    /// The transaction isn't read only although it was asked for.
    NotReadOnly,
    /// Another server, database or account answers than at the sign-in.
    Changed,
    /// The statement ended the transaction itself, so nobody can say that it is undone.
    Escaped,
    /// Older than PostgreSQL 10: its major version.
    TooOld(u32),
    /// Not sent: this kind of statement isn't run here.
    Refused(crate::first::Refused),
    /// There is no result to go on with, or something else runs.
    NotNow,
    /// The user stopped it before it was sent.
    Stopped,
}

impl Fail {
    /// The connection is still good after this.
    pub fn is_harmless(&self) -> bool {
        match self {
            Fail::Server(e) => !e.is_fatal(),
            Fail::Refused(_) | Fail::NotNow | Fail::Stopped => true,
            _ => false,
        }
    }
}

impl From<std::io::Error> for Fail {
    fn from(e: std::io::Error) -> Fail {
        Fail::Lost(e.kind())
    }
}
