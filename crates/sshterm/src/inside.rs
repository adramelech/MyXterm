//! A stream to `host:port` through an SSH server, made by the built-in engine where other editions start `ssh -W`
//! (MAS-001): for a VNC tab or a Telnet session through SSH in the Mac App Store edition, which starts no programs.
//!
//! As with `ssh -W` nothing is ever asked: the attempt's broker is an unattended one, so it signs in with the session's key
//! file, the default keys or the agent, and a server whose key isn't saved in MyXterm's own known_hosts is refused. There
//! is no listener, no shell and no other forward. One task per stream; it ends with either side, or when the guard says so.

use crate::broker::Refusal;
use crate::tunnel::{MakeAttempt, Unprepared};
use myxterm_ssh::{Connection, Error, ErrorKind, TransportEnd};
use myxterm_tunnels::stdio::inside::{Inside, pair, stopped_answering, words};
use myxterm_tunnels::stdio::{SshFailure, StdioChild, Unreachable};
use std::os::fd::OwnedFd;
use std::sync::Arc;
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::unix::pipe;
use tokio::sync::watch;

/// Bytes read at once in each direction.
const CHUNK: usize = 32 * 1024;

/// Why it ended, for the pipe the user of the stream reads.
struct Ended {
    status: i32,
    words: String,
}

impl Ended {
    fn why(why: SshFailure, host: &str) -> Ended {
        Ended {
            status: 255,
            words: words(why, host),
        }
    }

    fn other(reason: &str) -> Ended {
        // One line of its own: never taken for one of ssh's fixed lines.
        Ended {
            status: 255,
            words: format!("MyXterm: {}\n", reason.replace(['\r', '\n'], " ")),
        }
    }
}

/// Starts connecting and returns the stream at once; a failure is said through it, as ssh does. `make` runs on the blocking
/// pool and must make an unattended attempt ([`crate::UiBroker::unattended`]).
pub fn open(make: MakeAttempt, host: &str, port: u16) -> std::io::Result<StdioChild> {
    let rt = crate::runtime()?;
    let (stop, stopped) = watch::channel(false);
    let (child, inside) = pair(move || {
        let _ = stop.send(true);
    })?;
    let Inside {
        input,
        output,
        errors,
        done,
    } = inside;
    let _in = rt.enter();
    let input = pipe::Receiver::from_owned_fd(OwnedFd::from(input))?;
    let output = pipe::Sender::from_owned_fd(OwnedFd::from(output))?;
    let mut errors = pipe::Sender::from_owned_fd(OwnedFd::from(errors))?;
    let host = host.to_string();
    rt.spawn(async move {
        let end = carry(make, &host, port, input, output, stopped).await;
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
    make: MakeAttempt,
    host: &str,
    port: u16,
    input: pipe::Receiver,
    output: pipe::Sender,
    mut stop: watch::Receiver<bool>,
) -> Ended {
    let connected = tokio::select! {
        r = connect(make) => r,
        () = asked_to_stop(&mut stop) => return Ended { status: 255, words: String::new() },
    };
    let (conn, server) = match connected {
        Ok(c) => c,
        Err(end) => return end,
    };
    let end = tokio::select! {
        end = stream(&conn, &server, host, port, input, output) => end,
        () = asked_to_stop(&mut stop) => Ended { status: 255, words: String::new() },
    };
    conn.disconnect().await;
    end
}

async fn connect(make: MakeAttempt) -> Result<(Connection, String), Ended> {
    let attempt = match tokio::task::spawn_blocking(move || make()).await {
        Ok(Ok(a)) => a,
        Ok(Err(Unprepared::SignIn(why) | Unprepared::Failed(why))) => {
            return Err(Ended::other(&why));
        }
        Err(_) => return Err(Ended::other("preparing the connection failed unexpectedly")),
    };
    // Nobody reads the notes of this connection.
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
        Error::HostKeyNotAccepted { .. } => SshFailure::HostKeyUnknown,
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
    host: &str,
    port: u16,
    input: pipe::Receiver,
    mut output: pipe::Sender,
) -> Ended {
    let channel = match conn.open_direct(host, port).await {
        Ok(c) => c,
        Err(Error::Closed) => return lost(conn, server),
        Err(_) => return Ended::why(SshFailure::ForwardClosed, server),
    };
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
            Ok(_) if !conn.is_closed() => Ended { status: 0, words: String::new() },
            Ok(_) => lost(conn, server),
            Err(_) if conn.is_closed() => lost(conn, server),
            // The app closed its side, or the server ended the channel with an error.
            Err(e) => Ended::other(&e.to_string()),
        },
        () = up => unreachable!("it never ends"),
    }
}

fn lost(conn: &Connection, server: &str) -> Ended {
    match conn.transport_end() {
        Some(TransportEnd::Lost) => Ended {
            status: 255,
            words: stopped_answering(server),
        },
        _ => Ended {
            status: 255,
            words: format!("Connection to {server} closed by remote host.\n"),
        },
    }
}
