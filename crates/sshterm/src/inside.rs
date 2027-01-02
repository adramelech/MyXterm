//! A stream to `host:port` through an SSH server, made by the built-in engine instead of `ssh -W`: for a remote desktop
//! tab or a Telnet session through SSH, without starting a program.
//!
//! - [`open`]: as with `ssh -W` nothing is ever asked. The attempt's broker is an unattended one, so it signs in with the
//!   session's key file, the default keys or the agent, and a server whose key isn't saved in MyXterm's own known_hosts is
//!   refused.
//! - [`open_by_hand`]: a person started it and is there. The attempt is the one a tab of that session makes: its cards
//!   (host key, password, one-time code) go to the pane that reads the attempt's requests.
//!
//! There is no listener, no shell and no other forward. One task per stream; it ends with either side, or when the guard
//! says so. The app's ends are blocking streams over memory, the same on every system.

use crate::broker::Refusal;
use crate::tunnel::{Attempt, MakeAttempt, Unprepared};
use myxterm_ssh::{Connection, Error, ErrorKind, TransportEnd};
use myxterm_tunnels::stdio::inside::{Pipes, pair, stopped_answering, words};
use myxterm_tunnels::stdio::{SshFailure, StdioChild, Unreachable};
use std::io::{Read, Write};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader, DuplexStream, duplex};
use tokio::runtime::Handle;
use tokio::sync::{oneshot, watch};

/// Bytes read at once in each direction.
const CHUNK: usize = 32 * 1024;
/// Bytes that wait between the two sides: from the server, and to it. The second is small: a key press waits behind them.
const DOWN: usize = 64 * 1024;
const UP: usize = 16 * 1024;
/// The words about a failure are a few lines.
const WORDS: usize = 4 * 1024;

/// Why a stream started by a person was never open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotOpened {
    /// A card was answered with Cancel, or the stream's owner stopped it.
    Cancelled,
    /// `text`: the engine's own words, for the kinds that don't say it all.
    Failed { why: SshFailure, text: String },
}

/// Why it ended, for the pipe the user of the stream reads.
struct Ended {
    status: i32,
    words: String,
    why: NotOpened,
}

impl Ended {
    fn why(why: SshFailure, host: &str) -> Ended {
        let words = words(why, host);
        Ended {
            status: 255,
            why: NotOpened::Failed {
                why,
                text: words.trim_end().to_string(),
            },
            words,
        }
    }

    fn other(reason: &str) -> Ended {
        let reason = reason.replace(['\r', '\n'], " ");
        // One line of its own: never taken for one of ssh's fixed lines.
        Ended {
            status: 255,
            words: format!("MyXterm: {reason}\n"),
            why: NotOpened::Failed {
                why: SshFailure::Other,
                text: reason,
            },
        }
    }

    /// A card's Cancel, or the agent's when nobody is there; the words are for the latter.
    fn cancelled(reason: &str) -> Ended {
        Ended {
            why: NotOpened::Cancelled,
            ..Ended::other(reason)
        }
    }

    fn stopped() -> Ended {
        Ended {
            status: 255,
            words: String::new(),
            why: NotOpened::Cancelled,
        }
    }

    /// After the stream was open: `why` is nobody's any more.
    fn after(status: i32, words: String) -> Ended {
        Ended {
            status,
            words,
            why: NotOpened::Cancelled,
        }
    }
}

/// One side of a [`duplex`] as a blocking stream, for a thread that isn't one of the runtime's.
struct Blocking(DuplexStream, Handle);

impl Read for Blocking {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.1.block_on(self.0.read(buf))
    }
}

impl Write for Blocking {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.1.block_on(self.0.write(data))
    }
    /// Nothing is buffered here.
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// How the attempt is made.
enum Source {
    /// On the blocking pool: it may read credentials' details.
    Unattended(MakeAttempt),
    ByHand(Box<Attempt>, oneshot::Sender<Result<(), NotOpened>>),
}

