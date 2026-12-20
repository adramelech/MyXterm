//! The endpoint (design 5.2, review R2-M8, threat T2). On macOS and Linux a Unix socket in the checked 0700 control
//! folder, with every connection's peer uid checked at accept. On Windows a named pipe ([`myxterm_agent_pipe`]):
//! owned by this user, a DACL that allows this user only, the first instance or nothing, no remote clients; every
//! client's user is read from its token after its first frame and must be this user, before anything is answered.
//!
//! Both: at most [`IN_HANDSHAKE`] connections may be in their handshake, which has a deadline and a 1 KiB frame limit;
//! at most [`limits::BRIDGES_TOTAL`] bridges, [`limits::BRIDGES_PER_CLIENT`] per client, [`CALLS_IN_FLIGHT`] calls
//! each; idle connections close. Writes go through one writer thread per connection with a bounded queue and a write
//! timeout: a bridge that stops reading loses its connection, it never blocks the runtime (step-2 review M7).

use crate::service::Service;
use myxterm_agent_policy::approval::ConnectionId;
use myxterm_agent_policy::grants::valid_client_id;
use myxterm_agent_policy::rules::limits;
use myxterm_mcp::handshake::nonce;
use myxterm_mcp::tools::ToolCall;
use myxterm_mcp::wire::{self, ErrorCode, IPC_VERSION, Status, ToApp, ToBridge, ToolResult};
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::runtime::Handle;

#[cfg(unix)]
use myxterm_mcp::endpoint::{current_uid, ensure_control_dir};
#[cfg(unix)]
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(unix)]
use std::path::{Path, PathBuf};

/// The handshake must complete within this (review R2-M8).
pub const HANDSHAKE_DEADLINE: Duration = Duration::from_secs(5);
/// Connections in their handshake at once; more are closed at once (review S9).
pub const IN_HANDSHAKE: usize = 8;
/// Calls of one bridge connection being answered at once; more get `busy` (review M7).
pub const CALLS_IN_FLIGHT: usize = 8;
/// The largest frame a bridge may send after the handshake: a `run_command` call is about 20 KiB at most.
pub const CALL_MAX: usize = 64 * 1024;
/// Frames waiting for the writer thread of one connection; a full queue closes the connection.
pub const SEND_QUEUE: usize = 64;
/// A local socket write that takes longer than this means the bridge stopped reading.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// The peer's uid, from the kernel.
#[cfg(unix)]
fn peer_uid(s: &UnixStream) -> io::Result<u32> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use nix::sys::socket::{getsockopt, sockopt::PeerCredentials};
        getsockopt(s, PeerCredentials)
            .map(|c| c.uid())
            .map_err(io::Error::from)
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        nix::unistd::getpeereid(s)
            .map(|(uid, _)| uid.as_raw())
            .map_err(io::Error::from)
    }
}

#[derive(Default)]
struct Counts {
    total: usize,
    per_client: HashMap<String, usize>,
}

/// Shutdown and deadlines of one bridge connection, whatever carries it.
trait Ctl: Send + Sync {
    /// Aborts the connection in both directions at once; never blocks.
    fn shutdown(&self);
    /// Ends the connection after a final answer (a refusal): the bridge still reads what was written. Never blocks.
    fn close(&self);
    fn set_read_timeout(&self, t: Option<Duration>) -> io::Result<()>;
}

/// One accepted bridge connection.
struct Link {
    reader: Box<dyn Read + Send>,
    /// Writes time out after [`WRITE_TIMEOUT`].
    writer: Box<dyn Write + Send>,
    ctl: Arc<dyn Ctl>,
    /// Checks the peer's user once its first frame is read (Windows can tell only then); `None` when it was checked
    /// at accept (macOS, Linux).
    peer_check: Option<Box<dyn FnOnce() -> bool + Send>>,
}

/// Bridge connections past their handshake, so stopping can close them (step-3d review S2).
type Live = Arc<Mutex<HashMap<ConnectionId, Arc<dyn Ctl>>>>;

/// What every accepted connection shares.
struct Accepting {
    service: Arc<Service>,
    counts: Arc<Mutex<Counts>>,
    handshaking: Arc<AtomicUsize>,
    next: AtomicU64,
    live: Live,
    stop: Arc<AtomicBool>,
    rt: Handle,
}

