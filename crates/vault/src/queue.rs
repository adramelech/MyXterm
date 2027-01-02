//! The one queue all fetches of a process go through (VAULT-102, part 6 and B-M2 of the design).
//!
//! The app owns one [`FetchQueue`] and hands it to every [`crate::CredentialStore`] it opens
//! ([`crate::CredentialStore::with_queue`]); a queue per store would bound nothing.
//!
//! - **One worker thread per provider**, started on first use: one biometric prompt at a time, and a stuck CLI never
//!   occupies the caller's thread or a shared pool. Idle workers block in `recv` (no wake-ups).
//! - **One run, many waiters.** A request joins a run that waits or runs only when everything that decides the answer is
//!   the same: provider and whole reference, the very program that was checked, and what unlocks the manager
//!   ([`Provider::unlock_context`]). The provider must allow it ([`Provider::joinable`]), and a request that brings its
//!   own typed password is never joined. Joining says nothing about where the password goes: each waiter prepared its
//!   own release before and finishes its own after.
//! - **Nothing is kept.** The run leaves the table before its answer is handed out; each waiter gets its own copy and
//!   the next request runs the program again.
//! - **Cancel** of one waiter answers only that one. The last one to leave stops the program and wipes what was typed
//!   for it.
//! - **One goes first** ([`Turn`]): of several waiters one sends the password; the others hold theirs until a server
//!   accepted or refused it, so that a wrong password costs one failed sign-in and not one per tab.
//!
//! Bounds: [`QUEUE_DEPTH`] runs per provider, [`MAX_WAITERS`] waiters in all; more is [`Problem::Busy`] at once.

use crate::external::{
    ExecIdentity, ExternalRef, FetchContext, OwnedUnlockPrompt, Problem, Provider, ProviderKind,
    Providers, TestReport, TrustProblem, UnlockPrompt, provider_err, test_source, untrusted,
};
use crate::{Error, Result, Secret};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::task::{Poll, Waker};
use std::time::{Duration, Instant};

/// Different fetches per provider that may wait or run.
pub const QUEUE_DEPTH: usize = 32;
/// Requests that may wait for an answer, over all providers.
pub const MAX_WAITERS: usize = 1_000;
/// How long the one that tries the password has for its server's answer before one more may try ([`Turn::pass_on`]).
pub const HOLD: Duration = Duration::from_secs(10);

const KINDS: usize = ProviderKind::ALL.len();

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

// ---------------------------------------------------------------------------------------------------------------
// Cancel
// ---------------------------------------------------------------------------------------------------------------

type Hook = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct Flag {
    set: AtomicBool,
    then: Mutex<Vec<Hook>>,
}

/// A cancellation flag shared with whoever may abort a fetch (tab closed, connect cancelled). One per request.
#[derive(Clone, Default)]
pub struct Cancel(Arc<Flag>);

impl std::fmt::Debug for Cancel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Cancel({})", self.is_cancelled())
    }
}

impl Cancel {
    pub fn new() -> Cancel {
        Cancel::default()
    }

    pub fn cancel(&self) {
        let then = {
            let mut then = lock(&self.0.then);
            self.0.set.store(true, Ordering::SeqCst);
            std::mem::take(&mut *then)
        };
        for f in then {
            f();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.set.load(Ordering::SeqCst)
    }

    /// Runs `f` once when this is cancelled; at once if it is already.
    fn on_cancel(&self, f: impl FnOnce() + Send + 'static) {
        {
            let mut then = lock(&self.0.then);
            if !self.is_cancelled() {
                then.push(Box::new(f));
                return;
            }
        }
        f();
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Handle: where one waiter gets its answer
// ---------------------------------------------------------------------------------------------------------------

struct SlotState<T> {
    value: Option<T>,
    done: bool,
    waker: Option<Waker>,
}

struct Slot<T> {
    state: Mutex<SlotState<T>>,
    cv: Condvar,
}

impl<T> Slot<T> {
    fn new(value: Option<T>) -> Arc<Slot<T>> {
        Arc::new(Slot {
            state: Mutex::new(SlotState {
                done: value.is_some(),
                value,
                waker: None,
            }),
            cv: Condvar::new(),
        })
    }

    fn finish(&self, value: Option<T>) {
        let waker = {
            let mut st = lock(&self.state);
            if st.done {
                return;
            }
            st.value = value;
            st.done = true;
            st.waker.take()
        };
        self.cv.notify_all();
        if let Some(w) = waker {
            w.wake();
        }
    }
}

/// Fills a [`Slot`]; if dropped unfilled (worker panic, queue shut down) the waiter sees "abandoned".
struct Filler<T>(Arc<Slot<T>>);

impl<T> Filler<T> {
    fn fill(self, value: T) {
        self.0.finish(Some(value));
    }
}

impl<T> Drop for Filler<T> {
    fn drop(&mut self) {
        self.0.finish(None);
    }
}

/// The result of a queued job: a future (await it from any executor) or [`Handle::wait`] on a non-UI thread.
/// Dropping it cancels the job for this waiter.
pub struct Handle<T> {
    slot: Arc<Slot<T>>,
    cancel: Cancel,
    kind: ProviderKind,
}

impl<T> std::fmt::Debug for Handle<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Handle({})", self.kind)
    }
}

impl<T> Handle<T> {
    fn ready(kind: ProviderKind, value: T) -> Handle<T> {
        Handle {
            slot: Slot::new(Some(value)),
            cancel: Cancel::new(),
            kind,
        }
    }