/// Starts connecting and returns the stream at once; a failure is said through it, as ssh does. `make` runs on the blocking
/// pool and must make an unattended attempt ([`crate::UiBroker::unattended`]).
pub fn open(make: MakeAttempt, host: &str, port: u16) -> std::io::Result<StdioChild> {
    start(Source::Unattended(make), host, port)
}

/// A stream a person started. `opened` says when the way to `host:port` is open, or why it never will be; until then the
/// attempt's cards may wait for an answer, for as long as it takes.
pub struct ByHand {
    pub child: StdioChild,
    pub opened: oneshot::Receiver<Result<(), NotOpened>>,
}

/// As [`open`] with an attempt whose requests a pane shows ([`crate::UiBroker::with_sign_in`]).
pub fn open_by_hand(attempt: Attempt, host: &str, port: u16) -> std::io::Result<ByHand> {
    let (tx, opened) = oneshot::channel();
    let child = start(Source::ByHand(Box::new(attempt), tx), host, port)?;
    Ok(ByHand { child, opened })
}

fn start(source: Source, host: &str, port: u16) -> std::io::Result<StdioChild> {
    let rt = crate::runtime()?;
    let (stop, stopped) = watch::channel(false);
    let (stdin, input) = duplex(UP);
    let (stdout, output) = duplex(DOWN);
    let (stderr, mut errors) = duplex(WORDS);
    let on = |s: DuplexStream| Box::new(Blocking(s, rt.handle().clone()));
    let pipes = Pipes {
        stdin: on(stdin),
        stdout: on(stdout),
        stderr: on(stderr),
    };
    let (child, done) = pair(pipes, move || {
        let _ = stop.send(true);
    });
    let host = host.to_string();
    rt.spawn(async move {
        let end = carry(source, &host, port, input, output, stopped).await;
        let _ = errors.write_all(end.words.as_bytes()).await;
        drop(errors);
        done.with(end.status);
    });
    Ok(child)
}

async fn asked_to_stop(stop: &mut watch::Receiver<bool>) {
    // The guard is gone without asking: the same.
    let _ = stop.wait_for(|s| *s).await;
}

async fn carry(
    source: Source,
    host: &str,
    port: u16,
    input: DuplexStream,
    output: DuplexStream,
    mut stop: watch::Receiver<bool>,
) -> Ended {
    let (making, tell) = match source {
        Source::Unattended(make) => (Err(make), None),
        Source::ByHand(attempt, tell) => (Ok(*attempt), Some(tell)),
    };
    let open = async {
        let attempt = match making {
            Ok(a) => a,
            Err(make) => made(make).await?,
        };
        let (conn, server) = connect(attempt).await?;
        let channel = match conn.open_direct(host, port).await {
            Ok(c) => c,
            Err(e) => {
                let end = match e {
                    Error::Closed => lost(&conn, &server),
                    _ => Ended::why(SshFailure::ForwardClosed, &server),
                };
                conn.disconnect().await;
                return Err(end);
            }
        };
        Ok((conn, server, channel))
    };
    let opened = tokio::select! {
        r = open => r,
        // Dropping the attempt cancels a waiting card: nothing more is sent.
        () = asked_to_stop(&mut stop) => Err(Ended::stopped()),
    };
    let (conn, server, channel) = match opened {
        Ok(o) => o,
        Err(end) => {
            if let Some(tell) = tell {
                let _ = tell.send(Err(end.why.clone()));
            }
            return end;
        }
    };
    if let Some(tell) = tell {
        let _ = tell.send(Ok(()));
    }
    let end = tokio::select! {
        end = stream(&conn, &server, channel, input, output) => end,
        () = asked_to_stop(&mut stop) => Ended::stopped(),
    };
    conn.disconnect().await;
    end
}

async fn made(make: MakeAttempt) -> Result<Attempt, Ended> {
    match tokio::task::spawn_blocking(move || make()).await {
        Ok(Ok(a)) => Ok(a),
        Ok(Err(Unprepared::SignIn(why) | Unprepared::Failed(why))) => Err(Ended::other(&why)),
        Err(_) => Err(Ended::other("preparing the connection failed unexpectedly")),
    }
}

