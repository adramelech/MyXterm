//! `myxterm --session …` and `--workspace …` handed to the MyXterm that is already running (discussion #464, design
//! `docs/design/OPEN_IN_RUNNING_464.md`, review `OPEN_IN_RUNNING_464_R1`).
//!
//! - A request carries names of saved sessions and workspaces, and links that are only shown on a card: no option or
//!   command. The answer says only whether the request was taken, never whether a name exists.
//! - What the app does with it is the app's side of the contract: tabs that wait for Connect, nothing that connects,
//!   reads a password or binds a port (review M1).
//! - One instance per data folder listens: the one holding [`LOCK_FILE`]. Another waits for the lock in the kernel and
//!   takes over when the first ends; nothing polls.
//! - The asking process starts a MyXterm of its own only when there was nothing to connect to ([`Outcome::NotRunning`]).
//!   Once connected it never does, whatever the answer: the running one may open the same tabs (review M2, M3).
//!
//! JSON is fine here: one small message per command, no terminal bytes.

#![forbid(unsafe_code)]

mod client;
mod server;

pub use client::send;
pub use server::{Gate, Listening, listen};

use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

pub const LOCK_FILE: &str = "open.lock";
/// Names one request may carry.
pub const MAX_NAMES: usize = 64;
/// Bytes of one name.
pub const MAX_NAME: usize = 1024;
/// Requests taken but not opened yet; more are answered [`Refusal::Busy`].
pub const MAX_WAITING: usize = 8;

const DOMAIN: &str = "myxterm-open/1";
const MAGIC: [u8; 4] = *b"MxOr";
/// Rises only for a change an older MyXterm can't read: after an update the program on disk is newer than the one still
/// running, and that one has to understand it (review M3). New optional fields don't raise it.
const VERSION: u8 = 1;
/// Magic, version, length of the body.
const HEADER: usize = 9;
const MAX_BODY: usize = 256 * 1024;

/// A saved session or workspace by name, as written on the command line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Item {
    Session(String),
    Workspace(String),
}

impl Item {
    fn name(&self) -> &str {
        match self {
            Item::Session(n) | Item::Workspace(n) => n,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub open: Vec<Item>,
    /// Show the drop-down terminal, or hide it (TERM-101). A MyXterm from before it refuses the request.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub drop_terminal: bool,
    /// `ssh://` and `telnet://` links another program opened (SESS-004), without their passwords; an empty one couldn't
    /// be read. They become a card, nothing else. A MyXterm from before them refuses the request.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<String>,
}

impl Request {
    /// Within the limits, and no name could break the line it is shown on.
    fn is_valid(&self) -> bool {
        self.open.len() <= MAX_NAMES
            && (self.drop_terminal || !self.open.is_empty() || !self.links.is_empty())
            && self.links.len() <= MAX_WAITING
            && (self.links.iter()).all(|l| l.len() <= MAX_NAME && !l.chars().any(char::is_control))
            && self.open.iter().all(|i| {
                let n = i.name();
                !n.trim().is_empty() && n.len() <= MAX_NAME && !n.chars().any(char::is_control)
            })
    }
}

/// Why the running MyXterm did not take a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// [`MAX_WAITING`] requests are waiting.
    Busy,
    /// It is closing.
    Quitting,
    /// Not a request: too many names, a name that is too long or has control characters.
    Bad,
    /// It is too old for this request.
    Version,
}

/// What became of a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Another process holds the lock, but nothing listens.
    NotListening,
    /// The running MyXterm took it.
    Sent,
    /// Connected, but no usable answer in time. It may still open the tabs.
    NoAnswer,
    Refused(Refusal),
}

const TAKEN: u8 = 0;

fn code(r: Refusal) -> u8 {
    match r {
        Refusal::Busy => 1,
        Refusal::Quitting => 2,
        Refusal::Bad => 3,
        Refusal::Version => 4,
    }
}