    /// Takes this waiter out. The program stops (within about 50 ms) if nobody else waits for it.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// Blocks until done. Never call this on the UI thread.
    pub fn wait(self) -> Result<T> {
        let mut st = lock(&self.slot.state);
        while !st.done {
            st = self.slot.cv.wait(st).unwrap_or_else(|p| p.into_inner());
        }
        st.value
            .take()
            .ok_or_else(|| provider_err(self.kind, Problem::Internal))
    }
}

impl<T> Drop for Handle<T> {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl<T> std::future::Future for Handle<T> {
    type Output = Result<T>;
    fn poll(self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> Poll<Self::Output> {
        let mut st = lock(&self.slot.state);
        if st.done {
            return Poll::Ready(
                st.value
                    .take()
                    .ok_or_else(|| provider_err(self.kind, Problem::Internal)),
            );
        }
        st.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

/// What a fetch hands to one waiter: its own copy of the secret, and whose turn it is to send it.
#[derive(Debug)]
pub struct Fetched {
    pub secret: Secret,
    pub turn: Turn,
}

/// A queued fetch: `Result<Fetched>` when awaited.
pub type FetchHandle = Handle<Result<Fetched>>;
/// A queued Test: `Result<TestReport>` when awaited.
pub type TestHandle = Handle<Result<TestReport>>;

impl<T> Handle<Result<T>> {
    /// Awaitable and flattened.
    pub async fn result(self) -> Result<T> {
        self.await?
    }

    /// [`Handle::wait`], flattened.
    pub fn wait_result(self) -> Result<T> {
        self.wait()?
    }
}

impl FetchHandle {
    /// A handle that is already done (a stored secret: nothing to fetch).
    pub fn done(kind: ProviderKind, value: Result<Secret>) -> FetchHandle {
        Handle::ready(
            kind,
            value.map(|secret| Fetched {
                secret,
                turn: Turn::alone(),
            }),
        )
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Turn: one waiter tries the password first
// ---------------------------------------------------------------------------------------------------------------

/// What a waiter does after [`Turn::go`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Go {
    /// It is this one's turn, or a server accepted the password already.
    Send,
    /// A server refused the password: don't send it.
    Refused,
    /// It was sent and the connection ended without an answer: it may be wrong. Don't send it without a person.
    Unanswered,
}

struct Round {
    state: Mutex<RoundState>,
}

struct RoundState {
    /// Who sends now, then the others in order.
    order: std::collections::VecDeque<u64>,
    /// Since when it is the first one's turn.
    since: Instant,
    decided: Option<Go>,
    wakers: HashMap<u64, Waker>,
}

/// One waiter's place among those that got the same answer. The first sends; the others wait in [`Turn::go`] until
/// [`Turn::accepted`] or [`Turn::refused`]. A first one that goes away before it sent (out of scope, tab closed) hands its place to
/// the next. One that sent and got no answer doesn't: old gear hangs up on a wrong password without a word. While a server
/// takes its time, one more may try after each [`HOLD`], never all of them.
pub struct Turn {
    round: Option<Arc<Round>>,
    id: u64,
    sent: bool,
}

impl std::fmt::Debug for Turn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Turn({})", self.id)
    }
}

impl Turn {
    /// Nobody else got this answer.
    pub fn alone() -> Turn {
        Turn {
            round: None,
            id: 0,
            sent: false,
        }
    }

    /// Whether this one may send now without waiting.
    pub fn is_first(&self) -> bool {
        self.now().is_some()
    }

    fn now(&self) -> Option<Go> {
        let Some(round) = &self.round else {
            return Some(Go::Send);
        };
        lock(&round.state).now(self.id)
    }

    /// Resolves when this waiter may send, or when it must not. Beside it the caller waits for [`Turn::due`].
    pub fn go(&self) -> impl std::future::Future<Output = Go> + '_ {
        std::future::poll_fn(move |cx| {
            let Some(round) = &self.round else {
                return Poll::Ready(Go::Send);
            };
            let mut st = lock(&round.state);
            match st.now(self.id) {
                Some(go) => Poll::Ready(go),
                None => {
                    st.wakers.insert(self.id, cx.waker().clone());
                    Poll::Pending
                }
            }
        })
    }

    /// When the one whose turn it is has had its time.
    pub fn due(&self) -> Instant {
        (self.round.as_ref()).map_or_else(Instant::now, |r| lock(&r.state).since + HOLD)
    }

    /// Lets the next one try as well, if the one whose turn it is has had its time. However many call this, it is one.
    pub fn pass_on(&self) {
        let Some(round) = &self.round else {
            return;
        };
        let wake = {
            let mut st = lock(&round.state);
            if st.decided.is_some() || st.since.elapsed() < HOLD {
                return;
            }
            st.order.pop_front();
            st.next()
        };
        if let Some(w) = wake {
            w.wake();
        }
    }

    /// This waiter's password goes to its server now.
    pub fn sent(mut self) -> Turn {
        self.sent = true;
        self
    }

    /// The server accepted the password this waiter sent.
    pub fn accepted(self) {
        self.decide(Go::Send);
    }

    /// The server refused it. Mark the login as rejected before calling this: the others look right after.
    pub fn refused(self) {
        self.decide(Go::Refused);
    }

    fn decide(&self, go: Go) {
        if let Some(round) = &self.round {
            let wake = {
                let mut st = lock(&round.state);
                // A refusal stands whatever others say later.
                if st.decided != Some(Go::Refused) {
                    st.decided = Some(go);
                }
                std::mem::take(&mut st.wakers)
            };
            wake.into_values().for_each(Waker::wake);
        }
    }
}

impl RoundState {
    fn now(&self, id: u64) -> Option<Go> {
        self.decided
            .or_else(|| (self.order.front() == Some(&id)).then_some(Go::Send))
    }

