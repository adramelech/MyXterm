//! A guest's own screen: Proxmox's `vncproxy` makes a one-time ticket and password, `vncwebsocket` then carries the VNC
//! bytes inside the same TLS as every other request. What the bytes mean is the VNC engine's business: here they only
//! pass through, a bounded amount at a time.

use crate::http::{Link, block};
use crate::proxmox::{data, same, whole};
use crate::ws::{BINARY, CLOSE, Frames, PING, PONG, frame};
use crate::{At, Form, GuestId, State, Token, Trouble};
use serde::Deserialize;
use std::io::{self, Read, Write};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::sync::{Notify, mpsc};
use tokio::time::{Instant, timeout_at};
use zeroize::Zeroizing;

/// Pieces on their way in each direction.
const WAITING: usize = 4;
/// Most bytes of a piece. Proxmox takes 128 KB.
const PIECE: usize = 16 * 1024;
/// A VNC server speaks first.
const FIRST: Duration = Duration::from_secs(20);
/// How often the server is asked for a sign of life, and how long it may be silent.
const PINGS: Duration = Duration::from_secs(30);
const SILENT: Duration = Duration::from_secs(95);

/// An open console. Dropping [`FromGuest`] or [`ToGuest`], or [`Stop::stop`], ends it.
pub struct Console {
    /// What the guest's VNC server asks for. Good for this console only.
    pub password: Zeroizing<String>,
    pub from: FromGuest,
    pub to: ToGuest,
    pub stop: Stop,
}

/// What the guest's VNC server sends. Blocks; its end is the console's.
pub struct FromGuest {
    rx: mpsc::Receiver<Vec<u8>>,
    piece: Vec<u8>,
    at: usize,
}

