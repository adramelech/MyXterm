//! The X server of one SSH connection and one mode: started at the first X program that showed its cookie, never before,
//! never twice, and ended with the connection.
//!
//! ```text
//! first hand_in → may it? (PROD: asked in the tab) → launch (platform layer) → first answer on the control connection
//!   → our own login proves the mode → running
//! ```
//!
//! Any failure on that way ends the server, says one line in the tab and is final: a hostile remote program could
//! otherwise try as often as it likes. Reconnecting the tab makes a new [`Own`].

use crate::{Control, Cookie, Gate, HandInError, Mark, Mode, Outcome, SOCKET_INFO, Server};
use std::future::Future;
use std::io;
use std::net::TcpStream as StdStream;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex, PoisonError, Weak};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{Mutex, Semaphore, SemaphorePermit, oneshot};
use tokio::time::timeout;

/// From the start of the program to its proven mode, each of the two waits.
pub const READY_TIME: Duration = Duration::from_secs(15);
/// How long the question in a PROD tab may stay unanswered. After that: no.
pub const ASK_TIME: Duration = Duration::from_secs(5 * 60);
/// X servers of all connections together (256 MB at most each).
pub const SERVERS: usize = 8;

const STOPPED: &str = "MyXterm's X server stopped and its windows are closed; the terminal goes on. Reconnect the tab to use X11 again.";

static RUNNING: Semaphore = Semaphore::const_new(SERVERS);

/// X servers of this process that run or are about to start.
pub fn running() -> usize {
    SERVERS - RUNNING.available_permits()
}

/// Every [`Own`] of the process, for [`end_all`].
static ALL: StdMutex<Vec<Weak<Own>>> = StdMutex::new(Vec::new());

/// Ends every X server of this process, also one that is just starting, and says `why` in its tab. None of these
/// connections gets another one. The caller has already made sure that no launcher starts a new one.
pub fn end_all(why: &str) {
    let all: Vec<_> = {
        let mut all = ALL.lock().unwrap_or_else(PoisonError::into_inner);
        all.drain(..).filter_map(|o| o.upgrade()).collect()
    };
    all.iter().for_each(|o| o.fail(why));
}

/// The sockets of the start block. Our copies stay open until the server has answered once: only then has it taken them.
pub struct Sockets {
    pub control: StdStream,
    pub inner: [StdStream; 2],
    pub outer: [StdStream; 2],
}

/// What the platform layer starts a server with.
pub struct Launch {
    pub mode: Mode,
    pub cookie: Cookie,
    pub mark: Mark,
    pub sockets: Sockets,
}

/// The server process. Dropping it must end the process.
pub trait Process: Send + Sync {
    /// Duplicates `socket` into the process; the record it needs to take it.
    fn duplicate(&self, socket: &StdStream) -> io::Result<[u8; SOCKET_INFO]>;
    /// Ends the process now. May come more than once.
    fn end(&self);
}

/// A started process, not proven yet.
pub struct Launched {
    pub process: Arc<dyn Process>,
    /// Resolves when the process is gone, with a reason for the person when there is a better one than "it stopped".
    pub gone: oneshot::Receiver<Option<String>>,
}

/// Starts server processes, caged. `Err` is one plain line for the tab. Blocks; called on a blocking thread.
pub trait Launcher: Send + Sync {
    /// Whether [`Self::launch`] has a chance. Asked when the connection is made, so that a missing program is said then
    /// and not at the first window. Starts nothing.
    fn ready(&self) -> Result<(), String> {
        Ok(())
    }
    fn launch(&self, l: &Launch) -> Result<Launched, String>;
}

pub type Answer = Pin<Box<dyn Future<Output = bool> + Send>>;

/// Where an [`Own`] asks and speaks.
pub struct Pane {
    /// PROD: asks in the tab before the start. `None`: no question.
    pub ask: Option<Box<dyn Fn() -> Answer + Send + Sync>>,
    /// One line for the tab.
    pub say: Box<dyn Fn(String) + Send + Sync>,
}

