//! The running side: one thread, one connection at a time.

use crate::{
    HEADER, LOCK_FILE, MAGIC, MAX_BODY, MAX_WAITING, Refusal, Request, TAKEN, VERSION, Wire, code,
    read_by,
};
use myxterm_local_endpoint::Lock;
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a client may take to send its request: a silent one costs the next this much, no more.
const REQUEST: Duration = Duration::from_secs(2);

/// Whether requests are taken now. Shared with the app.
#[derive(Debug, Default)]
pub struct Gate {
    waiting: AtomicUsize,
    quitting: AtomicBool,
}

impl Gate {
    /// The app has dealt with one request.
    pub fn done(&self) {
        let _ = self
            .waiting
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1));
    }

    /// From now on every request is refused.
    pub fn quit(&self) {
        self.quitting.store(true, Ordering::SeqCst);
    }

    fn refusal(&self) -> Option<Refusal> {
        if self.quitting.load(Ordering::SeqCst) {
            Some(Refusal::Quitting)
        } else if self.waiting.load(Ordering::SeqCst) >= MAX_WAITING {
            Some(Refusal::Busy)
        } else {
            None
        }
    }
}

/// What the endpoint holds while it is up.
enum Held {
    /// Waiting for the lock, or not up yet.
    No,
    Yes {
        #[cfg(unix)]
        _socket: myxterm_local_endpoint::OwnedSocket,
        #[cfg(windows)]
        stop: myxterm_agent_pipe::Stopper,
        _lock: Lock,
    },
    /// The app is closing: nothing comes up any more.
    Over,
}

/// The endpoint, up or waiting for its turn. Dropping it refuses what still comes and takes the name away; it waits for
/// nothing, and the thread behind it ends with the process.
pub struct Listening {
    gate: Arc<Gate>,
    held: Arc<Mutex<Held>>,
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.gate.quit();
        let mut held = self.held.lock().unwrap_or_else(|p| p.into_inner());
        let was = std::mem::replace(&mut *held, Held::Over);
        #[cfg(windows)]
        if let Held::Yes { stop, .. } = &was {
            stop.stop();
        }
        drop(was);
    }
}

/// Serves requests for `data_dir`: at once with `lock`, else when the instance holding it ends. `take` gets each request
/// after its sender was told it is taken; call [`Gate::done`] for each. Returns at once.
pub fn listen(
    data_dir: &Path,
    lock: Option<Lock>,
    gate: Arc<Gate>,
    take: impl Fn(Request) + Send + 'static,
) -> io::Result<Listening> {
    let held = Arc::new(Mutex::new(Held::No));
    let (dir, slot, g) = (data_dir.to_owned(), held.clone(), gate.clone());
    std::thread::Builder::new()
        .name("open-listen".into())
        .spawn(move || {
            let up = match lock {
                Some(l) => Ok(l),
                None => Lock::wait(&dir, LOCK_FILE),
            };
            if let Err(e) = up.and_then(|l| serve(&dir, l, &slot, &g, &take)) {
                eprintln!(
                    "myxterm: sessions named on the command line open in a window of their own: {e}"
                );
            }
        })?;
    Ok(Listening { gate, held })
}

/// Puts what is held in its place; `false` when the app closed meanwhile.
fn hold(slot: &Mutex<Held>, now: Held) -> bool {
    let mut s = slot.lock().unwrap_or_else(|p| p.into_inner());
    if matches!(*s, Held::Over) {
        return false;
    }
    *s = now;
    true
}

#[cfg(unix)]
fn serve(
    dir: &Path,
    lock: Lock,
    slot: &Mutex<Held>,
    gate: &Gate,
    take: &impl Fn(Request),
) -> io::Result<()> {
    if matches!(*slot.lock().unwrap_or_else(|p| p.into_inner()), Held::Over) {
        return Ok(());
    }
    let path = crate::socket_path(dir)
        .ok_or_else(|| io::Error::other("the data folder's path is too long for a socket"))?;
    let (socket, listener) = myxterm_local_endpoint::OwnedSocket::bind(&path)?;
    if !hold(
        slot,
        Held::Yes {
            _socket: socket,
            _lock: lock,
        },
    ) {
        return Ok(());
    }
    loop {
        match listener.accept() {
            Ok((s, _)) => {
                if let Ok(mut w) = crate::unix_wire(s, REQUEST) {
                    answer(&mut w, gate, take);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            // Out of descriptors or similar: don't spin on it.
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

#[cfg(windows)]
fn serve(
    dir: &Path,
    lock: Lock,
    slot: &Mutex<Held>,
    gate: &Gate,
    take: &impl Fn(Request),
) -> io::Result<()> {
    let user = myxterm_agent_pipe::current_user_sid()?;
    // One being answered, one waiting for the next, and room for one more.
    let mut listener = myxterm_agent_pipe::Listener::bind(&crate::pipe_name(dir)?, 3, REQUEST)?;
    let stop = listener.stopper();
    if !hold(slot, Held::Yes { stop, _lock: lock }) {
        return Ok(());
    }
    loop {
        match listener.accept() {
            Ok(Some(s)) => {
                let (c, peer) = (s.control.clone(), s.control.clone());
                let user = user.clone();
                let mut w = Wire {
                    reader: Box::new(s.reader),
                    writer: Box::new(s.writer),
                    read_timeout: Box::new(move |d| c.set_read_timeout(Some(d))),
                    peer_ok: Box::new(move || peer.client_user_sid().is_ok_and(|u| u == user)),
                };
                answer(&mut w, gate, take);
                // Not a disconnect: the client still reads the answer.
                s.control.close();
            }
            Ok(None) => return Ok(()),
            // The name is no longer this user's pipe.
            Err(e) if e.kind() == io::ErrorKind::AddrInUse => return Err(e),
            Err(e) if myxterm_agent_pipe::client_went_away(&e) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

/// One connection, start to end. The sender hears "taken" before the app gets the request, and the app gets it only if
/// that was sent (review M2).
fn answer(w: &mut Wire, gate: &Gate, take: &impl Fn(Request)) {
    let (r, reply) = match read(w, gate) {
        Some(Ok(r)) => (Some(r), TAKEN),
        Some(Err(refused)) => (None, code(refused)),
        None => return,
    };
    let [a, b, c, d] = MAGIC;
    let told = w
        .writer
        .write_all(&[a, b, c, d, reply])
        .and_then(|()| w.writer.flush())
        .is_ok();
    if let Some(r) = r.filter(|_| told) {
        gate.waiting.fetch_add(1, Ordering::SeqCst);
        take(r);
    }
}

/// `None`: not one of ours, or gone; nothing is answered.
fn read(w: &mut Wire, gate: &Gate) -> Option<Result<Request, Refusal>> {
    let until = Instant::now() + REQUEST;
    let mut head = [0u8; HEADER];
    read_by(w, &mut head, until).ok()?;
    if !(w.peer_ok)() {
        return None;
    }
    let [a, b, c, d, version, l0, l1, l2, l3] = head;
    if [a, b, c, d] != MAGIC {
        return None;
    }
    if version != VERSION {
        return Some(Err(Refusal::Version));
    }
    let len = u32::from_le_bytes([l0, l1, l2, l3]) as usize;
    if len > MAX_BODY {
        return Some(Err(Refusal::Bad));
    }
    let mut body = vec![0u8; len];
    read_by(w, &mut body, until).ok()?;
    if let Some(no) = gate.refusal() {
        return Some(Err(no));
    }
    Some(
        serde_json::from_slice(&body)
            .ok()
            .filter(Request::is_valid)
            .ok_or(Refusal::Bad),
    )
}