    /// Another one is first since now: whom to wake.
    fn next(&mut self) -> Option<Waker> {
        self.since = Instant::now();
        let first = self.order.front()?;
        self.wakers.remove(first)
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        if let Some(round) = &self.round {
            let wake: Vec<Waker> = {
                let mut st = lock(&round.state);
                st.wakers.remove(&self.id);
                let was_first = st.order.front() == Some(&self.id);
                st.order.retain(|i| *i != self.id);
                if self.sent && st.decided.is_none() {
                    st.decided = Some(Go::Unanswered);
                    std::mem::take(&mut st.wakers).into_values().collect()
                } else if was_first {
                    st.next().into_iter().collect()
                } else {
                    Vec::new()
                }
            };
            wake.into_iter().for_each(Waker::wake);
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The table of runs
// ---------------------------------------------------------------------------------------------------------------

/// Options for a queued fetch (owned: they move to the worker thread).
pub struct FetchOptions {
    /// From the request to the answer, waiting in the queue included.
    pub timeout: Duration,
    pub cancel: Cancel,
    /// The one-time masked prompt (KeePassXC database password). A request with one is never joined with another.
    pub unlock: Option<OwnedUnlockPrompt>,
}

impl Default for FetchOptions {
    fn default() -> Self {
        FetchOptions {
            timeout: crate::external::DEFAULT_TIMEOUT,
            cancel: Cancel::new(),
            unlock: None,
        }
    }
}

struct Waiter {
    id: u64,
    until: Instant,
    timeout: Duration,
    out: Filler<Result<Fetched>>,
}

/// One run of a provider's program, waiting or running.
struct Run {
    id: u64,
    source: ExternalRef,
    program: ExecIdentity,
    unlock_context: u64,
    joinable: bool,
    /// Set when the last waiter left.
    cancel: Cancel,
    unlock: Option<OwnedUnlockPrompt>,
    waiters: Vec<Waiter>,
}

#[derive(Default)]
struct Runs {
    list: Vec<Run>,
    next: u64,
}

impl Runs {
    fn id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }
}

#[derive(Default)]
struct Table(Mutex<Runs>);

/// What the worker needs for a run it starts.
struct Begun {
    source: ExternalRef,
    program: ExecIdentity,
    cancel: Cancel,
    unlock: Option<OwnedUnlockPrompt>,
    limit: Duration,
}

impl Table {
    /// `None`: everybody left meanwhile.
    fn begin(&self, id: u64) -> Option<Begun> {
        let mut t = lock(&self.0);
        let run = t.list.iter_mut().find(|r| r.id == id)?;
        let now = Instant::now();
        // As long as the most patient of those who wait now.
        let limit = (run.waiters.iter())
            .map(|w| w.until.saturating_duration_since(now))
            .max()
            .unwrap_or_default();
        Some(Begun {
            source: run.source.clone(),
            program: run.program.clone(),
            cancel: run.cancel.clone(),
            unlock: run.unlock.take(),
            limit,
        })
    }

    /// Takes the run out: from here on an equal request starts a new one.
    fn end(&self, id: u64) -> Vec<Waiter> {
        let mut t = lock(&self.0);
        match t.list.iter().position(|r| r.id == id) {
            Some(i) => t.list.swap_remove(i).waiters,
            None => Vec::new(),
        }
    }

    /// One waiter gives up. The last one ends the run.
    fn leave(&self, run: u64, waiter: u64) {
        let (gone, last) = {
            let mut t = lock(&self.0);
            let Some(i) = t.list.iter().position(|r| r.id == run) else {
                return;
            };
            let r = &mut t.list[i];
            let Some(w) = r.waiters.iter().position(|w| w.id == waiter) else {
                return;
            };
            let gone = r.waiters.remove(w);
            let last = r.waiters.is_empty().then(|| t.list.swap_remove(i));
            (gone, last)
        };
        gone.out.fill(Err(Error::Cancelled));
        if let Some(r) = last {
            r.cancel.cancel();
            // `r` goes with the typed password it may still hold.
        }
    }
}

/// Gives every waiter its own answer. The last copy is the original; nothing remains here.
fn hand_out(kind: ProviderKind, result: Result<Secret>, waiters: Vec<Waiter>) {
    let now = Instant::now();
    let (waiters, late): (Vec<_>, Vec<_>) = waiters.into_iter().partition(|w| w.until > now);
    for w in late {
        w.out.fill(Err(too_slow(kind, w.timeout)));
    }
    let secret = match result {
        Ok(s) => s,
        Err(e) => {
            for w in waiters {
                w.out.fill(Err(e.for_another_waiter()));
            }
            return;
        }
    };
    let round = (waiters.len() > 1).then(|| {
        Arc::new(Round {
            state: Mutex::new(RoundState {
                order: waiters.iter().map(|w| w.id).collect(),
                since: now,
                decided: None,
                wakers: HashMap::new(),
            }),
        })
    });
    let last = waiters.len().saturating_sub(1);
    let mut secret = Some(secret);
    for (i, w) in waiters.into_iter().enumerate() {
        let mine = match (i == last, &secret) {
            (false, Some(s)) => Some(Secret::from_slice(s.expose())),
            _ => secret.take(),
        };
        let turn = Turn {
            round: round.clone(),
            id: w.id,
            sent: false,
        };
        w.out.fill(match mine {
            Some(secret) => Ok(Fetched { secret, turn }),
            None => Err(provider_err(kind, Problem::Internal)),
        });
    }
}

fn too_slow(kind: ProviderKind, timeout: Duration) -> Error {
    Error::Timeout(format!(
        "{} didn't answer within {} s; it was stopped",
        kind.cli_name(),
        timeout.as_secs()
    ))
}

// ---------------------------------------------------------------------------------------------------------------
// The queue
// ---------------------------------------------------------------------------------------------------------------

type Job = Box<dyn FnOnce(&dyn Provider) + Send>;

/// See the module's text.
pub struct FetchQueue {
    providers: Arc<Providers>,
    senders: Mutex<[Option<SyncSender<Job>>; KINDS]>,
    table: Arc<Table>,
}

impl std::fmt::Debug for FetchQueue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FetchQueue")
    }
}

impl FetchQueue {
    pub fn new(providers: Arc<Providers>) -> FetchQueue {
        FetchQueue {
            providers,
            senders: Mutex::new(Default::default()),
            table: Arc::default(),
        }
    }

