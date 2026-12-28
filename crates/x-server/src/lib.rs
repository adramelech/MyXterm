//! MyXterm's side of its own X server for Windows and macOS (experimental, off unless a session asks for it).
//!
//! The X server is a separate, caged process that never listens and can open no connection. Every connection is made
//! here and handed in. One [`Server`] belongs to one SSH connection and one [`Mode`]:
//!
//! ```text
//! SSH channel (or any stream) -> cookie check -> checked pair of sockets -> one end into the server, pump on ours
//! ```
//!
//! No listener for X clients exists: [`serve`] takes the bytes of a channel the SSH engine already has. The remote side
//! knows only its own cookie; the server's cookie is another one and never leaves this process and the server.
//! Everything that comes from the server process (answers, log text, its setup reply) is hostile input: bounded in size
//! and time, and a server that breaks the rules is ended, never waited for.
//!
//! [`Own`] is the server of one connection: started at the first X program, ended with the connection. Starting the
//! caged process needs Windows calls and belongs to `myxterm-x-launch`, which implements [`Launcher`]. **The cage keeps
//! a taken-over server from the person's files, registry and network. It does not keep it from copying the screen.**

mod check;
mod gate;
mod mark;
mod own;
#[cfg(not(unix))]
mod pair;
mod sock;
mod start;
mod text;

pub use check::{Mode, mode_is_right, verify_mode};
pub use gate::{Gate, LIVE, PENDING};
pub use mark::{MARK_UNITS, Mark};
pub use own::{
    ASK_TIME, Answer, Ask, Launch, Launched, Launcher, NotStarted, Own, Pane, Process, READY_TIME,
    SERVERS, Sockets, end_all,
};
pub use sock::{Near, Socket, checked_pair};
#[cfg(unix)]
pub use sock::{pairs, take};
pub use start::{EXIT_OTHER_BUILD, KEYMAP_MAX, SERVER_BUILD, SOCKET_INFO, START_SIZE, start_block};
pub use text::{LOG_TOTAL, LogText};

use std::future::Future;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::{Instant, timeout, timeout_at};
use zeroize::Zeroizing;

/// From the arrival of a client to the end of its cookie check, on every path.
pub const CLIENT_TIME: Duration = Duration::from_secs(4);
/// The server's answer to one handed-in connection. No answer in this time: the server is ended.
pub const ANSWER_TIME: Duration = Duration::from_secs(3);
/// A refusal is said once; a client that does not take it in this time does not get it.
const REFUSE_TIME: Duration = Duration::from_millis(200);

/// One X cookie. Wiped when dropped.
pub type Cookie = Zeroizing<[u8; 16]>;

/// Why a connection could not be given to the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandInError {
    /// The server said no (it is full). It stays usable.
    Refused,
    /// There is no server: not started, not allowed, or ended. The person was told why.
    Gone,
    /// No answer, a wrong answer, or the control connection is gone: end the server, start no other one by itself.
    Broken,
}

/// The running server process. The platform layer implements it: it duplicates the socket into the process and sends the
/// record over the control connection ([`Control`] does the second half).
pub trait Server: Send + Sync {
    /// The server's own cookie, never shown to a remote program.
    fn cookie(&self) -> &Cookie;
    /// Gives away one end of a checked pair. Must close its copy on every path.
    fn hand_in(&self, end: Socket) -> impl Future<Output = Result<(), HandInError>> + Send;
    /// Ends the process now. Called when it broke the rules.
    fn end(&self, why: &'static str);
}

/// What became of one client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// It was let in and is gone again.
    Served,
    /// No valid cookie, a wrong form, or not in time. The remote program was told where it can be told.
    Refused(&'static str),
    /// Newer clients needed its place before it showed a cookie.
    PutOut,
    /// The server did not take it.
    NoServer,
}

/// Serves one remote X client from its first byte to its end. Every place it takes is given back when this future ends or
/// is dropped, whatever happened.
pub async fn serve<C, S>(mut client: C, remote: &Cookie, server: &S, gate: &Gate) -> Outcome
where
    C: AsyncRead + AsyncWrite + Unpin,
    S: Server,
{
    let end = Instant::now() + CLIENT_TIME;
    let waiting = gate.arrive();
    let checked = tokio::select! {
        biased;
        () = waiting.put_out() => return Outcome::PutOut,
        r = timeout_at(end, check::read_setup(&mut client, remote)) => r.unwrap_or(Err("")),
    };
    drop(waiting);
    let head = match checked {
        Ok(head) => head,
        Err(why) => return refuse(&mut client, why).await,
    };
    let Some(_place) = gate.enter() else {
        return refuse(
            &mut client,
            "MyXterm: too many X programs on this connection",
        )
        .await;
    };
    let Ok((ours, theirs)) = checked_pair().await else {
        return refuse(&mut client, "MyXterm: no connection to the X server").await;
    };
    match server.hand_in(theirs).await {
        Ok(()) => {}
        Err(HandInError::Refused) => {
            return refuse(&mut client, "MyXterm: the X server takes no more programs").await;
        }
        Err(HandInError::Gone) => {
            refuse(&mut client, "MyXterm: the X server is not running").await;
            return Outcome::NoServer;
        }
        Err(HandInError::Broken) => {
            server.end("no usable answer to a new connection");
            return Outcome::NoServer;
        }
    }
    let mut ours = ours;
    let setup = check::setup(head, server.cookie());
    if ours.write_all(&setup[..]).await.is_ok() {
        // Half-closes are passed on and each direction holds one fixed buffer, so a slow reader slows its writer.
        let _ =
            tokio::io::copy_bidirectional_with_sizes(&mut client, &mut ours, 65536, 65536).await;
    }
    Outcome::Served
}

/// Tells an X client why it is not let in. Said once, never waited for.
async fn refuse<C: AsyncWrite + Unpin>(client: &mut C, why: &'static str) -> Outcome {
    if !why.is_empty() {
        let _ = timeout(REFUSE_TIME, async {
            client.write_all(&check::refusal(why)).await?;
            client.shutdown().await
        })
        .await;
    }
    Outcome::Refused(why)
}

/// The control connection to the server: one record per connection, one answer byte each, one at a time.
pub struct Control<C> {
    stream: C,
    broken: bool,
}

impl<C: AsyncRead + AsyncWrite + Unpin> Control<C> {
    pub fn new(stream: C) -> Control<C> {
        Control {
            stream,
            broken: false,
        }
    }

    /// Sends the record of a duplicated socket and waits for exactly the byte 1 (taken) or 0 (refused). After anything
    /// else, or a future dropped half-way, the control connection is out of step and stays unusable.
    pub async fn send(&mut self, record: &[u8; SOCKET_INFO]) -> Result<(), HandInError> {
        self.send_within(record, ANSWER_TIME).await
    }

    /// As [`Control::send`], for the first record: the server answers it when it is ready.
    pub(crate) async fn send_within(
        &mut self,
        record: &[u8; SOCKET_INFO],
        limit: Duration,
    ) -> Result<(), HandInError> {
        if std::mem::replace(&mut self.broken, true) {
            return Err(HandInError::Broken);
        }
        let answer = timeout(limit, async {
            self.stream.write_all(record).await?;
            self.stream.read_u8().await
        })
        .await;
        let answer = match answer {
            Ok(Ok(1)) => Ok(()),
            Ok(Ok(0)) => Err(HandInError::Refused),
            _ => return Err(HandInError::Broken),
        };
        self.broken = false;
        answer
    }
}
