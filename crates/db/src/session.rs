//! The connection of one tab as a task: takes one wish at a time, tells what happened, and ends by itself when nobody
//! listens any more. Nothing here connects again.

use crate::fail::Fail;
use crate::first;
use crate::pg::{CancelKey, Client, End, Identity, Limits, Login, Page, SignIn, cancel};
use crate::tls::Tls;
use crate::tree::{self, Branch, Leaves};
use crate::wire::{Heard, Stream};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, sleep_until, timeout};
use zeroize::Zeroizing;

type Opening = Pin<Box<dyn Future<Output = std::io::Result<Box<dyn Stream>>> + Send>>;
/// Opens a stream to the database, each time through the same SSH connection. Called once for the session and once for
/// each cancel.
pub type Opener = Arc<dyn Fn() -> Opening + Send + Sync>;

pub struct Setup {
    pub open: Opener,
    pub tls: Option<Tls>,
    pub user: String,
    pub database: String,
    pub password: Option<Zeroizing<String>>,
    pub limits: Limits,
    /// The number of the server that this connection was saved with.
    pub expected: Option<String>,
}

#[derive(Clone)]
pub struct Welcome {
    pub identity: Identity,
    pub version: String,
    pub sign_in: SignIn,
    /// The server's certificate, if there is TLS.
    pub certificate: Option<Vec<u8>>,
    /// See [`Client::powers`].
    pub powers: Vec<String>,
}

pub enum Event {
    SignedIn(Box<Welcome>),
    /// It isn't the server that this connection was saved with. The connection is closed; a person decides.
    OtherServer(Box<Welcome>),
    Page {
        run: u64,
        page: Box<Page>,
    },
    Failed {
        run: u64,
        why: Fail,
    },
    /// The open result was closed after its time; there is no next page.
    Released {
        run: u64,
    },
    Tree {
        branch: Branch,
        leaves: Result<Leaves, Fail>,
    },
    /// The wish to stop is with the server, or couldn't be sent.
    CancelSent {
        run: u64,
        sent: bool,
    },
    /// The end; nothing comes after it. `running`: the statement whose end nobody knows, the server may still run it.
    Ended {
        why: Option<Fail>,
        running: Option<u64>,
    },
}

enum Wish {
    Run {
        run: u64,
        sql: String,
        explain: bool,
    },
    More {
        run: u64,
    },
    Tree(Branch),
}

/// The tab's end. Dropping it ends the connection.
pub struct Session {
    wishes: mpsc::Sender<Wish>,
    /// The run that shall stop; 0: none. Kept, so that a press isn't lost while the task is busy with something else.
    stop: watch::Sender<u64>,
}

impl Session {
    /// Runs `sql`, or shows its plan. `run` is above 0 and never the same twice. `false`: something else is still
    /// waiting.
    pub fn run(&self, run: u64, sql: String, explain: bool) -> bool {
        self.wishes
            .try_send(Wish::Run { run, sql, explain })
            .is_ok()
    }
    pub fn more(&self, run: u64) -> bool {
        // A press that came too late for the page before isn't meant for this one.
        self.stop.send_replace(0);
        self.wishes.try_send(Wish::More { run }).is_ok()
    }
    pub fn tree(&self, branch: Branch) -> bool {
        self.wishes.try_send(Wish::Tree(branch)).is_ok()
    }
    /// Stops `run`: by asking the server, or by not sending it.
    pub fn cancel(&self, run: u64) {
        self.stop.send_replace(run);
    }
}

/// How long the sign-in may take, and how long a server may take to stop a statement.
const SIGN_IN: Duration = Duration::from_secs(20);
const STOPPING: Duration = Duration::from_secs(10);
/// The wish to stop goes another way than the statement and can be there first; then it does nothing. So it is sent
/// again.
const AGAIN: Duration = Duration::from_secs(2);

/// However slowly an answer comes, this is the end of it. From 17 on the server itself ends the transaction before.
const LONGEST: Duration = Duration::from_secs(600);

/// The session and the task that drives it; spawn the task where the SSH connection lives.
pub fn session(
    setup: Setup,
) -> (
    Session,
    mpsc::Receiver<Event>,
    impl Future<Output = ()> + Send,
) {
    let (wishes, rx) = mpsc::channel(64);
    // The task waits when the tab doesn't take its events: memory has an end.
    let (tx, events) = mpsc::channel(8);
    let (stop, stopped) = watch::channel(0);
    let task = drive(setup, rx, tx, stopped);
    (Session { wishes, stop }, events, task)
}