impl Read for FromGuest {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.at == self.piece.len() {
            match self.rx.blocking_recv() {
                Some(p) => (self.piece, self.at) = (p, 0),
                None => return Ok(0),
            }
        }
        let n = buf.len().min(self.piece.len() - self.at);
        buf[..n].copy_from_slice(&self.piece[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// What goes to the guest's VNC server: keys and the pointer. Blocks while too much is on its way.
pub struct ToGuest(mpsc::Sender<Zeroizing<Vec<u8>>>);

impl Write for ToGuest {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = buf.len().min(PIECE);
        if n > 0 {
            self.0
                .blocking_send(Zeroizing::new(buf[..n].to_vec()))
                .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Clone)]
pub struct Stop(Arc<Notify>);

impl Stop {
    pub fn stop(&self) {
        self.0.notify_one();
    }
}

/// Opens the console of the running guest `g`, if it is still the one named `name`. The connection lives on a thread of
/// its own until it ends.
pub(crate) fn open(at: &At, token: &Token, g: &GuestId, name: &str) -> Result<Console, Trouble> {
    let (tell, told) = std::sync::mpsc::channel();
    let (at, token, g, name) = (at.clone(), token.clone(), g.clone(), name.to_owned());
    std::thread::Builder::new()
        .name("guest-console".into())
        .spawn(move || {
            let r = block(async {
                let (password, stream) = {
                    let mut link = Link::new(&at, &token);
                    begin(&mut link, &g, &name).await?
                };
                // The ticket is all the console needs; it may stay open for hours.
                drop(token);
                let (tx, rx) = mpsc::channel(WAITING);
                let (keys, typed) = mpsc::channel(WAITING);
                let stop = Arc::new(Notify::new());
                let console = Console {
                    password,
                    from: FromGuest {
                        rx,
                        piece: Vec::new(),
                        at: 0,
                    },
                    to: ToGuest(keys),
                    stop: Stop(stop.clone()),
                };
                // Nobody waits any more: the console ends with what it was given.
                if tell.send(Ok(console)).is_ok() {
                    carry(stream, tx, typed, &stop).await;
                }
                Ok(())
            });
            if let Err(t) = r {
                let _ = tell.send(Err(t));
            }
        })
        .map_err(|e| Trouble::NoServer(e.to_string()))?;
    told.recv()
        .unwrap_or_else(|_| Err(Trouble::NoServer(String::new())))
}

async fn begin(
    link: &mut Link<'_>,
    g: &GuestId,
    name: &str,
) -> Result<(Zeroizing<String>, impl AsyncRead + AsyncWrite + use<>), Trouble> {
    #[derive(Deserialize)]
    struct Ticket {
        port: serde_json::Value,
        ticket: String,
        #[serde(default)]
        password: Option<String>,
    }
    // Proxmox runs a container's console in a program that outlives it and keeps its port: not opened at all.
    if g.form() != Form::Machine {
        return Err(Trouble::Refused("not a virtual machine".into()));
    }
    if same(link, g, name).await? != State::Running {
        return Err(Trouble::NotRunning);
    }
    // The password is asked for by name for servers before 9: newer ones make one anyway.
    let ask = "vncproxy?websocket=1&generate-password=1";
    let a = link.post(&format!("{}/{ask}", g.path())).await?;
    let t: Ticket = data(&a)?.ok_or(Trouble::NotUnderstood)?;
    let ticket = Zeroizing::new(t.ticket);
    let port = whole(&t.port).unwrap_or_default();
    let fine =
        |s: &str, most| !s.is_empty() && s.len() <= most && s.bytes().all(|b| b.is_ascii_graphic());
    if !(5900..=5999).contains(&port) || !fine(&ticket, 512) {
        return Err(Trouble::NotUnderstood);
    }
    // Without a password of its own the ticket is it.
    let password = Zeroizing::new(t.password.unwrap_or_else(|| ticket.to_string()));
    if !fine(&password, 512) {
        return Err(Trouble::NotUnderstood);
    }
    let path = Zeroizing::new(format!(
        "{}/vncwebsocket?port={port}&vncticket={}",
        g.path(),
        *escaped(&ticket)
    ));
    Ok((password, link.websocket(&path).await?))
}

fn escaped(text: &str) -> Zeroizing<String> {
    let mut s = Zeroizing::new(String::with_capacity(text.len() * 3));
    for b in text.bytes() {
        match b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            true => s.push(b.into()),
            false => s.push_str(&format!("%{b:02X}")),
        }
    }
    s
}

fn mask() -> Option<[u8; 4]> {
    let mut m = [0; 4];
    getrandom::fill(&mut m).ok().map(|()| m)
}

/// Carries both directions until either side ends, the server falls silent, or `stop`.
async fn carry(
    stream: impl AsyncRead + AsyncWrite,
    tx: mpsc::Sender<Vec<u8>>,
    mut typed: mpsc::Receiver<Zeroizing<Vec<u8>>>,
    stop: &Notify,
) {
    let (mut r, mut w) = tokio::io::split(stream);
    let (ponged, mut pongs) = mpsc::channel::<Vec<u8>>(WAITING);
    let reading = async {
        let mut frames = Frames::default();
        let mut buf = vec![0; PIECE];
        // Until the screen speaks, a ping is no reason to wait longer.
        let first = Instant::now() + FIRST;
        let mut spoke = false;
        loop {
            let until = if spoke {
                Instant::now() + SILENT
            } else {
                first
            };
            let Ok(Ok(n @ 1..)) = timeout_at(until, r.read(&mut buf)).await else {
                return;
            };
            let (mut data, mut pings) = (Vec::new(), Vec::new());
            let end = frames.feed(&buf[..n], &mut data, &mut pings);
            if !data.is_empty() {
                spoke = true;
                if tx.send(data).await.is_err() {
                    return;
                }
            }
            for p in pings {
                // Many pings at once don't need an answer each.
                let _ = ponged.try_send(p);
            }
            if end != Ok(false) {
                return;
            }
        }
    };
    let writing = async {
        let mut alive = tokio::time::interval_at(Instant::now() + PINGS, PINGS);
        alive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let (op, piece) = tokio::select! {
                p = pongs.recv() => (PONG, p.map(Zeroizing::new)),
                t = typed.recv() => (BINARY, t),
                _ = alive.tick() => (PING, Some(Zeroizing::default())),
            };
            let (Some(piece), Some(m)) = (piece, mask()) else {
                // The last key release is written: the goodbye.
                if let Some(m) = mask() {
                    let _ = w.write_all(&frame(CLOSE, &1000u16.to_be_bytes(), m)).await;
                    let _ = w.flush().await;
                }
                return;
            };
            let f = Zeroizing::new(frame(op, &piece, m));
            if w.write_all(&f).await.is_err() || w.flush().await.is_err() {
                return;
            }
        }
    };
    tokio::select! {
        () = reading => {}
        () = writing => {}
        () = stop.notified() => {}
        () = tx.closed() => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How long a console lives whose server sends `first` and then every `every` an empty ping, or answers pings.
    async fn lives(first: &[u8], every: Option<u64>, answers: bool) -> u64 {
        let (ours, theirs) = tokio::io::duplex(4096);
        let ((tx, mut rx), (_keys, typed)) = (mpsc::channel(WAITING), mpsc::channel(WAITING));
        let start = Instant::now();
        let server = async {
            let (mut r, mut w) = tokio::io::split(theirs);
            w.write_all(first).await.unwrap();
            let mut beat = tokio::time::interval(Duration::from_secs(every.unwrap_or(1 << 20)));
            let mut buf = [0; 64];
            loop {
                tokio::select! {
                    _ = beat.tick() => { let _ = w.write_all(&[0x89, 0]).await; }
                    n = r.read(&mut buf) => match n {
                        Ok(1..) if answers && buf[0] == 0x80 | PING => {
                            let _ = w.write_all(&[0x8A, 0]).await;
                        }
                        Ok(1..) => {}
                        _ => std::future::pending().await,
                    },
                    _ = rx.recv() => {}
                }
            }
        };
        let stop = Notify::new();
        tokio::select! {
            () = carry(ours, tx, typed, &stop) => {}
            () = server => {}
            () = tokio::time::sleep(Duration::from_secs(3600)) => {}
        }
        start.elapsed().as_secs()
    }

    /// A still screen stays open while the server answers; a dead or wordless one ends, whatever pings it sends.
    #[tokio::test(start_paused = true)]
    async fn silence_ends_a_console_and_a_still_screen_does_not() {
        let hello = [&[0x82, 3][..], b"RFB"].concat();
        assert_eq!(lives(&hello, None, true).await, 3600);
        assert_eq!(lives(&hello, None, false).await, SILENT.as_secs());
        assert_eq!(lives(b"", None, true).await, FIRST.as_secs());
        assert_eq!(lives(b"", Some(7), true).await, FIRST.as_secs());
    }
}