impl Accepting {
    fn new(service: Arc<Service>, live: Live, stop: Arc<AtomicBool>, rt: Handle) -> Accepting {
        Accepting {
            service,
            counts: Arc::default(),
            handshaking: Arc::new(AtomicUsize::new(0)),
            next: AtomicU64::new(1),
            live,
            stop,
            rt,
        }
    }

    /// Starts the connection's thread, unless [`IN_HANDSHAKE`] connections are already in their handshake (then the
    /// connection is closed at once).
    fn admit(&self, link: Link) {
        if self.handshaking.fetch_add(1, Ordering::SeqCst) >= IN_HANDSHAKE {
            self.handshaking.fetch_sub(1, Ordering::SeqCst);
            link.ctl.shutdown();
            return;
        }
        let (service, counts, rt, hs, live, stopped) = (
            self.service.clone(),
            self.counts.clone(),
            self.rt.clone(),
            self.handshaking.clone(),
            self.live.clone(),
            self.stop.clone(),
        );
        let conn = self.next.fetch_add(1, Ordering::SeqCst);
        let spawned = std::thread::Builder::new()
            .name("agents-conn".into())
            .spawn(move || connection(link, conn, service, counts, hs, (live, stopped), rt));
        if spawned.is_err() {
            self.handshaking.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

#[cfg(unix)]
struct UnixCtl(UnixStream);

#[cfg(unix)]
impl Ctl for UnixCtl {
    fn shutdown(&self) {
        let _ = self.0.shutdown(std::net::Shutdown::Both);
    }
    // A socket shutdown never takes back bytes already sent.
    fn close(&self) {
        self.shutdown();
    }
    // The timeout is a property of the socket, shared by every handle to it.
    fn set_read_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        self.0.set_read_timeout(t)
    }
}

#[cfg(unix)]
fn unix_link(s: UnixStream) -> io::Result<Link> {
    let w = s.try_clone()?;
    w.set_write_timeout(Some(WRITE_TIMEOUT))?;
    let ctl = s.try_clone()?;
    Ok(Link {
        reader: Box::new(s),
        writer: Box::new(w),
        ctl: Arc::new(UnixCtl(ctl)),
        peer_check: None,
    })
}

/// The listener; stops, closes every bridge connection and removes the socket when dropped. Dropping never waits on
/// anything but the accept thread, which it wakes through its own socket pair: not through the socket path, which
/// may be gone (step-3d review M1).
#[cfg(unix)]
pub struct Server {
    path: PathBuf,
    stop: Arc<AtomicBool>,
    /// Closed to wake the accept thread.
    wake: Option<UnixStream>,
    live: Live,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(unix)]
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        drop(self.wake.take());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        for (_, c) in self.live.lock().unwrap_or_else(|p| p.into_inner()).drain() {
            c.shutdown();
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Waits until the listener has a connection (true) or the server stops (false). Blocks without a timeout: no
/// polling while idle.
#[cfg(unix)]
fn wait_for_connection(listener: &UnixListener, wake: &UnixStream, stop: &AtomicBool) -> bool {
    use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
    use std::os::fd::AsFd;
    loop {
        if stop.load(Ordering::SeqCst) {
            return false;
        }
        let mut fds = [
            PollFd::new(listener.as_fd(), PollFlags::POLLIN),
            PollFd::new(wake.as_fd(), PollFlags::POLLIN),
        ];
        match poll(&mut fds, PollTimeout::NONE) {
            Ok(_) => {}
            Err(nix::errno::Errno::EINTR) => continue,
            Err(_) => return false,
        }
        if stop.load(Ordering::SeqCst) || fds[1].revents().is_some_and(|r| !r.is_empty()) {
            return false;
        }
        if fds[0]
            .revents()
            .is_some_and(|r| r.contains(PollFlags::POLLIN))
        {
            return true;
        }
        if fds[0]
            .revents()
            .is_some_and(|r| r.intersects(PollFlags::POLLERR | PollFlags::POLLNVAL))
        {
            return false;
        }
    }
}

/// Removes a socket left by a crashed instance; the caller holds the owner lock, so nothing else serves here. Anything
/// that is not our own socket is left alone and refused.
#[cfg(unix)]
fn clear_stale(path: &Path, uid: u32) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_socket() && m.uid() == uid => std::fs::remove_file(path),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "the agents endpoint path is taken by something else",
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Starts serving `service` at `socket`. Call only while holding the owner lock.
#[cfg(unix)]
pub fn serve(service: Arc<Service>, socket: PathBuf, rt: Handle) -> io::Result<Server> {
    let uid = current_uid();
    let dir = socket
        .parent()
        .ok_or_else(|| io::Error::other("socket path has no folder"))?;
    ensure_control_dir(dir, uid).map_err(|e| io::Error::other(e.to_string()))?;
    clear_stale(&socket, uid)?;
    let listener = UnixListener::bind(&socket)?;
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
    // Non-blocking, so a connection that went away between the wake-up and accept never blocks the thread.
    listener.set_nonblocking(true)?;
    let (wake, woken) = UnixStream::pair()?;
    let live: Live = Arc::default();
    let stop = Arc::new(AtomicBool::new(false));
    let accepting = Accepting::new(service, live.clone(), stop.clone(), rt);
    let stop2 = stop.clone();
    let thread = std::thread::Builder::new()
        .name("agents-accept".into())
        .spawn(move || {
            while wait_for_connection(&listener, &woken, &stop2) {
                let s = match listener.accept() {
                    Ok((s, _)) => s,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                    // Out of descriptors or similar: don't spin on it.
                    Err(_) => {
                        std::thread::sleep(Duration::from_millis(100));
                        continue;
                    }
                };
                // Accepted sockets inherit non-blocking mode on macOS and the BSDs.
                if s.set_nonblocking(false).is_err() {
                    continue;
                }
                // Same user only, whatever the folder's mode.
                if peer_uid(&s).ok() != Some(uid) {
                    continue;
                }
                if let Ok(link) = unix_link(s) {
                    accepting.admit(link);
                }
            }
        })?;
    Ok(Server {
        path: socket,
        stop,
        wake: Some(wake),
        live,
        thread: Some(thread),
    })
}

#[cfg(windows)]
struct PipeCtl(myxterm_agent_pipe::Control);

#[cfg(windows)]
impl Ctl for PipeCtl {
    fn shutdown(&self) {
        self.0.shutdown();
    }
    // Not a disconnect, which would discard the refusal the bridge has not read yet (review M1).
    fn close(&self) {
        self.0.close();
    }
    fn set_read_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        self.0.set_read_timeout(t);
        Ok(())
    }
}

/// Pipe instances at most: every bridge, every connection in its handshake, and the instance waiting for the next.
#[cfg(windows)]
const PIPE_INSTANCES: u32 = (limits::BRIDGES_TOTAL + IN_HANDSHAKE + 2) as u32;

#[cfg(windows)]
fn pipe_link(s: myxterm_agent_pipe::Stream, user: String) -> Link {
    let check = s.control.clone();
    Link {
        reader: Box::new(s.reader),
        writer: Box::new(s.writer),
        ctl: Arc::new(PipeCtl(s.control)),
        // The client's user from its token (identification level); a client that allows only anonymous access has
        // none and is refused.
        peer_check: Some(Box::new(move || {
            check.client_user_sid().is_ok_and(|u| u == user)
        })),
    }
}

/// The listener; stops and closes every bridge connection when dropped (the pipe name goes with its last instance).
/// Dropping never waits on anything but the accept thread, which it wakes through the listener's stop event.
#[cfg(windows)]
pub struct Server {
    stop: Arc<AtomicBool>,
    stopper: myxterm_agent_pipe::Stopper,
    live: Live,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(windows)]
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.stopper.stop();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        for (_, c) in self.live.lock().unwrap_or_else(|p| p.into_inner()).drain() {
            c.shutdown();
        }
    }
}

