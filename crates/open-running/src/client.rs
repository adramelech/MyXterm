//! The asking side: one short-lived process.

use crate::{HEADER, MAGIC, Outcome, Refusal, Request, VERSION, Wire, outcome, read_by};
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How long an instance that holds the lock may take to listen: it may be starting right now (review M5).
const CONNECT: Duration = Duration::from_secs(2);
const ANSWER: Duration = Duration::from_secs(3);
const RETRY: Duration = Duration::from_millis(50);

/// Hands `r` to the MyXterm running on `data_dir`. Call it only when another instance holds the lock. Returns within
/// [`CONNECT`] and [`ANSWER`] whatever the other side does.
pub fn send(data_dir: &Path, r: &Request) -> Outcome {
    let body = match serde_json::to_vec(r) {
        Ok(b) if r.is_valid() => b,
        _ => return Outcome::Refused(Refusal::Bad),
    };
    let connected = Arc::new(AtomicBool::new(false));
    let (tx, rx) = std::sync::mpsc::channel();
    let (dir, seen) = (data_dir.to_owned(), connected.clone());
    // A thread of its own: a connect can block in the kernel for as long as a hung app likes.
    let started = std::thread::Builder::new()
        .name("open-send".into())
        .spawn(move || {
            let _ = tx.send(exchange(&dir, &body, &seen));
        });
    if started.is_err() {
        return Outcome::NotRunning;
    }
    match rx.recv_timeout(CONNECT + ANSWER) {
        Ok(o) => o,
        Err(_) if connected.load(Ordering::SeqCst) => Outcome::NoAnswer,
        Err(_) => Outcome::NotRunning,
    }
}

fn exchange(data_dir: &Path, body: &[u8], connected: &AtomicBool) -> Outcome {
    let until = Instant::now() + CONNECT;
    let mut w = loop {
        if let Some(w) = connect(data_dir) {
            break w;
        }
        if Instant::now() >= until {
            return Outcome::NotRunning;
        }
        std::thread::sleep(RETRY);
    };
    connected.store(true, Ordering::SeqCst);
    let mut frame = Vec::with_capacity(HEADER + body.len());
    frame.extend_from_slice(&MAGIC);
    frame.push(VERSION);
    frame.extend_from_slice(&u32::try_from(body.len()).unwrap_or(u32::MAX).to_le_bytes());
    frame.extend_from_slice(body);
    // A refusal can come before the body was read; the write then fails, and the answer is there all the same.
    let _ = w.writer.write_all(&frame).and_then(|()| w.writer.flush());
    let mut answer = [0u8; 5];
    match read_by(&mut w, &mut answer, Instant::now() + ANSWER) {
        Ok(()) => outcome(answer),
        Err(_) => Outcome::NoAnswer,
    }
}

/// `None`: nobody of this user listens there.
#[cfg(unix)]
fn connect(data_dir: &Path) -> Option<Wire> {
    let path = crate::socket_path(data_dir)?;
    let uid = myxterm_local_endpoint::current_uid();
    myxterm_local_endpoint::check_control_dir(path.parent()?, uid).ok()?;
    let s = std::os::unix::net::UnixStream::connect(&path).ok()?;
    let w = crate::unix_wire(s, ANSWER).ok()?;
    (w.peer_ok)().then_some(w)
}

/// `None`: nobody of this user listens there ([`myxterm_agent_pipe::connect`] refuses a pipe of anyone else).
#[cfg(windows)]
fn connect(data_dir: &Path) -> Option<Wire> {
    let name = crate::pipe_name(data_dir).ok()?;
    let user = myxterm_agent_pipe::current_user_sid().ok()?;
    let s = myxterm_agent_pipe::connect(&name, &user, ANSWER).ok()?;
    let c = s.control;
    Some(Wire {
        reader: Box::new(s.reader),
        writer: Box::new(s.writer),
        read_timeout: Box::new(move |d| c.set_read_timeout(Some(d))),
        peer_ok: Box::new(|| true),
    })
}
