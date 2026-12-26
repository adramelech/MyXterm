//! How a stream session ended, as a kind as well as a sentence (issue #327, Fable M8).
//!
//! The sentence is for people ("Disconnected: connection lost: keepalive timeout"). The kind is for decisions: only
//! [`EndKind::Lost`] may start an automatic reconnect. A backend says which kind its read error is by returning
//! [`ended`]; anything it doesn't classify is [`EndKind::Unknown`], and unknown is never lost.

use std::fmt;
use std::io;

/// How a session ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndKind {
    /// The remote shell or command exited, with a status or a signal.
    Exited,
    /// The server said no: an SSH disconnect message, or the shell closed with no status while the connection was
    /// still up.
    ClosedByPeer,
    /// Local evidence the link is gone: a keepalive timed out, or the socket failed or ended with no message.
    Lost,
    /// Closed from this side (the tab, Disconnect, quit).
    ByUser,
    /// MyXterm failed: an engine thread panicked, or a limit closed the channel.
    Failed,
    /// The backend couldn't tell.
    Unknown,
}

/// A read error that carries its [`EndKind`]. Its text is the error's text.
#[derive(Debug)]
pub struct Ended {
    pub kind: EndKind,
    pub text: String,
}

impl fmt::Display for Ended {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::error::Error for Ended {}

/// An I/O error that ends a stream session with this kind and text.
pub fn ended(kind: EndKind, text: impl Into<String>) -> io::Error {
    io::Error::other(Ended {
        kind,
        text: text.into(),
    })
}

/// The kind an error carries, [`EndKind::Unknown`] if none.
pub fn kind_of(e: &io::Error) -> EndKind {
    e.get_ref()
        .and_then(|inner| inner.downcast_ref::<Ended>())
        .map_or(EndKind::Unknown, |x| x.kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kind_travels_inside_an_io_error_and_the_text_is_unchanged() {
        let e = ended(EndKind::Lost, "connection lost: keepalive timeout");
        assert_eq!(kind_of(&e), EndKind::Lost);
        assert_eq!(e.to_string(), "connection lost: keepalive timeout");
        assert_eq!(kind_of(&io::Error::other("plain")), EndKind::Unknown);
        assert_eq!(kind_of(&io::ErrorKind::BrokenPipe.into()), EndKind::Unknown);
    }
}