/// Starts serving `service` on the pipe `name` ([`myxterm_mcp::endpoint::default_pipe_name`]). Call only while
/// holding the owner lock. Fails with `AddrInUse` when another process holds the name.
#[cfg(windows)]
pub fn serve(service: Arc<Service>, name: String, rt: Handle) -> io::Result<Server> {
    let user = myxterm_agent_pipe::current_user_sid()?;
    serve_for_user(service, name, rt, user)
}

/// [`serve`], accepting clients of `user` only. Tests pass another user's SID to see this user's bridge refused.
#[cfg(windows)]
fn serve_for_user(
    service: Arc<Service>,
    name: String,
    rt: Handle,
    user: String,
) -> io::Result<Server> {
    let mut listener = myxterm_agent_pipe::Listener::bind(&name, PIPE_INSTANCES, WRITE_TIMEOUT)?;
    let stopper = listener.stopper();
    let live: Live = Arc::default();
    let stop = Arc::new(AtomicBool::new(false));
    let accepting = Accepting::new(service, live.clone(), stop.clone(), rt);
    let stop2 = stop.clone();
    let thread = std::thread::Builder::new()
        .name("agents-accept".into())
        .spawn(move || {
            loop {
                match listener.accept() {
                    Ok(Some(s)) => {
                        if stop2.load(Ordering::SeqCst) {
                            break;
                        }
                        accepting.admit(pipe_link(s, user.clone()));
                    }
                    Ok(None) => break,
                    Err(e) if e.kind() == io::ErrorKind::AddrInUse => {
                        // The name is no longer this user's pipe: serving on stops rather than join another's.
                        eprintln!("myxterm: agents endpoint closed: {e}");
                        break;
                    }
                    // A client that came and went.
                    Err(e) if myxterm_agent_pipe::client_went_away(&e) => {}
                    // Out of resources or similar: don't spin on it.
                    Err(_) => std::thread::sleep(Duration::from_millis(100)),
                }
            }
        })?;
    Ok(Server {
        stop,
        stopper,
        live,
        thread: Some(thread),
    })
}