enum State {
    Idle,
    Running(Live),
    Over,
}

struct Live {
    process: Arc<dyn Process>,
    control: Control<TcpStream>,
}

/// The process and its place among [`SERVERS`].
type Held = (Arc<dyn Process>, SemaphorePermit<'static>);

pub struct Own {
    mode: Mode,
    mark: Mark,
    cookie: Cookie,
    launcher: Arc<dyn Launcher>,
    pane: Pane,
    gate: Gate,
    state: Mutex<State>,
    /// For [`Own::end`], which can't wait for `state`.
    process: StdMutex<Option<Held>>,
    over: AtomicBool,
}

impl Own {
    /// Starts nothing. `cookie`: fresh random bytes, the server's own; the remote side never gets them.
    pub fn new(
        mode: Mode,
        mark: Mark,
        cookie: Cookie,
        launcher: Arc<dyn Launcher>,
        pane: Pane,
    ) -> Arc<Own> {
        let own = Arc::new(Own {
            mode,
            mark,
            cookie,
            launcher,
            pane,
            gate: Gate::default(),
            state: Mutex::new(State::Idle),
            process: StdMutex::new(None),
            over: AtomicBool::new(false),
        });
        let mut all = ALL.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|o| o.strong_count() > 0);
        all.push(Arc::downgrade(&own));
        own
    }

    /// Serves one X channel of the connection. `checked` runs once the remote program has shown `remote`.
    pub async fn serve<C>(
        self: &Arc<Self>,
        client: C,
        remote: &Cookie,
        checked: impl Fn() + Send + Sync,
    ) -> Outcome
    where
        C: AsyncRead + AsyncWrite + Unpin,
    {
        let one = One { own: self, checked };
        crate::serve(client, remote, &one, &self.gate).await
    }

    /// Ends the server and starts no other one. For the end of the connection; may come at any moment.
    pub fn end(&self) {
        self.over.store(true, Ordering::SeqCst);
        let p = self
            .process
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some((p, _place)) = p {
            p.end();
        }
    }

    /// As [`Own::end`], for a reason the person should read. Said once.
    pub fn fail(&self, why: &str) {
        if !self.over.swap(true, Ordering::SeqCst) {
            (self.pane.say)(why.to_string());
        }
        self.end();
    }

    async fn hand_in(self: &Arc<Self>, socket: StdStream) -> Result<(), HandInError> {
        let mut state = self.state.lock().await;
        if matches!(*state, State::Idle) {
            *state = match self.start().await {
                Ok(live) => State::Running(live),
                Err(why) => {
                    self.fail(&why);
                    State::Over
                }
            };
        }
        if self.over.load(Ordering::SeqCst) {
            *state = State::Over;
        }
        let State::Running(live) = &mut *state else {
            return Err(HandInError::Gone);
        };
        let record = live
            .process
            .duplicate(&socket)
            .map_err(|_| HandInError::Broken)?;
        live.control.send(&record).await
    }

    async fn start(self: &Arc<Self>) -> Result<Live, String> {
        const OVER: &str = "the connection ended";
        let place = RUNNING.try_acquire().map_err(|_| {
            format!(
                "{SERVERS} X servers of MyXterm are running already, so this connection gets none."
            )
        })?;
        if self.over.load(Ordering::SeqCst) {
            return Err(OVER.into());
        }
        if let Some(ask) = &self.pane.ask
            && !timeout(ASK_TIME, ask()).await.unwrap_or(false)
        {
            return Err(
                "MyXterm's X server wasn't started, so remote windows can't open. Reconnect the tab to be asked again."
                    .into(),
            );
        }
        // The question may have taken a minute.
        let over = |own: &Own| own.over.load(Ordering::SeqCst).then(|| OVER.to_string());
        if let Some(over) = over(self) {
            return Err(over);
        }
        let io = |e: io::Error| format!("MyXterm's X server can't be started: {e}.");
        let (control, theirs) = crate::checked_pair().await.map_err(io)?;
        let mut ends = Vec::new();
        for _ in 0..2 {
            let (inner, outer) = crate::checked_pair().await.map_err(io)?;
            ends.push((inner.into_std().map_err(io)?, outer));
        }
        let (Some((i1, o1)), Some((i0, o0))) = (ends.pop(), ends.pop()) else {
            return Err(OVER.into());
        };
        let l = Launch {
            mode: self.mode,
            cookie: self.cookie.clone(),
            mark: self.mark.clone(),
            sockets: Sockets {
                control: theirs,
                inner: [i0, i1],
                outer: [o0, o1],
            },
        };
        let launcher = self.launcher.clone();
        let own = self.clone();
        let launch = move || match over(&own) {
            Some(over) => (Err(over), l),
            None => (launcher.launch(&l), l),
        };
        let (started, l) = tokio::task::spawn_blocking(launch)
            .await
            .map_err(|_| "MyXterm's X server can't be started: internal error.".to_string())?;
        let Launched { process, mut gone } = started?;
        // Ends the process on every way out of here, a dropped future included.
        let guard = EndOnDrop(Some(process.clone()));
        *self.process.lock().unwrap_or_else(PoisonError::into_inner) =
            Some((process.clone(), place));
        // `end` sets the flag before it looks for the process, so one of the two sees the other.
        if self.over.load(Ordering::SeqCst) {
            return Err(OVER.into());
        }
        let mut control = Control::new(control);
        let failed = tokio::select! {
            ok = self.prove(&process, &mut control) => (!ok).then_some(None),
            r = &mut gone => Some(r.ok().flatten()),
        };
        if let Some(why) = failed {
            return Err(why.unwrap_or_else(|| {
                "MyXterm's X server didn't start as it should and was ended, so remote windows can't open."
                    .into()
            }));
        }
        drop(l); // our copies of its sockets
        guard.keep();
        let own: Weak<Own> = Arc::downgrade(self);
        tokio::spawn(async move {
            let why = gone.await.ok().flatten();
            if let Some(own) = own.upgrade() {
                own.fail(why.as_deref().unwrap_or(STOPPED));
            }
        });
        Ok(Live { process, control })
    }

    /// The server took our own connection, let its cookie in and offers exactly what its mode allows.
    async fn prove(&self, process: &Arc<dyn Process>, control: &mut Control<TcpStream>) -> bool {
        let Ok((mut ours, theirs)) = crate::checked_pair().await else {
            return false;
        };
        let Ok(record) = process.duplicate(&theirs) else {
            return false;
        };
        if control.send_within(&record, READY_TIME).await != Ok(()) {
            return false;
        }
        drop(theirs);
        let right = crate::verify_mode(&mut ours, &self.cookie, self.mode, READY_TIME).await;
        let _ = ours.shutdown().await;
        right
    }
}

impl Drop for Own {
    fn drop(&mut self) {
        self.end();
    }
}

struct EndOnDrop(Option<Arc<dyn Process>>);

impl EndOnDrop {
    fn keep(mut self) {
        self.0 = None;
    }
}

impl Drop for EndOnDrop {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            p.end();
        }
    }
}

/// [`Own`] as one client of it sees it.
struct One<'a, F> {
    own: &'a Arc<Own>,
    checked: F,
}

impl<F: Fn() + Send + Sync> Server for One<'_, F> {
    fn cookie(&self) -> &Cookie {
        &self.own.cookie
    }

    async fn hand_in(&self, end: StdStream) -> Result<(), HandInError> {
        (self.checked)();
        self.own.hand_in(end).await
    }

    fn end(&self, _: &'static str) {
        self.own
            .fail("MyXterm's X server didn't answer as it should and was ended. Its windows are closed; the terminal goes on. Reconnect the tab to use X11 again.");
    }
}