async fn connect(attempt: Attempt) -> Result<(Connection, String), Ended> {
    // Only a pane reads the notes; here there is none.
    if let Some(mut notes) = attempt.requests {
        tokio::spawn(async move { while notes.recv().await.is_some() {} });
    }
    let (target, broker) = (attempt.target, attempt.broker);
    let server = target.hop.host.clone();
    match myxterm_ssh::connect(target.connect_config(), Arc::clone(&broker)).await {
        Ok(conn) => {
            broker.connected(&conn);
            Ok((conn, server))
        }
        Err(e) => {
            broker.failed(&e);
            Err(match broker.refusal() {
                Some(Refusal::HostKey) => Ended::why(SshFailure::HostKeyUnknown, &server),
                Some(Refusal::SignIn) => Ended::why(SshFailure::AuthFailed, &server),
                None => failed(&e, &server),
            })
        }
    }
}

/// The engine's failure in the words the cards know, or its own.
fn failed(e: &Error, server: &str) -> Ended {
    use std::io::ErrorKind as Io;
    let why = match e {
        Error::HostKeyChanged { .. } => SshFailure::HostKeyChanged,
        // Somebody said no to it (without anybody there it is a refusal, above).
        Error::HostKeyNotAccepted { .. } => {
            return Ended {
                why: NotOpened::Cancelled,
                ..Ended::why(SshFailure::HostKeyUnknown, server)
            };
        }
        Error::Timeout { phase, .. } if *phase == "TCP connect" => {
            SshFailure::Unreachable(Unreachable::TimedOut)
        }
        Error::Network { source, .. } => match source.kind() {
            Io::ConnectionRefused => SshFailure::Unreachable(Unreachable::Refused),
            Io::TimedOut => SshFailure::Unreachable(Unreachable::TimedOut),
            Io::HostUnreachable | Io::NetworkUnreachable => {
                SshFailure::Unreachable(Unreachable::NoRoute)
            }
            _ => SshFailure::Other,
        },
        e if e.kind() == ErrorKind::Cancelled => return Ended::cancelled(&e.to_string()),
        e if e.kind() == ErrorKind::Auth => SshFailure::AuthFailed,
        _ => SshFailure::Other,
    };
    match why {
        SshFailure::Other => Ended::other(&e.to_string()),
        why => Ended::why(why, server),
    }
}

/// Carries both directions until the server's side ends; the end of the app's side is passed on, as ssh does.
async fn stream(
    conn: &Connection,
    server: &str,
    channel: impl tokio::io::AsyncRead + tokio::io::AsyncWrite,
    input: DuplexStream,
    mut output: DuplexStream,
) -> Ended {
    let (from_server, mut to_server) = tokio::io::split(channel);
    let up = async {
        let mut input = BufReader::with_capacity(CHUNK, input);
        let sent = tokio::io::copy_buf(&mut input, &mut to_server).await;
        if sent.is_ok() {
            let _ = to_server.shutdown().await;
        }
        // Only the server's side ends the stream.
        std::future::pending::<()>().await;
    };
    let down = async {
        let mut from_server = BufReader::with_capacity(CHUNK, from_server);
        tokio::io::copy_buf(&mut from_server, &mut output).await
    };
    tokio::select! {
        r = down => match r {
            Ok(_) if !conn.is_closed() => Ended::after(0, String::new()),
            Ok(_) => lost(conn, server),
            Err(_) if conn.is_closed() => lost(conn, server),
            // The app closed its side, or the server ended the channel with an error.
            Err(e) => Ended::other(&e.to_string()),
        },
        () = up => unreachable!("it never ends"),
    }
}

fn lost(conn: &Connection, server: &str) -> Ended {
    let words = match conn.transport_end() {
        Some(TransportEnd::Lost) => stopped_answering(server),
        _ => format!("Connection to {server} closed by remote host.\n"),
    };
    let text = words.trim_end().to_string();
    Ended {
        why: NotOpened::Failed {
            why: SshFailure::Other,
            text,
        },
        ..Ended::after(255, words)
    }
}
