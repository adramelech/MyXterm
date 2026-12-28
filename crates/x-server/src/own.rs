//! The X server of one SSH connection and one mode: started at the first X program that showed its cookie, never before,
//! never twice, and ended with the connection.
//!
//! ```text
//! first hand_in → may it? (PROD: [`Ask`]) → launch (platform layer) → first answer on the control connection
//!   → our own login proves the mode → running
//! ```
//!
//! **PROD.** Before the person's first own key in the terminal ([`Own::person_typed`]) a program is refused without a
//! question: some systems start an X program at every sign-in, and a question that nobody caused is soon answered with yes
//! out of habit. After it the first program brings up the card. Neither refusal is final, but only the person takes it
//! back ([`Own::start_by_hand`], the button of the line in the tab): no program ever brings up a second card.
//!
//! Any failure to start ends the server, says one line in the tab and is final: a hostile remote program could otherwise
//! try as often as it likes. Reconnecting the tab makes a new [`Own`].

use crate::{
    Control, Cookie, Gate, HandInError, Mark, Mode, Near, Outcome, SOCKET_INFO, Server, Socket,
};
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex, PoisonError, Weak};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Mutex, Semaphore, SemaphorePermit, oneshot, watch};
use tokio::time::timeout;

/// From the start of the program to its proven mode, each of the two waits.
pub const READY_TIME: Duration = Duration::from_secs(15);
/// How long the question in a PROD tab may stay unanswered. After that: no.
pub const ASK_TIME: Duration = Duration::from_secs(5 * 60);
/// X servers of all connections together (256 MB at most each).
pub const SERVERS: usize = 8;

const STOPPED: &str = "MyXterm's X server stopped and its windows are closed; the terminal goes on. Reconnect the tab to use X11 again.";

const OVER: &str = "the connection ended";
static RUNNING: Semaphore = Semaphore::const_new(SERVERS);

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
    pub control: Socket,
    pub inner: [Socket; 2],
    pub outer: [Socket; 2],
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
    fn duplicate(&self, socket: &Socket) -> io::Result<[u8; SOCKET_INFO]>;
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

/// PROD: why the server doesn't run although a program asked for it. Each is one line in the tab with the button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotStarted {
    /// Before [`Own::person_typed`]. The program may come from the sign-in, a snippet or the session's own command, and nobody
    /// knows whether it wants a window: the line says neither.
    Early,
    /// The person said no, or nobody answered.
    No,
}

impl NotStarted {
    /// In English; the app has it in its languages.
    pub fn text(self) -> &'static str {
        match self {
            NotStarted::Early => {
                "A program on the server asked for this computer's display. On PROD that is refused until you type here."
            }
            NotStarted::No => "MyXterm's X server wasn't started, so remote windows can't open.",
        }
    }
}

/// PROD: the start needs a person.
pub struct Ask {
    /// The card in the tab.
    pub card: Box<dyn Fn() -> Answer + Send + Sync>,
    /// One line for the tab with a button that calls [`Own::start_by_hand`].
    pub offer: Box<dyn Fn(NotStarted) + Send + Sync>,
}

/// Where an [`Own`] asks and speaks.
pub struct Pane {
    /// `None`: no question, the first program starts the server.
    pub ask: Option<Ask>,
    /// One line for the tab.
    pub say: Box<dyn Fn(String) + Send + Sync>,
}

enum State {
    Idle,
    /// The person said no, or nobody answered. Only the person changes that.
    No,
    Running(Live),
    Over,
}

/// Why there is no server.
enum Stop {
    No,
    Failed(String),
}

impl From<String> for Stop {
    fn from(why: String) -> Stop {
        Stop::Failed(why)
    }
}

struct Live {
    process: Arc<dyn Process>,
    control: Control<Near>,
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
    /// The person used the terminal of this connection.
    typed: AtomicBool,
    /// [`NotStarted::Early`] was said.
    early: AtomicBool,
    running: watch::Sender<bool>,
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
            typed: AtomicBool::new(false),
            early: AtomicBool::new(false),
            running: watch::Sender::new(false),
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

    /// Whether the start needs the person's yes.
    pub fn asks(&self) -> bool {
        self.pane.ask.is_some()
    }

    /// A key or a paste of the person went into the terminal of this connection. Not for a snippet, input that came from
    /// another pane, a start-up command or an agent. No consent: that is the card.
    pub fn person_typed(&self) {
        self.typed.store(true, Ordering::SeqCst);
    }

    /// Whether [`Own::person_typed`] was called.
    pub fn has_typed(&self) -> bool {
        self.typed.load(Ordering::SeqCst)
    }