    pub fn providers(&self) -> &Arc<Providers> {
        &self.providers
    }

    /// How many runs wait or run, and how many requests wait for them.
    pub fn load(&self) -> (usize, usize) {
        let t = lock(&self.table.0);
        (
            t.list.len(),
            t.list.iter().map(|r| r.waiters.len()).sum::<usize>(),
        )
    }

    /// Gives `job` to the worker of `kind`, or says why not.
    fn send(&self, kind: ProviderKind, job: Job) -> std::result::Result<(), Problem> {
        let mut senders = lock(&self.senders);
        let tx = senders[kind.index()].get_or_insert_with(|| {
            let (tx, rx) = sync_channel::<Job>(QUEUE_DEPTH);
            let providers = self.providers.clone();
            let name = format!(
                "myxterm-fetch-{}",
                kind.trust_item().trim_start_matches("trust.")
            );
            // If the thread can't start, the receiver is dropped with the closure: the send below fails and is
            // reported as Internal.
            let _ = std::thread::Builder::new().name(name).spawn(move || {
                while let Ok(job) = rx.recv() {
                    let p = providers.get(kind);
                    // One bad job costs one fetch, not the worker (its Filler reports "abandoned").
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(p)));
                }
            });
            tx
        });
        tx.try_send(job).map_err(|e| match e {
            TrySendError::Full(_) => Problem::Busy,
            TrySendError::Disconnected(_) => {
                senders[kind.index()] = None;
                Problem::Internal
            }
        })
    }

    /// Fetches `source` with `program`, the executable that was checked for this request, or joins a fetch that would
    /// give the same answer.
    pub fn fetch(
        &self,
        source: ExternalRef,
        program: ExecIdentity,
        opts: FetchOptions,
    ) -> FetchHandle {
        let kind = source.kind();
        let FetchOptions {
            timeout,
            cancel,
            unlock,
        } = opts;
        let provider = self.providers.get(kind);
        let unlock_context = provider.unlock_context();
        let joinable = unlock.is_none() && provider.joinable(&source);
        let slot = Slot::new(None);
        let handle = Handle {
            slot: slot.clone(),
            cancel: cancel.clone(),
            kind,
        };
        let out = Filler(slot);
        let (run, waiter, new) = {
            let mut t = lock(&self.table.0);
            let waiting: usize = t.list.iter().map(|r| r.waiters.len()).sum();
            let same = t.list.iter().position(|r| {
                joinable
                    && r.joinable
                    && r.source == source
                    && r.program.same_file(&program)
                    && r.unlock_context == unlock_context
                    && !r.cancel.is_cancelled()
            });
            let mine = t.list.iter().filter(|r| r.source.kind() == kind).count();
            if waiting >= MAX_WAITERS || (same.is_none() && mine >= QUEUE_DEPTH) {
                drop(t);
                out.fill(Err(provider_err(kind, Problem::Busy)));
                return handle;
            }
            let id = t.id();
            let w = Waiter {
                id,
                until: Instant::now() + timeout,
                timeout,
                out,
            };
            match same {
                Some(i) => {
                    let r = &mut t.list[i];
                    r.waiters.push(w);
                    (r.id, id, false)
                }
                None => {
                    let run = t.id();
                    t.list.push(Run {
                        id: run,
                        source,
                        program,
                        unlock_context,
                        joinable,
                        cancel: Cancel::new(),
                        unlock,
                        waiters: vec![w],
                    });
                    (run, id, true)
                }
            }
        };
        if new {
            let table = self.table.clone();
            let job: Job = Box::new(move |p| work(p, &table, run));
            if let Err(why) = self.send(kind, job) {
                hand_out(kind, Err(provider_err(kind, why)), self.table.end(run));
            }
        }
        let table: Weak<Table> = Arc::downgrade(&self.table);
        cancel.on_cancel(move || {
            if let Some(t) = table.upgrade() {
                t.leave(run, waiter);
            }
        });
        handle
    }