async fn drive(
    setup: Setup,
    mut wishes: mpsc::Receiver<Wish>,
    events: mpsc::Sender<Event>,
    mut stop: watch::Receiver<u64>,
) {
    let limits = setup.limits;
    let signing = async {
        let stream = (setup.open)().await?;
        let login = Login {
            user: &setup.user,
            database: &setup.database,
            password: setup.password.as_ref(),
        };
        Client::connect(stream, setup.tls.as_ref(), &login, &limits).await
    };
    let done = tokio::select! {
        r = timeout(SIGN_IN, signing) => r.unwrap_or(Err(Fail::Timeout)),
        // The tab was closed: nothing sends wishes before the sign-in.
        _ = events.closed() => return,
    };
    let mut c = match done {
        Ok(c) => c,
        Err(why) => {
            let why = Some(why);
            let _ = events.send(Event::Ended { why, running: None }).await;
            return;
        }
    };
    // Not needed again: another connection asks again.
    let Setup {
        open,
        tls,
        password,
        expected,
        ..
    } = setup;
    drop(password);
    let hello = Box::new(Welcome {
        identity: c.identity.clone(),
        version: c.version.clone(),
        sign_in: c.sign_in,
        certificate: c.certificate.clone(),
        powers: c.powers.clone(),
    });
    // Neither does one pass whose number can't be read any more.
    let other = expected.is_some() && expected != hello.identity.system;
    if other {
        c.close().await;
        let _ = events.send(Event::OtherServer(hello)).await;
        return;
    }
    // A cancel meets the very certificate of this connection.
    let tls = tls.map(|t| Tls {
        pin: (c.certificate.as_deref())
            .map(|d| myxterm_tlstrust::CertPin(myxterm_tlstrust::sha256_fingerprint(d)))
            .or(t.pin),
        ..t
    });
    let stopper = c.cancel.clone().map(|key| Stopper { open, tls, key });
    if events.send(Event::SignedIn(hello)).await.is_err() {
        return c.close().await;
    }
    let heard = c.heard();
    // The result that is open on the server, and until when.
    let mut held: Option<(u64, Instant)> = None;
    let why = loop {
        let release = async {
            match held {
                Some((_, at)) => sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        let wish = tokio::select! {
            biased;
            w = wishes.recv() => w,
            _ = events.closed() => None,
            _ = release => {
                if let Some((run, _)) = held.take() {
                    match timeout(STOPPING, c.release()).await {
                        Ok(Ok(())) => {}
                        Ok(Err(e)) => break Some((e, None)),
                        Err(_) => break Some((Fail::Timeout, None)),
                    }
                    if events.send(Event::Released { run }).await.is_err() {
                        break None;
                    }
                }
                continue;
            }
            e = c.idle() => break Some((e, None)),
        };
        let Some(wish) = wish else { break None };
        let event = match wish {
            Wish::Tree(branch) => {
                // It needs the only connection: an open result ends.
                if let Some((run, _)) = held.take()
                    && events.send(Event::Released { run }).await.is_err()
                {
                    break None;
                }
                let work = tree::read(&mut c, &branch, &limits);
                let leaves = match watched(
                    work, &limits, &heard, &stopper, &mut stop, &events, None,
                )
                .await
                {
                    Ok(l) => l,
                    Err(gone) => break gone.map(|e| (e, None)),
                };
                Event::Tree { branch, leaves }
            }
            Wish::Run { run, sql, explain } => {
                if let Some((run, _)) = held.take()
                    && events.send(Event::Released { run }).await.is_err()
                {
                    break None;
                }
                let sql = match explain {
                    true => first::explain(&sql),
                    false => Ok(sql),
                };
                let until = None;
                let work = async { c.run(&sql.map_err(Fail::Refused)?, &limits).await };
                match watched(
                    work,
                    &limits,
                    &heard,
                    &stopper,
                    &mut stop,
                    &events,
                    Some(run),
                )
                .await
                {
                    Ok(r) => told(run, r, &mut held, until, limits.hold),
                    Err(gone) => break gone.map(|e| (e, Some(run))),
                }
            }
            Wish::More { run } => {
                let open = held.take().filter(|(r, _)| *r == run);
                let until = open.map(|(_, at)| at);
                let work = async {
                    match open {
                        Some(_) => c.more(&limits).await,
                        None => Err(Fail::NotNow),
                    }
                };
                match watched(
                    work,
                    &limits,
                    &heard,
                    &stopper,
                    &mut stop,
                    &events,
                    Some(run),
                )
                .await
                {
                    Ok(r) => told(run, r, &mut held, until, limits.hold),
                    Err(gone) => break gone.map(|e| (e, Some(run))),
                }
            }
        };
        if c.is_dead() {
            break Some(match event {
                // It ran to its end, and more than that.
                Event::Failed {
                    why: why @ Fail::Escaped,
                    ..
                } => (why, None),
                Event::Failed { run, why } => (why, Some(run)),
                Event::Tree {
                    leaves: Err(why), ..
                } => (why, None),
                _ => (Fail::Lost(std::io::ErrorKind::NotConnected), None),
            });
        }
        if events.send(event).await.is_err() {
            break None;
        }
    };
    c.close().await;
    let (why, running) = match why {
        Some((why, running)) => (Some(why), running),
        None => (None, None),
    };
    let _ = events.send(Event::Ended { why, running }).await;
}

/// The page, and when its result is closed: the time runs from the first page (`until`: when it did), however often
/// there is a next one.
fn told(
    run: u64,
    r: Result<Page, Fail>,
    held: &mut Option<(u64, Instant)>,
    until: Option<Instant>,
    hold: Duration,
) -> Event {
    match r {
        Ok(page) => {
            if page.end == End::More {
                *held = Some((run, until.unwrap_or_else(|| Instant::now() + hold)));
            }
            let page = Box::new(page);
            Event::Page { run, page }
        }
        Err(why) => Event::Failed { run, why },
    }
}

struct Stopper {
    open: Opener,
    tls: Option<Tls>,
    key: CancelKey,
}

/// Lets `work` run, passes a wish to stop on to the server, and gives up on a server that says nothing for longer than a
/// statement may take. A page that comes slowly isn't silence. `Err`: the connection is of no use any more; `None` when
/// the tab is gone.
async fn watched<T>(
    work: impl Future<Output = Result<T, Fail>>,
    limits: &Limits,
    heard: &Heard,
    stopper: &Option<Stopper>,
    stop: &mut watch::Receiver<u64>,
    events: &mpsc::Sender<Event>,
    run: Option<u64>,
) -> Result<Result<T, Fail>, Option<Fail>> {
    let shall_stop = |stop: &watch::Receiver<u64>| run.is_some_and(|r| *stop.borrow() == r);
    if shall_stop(stop) {
        return Ok(Err(Fail::Stopped));
    }
    tokio::pin!(work);
    let quiet = limits.statement + STOPPING;
    let end = Instant::now() + LONGEST;
    let mut last = Instant::now() + quiet;
    // When the server is asked (again).
    let mut ask: Option<Instant> = None;
    let mut told = false;
    loop {
        let due = async {
            match ask {
                Some(at) => sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            r = &mut work => return Ok(r),
            _ = events.closed() => {
                // The tab is closed: the statement has nobody to work for.
                if let (Some(s), None) = (stopper, ask) {
                    let _ = timeout(Duration::from_secs(5), s.send()).await;
                }
                return Err(None);
            }
            _ = sleep_until(last) => {
                let again = (heard.at() + quiet).min(end);
                // Who was asked to stop gets no more time.
                if ask.is_some() || again <= Instant::now() {
                    return Err(Some(Fail::Timeout));
                }
                last = again;
            }
            r = stop.changed(), if ask.is_none() => match r {
                Ok(()) if shall_stop(stop) => {
                    ask = Some(Instant::now());
                    last = last.min(Instant::now() + STOPPING);
                }
                Ok(()) => {}
                // The tab is gone; `events` says so, too.
                Err(_) => return Err(None),
            },
            _ = due => {
                let send = async {
                    match stopper {
                        Some(s) => timeout(Duration::from_secs(5), s.send()).await == Ok(true),
                        None => false,
                    }
                };
                tokio::pin!(send);
                // The answer to the statement may come first. The wish that is on its way ends before anything else is
                // sent: it must not stop the next statement.
                let sent = tokio::select! {
                    s = &mut send => s,
                    r = &mut work => {
                        let _ = timeout(Duration::from_secs(1), send).await;
                        return Ok(r);
                    }
                };
                ask = Some(Instant::now() + AGAIN);
                if let Some(run) = run
                    && !std::mem::replace(&mut told, true)
                    && events.send(Event::CancelSent { run, sent }).await.is_err()
                {
                    return Err(None);
                }
            }
        }
    }
}

impl Stopper {
    async fn send(&self) -> bool {
        match (self.open)().await {
            Ok(s) => cancel(s, self.tls.as_ref(), &self.key).await.is_ok(),
            Err(_) => false,
        }
    }
}