    /// The button of [`Ask::offer`]: the card once more, and with a yes the server starts now. True: it runs now. While a
    /// card is up or the server starts, nothing.
    pub async fn start_by_hand(self: &Arc<Self>) -> bool {
        let Ok(mut state) = self.state.try_lock() else {
            return false;
        };
        if matches!(*state, State::Idle | State::No) && !self.over.load(Ordering::SeqCst) {
            *state = self.begin().await;
        }
        matches!(*state, State::Running(_)) && !self.over.load(Ordering::SeqCst)
    }

    /// Whether the server runs, as it changes.
    pub fn running(&self) -> watch::Receiver<bool> {
        self.running.subscribe()
    }

    /// The remote programs that are connected.
    pub fn programs(&self) -> usize {
        self.gate.count().1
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
        self.running.send_replace(false);
    }

    /// As [`Own::end`], for a reason the person should read. Said once.
    pub fn fail(&self, why: &str) {
        if !self.over.swap(true, Ordering::SeqCst) {
            (self.pane.say)(why.to_string());
        }
        self.end();
    }

    async fn hand_in(self: &Arc<Self>, socket: Socket) -> Result<(), HandInError> {
        let mut state = self.state.lock().await;
        if self.over.load(Ordering::SeqCst) {
            *state = State::Over;
        }
        if matches!(*state, State::Idle) {
            if let Some(ask) = &self.pane.ask
                && !self.has_typed()
            {
                if !self.early.swap(true, Ordering::SeqCst) {
                    (ask.offer)(NotStarted::Early);
                }
                return Err(HandInError::Gone);
            }
            *state = self.begin().await;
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

    /// Asks where that is needed, and starts.
    async fn begin(self: &Arc<Self>) -> State {
        match self.start().await {
            Ok(live) => State::Running(live),
            Err(Stop::Failed(why)) => {
                self.fail(&why);
                State::Over
            }
            Err(Stop::No) => {
                if let Some(ask) = &self.pane.ask
                    && !self.over.load(Ordering::SeqCst)
                {
                    (ask.offer)(NotStarted::No);
                }
                State::No
            }
        }
    }

    async fn start(self: &Arc<Self>) -> Result<Live, Stop> {
        let place = RUNNING.try_acquire().map_err(|_| {
            format!(
                "{SERVERS} X servers of MyXterm are running already, so this connection gets none."
            )
        })?;
        if self.over.load(Ordering::SeqCst) {
            return Err(OVER.to_string().into());
        }
        if let Some(ask) = &self.pane.ask
            && !timeout(ASK_TIME, (ask.card)()).await.unwrap_or(false)
        {
            return Err(Stop::No);
        }
        // The question may have taken a minute.
        let over = |own: &Own| own.over.load(Ordering::SeqCst).then(|| OVER.to_string());
        if let Some(over) = over(self) {
            return Err(over.into());
        }
        let io = |e: io::Error| format!("MyXterm's X server can't be started: {e}.");
        let (control, theirs) = crate::checked_pair().await.map_err(io)?;
        let mut ends = Vec::new();
        for _ in 0..2 {
            let (inner, outer) = crate::checked_pair().await.map_err(io)?;
            ends.push((inner.into_std().map_err(io)?, outer));
        }
        let (Some((i1, o1)), Some((i0, o0))) = (ends.pop(), ends.pop()) else {
            return Err(OVER.to_string().into());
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
            return Err(OVER.to_string().into());
        }
        let mut control = Control::new(control);
        let failed = tokio::select! {
            ok = self.prove(&process, &mut control) => (!ok).then_some(None),
            r = &mut gone => Some(r.ok().flatten()),
        };
        if let Some(why) = failed {
            let why = why.unwrap_or_else(|| {
                "MyXterm's X server didn't start as it should and was ended, so remote windows can't open."
                    .into()
            });
            return Err(why.into());
        }
        drop(l); // our copies of its sockets
        guard.keep();
        // `end` sets the flag before it says "not running", so whichever comes last here, that is said last.
        self.running.send_replace(true);
        if self.over.load(Ordering::SeqCst) {
            self.running.send_replace(false);
        }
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
    async fn prove(&self, process: &Arc<dyn Process>, control: &mut Control<Near>) -> bool {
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

    async fn hand_in(&self, end: Socket) -> Result<(), HandInError> {
        (self.checked)();
        self.own.hand_in(end).await
    }

    fn end(&self, _: &'static str) {
        self.own
            .fail("MyXterm's X server didn't answer as it should and was ended. Its windows are closed; the terminal goes on. Reconnect the tab to use X11 again.");
    }
}