    /// Queues a Test (`--version`, then one fetch whose value is wiped at once). Never joined.
    pub fn test(&self, r: ExternalRef, opts: FetchOptions) -> TestHandle {
        let kind = r.kind();
        let FetchOptions {
            timeout,
            cancel,
            unlock,
        } = opts;
        let slot = Slot::new(None);
        let handle = Handle {
            slot: slot.clone(),
            cancel: cancel.clone(),
            kind,
        };
        // Until the worker takes it out: a test cancelled in the queue leaves no typed password there.
        let held = Arc::new(Mutex::new(Some((Filler(slot), unlock))));
        let (job_held, flag) = (held.clone(), cancel.clone());
        let job: Job = Box::new(move |p| {
            let Some((out, unlock)) = lock(&job_held).take() else {
                return;
            };
            let ctx = FetchContext {
                timeout,
                cancel: Some(&flag),
                unlock: unlock.as_deref().map(|f| f as UnlockPrompt<'_>),
            };
            out.fill(test_source(p, &r, &ctx));
        });
        if let Err(why) = self.send(kind, job)
            && let Some((out, _)) = lock(&held).take()
        {
            out.fill(Err(provider_err(kind, why)));
        }
        cancel.on_cancel(move || {
            let waiting = lock(&held).take();
            if let Some((out, _)) = waiting {
                out.fill(Err(Error::Cancelled));
            }
        });
        handle
    }
}

/// One run, on the provider's worker thread.
fn work(p: &dyn Provider, table: &Table, run: u64) {
    let Some(b) = table.begin(run) else {
        return;
    };
    let kind = p.kind();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if b.limit.is_zero() {
            return Err(too_slow(kind, Duration::ZERO));
        }
        // The program each waiter checked, not merely one that is trusted by now.
        let now = p.verify()?;
        if !now.same_file(&b.program) {
            return Err(untrusted(
                kind,
                TrustProblem::Changed,
                Some(now),
                Some(b.program.clone()),
            ));
        }
        p.fetch(
            &b.source,
            &FetchContext {
                timeout: b.limit,
                cancel: Some(&b.cancel),
                unlock: b.unlock.as_deref().map(|f| f as UnlockPrompt<'_>),
            },
        )
    }))
    .unwrap_or_else(|_| Err(provider_err(kind, Problem::Internal)));
    drop(b);
    hand_out(kind, result, table.end(run));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::external::{CliText, Version};
    use std::path::PathBuf;
    use std::sync::atomic::AtomicUsize;

    const CANARY: &str = "CANARY-QUEUE-71c4";

    /// A provider in this process: counts its runs and answers when the gate is open.
    #[derive(Default)]
    struct Shared {
        runs: AtomicUsize,
        stopped: AtomicUsize,
        open: AtomicBool,
        context: std::sync::atomic::AtomicU64,
        /// What the unlock prompts of the runs answered.
        typed: Mutex<Vec<Vec<u8>>>,
    }

    struct Fake {
        s: Arc<Shared>,
        kind: ProviderKind,
        joinable: bool,
        answer: fn() -> Result<Secret>,
        program: Mutex<ExecIdentity>,
    }

    fn program(ino: u64) -> ExecIdentity {
        ExecIdentity {
            provider: ProviderKind::OnePassword,
            found_at: PathBuf::from("/fake/op"),
            canonical: PathBuf::from("/fake/op"),
            executed: PathBuf::from("/fake/op"),
            standard_dir: true,
            owner_uid: Some(0),
            owner_name: None,
            dev: 1,
            ino,
            size: 3,
            mtime_secs: 4,
            mtime_nanos: 5,
            file_id: None,
            owner_sid: None,
        }
    }

