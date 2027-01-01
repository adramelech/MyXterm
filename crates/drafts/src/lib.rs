//! Text of the editor that isn't saved yet, kept on this computer for the case that MyXterm ends without asking (EDIT-103):
//! a crash, a power cut, a log-out that nothing holds up. Off unless the person switches it on.
//!
//! - **Nothing in plain text.** A draft is encrypted in memory and only then written; so is its temporary file. The cipher is
//!   XChaCha20-Poly1305 with a new random nonce each time, as in the vault file. The file's name says nothing, and its size
//!   only says how long the text is, to 4 KiB.
//! - **The key** is random, one for each folder of drafts, and in the system's keychain, nowhere else. Without a keychain there are no drafts. Switching
//!   drafts off deletes the files and then the key. No new key is made while drafts of an older one are there.
//! - **Which server** a text belongs to is in the encrypted part: the address, the way there, and every host key on it. It is
//!   only offered for a file on the same one ([`Whose::same`]).
//! - **A file that looks like a secret** gets one only when the person asks for it ([`path_is_secret`], [`text_is_secret`]).
//! - **It goes away**: when the text is saved or thrown away, and after [`KEPT`] whatever happens.
//! - Two MyXterms on one profile: each has a name of its own for a run and holds a lock with it. What belongs to a run that is
//!   alive isn't offered to another one.
//!
//! What it isn't for: somebody who can use this account while it is open can ask the keychain too. Somebody who can write to
//! the folder can delete a draft or put an older one of the same name back.

mod sealed;
mod secret;
mod store;

pub use sealed::Key;
pub use secret::{path_is_secret, text_is_secret};
pub use store::{Found, Id, Left, Others, Store, clear, key_for, others, remove};

use serde::{Deserialize, Serialize};
use std::fmt;
use zeroize::Zeroizing;

/// So long a draft is kept, in seconds: a week.
pub const KEPT: u64 = 7 * 24 * 3600;
/// So many drafts at once, of all runs.
pub const MOST: usize = 50;
/// The longest text. The editor's own limit is lower.
pub const MAX_TEXT: usize = 16 << 20;

/// Whose file it is.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Whose {
    /// A file of this computer.
    Here,
    Server {
        /// `user@host:port`.
        label: String,
        /// The host keys on the way, the server's last. `None`: the system's ssh checked them and doesn't say.
        keys: Option<Vec<String>>,
        /// Through which jump hosts and proxies.
        way: String,
        /// The same for a person.
        words: String,
    },
}

impl Whose {
    /// `now` is the same computer: the same address by the same way with the same host keys, all of them. Behind another
    /// jump host the same address, even with the same key (two machines of one image), is another machine. Where the system's
    /// ssh checked the keys nobody knows them, and only the address and the way count; whoever offers it says so.
    pub fn same(&self, now: &Whose) -> bool {
        match (self, now) {
            (Whose::Here, Whose::Here) => true,
            (
                Whose::Server {
                    label, keys, way, ..
                },
                Whose::Server {
                    label: l,
                    keys: k,
                    way: w,
                    ..
                },
            ) => label == l && way == w && keys == k,
            _ => false,
        }
    }
}

/// What is known about a draft without its text.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct About {
    pub whose: Whose,
    pub path: String,
    /// The environment of the tab, to say it with the draft.
    pub environment: Option<String>,
    /// What the file is written in, by its name.
    pub encoding: String,
    /// The SHA-256 of the file the text was made from, in hex.
    pub base: String,
    /// The text was typed over an older file than `base`: it came from a draft, and the file had changed since that one.
    pub older: bool,
    /// When it was written, in seconds since 1970.
    pub at: u64,
}

pub struct Draft {
    pub about: About,
    pub text: Zeroizing<String>,
}

/// Neither names nor text reach a log.
impl fmt::Debug for Whose {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Whose::Here => "Here",
            Whose::Server { .. } => "Server",
        })
    }
}

impl fmt::Debug for About {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("About")
            .field("whose", &self.whose)
            .field("at", &self.at)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for Draft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Draft")
            .field("about", &self.about)
            .field("bytes", &self.text.len())
            .finish()
    }
}

#[derive(Debug)]
pub enum Error {
    /// The system's keychain.
    Keychain(myxterm_vault::Error),
    /// What the keychain has under our name isn't a key.
    BadKey,
    /// The keychain has none, and there are drafts of an older one.
    NoKey,
    Random,
    Io(std::io::Error),
    /// Not one of ours, damaged, of a newer MyXterm, or written with another key.
    Unreadable,
    /// [`MOST`] or [`MAX_TEXT`].
    Full,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Keychain(e) => write!(f, "{e}"),
            Error::BadKey => f.write_str("the key in the keychain is damaged"),
            Error::NoKey => f.write_str("their key isn't in the keychain any more"),
            Error::Random => f.write_str("the system gave no random numbers"),
            Error::Io(e) => write!(f, "{e}"),
            Error::Unreadable => f.write_str("the draft can't be read"),
            Error::Full => f.write_str("too many drafts, or too long"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Io(e)
    }
}