fn refuse(w: &mut Box<dyn Write + Send>, code: ErrorCode) {
    let _ = wire::write_frame(w, &ToBridge::Refused { code });
}

fn handshake(link: &mut Link, service: &Service, counts: &Mutex<Counts>) -> Option<String> {
    link.ctl.set_read_timeout(Some(HANDSHAKE_DEADLINE)).ok()?;
    let body = wire::read_frame(&mut link.reader, wire::PRE_AUTH_MAX).ok()??;
    // Windows tells the client's user only after a read: nothing is answered to another user, not even a refusal.
    if let Some(check) = link.peer_check.take()
        && !check()
    {
        return None;
    }
    let s = &mut link.writer;
    // Review 3b-3 M2: either direction gets a typed answer. An older bridge (the agent program kept its MCP server
    // process across an app update) would otherwise see the socket close and read "MyXterm is not running".
    if wire::hello_version(&body).is_some_and(|v| v != IPC_VERSION) {
        refuse(s, ErrorCode::AppRestartNeeded);
        return None;
    }
    let Ok(ToApp::Hello {
        ipc_version,
        client_id,
        nonce_b,
    }) = wire::parse::<ToApp>(&body)
    else {
        return None;
    };
    if ipc_version != IPC_VERSION || nonce_b.len() != 64 || !valid_client_id(&client_id) {
        return None;
    }
    if !service.is_paired(&client_id) {
        refuse(s, ErrorCode::UnknownClient);
        return None;
    }
    {
        let mut c = counts.lock().unwrap_or_else(|p| p.into_inner());
        let mine = c.per_client.get(&client_id).copied().unwrap_or(0);
        if c.total >= limits::BRIDGES_TOTAL || mine >= limits::BRIDGES_PER_CLIENT {
            drop(c);
            refuse(s, ErrorCode::Busy);
            return None;
        }
        c.total += 1;
        *c.per_client.entry(client_id.clone()).or_default() += 1;
    }
    let ok = (|| {
        let ns = nonce().ok()?;
        wire::write_frame(
            &mut link.writer,
            &ToBridge::Challenge {
                nonce_s: hex::encode(ns),
                proof: None,
            },
        )
        .ok()?;
        let body = wire::read_frame(&mut link.reader, wire::PRE_AUTH_MAX).ok()??;
        match wire::parse::<ToApp>(&body).ok()? {
            ToApp::Proof { proof: None } => {}
            _ => return None,
        }
        wire::write_frame(&mut link.writer, &ToBridge::Welcome).ok()?;
        link.ctl
            .set_read_timeout(Some(limits::CONNECTION_IDLE))
            .ok()
    })();
    if ok.is_none() {
        release(counts, &client_id);
        return None;
    }
    Some(client_id)
}