    impl Provider for Fake {
        fn kind(&self) -> ProviderKind {
            self.kind
        }
        fn identity(&self) -> Result<ExecIdentity> {
            Ok(lock(&self.program).clone())
        }
        fn confirmed(&self) -> Option<ExecIdentity> {
            Some(lock(&self.program).clone())
        }
        fn set_confirmed(&self, _: Option<ExecIdentity>) {}
        fn joinable(&self, _: &ExternalRef) -> bool {
            self.joinable
        }
        fn unlock_context(&self) -> u64 {
            self.s.context.load(Ordering::SeqCst)
        }
        fn available(&self) -> Result<Version> {
            Err(provider_err(self.kind, Problem::Internal))
        }
        fn fetch(&self, _: &ExternalRef, ctx: &FetchContext<'_>) -> Result<Secret> {
            self.s.runs.fetch_add(1, Ordering::SeqCst);
            if let Some(ask) = ctx.unlock
                && let Some(p) = ask(self.kind, "database")
            {
                lock(&self.s.typed).push(p.expose().to_vec());
            }
            let end = Instant::now() + ctx.timeout.min(Duration::from_secs(20));
            while !self.s.open.load(Ordering::SeqCst) {
                if ctx.cancel.is_some_and(Cancel::is_cancelled) {
                    self.s.stopped.fetch_add(1, Ordering::SeqCst);
                    return Err(Error::Cancelled);
                }
                if Instant::now() >= end {
                    return Err(too_slow(self.kind, ctx.timeout));
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            (self.answer)()
        }
    }

    fn ok() -> Result<Secret> {
        Ok(Secret::from_slice(CANARY.as_bytes()))
    }

    fn queue(joinable: bool, answer: fn() -> Result<Secret>) -> (FetchQueue, Arc<Shared>) {
        let s = Arc::new(Shared::default());
        let mk = |kind| -> Box<dyn Provider> {
            Box::new(Fake {
                s: s.clone(),
                kind,
                joinable,
                answer,
                program: Mutex::new(program(1)),
            })
        };
        let providers = Providers::new(
            mk(ProviderKind::OnePassword),
            mk(ProviderKind::Bitwarden),
            mk(ProviderKind::KeePassXc),
        );
        (FetchQueue::new(Arc::new(providers)), s)
    }

    fn item(n: usize) -> ExternalRef {
        ExternalRef::OnePassword {
            item_ref: format!("op://Lab/item {n}/password"),
        }
    }

    fn until(what: &str, f: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !f() {
            assert!(Instant::now() < end, "never: {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn poll_go(t: &Turn) -> Option<Go> {
        let mut cx = std::task::Context::from_waker(Waker::noop());
        match std::pin::pin!(t.go()).as_mut().poll(&mut cx) {
            Poll::Ready(g) => Some(g),
            Poll::Pending => None,
        }
    }
    use std::future::Future as _;

    #[test]
    fn fifty_equal_requests_are_one_run_and_nothing_is_left() {
        let (q, s) = queue(true, ok);
        let all: Vec<_> = (0..50)
            .map(|_| q.fetch(item(1), program(1), FetchOptions::default()))
            .collect();
        assert_eq!(q.load(), (1, 50));
        s.open.store(true, Ordering::SeqCst);
        let got: Vec<Fetched> = all
            .into_iter()
            .map(|h| h.wait_result().expect("each gets it"))
            .collect();
        assert!(got.iter().all(|g| g.secret.expose() == CANARY.as_bytes()));
        assert_eq!(s.runs.load(Ordering::SeqCst), 1);
        assert_eq!(q.load(), (0, 0));
        assert_eq!(got.iter().filter(|g| g.turn.is_first()).count(), 1);
        assert!(!format!("{got:?}").contains(CANARY));
        // No cache: the next one runs the program again.
        q.fetch(item(1), program(1), FetchOptions::default())
            .wait_result()
            .expect("again");
        assert_eq!(s.runs.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn only_requests_with_the_same_answer_are_joined() {
        let (q, s) = queue(true, ok);
        let mut all = vec![q.fetch(item(1), program(1), FetchOptions::default())];
        // Another item; another file as the program; another unlock.
        all.push(q.fetch(item(2), program(1), FetchOptions::default()));
        let other_program = q.fetch(item(1), program(2), FetchOptions::default());
        s.context.store(1, Ordering::SeqCst);
        all.push(q.fetch(item(1), program(1), FetchOptions::default()));
        // A typed password is one request's own, also against one that is waiting.
        for _ in 0..2 {
            let unlock: OwnedUnlockPrompt = Box::new(|_, _| None);
            all.push(q.fetch(
                item(1),
                program(1),
                FetchOptions {
                    unlock: Some(unlock),
                    ..FetchOptions::default()
                },
            ));
        }
        assert_eq!(q.load(), (6, 6));
        s.open.store(true, Ordering::SeqCst);
        for h in all {
            assert!(h.wait_result().expect("ok").turn.is_first());
        }
        // The program that would run isn't the one that was checked for it.
        assert!(matches!(
            other_program.wait_result(),
            Err(Error::Untrusted(u)) if u.problem == TrustProblem::Changed
        ));
        assert_eq!(s.runs.load(Ordering::SeqCst), 5);

        // A provider that doesn't allow it (a secret made for each request).
        let (q, s) = queue(false, ok);
        s.open.store(true, Ordering::SeqCst);
        let all: Vec<_> = (0..3)
            .map(|_| q.fetch(item(1), program(1), FetchOptions::default()))
            .collect();
        for h in all {
            h.wait_result().expect("ok");
        }
        assert_eq!(s.runs.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn one_leaves_and_the_others_still_get_it() {
        let (q, s) = queue(true, ok);
        let a = q.fetch(item(1), program(1), FetchOptions::default());
        let b = q.fetch(item(1), program(1), FetchOptions::default());
        let c = q.fetch(item(1), program(1), FetchOptions::default());
        until("running", || s.runs.load(Ordering::SeqCst) == 1);
        // The first one, which started it: by its flag, answered at once; another by closing its tab.
        a.cancel();
        assert!(matches!(a.wait_result(), Err(Error::Cancelled)));
        drop(b);
        assert_eq!(q.load(), (1, 1));
        s.open.store(true, Ordering::SeqCst);
        let c = c.wait_result().expect("still there");
        assert_eq!(c.secret.expose(), CANARY.as_bytes());
        assert!(c.turn.is_first());
        assert_eq!(s.stopped.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn the_last_one_to_leave_stops_the_program_and_nobody_joins_it_then() {
        let (q, s) = queue(true, ok);
        let a = q.fetch(item(1), program(1), FetchOptions::default());
        let b = q.fetch(item(1), program(1), FetchOptions::default());
        until("running", || s.runs.load(Ordering::SeqCst) == 1);
        drop(a);
        drop(b);
        assert_eq!(q.load(), (0, 0));
        let c = q.fetch(item(1), program(1), FetchOptions::default());
        until("stopped", || s.stopped.load(Ordering::SeqCst) == 1);
        s.open.store(true, Ordering::SeqCst);
        c.wait_result().expect("its own run");
        assert_eq!(s.runs.load(Ordering::SeqCst), 2);
    }

    /// Tells when the typed password it holds is gone.
    struct Told(Arc<AtomicBool>);
    impl Drop for Told {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[test]
    fn a_typed_password_goes_with_its_request() {
        let (q, s) = queue(true, ok);
        let first = q.fetch(item(1), program(1), FetchOptions::default());
        let with = |gone: &Arc<AtomicBool>, cancel: &Cancel| {
            let told = Told(gone.clone());
            let unlock: OwnedUnlockPrompt = Box::new(move |_, _| {
                let _ = &told;
                Some(Secret::from_slice(b"typed"))
            });
            FetchOptions {
                unlock: Some(unlock),
                cancel: cancel.clone(),
                ..FetchOptions::default()
            }
        };
        // Cancelled while they wait behind the first one: gone at once, the worker never saw them.
        for test in [false, true] {
            let (gone, cancel) = (Arc::new(AtomicBool::new(false)), Cancel::new());
            if test {
                let h = q.test(item(2), with(&gone, &cancel));
                cancel.cancel();
                assert!(matches!(h.wait_result(), Err(Error::Cancelled)));
            } else {
                let h = q.fetch(item(2), program(1), with(&gone, &cancel));
                cancel.cancel();
                assert!(matches!(h.wait_result(), Err(Error::Cancelled)));
            }
            assert!(gone.load(Ordering::SeqCst));
        }
        s.open.store(true, Ordering::SeqCst);
        first.wait_result().expect("first");
        assert!(lock(&s.typed).is_empty());
        // Used once, then gone too.
        let gone = Arc::new(AtomicBool::new(false));
        q.fetch(item(2), program(1), with(&gone, &Cancel::new()))
            .wait_result()
            .expect("ok");
        assert!(gone.load(Ordering::SeqCst));
        assert_eq!(*lock(&s.typed), vec![b"typed".to_vec()]);
    }

    #[test]
    fn an_already_cancelled_request_runs_nothing() {
        let (q, s) = queue(true, ok);
        let blocker = q.fetch(item(1), program(1), FetchOptions::default());
        let cancel = Cancel::new();
        cancel.cancel();
        let h = q.fetch(
            item(2),
            program(1),
            FetchOptions {
                cancel,
                ..FetchOptions::default()
            },
        );
        assert!(matches!(h.wait_result(), Err(Error::Cancelled)));
        s.open.store(true, Ordering::SeqCst);
        blocker.wait_result().expect("ok");
        assert_eq!(s.runs.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn the_queue_is_bounded() {
        let (q, s) = queue(true, ok);
        let busy = |h: FetchHandle| {
            matches!(
                h.wait_result(),
                Err(Error::Provider {
                    problem: Problem::Busy,
                    ..
                })
            )
        };
        let mut all: Vec<_> = (0..QUEUE_DEPTH)
            .map(|n| q.fetch(item(n), program(1), FetchOptions::default()))
            .collect();
        assert!(busy(q.fetch(item(99), program(1), FetchOptions::default())));
        // Joining is still possible, up to the number of waiters.
        while all.len() < MAX_WAITERS {
            all.push(q.fetch(item(0), program(1), FetchOptions::default()));
        }
        assert!(busy(q.fetch(item(0), program(1), FetchOptions::default())));
        assert_eq!(q.load(), (QUEUE_DEPTH, MAX_WAITERS));
        s.open.store(true, Ordering::SeqCst);
        for h in all {
            h.wait_result().expect("everyone who was let in");
        }
        assert_eq!(s.runs.load(Ordering::SeqCst), QUEUE_DEPTH);
        assert_eq!(q.load(), (0, 0));
    }

    #[test]
    fn a_failure_answers_everyone_with_the_same_words() {
        for (answer, panics) in [
            (
                (|| {
                    Err(Error::Locked {
                        provider: ProviderKind::OnePassword,
                        cli_text: CliText::None,
                    })
                }) as fn() -> Result<Secret>,
                false,
            ),
            (|| panic!("provider bug"), true),
        ] {
            let (q, s) = queue(true, answer);
            let all: Vec<_> = (0..3)
                .map(|_| q.fetch(item(1), program(1), FetchOptions::default()))
                .collect();
            s.open.store(true, Ordering::SeqCst);
            for h in all {
                let e = h.wait_result().expect_err("failed");
                assert!(
                    match panics {
                        false => matches!(e, Error::Locked { .. }),
                        true => matches!(
                            e,
                            Error::Provider {
                                problem: Problem::Internal,
                                ..
                            }
                        ),
                    },
                    "{e:?}"
                );
            }
            // The worker is still there.
            assert!(
                q.fetch(item(1), program(1), FetchOptions::default())
                    .wait_result()
                    .is_err()
            );
            assert_eq!(s.runs.load(Ordering::SeqCst), 2);
        }
    }

    #[test]
    fn waiting_in_the_queue_counts_as_waiting() {
        let (q, s) = queue(true, ok);
        let blocker = q.fetch(item(1), program(1), FetchOptions::default());
        let short = || FetchOptions {
            timeout: Duration::from_millis(30),
            ..FetchOptions::default()
        };
        let late = q.fetch(item(2), program(1), short());
        // Two in one run: the patient one gets it, the other is told that it took too long.
        let impatient = q.fetch(item(3), program(1), short());
        let patient = q.fetch(item(3), program(1), FetchOptions::default());
        std::thread::sleep(Duration::from_millis(60));
        s.open.store(true, Ordering::SeqCst);
        blocker.wait_result().expect("ok");
        assert!(matches!(late.wait_result(), Err(Error::Timeout(_))));
        assert!(matches!(impatient.wait_result(), Err(Error::Timeout(_))));
        patient.wait_result().expect("ok");
        assert_eq!(s.runs.load(Ordering::SeqCst), 2);
    }

    fn three() -> [Turn; 3] {
        let (q, s) = queue(true, ok);
        let all = [(); 3].map(|()| q.fetch(item(1), program(1), FetchOptions::default()));
        s.open.store(true, Ordering::SeqCst);
        all.map(|h| h.wait_result().expect("ok").turn)
    }

    #[test]
    fn one_goes_first_and_the_others_do_what_it_learned() {
        let [a, b, c] = three();
        assert_eq!(
            [&a, &b, &c].map(poll_go),
            [Some(Go::Send), None, None],
            "in the order of asking"
        );
        a.accepted();
        assert_eq!([&b, &c].map(poll_go), [Some(Go::Send); 2]);

        let [a, b, c] = three();
        a.refused();
        assert_eq!([&b, &c].map(poll_go), [Some(Go::Refused); 2]);
        // One that was let go before can't undo it.
        b.accepted();
        assert_eq!(poll_go(&c), Some(Go::Refused));

        // The first goes away before it sent anything: the next one tries.
        let [a, b, c] = three();
        drop(a);
        assert_eq!([&b, &c].map(poll_go), [Some(Go::Send), None]);
        drop(b);
        assert_eq!(poll_go(&c), Some(Go::Send));
        assert_eq!(poll_go(&Turn::alone()), Some(Go::Send));
    }

    /// Old gear hangs up on a wrong password without a word (PASSWORD_MANAGERS_CODE_R1, S1).
    #[test]
    fn one_that_got_no_answer_passes_nothing_on() {
        let [a, b, c] = three();
        drop(a.sent());
        assert_eq!([&b, &c].map(poll_go), [Some(Go::Unanswered); 2]);
        // An answer that comes later still counts.
        b.sent().accepted();
        assert_eq!(poll_go(&c), Some(Go::Send));
    }

    /// The same finding: while a server takes its time one more tries, never all.
    #[test]
    fn after_the_time_of_the_first_one_more_may_try() {
        let [a, b, c] = three();
        let a = a.sent();
        let late = |t: &Turn| {
            let Some(round) = &t.round else { return };
            let mut st = lock(&round.state);
            st.since = Instant::now().checked_sub(HOLD).expect("a clock");
        };
        b.pass_on();
        assert_eq!([&b, &c].map(poll_go), [None, None], "it still has time");
        late(&b);
        // All of them see that the time is over.
        for t in [&b, &c, &b, &c] {
            t.pass_on();
        }
        assert_eq!([&b, &c].map(poll_go), [Some(Go::Send), None]);
        assert!(c.due() > Instant::now());
        // The first one's server says no at last.
        a.refused();
        assert_eq!(poll_go(&c), Some(Go::Refused));
    }

    #[test]
    fn a_waiter_is_woken_when_its_turn_comes() {
        struct Count(AtomicUsize);
        impl std::task::Wake for Count {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        let [a, b, c] = three();
        let woken = Arc::new(Count(AtomicUsize::new(0)));
        let waker = Waker::from(woken.clone());
        let mut cx = std::task::Context::from_waker(&waker);
        for t in [&b, &c] {
            assert!(std::pin::pin!(t.go()).as_mut().poll(&mut cx).is_pending());
        }
        drop(a);
        assert_eq!(woken.0.load(Ordering::SeqCst), 1, "only the next one");
        b.accepted();
        assert_eq!(woken.0.load(Ordering::SeqCst), 2);
    }
}