fn outcome(answer: [u8; 5]) -> Outcome {
    match answer {
        [a, b, c, d, n] if [a, b, c, d] == MAGIC => match n {
            TAKEN => Outcome::Sent,
            1 => Outcome::Refused(Refusal::Busy),
            2 => Outcome::Refused(Refusal::Quitting),
            4 => Outcome::Refused(Refusal::Version),
            _ => Outcome::Refused(Refusal::Bad),
        },
        _ => Outcome::NoAnswer,
    }
}

/// One end of a connection, whatever carries it.
struct Wire {
    reader: Box<dyn Read + Send>,
    writer: Box<dyn Write + Send>,
    read_timeout: Box<dyn Fn(Duration) + Send>,
    /// Whether the peer is this user; asked once something was read (Windows can't tell before).
    peer_ok: Box<dyn Fn() -> bool + Send>,
}

/// Fills `buf` before `deadline`, however slowly the bytes come.
fn read_by(w: &mut Wire, mut buf: &mut [u8], deadline: Instant) -> io::Result<()> {
    while !buf.is_empty() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        (w.read_timeout)(left);
        match w.reader.read(buf) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => buf = buf.get_mut(n..).unwrap_or_default(),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(unix)]
fn unix_wire(s: std::os::unix::net::UnixStream, write: Duration) -> io::Result<Wire> {
    s.set_write_timeout(Some(write))?;
    let (w, t) = (s.try_clone()?, s.try_clone()?);
    let peer = s.try_clone()?;
    Ok(Wire {
        reader: Box::new(s),
        writer: Box::new(w),
        read_timeout: Box::new(move |d| {
            let _ = t.set_read_timeout(Some(d));
        }),
        peer_ok: Box::new(move || {
            myxterm_local_endpoint::peer_uid(&peer)
                .is_ok_and(|u| u == myxterm_local_endpoint::current_uid())
        }),
    })
}

/// The socket of `data_dir`; `None` when no candidate folder gives a short enough path.
#[cfg(unix)]
fn socket_path(data_dir: &Path) -> Option<std::path::PathBuf> {
    use myxterm_local_endpoint::{canonical, default_socket_path, path_bytes, short_hash};
    let data = canonical(data_dir);
    let name = format!("{}.sock", short_hash(DOMAIN, &[&path_bytes(&data)]));
    default_socket_path(&data, &name)
}

/// Where the MyXterm on `data_dir` may listen: where it said it does (its environment can name another runtime folder
/// than this process's: a sandboxed terminal, cron, `su`), then where this process would.
#[cfg(unix)]
fn places(data_dir: &Path) -> Vec<std::path::PathBuf> {
    use std::os::unix::ffi::OsStringExt as _;
    let own = socket_path(data_dir);
    let noted = myxterm_local_endpoint::Lock::noted(data_dir, LOCK_FILE)
        .map(|n| std::path::PathBuf::from(std::ffi::OsString::from_vec(n)))
        .filter(|n| n.is_absolute() && Some(n) != own.as_ref())
        // Only ever this data folder's name; the folder and the peer are checked before anything is sent.
        .filter(|n| own.as_ref().is_none_or(|o| o.file_name() == n.file_name()));
    noted.into_iter().chain(own).collect()
}

/// The pipe of this user, this logon session and `data_dir`.
#[cfg(windows)]
fn pipe_name(data_dir: &Path) -> io::Result<String> {
    use myxterm_local_endpoint::{canonical, path_bytes, short_hash};
    let user = myxterm_agent_pipe::current_user_sid()?;
    let session = myxterm_agent_pipe::current_session_id()?.to_le_bytes();
    let data = path_bytes(&canonical(data_dir));
    Ok(format!(
        r"\\.\pipe\myxterm-open-{}",
        short_hash(DOMAIN, &[user.as_bytes(), &session, &data])
    ))
}

#[cfg(test)]
mod tests;