fn release(counts: &Mutex<Counts>, client: &str) {
    let mut c = counts.lock().unwrap_or_else(|p| p.into_inner());
    c.total = c.total.saturating_sub(1);
    if let Some(n) = c.per_client.get_mut(client) {
        *n = n.saturating_sub(1);
        if *n == 0 {
            c.per_client.remove(client);
        }
    }
}

/// One call being answered.
struct CallEntry {
    /// The waiting task; `None` until it is spawned.
    task: Option<tokio::task::AbortHandle>,
    /// The request a `run_command` created, once known.
    request: Option<String>,
    run_command: bool,
}

type Calls = Arc<Mutex<HashMap<u64, CallEntry>>>;

fn lock_calls(c: &Calls) -> std::sync::MutexGuard<'_, HashMap<u64, CallEntry>> {
    c.lock().unwrap_or_else(|p| p.into_inner())
}

/// Sends through the connection's writer thread; a full queue means the bridge stopped reading: close the connection.
#[derive(Clone)]
struct Sender {
    tx: SyncSender<ToBridge>,
    ctl: Arc<dyn Ctl>,
}

impl Sender {
    fn send(&self, m: ToBridge) {
        match self.tx.try_send(m) {
            Ok(()) => {}
            Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => self.ctl.shutdown(),
        }
    }
}

fn writer(
    mut w: Box<dyn Write + Send>,
    rx: std::sync::mpsc::Receiver<ToBridge>,
    ctl: Arc<dyn Ctl>,
) {
    for m in rx {
        if wire::write_frame(&mut w, &m).is_err() {
            // Timed out or broken: the reader sees the shutdown and ends the connection.
            ctl.shutdown();
            return;
        }
    }
}

/// One of the [`IN_HANDSHAKE`] handshake slots, given back on drop.
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn connection(
    mut link: Link,
    conn: ConnectionId,
    service: Arc<Service>,
    counts: Arc<Mutex<Counts>>,
    handshaking: Arc<AtomicUsize>,
    // The server's live connections and its stop flag.
    (live, stopped): (Live, Arc<AtomicBool>),
    rt: Handle,
) {
    // The slot is given back however the handshake ends, a panic included (review S1).
    let slot = Slot(handshaking);
    let client = handshake(&mut link, &service, &counts);
    drop(slot);
    let Some(client) = client else {
        // The bridge still reads a refusal written just before (review M1). On Windows that holds only because this
        // drops the last holder of the pipe handle right after: anything that tracks connections in their handshake
        // must hold them weakly or let go first, or the refusal waits for it.
        link.ctl.close();
        return;
    };
    let Link {
        mut reader,
        writer: w,
        ctl,
        ..
    } = link;
    live.lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(conn, ctl.clone());
    // The server stopped while this bridge was in its handshake: Drop may have closed the live connections already
    // (step-3d recheck R2). The flag is set before that, so one of the two closes this one.
    if stopped.load(Ordering::SeqCst) {
        ctl.shutdown();
        live.lock().unwrap_or_else(|p| p.into_inner()).remove(&conn);
        release(&counts, &client);
        return;
    }
    let (tx, rx) = sync_channel::<ToBridge>(SEND_QUEUE);
    let wctl = ctl.clone();
    let writer_thread = std::thread::Builder::new()
        .name("agents-write".into())
        .spawn(move || writer(w, rx, wctl));
    if writer_thread.is_err() {
        ctl.shutdown();
        live.lock().unwrap_or_else(|p| p.into_inner()).remove(&conn);
        release(&counts, &client);
        return;
    }
    let out = Sender {
        tx,
        ctl: ctl.clone(),
    };
    let calls: Calls = Arc::default();
    while let Ok(Some(body)) = wire::read_frame(&mut reader, CALL_MAX) {
        match wire::parse::<ToApp>(&body) {
            Ok(ToApp::Call {
                call,
                request,
                progress,
            }) => {
                let run_command = matches!(request, ToolCall::RunCommand { .. });
                // Registered before the task can run, under the same lock (review S9).
                let mut c = lock_calls(&calls);
                if c.contains_key(&call) {
                    // A duplicate call id: protocol error.
                    break;
                }
                if c.len() >= CALLS_IN_FLIGHT {
                    drop(c);
                    out.send(ToBridge::Result {
                        call,
                        result: Box::new(ToolResult::error(ErrorCode::Busy)),
                    });
                    continue;
                }
                c.insert(
                    call,
                    CallEntry {
                        task: None,
                        request: None,
                        run_command,
                    },
                );
                let (service2, out2, client2, calls2, calls3) = (
                    service.clone(),
                    out.clone(),
                    client.clone(),
                    calls.clone(),
                    calls.clone(),
                );
                let task = rt.spawn(async move {
                    let pout = out2.clone();
                    let (service3, client3) = (service2.clone(), client2.clone());
                    let result = service2
                        .call(
                            conn,
                            &client2,
                            request,
                            move |status: Status| {
                                if progress {
                                    pout.send(ToBridge::Progress { call, status });
                                }
                            },
                            move |id: &str| {
                                let mut c = lock_calls(&calls3);
                                match c.get_mut(&call) {
                                    Some(e) => e.request = Some(id.to_string()),
                                    // Cancelled before the id existed: withdraw what it created (review M5).
                                    None => {
                                        drop(c);
                                        service3.cancel_request(&client3, id);
                                    }
                                }
                            },
                        )
                        .await;
                    // Answered only if the call was not cancelled meanwhile.
                    if lock_calls(&calls2).remove(&call).is_some() {
                        out2.send(ToBridge::Result {
                            call,
                            result: Box::new(result),
                        });
                    }
                });
                if let Some(e) = c.get_mut(&call) {
                    e.task = Some(task.abort_handle());
                }
            }
            Ok(ToApp::Cancel { call }) => {
                // MCP cancellation. A `run_command` call is not aborted: the request it created (or will create) is
                // withdrawn, or its run cancelled, since the agent has no id to follow up with (review R2-M8, M5).
                // Other calls only stop waiting.
                let entry = lock_calls(&calls).remove(&call);
                if let Some(e) = entry {
                    if e.run_command {
                        if let Some(id) = &e.request {
                            service.cancel_request(&client, id);
                        }
                    } else if let Some(t) = e.task {
                        t.abort();
                    }
                    out.send(ToBridge::Result {
                        call,
                        result: Box::new(ToolResult::status(Status::Cancelled)),
                    });
                }
            }
            // A second hello, a proof, or anything unexpected: protocol error.
            _ => break,
        }
    }
    for (_, e) in lock_calls(&calls).drain() {
        if !e.run_command
            && let Some(t) = e.task
        {
            t.abort();
        }
    }
    ctl.shutdown();
    live.lock().unwrap_or_else(|p| p.into_inner()).remove(&conn);
    // Withdraws every request of this connection (running ones cancelled); the run_command tasks then end.
    service.end_connection(conn);
    release(&counts, &client);
}

#[cfg(all(test, windows))]
#[path = "../tests/common/mod.rs"]
mod test_common;

/// The Windows server with a bridge of "another user": another account can't be made on the CI runner, so the server is
/// told to accept LocalSystem only and this user's bridge plays the other user (design 5.2, threat T2).
#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_bridge_of_another_user_gets_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let service = super::test_common::service(dir.path(), Arc::default());
        let name = format!(r"\\.\pipe\myxterm-agents-unit-{}", std::process::id());
        let _server = serve_for_user(
            service,
            name.clone(),
            tokio::runtime::Handle::current(),
            "S-1-5-18".into(),
        )
        .unwrap();
        tokio::task::spawn_blocking(move || {
            let user = myxterm_agent_pipe::current_user_sid().unwrap();
            let mut s = myxterm_agent_pipe::connect(&name, &user, Duration::from_secs(5)).unwrap();
            s.control.set_read_timeout(Some(Duration::from_secs(3)));
            wire::write_frame(
                &mut s.writer,
                &ToApp::Hello {
                    ipc_version: IPC_VERSION,
                    client_id: "opencode-7f3a".into(),
                    nonce_b: "ab".repeat(32),
                },
            )
            .unwrap();
            // Not even a refusal: the connection ends after the hello.
            assert!(
                matches!(
                    wire::read_frame(&mut s.reader, wire::PRE_AUTH_MAX),
                    Ok(None)
                ),
                "no answer to another user"
            );
        })
        .await
        .unwrap();
    }
}
