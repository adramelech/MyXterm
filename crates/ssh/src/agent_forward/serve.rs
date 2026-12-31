//! Serves the channels a server opens for the agent: one [`Forwarded`] for a connection, shared by its shells.

use super::rules::{Answer, Kind, Now, Permits, Refusal, Rules, Verdict, Wish};
use super::sign_data::{self, Purpose};
use super::wire::{self, AgentKey, Request};
use crate::broker::Unverified;
use crate::config::AgentSource;
use russh::keys::agent::AgentSessionBinding;
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::oneshot;

/// Channels at a time, and opened in a minute; more are refused.
pub const MAX_CHANNELS: usize = 8;
pub const OPENS_PER_MINUTE: usize = 60;
/// `ssh` binds its connection once for each socket it opens; more on one channel are refused without the agent.
const MAX_BINDS: u8 = 4;
/// A channel on which nothing is asked for so long is closed.
const QUIET: Duration = Duration::from_secs(2 * 60);
/// The rest of a message that has begun.
const MESSAGE_TIME: Duration = Duration::from_secs(10);
/// The agent may ask its own question, or wait for a touch.
const AGENT_TIME: Duration = Duration::from_secs(60);
/// A question nobody answers is a refusal after this.
pub const QUESTION_TIME: Duration = Duration::from_secs(60);
/// A locked password manager opens its window for every list.
const LIST_KEPT: Duration = Duration::from_secs(5);

pub trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}
type Boxed = Box<dyn Stream>;
type Dialing = Pin<Box<dyn Future<Output = Option<Boxed>> + Send>>;

/// Which keys of the agent the server may see and use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Keys {
    /// The key that signed in to this server, and no other.
    SignedIn,
    All,
    /// By fingerprint (`SHA256:…`); a certificate counts as its key. Empty: none.
    Only(Vec<String>),
}

impl Keys {
    /// With `key`, the fingerprint of what signed in. `None`: there was no key.
    pub(crate) fn for_connection(&self, key: Option<&str>) -> Option<Keys> {
        match self {
            Keys::SignedIn => key.map(|k| Keys::Only(vec![k.to_string()])),
            k => Some(k.clone()),
        }
    }
}

/// The server's text is cleaned; it is never more than a claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum What {
    /// Signing in as `user` on the server with this host key, if the data names one.
    SignIn {
        user: Unverified,
        host_key: Option<Vec<u8>>,
    },
    Signature {
        namespace: Unverified,
    },
    /// Data of no known kind. Never signed.
    Unknown,
}

impl What {
    fn of(p: Option<Purpose<'_>>) -> What {
        let text = |b: &[u8]| Unverified::line(&String::from_utf8_lossy(b));
        match p {
            Some(Purpose::SignIn { user, host_key }) => What::SignIn {
                user: text(user),
                host_key: host_key.map(<[u8]>::to_vec),
            },
            Some(Purpose::Signature { namespace }) => What::Signature {
                namespace: text(namespace),
            },
            None => What::Unknown,
        }
    }
}

/// What the card in the pane shows.
#[derive(Debug, Clone)]
pub struct Question {
    pub what: What,
    pub fingerprint: String,
    /// The key's name in the agent, cleaned and bounded.
    pub name: String,
    pub sha1: bool,
    /// Not offered: "Allow for this connection".
    pub prod: bool,
    pub first_contact: bool,
    /// An AI agent works on this host as the same user.
    pub agent_near: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Signed,
    /// The person said no, or nothing.
    Refused,
    NotAsked(Refusal),
    /// The data was of no known kind.
    UnknownData,
    /// The server named a key that it wasn't shown.
    NotListed,
    /// Too many questions were waiting.
    Busy,
    /// The agent itself refused, or didn't answer.
    Agent,
}

/// One line of the connection details. What was signed is never kept.
#[derive(Debug, Clone)]
pub struct Use {
    pub at: SystemTime,
    pub what: What,
    pub fingerprint: Option<String>,
    pub name: String,
    pub outcome: Outcome,
}

/// Said once for a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Said {
    /// Three refused or unanswered questions: off for the rest of the connection.
    TurnedOff,
    /// More channels than [`MAX_CHANNELS`] or [`OPENS_PER_MINUTE`].
    TooMany,
    /// No agent answers on this computer.
    NoAgent,
}

/// The pane's side. Nothing here may wait: the calls come from the connection's tasks.
pub trait Person: Send + Sync + 'static {
    fn now(&self) -> Now;
    /// Shows a card. Dropping the sender is a refusal; when the receiver is dropped the card has to go.
    fn ask(&self, q: Question) -> oneshot::Receiver<Answer>;
    fn used(&self, u: Use);
    fn said(&self, s: Said);
}

/// What a shell asks for when it is opened ([`crate::Connection::open_pty_with`]).
#[derive(Clone)]
pub struct AgentForwarding {
    /// The agent the sign-in uses. [`AgentSource::Disabled`]: nothing is forwarded.
    pub source: AgentSource,
    pub keys: Keys,
    pub rules: Rules,
    /// Somebody opened this connection; not an automatic reconnect.
    pub by_person: bool,
    pub person: Arc<dyn Person>,
}

impl std::fmt::Debug for AgentForwarding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentForwarding")
            .field("source", &self.source)
            .field("keys", &self.keys)
            .field("rules", &self.rules)
            .finish_non_exhaustive()
    }
}

/// What became of [`AgentForwarding`].
#[derive(Clone)]
pub enum AgentOutcome {
    /// The server can open channels to it now, from any shell of the connection.
    On(Arc<Forwarded>),
    /// The server doesn't allow it (`AllowAgentForwarding no`).
    Refused,
    /// The session uses no agent.
    NoAgent,
    /// [`Keys::SignedIn`], and the sign-in used none.
    NoKey,
}

impl std::fmt::Debug for AgentOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            AgentOutcome::On(_) => "On",
            AgentOutcome::Refused => "Refused",
            AgentOutcome::NoAgent => "NoAgent",
            AgentOutcome::NoKey => "NoKey",
        })
    }
}

/// Our own connection, told to the agent before anything else.
struct Binding {
    host_key: Vec<u8>,
    session: Vec<u8>,
    signature: Vec<u8>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// The forwarded agent of one connection.
pub struct Forwarded {
    fwd: AgentForwarding,
    dial: Box<dyn Fn() -> Dialing + Send + Sync>,
    bind: Option<Binding>,
    permits: Mutex<Permits>,
    list: tokio::sync::Mutex<Option<(Instant, Arc<Vec<AgentKey>>)>>,
    /// One card at a time; the others wait here.
    card: tokio::sync::Mutex<()>,
    waiting: AtomicUsize,
    live: AtomicUsize,
    opens: Mutex<VecDeque<Instant>>,
    told_many: AtomicBool,
    told_agent: AtomicBool,
}

/// Counts a channel or a waiting question for as long as it lives.
struct Counted<'a>(&'a AtomicUsize);

impl<'a> Counted<'a> {
    fn below(n: &'a AtomicUsize, max: usize) -> Option<Counted<'a>> {
        n.try_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            (v < max).then_some(v + 1)
        })
        .ok()
        .map(|_| Counted(n))
    }
}

impl Drop for Counted<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Forwarded {
    pub(crate) fn new(fwd: AgentForwarding, binding: Option<&AgentSessionBinding>) -> Forwarded {
        let source = fwd.source.clone();
        let dial = move || -> Dialing {
            let source = source.clone();
            Box::pin(async move {
                let (agent, _) = crate::client::agent_client(&source).await?;
                Some(Box::new(agent.into_inner()) as Boxed)
            })
        };
        let bind = binding.map(|b| Binding {
            host_key: b.host_key().to_vec(),
            session: b.session_id().to_vec(),
            signature: b.signature().to_vec(),
        });
        Forwarded::with(fwd, bind, Box::new(dial))
    }

    fn with(
        fwd: AgentForwarding,
        bind: Option<Binding>,
        dial: Box<dyn Fn() -> Dialing + Send + Sync>,
    ) -> Forwarded {
        let permits = Permits::new(fwd.rules, fwd.by_person, Instant::now());
        Forwarded {
            fwd,
            dial,
            bind,
            permits: Mutex::new(permits),
            list: Default::default(),
            card: Default::default(),
            waiting: AtomicUsize::new(0),
            live: AtomicUsize::new(0),
            opens: Mutex::default(),
            told_many: AtomicBool::new(false),
            told_agent: AtomicBool::new(false),
        }
    }

    /// A person pressed a key in a pane of this connection ([`Permits::typed`]).
    pub fn typed(&self) {
        lock(&self.permits).typed(Instant::now());
    }

    pub fn is_off(&self) -> bool {
        lock(&self.permits).is_off()
    }

    /// The session was marked PROD while it was open ([`Permits::became_prod`]).
    pub fn became_prod(&self) {
        lock(&self.permits).became_prod();
    }

    /// Whether one more channel may be opened now. Called on the connection's own task: no waiting.
    pub(crate) fn admits(&self) -> bool {
        let now = Instant::now();
        let mut opens = lock(&self.opens);
        while opens
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) >= Duration::from_secs(60))
        {
            opens.pop_front();
        }
        let room =
            opens.len() < OPENS_PER_MINUTE && self.live.load(Ordering::Acquire) < MAX_CHANNELS;
        if room {
            opens.push_back(now);
        } else if !self.told_many.swap(true, Ordering::AcqRel) {
            self.fwd.person.said(Said::TooMany);
        }
        room
    }

    /// Answers one channel until it ends. Whatever goes wrong ends this channel only.
    pub(crate) async fn serve(&self, chan: impl Stream) {
        let Some(_live) = Counted::below(&self.live, MAX_CHANNELS) else {
            return;
        };
        let mut c = Channel {
            on: self,
            chan,
            ahead: Vec::new(),
            agent: None,
            bound: false,
            binds: 0,
            seen: None,
        };
        while let Some(message) = c.message().await {
            let Some(answer) = c.answer(&message).await else {
                return;
            };
            if c.chan.write_all(&answer).await.is_err() || c.chan.flush().await.is_err() {
                return;
            }
        }
    }

    fn shows(&self, k: &AgentKey) -> bool {
        match &self.fwd.keys {
            // Turned into its fingerprint before this ([`Keys::for_connection`]).
            Keys::SignedIn => false,
            Keys::All => true,
            Keys::Only(list) => fingerprint(&k.blob).is_some_and(|f| list.contains(&f)),
        }
    }

    fn note_use(&self, what: What, key: Option<&AgentKey>, outcome: Outcome) {
        self.fwd.person.used(Use {
            at: SystemTime::now(),
            what,
            fingerprint: key.and_then(|k| fingerprint(&k.blob)),
            name: key.map(name).unwrap_or_default(),
            outcome,
        });
    }
}

/// `SHA256:…` of a key, or of the key in a certificate, as everywhere in the program.
fn fingerprint(blob: &[u8]) -> Option<String> {
    use russh::keys::ssh_key::{Certificate, HashAlg, PublicKey};
    let data = match PublicKey::from_bytes(blob) {
        Ok(k) => k.key_data().clone(),
        Err(_) => Certificate::from_bytes(blob).ok()?.public_key().clone(),
    };
    Some(data.fingerprint(HashAlg::Sha256).to_string())
}

fn name(k: &AgentKey) -> String {
    crate::keys::display_safe(&String::from_utf8_lossy(&k.comment))
}

struct Channel<'a, S> {
    on: &'a Forwarded,
    chan: S,
    /// Read while a question was up; the beginning of the next message.
    ahead: Vec<u8>,
    /// This channel's own connection to the agent: what the server bound holds for one socket.
    agent: Option<Boxed>,
    /// The server said where it goes on to, so the agent may list other keys here than elsewhere.
    bound: bool,
    /// How many of the server's bindings went to the agent.
    binds: u8,
    seen: Option<(Instant, Arc<Vec<AgentKey>>)>,
}

/// The server closed the channel.
struct Gone;

impl<S: Stream> Channel<'_, S> {
    async fn fill(&mut self, buf: &mut [u8]) -> Option<()> {
        let n = self.ahead.len().min(buf.len());
        buf[..n].copy_from_slice(&self.ahead[..n]);
        self.ahead.drain(..n);
        self.chan.read_exact(&mut buf[n..]).await.ok()?;
        Some(())
    }

    async fn message(&mut self) -> Option<Vec<u8>> {
        let mut len = [0u8; 4];
        // The first byte may take its time; the rest of a message may not.
        tokio::time::timeout(QUIET, self.fill(&mut len[..1]))
            .await
            .ok()??;
        tokio::time::timeout(MESSAGE_TIME, async {
            self.fill(&mut len[1..]).await?;
            let mut body = vec![0u8; wire::message_len(len)?];
            self.fill(&mut body).await?;
            Some(body)
        })
        .await
        .ok()?
    }

    /// The answer, or `None`: the channel ends.
    async fn answer(&mut self, message: &[u8]) -> Option<Vec<u8>> {
        match wire::request(message) {
            Request::Refused => Some(wire::failure()),
            Request::Keys => {
                let at = self.on.fwd.person.now();
                if lock(&self.on.permits).may_list(at).is_err() {
                    return Some(wire::failure());
                }
                let keys = self.keys().await?;
                let on = self.on;
                let shown = keys.iter().filter(|k| on.shows(k));
                Some(wire::keys_answer(shown.map(|k| &k.blob[..])))
            }
            Request::Bind(m) => {
                // It reaches the agent, so what holds for the list holds here: a locked password manager opens its window.
                let at = self.on.fwd.person.now();
                if self.binds >= MAX_BINDS || lock(&self.on.permits).may_list(at).is_err() {
                    return Some(wire::failure());
                }
                self.binds += 1;
                // From now on a list of its own; one it has stays for its five seconds, whatever is bound meanwhile. An
                // agent that doesn't know the binding says so, and the server's `ssh` goes on without it.
                self.bound = true;
                let mut framed = Vec::with_capacity(m.len() + 4);
                wire::put_string(&mut framed, m);
                let answer = self.ask_agent(&framed).await?;
                Some(match answer[..] {
                    [6] => vec![0, 0, 0, 1, 6],
                    _ => wire::failure(),
                })
            }
            Request::Sign { key, data, flags } => match self.sign(key, data, flags).await {
                Ok(Some(signature)) => Some(wire::signature_answer(&signature)),
                Ok(None) => Some(wire::failure()),
                Err(Gone) => None,
            },
        }
    }

    async fn sign(&mut self, key: &[u8], data: &[u8], flags: u32) -> Result<Option<Vec<u8>>, Gone> {
        let on = self.on;
        let person = &on.fwd.person;
        let purpose = sign_data::purpose(key, data);
        let what = What::of(purpose);
        // Before the agent is asked for anything.
        if let Err(why) = lock(&on.permits).may_list(person.now()) {
            on.note_use(what, None, Outcome::NotAsked(why));
            return Ok(None);
        }
        let keys = self.keys().await.ok_or(Gone)?;
        let Some(k) = keys.iter().find(|k| k.blob == key).filter(|k| on.shows(k)) else {
            on.note_use(what, None, Outcome::NotListed);
            return Ok(None);
        };
        let kind = match purpose {
            Some(Purpose::SignIn { .. }) => Kind::SignIn,
            Some(Purpose::Signature { .. }) => Kind::Signature,
            None => {
                on.note_use(what, Some(k), Outcome::UnknownData);
                return Ok(None);
            }
        };
        let wish = Wish {
            key,
            kind,
            sha1: sign_data::is_sha1(key, flags),
        };
        if let Err(no) = self.allowed(wish, &what, k).await? {
            on.note_use(what, Some(k), no);
            return Ok(None);
        }
        let answer = self.ask_agent(&wire::ask_signature(key, data, flags)).await;
        let signature = answer.as_deref().and_then(wire::read_signature);
        let outcome = match signature {
            Some(_) => Outcome::Signed,
            None => Outcome::Agent,
        };
        on.note_use(what, Some(k), outcome);
        if answer.is_none() {
            return Err(Gone);
        }
        Ok(signature)
    }

    /// Whether this one signature is given; asks the person where that is the rule.
    async fn allowed(
        &mut self,
        wish: Wish<'_>,
        what: &What,
        key: &AgentKey,
    ) -> Result<Result<(), Outcome>, Gone> {
        let on = self.on;
        let person = &on.fwd.person;
        let decide = |at: Now| lock(&on.permits).decide(wish, at, Instant::now());
        match decide(person.now()) {
            Verdict::Sign => return Ok(Ok(())),
            Verdict::Refuse(why) => return Ok(Err(Outcome::NotAsked(why))),
            Verdict::Ask => {}
        }
        let Some(_waiting) = Counted::below(&on.waiting, MAX_CHANNELS) else {
            return Ok(Err(Outcome::Busy));
        };
        let _card = self.unless_gone(on.card.lock()).await?;
        // The question before this one may have settled it, or turned everything off.
        let at = person.now();
        match decide(at) {
            Verdict::Sign => return Ok(Ok(())),
            Verdict::Refuse(why) => return Ok(Err(Outcome::NotAsked(why))),
            Verdict::Ask => {}
        }
        let answer = person.ask(Question {
            what: what.clone(),
            fingerprint: fingerprint(&key.blob).unwrap_or_default(),
            name: name(key),
            sha1: wish.sha1,
            prod: lock(&on.permits).is_prod(),
            first_contact: on.fwd.rules.first_contact,
            agent_near: at.agent_near,
        });
        let answer = self
            .unless_gone(tokio::time::timeout(QUESTION_TIME, answer))
            .await?;
        let answer = match answer {
            Ok(a) => a.unwrap_or(Answer::Refuse),
            Err(_) => Answer::TimedOut,
        };
        // The program may have been locked while the card was up.
        if person.now().locked {
            return Ok(Err(Outcome::NotAsked(Refusal::Locked)));
        }
        let (yes, off) = {
            let mut p = lock(&on.permits);
            let was = p.is_off();
            let yes = p.answered(wish, answer, Instant::now());
            (yes, p.is_off() && !was)
        };
        if off {
            person.said(Said::TurnedOff);
        }
        Ok(yes.then_some(()).ok_or(Outcome::Refused))
    }

    /// Waits for `f`, or until the server closes the channel: then nobody needs the answer any more.
    async fn unless_gone<T>(&mut self, f: impl Future<Output = T>) -> Result<T, Gone> {
        let mut f = std::pin::pin!(f);
        loop {
            if !self.ahead.is_empty() {
                // It asks on without having the answer: read no further.
                return Ok(f.await);
            }
            let mut b = [0u8; 1];
            tokio::select! {
                biased;
                t = &mut f => return Ok(t),
                n = self.chan.read(&mut b) => match n {
                    Ok(1) => self.ahead.push(b[0]),
                    _ => return Err(Gone),
                },
            }
        }
    }

    /// The agent's keys, at most [`LIST_KEPT`] old. `None`: no agent answers.
    async fn keys(&mut self) -> Option<Arc<Vec<AgentKey>>> {
        let fresh = |l: &Option<(Instant, Arc<Vec<AgentKey>>)>| {
            l.as_ref()
                .filter(|(t, _)| t.elapsed() < LIST_KEPT)
                .map(|(_, k)| k.clone())
        };
        if let Some(k) = fresh(&self.seen) {
            return Some(k);
        }
        let on = self.on;
        // Held while the agent is asked, so that eight channels at once ask it once.
        let mut shared = match self.bound {
            true => None,
            false => Some(on.list.lock().await),
        };
        if let Some(k) = shared.as_ref().and_then(|l| fresh(l)) {
            return Some(k);
        }
        let answer = self.ask_agent(&wire::ask_keys()).await?;
        // An agent that refuses to list (locked) has no keys for the server.
        let keys = Arc::new(wire::read_keys(&answer).unwrap_or_default());
        let entry = (Instant::now(), keys.clone());
        match &mut shared {
            Some(l) => **l = Some(entry),
            None => self.seen = Some(entry),
        }
        Some(keys)
    }

    /// One question to the agent, on this channel's own connection to it.
    async fn ask_agent(&mut self, framed: &[u8]) -> Option<Vec<u8>> {
        let on = self.on;
        let r = tokio::time::timeout(AGENT_TIME, async {
            if self.agent.is_none() {
                let mut a = (on.dial)().await?;
                if let Some(b) = &on.bind {
                    // Whatever it says: an agent that doesn't know it goes on without.
                    let bind = wire::ask_bind(&b.host_key, &b.session, &b.signature, true);
                    exchange(&mut a, &bind).await?;
                }
                self.agent = Some(a);
            }
            exchange(self.agent.as_mut()?, framed).await
        })
        .await
        .ok()
        .flatten();
        if r.is_none() {
            self.agent = None;
            if !on.told_agent.swap(true, Ordering::AcqRel) {
                on.fwd.person.said(Said::NoAgent);
            }
        }
        r
    }
}

async fn exchange(agent: &mut Boxed, framed: &[u8]) -> Option<Vec<u8>> {
    agent.write_all(framed).await.ok()?;
    agent.flush().await.ok()?;
    let mut len = [0u8; 4];
    agent.read_exact(&mut len).await.ok()?;
    let mut body = vec![0u8; wire::message_len(len)?];
    agent.read_exact(&mut body).await.ok()?;
    Some(body)
}

#[cfg(test)]
mod tests {
    use super::super::rules::Mode;
    use super::*;
    use tokio::io::DuplexStream;

    fn blob(n: u8) -> Vec<u8> {
        let mut b = Vec::new();
        wire::put_string(&mut b, b"ssh-ed25519");
        wire::put_string(&mut b, &[n; 32]);
        b
    }

    fn login(key: &[u8]) -> Vec<u8> {
        let mut d = Vec::new();
        wire::put_string(&mut d, &[7; 32]);
        d.push(50);
        for s in [&b"root"[..], b"ssh-connection", b"publickey"] {
            wire::put_string(&mut d, s);
        }
        d.push(1);
        wire::put_string(&mut d, b"ssh-ed25519");
        wire::put_string(&mut d, key);
        d
    }

    /// An agent with two keys that writes down the kind of every message it gets.
    #[derive(Clone, Default)]
    struct Agent {
        got: Arc<Mutex<Vec<u8>>>,
        dials: Arc<AtomicUsize>,
        dead: Arc<AtomicBool>,
    }

    impl Agent {
        fn dial(&self) -> Box<dyn Fn() -> Dialing + Send + Sync> {
            let me = self.clone();
            Box::new(move || {
                let me = me.clone();
                Box::pin(async move {
                    me.dials.fetch_add(1, Ordering::SeqCst);
                    if me.dead.load(Ordering::SeqCst) {
                        return None;
                    }
                    let (ours, mut its) = tokio::io::duplex(1 << 20);
                    tokio::spawn(async move {
                        loop {
                            let mut len = [0; 4];
                            if its.read_exact(&mut len).await.is_err() {
                                return;
                            }
                            let mut m = vec![0; u32::from_be_bytes(len) as usize];
                            its.read_exact(&mut m).await.unwrap();
                            lock(&me.got).push(m[0]);
                            let answer = match m[0] {
                                11 => {
                                    let mut b = vec![12, 0, 0, 0, 2];
                                    for n in [1, 2] {
                                        wire::put_string(&mut b, &blob(n));
                                        wire::put_string(&mut b, b"me@my-laptop");
                                    }
                                    let mut f = Vec::new();
                                    wire::put_string(&mut f, &b);
                                    f
                                }
                                13 => wire::signature_answer(b"signed"),
                                _ => wire::failure(),
                            };
                            its.write_all(&answer).await.unwrap();
                        }
                    });
                    Some(Box::new(ours) as Boxed)
                })
            })
        }

        fn got(&self) -> Vec<u8> {
            std::mem::take(&mut *lock(&self.got))
        }
    }

    #[derive(Default)]
    struct Someone {
        answers: Mutex<VecDeque<Option<Answer>>>,
        asked: Mutex<Vec<Question>>,
        /// Cards nobody answers yet.
        open: Mutex<Vec<oneshot::Sender<Answer>>>,
        uses: Mutex<Vec<Outcome>>,
        said: Mutex<Vec<Said>>,
        locked: AtomicBool,
    }

    impl Person for Someone {
        fn now(&self) -> Now {
            Now {
                locked: self.locked.load(Ordering::SeqCst),
                ..Now::default()
            }
        }
        fn ask(&self, q: Question) -> oneshot::Receiver<Answer> {
            let (tx, rx) = oneshot::channel();
            lock(&self.asked).push(q);
            match lock(&self.answers).pop_front() {
                Some(Some(a)) => tx.send(a).unwrap(),
                Some(None) => drop(tx),
                None => lock(&self.open).push(tx),
            }
            rx
        }
        fn used(&self, u: Use) {
            lock(&self.uses).push(u.outcome);
        }
        fn said(&self, s: Said) {
            lock(&self.said).push(s);
        }
    }

    struct Setup {
        agent: Agent,
        person: Arc<Someone>,
        fwd: Arc<Forwarded>,
    }

    fn setup(mode: Mode, keys: Keys, answers: &[Option<Answer>]) -> Setup {
        let person = Arc::new(Someone::default());
        lock(&person.answers).extend(answers);
        let agent = Agent::default();
        let fwd = AgentForwarding {
            source: AgentSource::Disabled,
            keys,
            rules: Rules {
                mode,
                ..Rules::default()
            },
            by_person: true,
            person: person.clone(),
        };
        let bind = Binding {
            host_key: b"host".to_vec(),
            session: b"session".to_vec(),
            signature: b"signature".to_vec(),
        };
        let fwd = Arc::new(Forwarded::with(fwd, Some(bind), agent.dial()));
        Setup { agent, person, fwd }
    }

    impl Setup {
        fn channel(&self) -> DuplexStream {
            let (server, ours) = tokio::io::duplex(1 << 20);
            let f = self.fwd.clone();
            tokio::spawn(async move { f.serve(ours).await });
            server
        }
    }

    async fn ask(c: &mut DuplexStream, framed: &[u8]) -> Option<Vec<u8>> {
        c.write_all(framed).await.ok()?;
        read(c).await
    }

    async fn read(c: &mut DuplexStream) -> Option<Vec<u8>> {
        let mut len = [0; 4];
        c.read_exact(&mut len).await.ok()?;
        let mut b = vec![0; u32::from_be_bytes(len) as usize];
        c.read_exact(&mut b).await.ok()?;
        Some(b)
    }

    fn sign(n: u8) -> Vec<u8> {
        wire::ask_signature(&blob(n), &login(&blob(n)), 0)
    }

    fn bind() -> Vec<u8> {
        wire::ask_bind(b"next host", b"its session", b"its signature", false)
    }

    const NO: &[u8] = &[5];

    #[tokio::test]
    async fn the_list_and_a_signature_reach_the_agent_and_nothing_else() {
        let s = setup(Mode::On, Keys::All, &[]);
        let mut c = s.channel();
        // Add, remove, remove all, lock, unlock, smart cards, an extension, an empty kind.
        for kind in [17u8, 18, 19, 22, 23, 20, 21, 25, 27, 0, 200] {
            let a = ask(&mut c, &[0, 0, 0, 5, kind, 0, 0, 0, 0]).await;
            assert_eq!(a.as_deref(), Some(NO), "{kind}");
        }
        assert_eq!(s.agent.dials.load(Ordering::SeqCst), 0, "not even asked");
        let list = ask(&mut c, &wire::ask_keys()).await.unwrap();
        let keys = wire::read_keys(&list).unwrap();
        assert_eq!(keys.len(), 2);
        assert!(keys.iter().all(|k| k.comment.is_empty()), "no names");
        let a = ask(&mut c, &sign(1)).await.unwrap();
        assert_eq!(wire::read_signature(&a).as_deref(), Some(&b"signed"[..]));
        // Our binding first.
        assert_eq!(s.agent.got(), [27, 11, 13]);
        assert_eq!(*lock(&s.person.uses), [Outcome::Signed]);
        assert!(lock(&s.person.asked).is_empty(), "On");
    }

    #[tokio::test]
    async fn a_key_that_wasnt_chosen_is_neither_listed_nor_used() {
        let only = fingerprint(&blob(2)).unwrap();
        let s = setup(Mode::On, Keys::Only(vec![only]), &[]);
        let mut c = s.channel();
        let list = ask(&mut c, &wire::ask_keys()).await.unwrap();
        let keys = wire::read_keys(&list).unwrap();
        assert_eq!(keys.iter().map(|k| &k.blob).collect::<Vec<_>>(), [&blob(2)]);
        assert_eq!(ask(&mut c, &sign(1)).await.as_deref(), Some(NO));
        assert_eq!(ask(&mut c, &sign(9)).await.as_deref(), Some(NO));
        assert_ne!(ask(&mut c, &sign(2)).await.as_deref(), Some(NO));
        assert_eq!(s.agent.got(), [27, 11, 13]);
        assert_eq!(
            *lock(&s.person.uses),
            [Outcome::NotListed, Outcome::NotListed, Outcome::Signed]
        );
    }

    #[tokio::test]
    async fn unknown_data_is_refused_also_with_on() {
        let s = setup(Mode::On, Keys::All, &[]);
        let mut c = s.channel();
        let other = login(&blob(2));
        for data in [&b"sign this certificate"[..], b"", &other] {
            let a = ask(&mut c, &wire::ask_signature(&blob(1), data, 0)).await;
            assert_eq!(a.as_deref(), Some(NO));
        }
        assert!(!s.agent.got().contains(&13));
        assert_eq!(*lock(&s.person.uses), [Outcome::UnknownData; 3]);
    }

    #[tokio::test]
    async fn the_card_says_what_for_and_its_answer_counts() {
        let s = setup(
            Mode::Ask,
            Keys::All,
            &[Some(Answer::Once), Some(Answer::Refuse), None],
        );
        let mut c = s.channel();
        assert_ne!(ask(&mut c, &sign(1)).await.as_deref(), Some(NO));
        assert_eq!(ask(&mut c, &sign(1)).await.as_deref(), Some(NO));
        assert_eq!(ask(&mut c, &sign(1)).await.as_deref(), Some(NO));
        let q = lock(&s.person.asked)[0].clone();
        assert!(
            matches!(&q.what, What::SignIn { user, host_key: None } if user.as_str() == "root")
        );
        assert_eq!(q.name, "me@my-laptop");
        assert!(q.fingerprint.starts_with("SHA256:"));
        assert_eq!(
            *lock(&s.person.uses),
            [Outcome::Signed, Outcome::Refused, Outcome::Refused]
        );
        assert_eq!(s.agent.got(), [27, 11, 13], "only what was allowed");
    }

    /// `git fetch` with submodules: eight at once, one card, one list.
    #[tokio::test]
    async fn one_card_at_a_time_and_its_answer_settles_the_others() {
        let s = setup(Mode::Ask, Keys::All, &[]);
        let tasks: Vec<_> = (0..MAX_CHANNELS)
            .map(|_| {
                let mut c = s.channel();
                tokio::spawn(async move { ask(&mut c, &sign(1)).await })
            })
            .collect();
        let tx = loop {
            if let Some(tx) = lock(&s.person.open).pop() {
                break tx;
            }
            tokio::task::yield_now().await;
        };
        for _ in 0..200 {
            tokio::task::yield_now().await;
        }
        assert_eq!(lock(&s.person.asked).len(), 1);
        tx.send(Answer::TenMinutes).unwrap();
        for t in tasks {
            assert_ne!(t.await.unwrap().as_deref(), Some(NO));
        }
        assert_eq!(lock(&s.person.asked).len(), 1);
        assert_eq!(s.agent.got().iter().filter(|k| **k == 11).count(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn nobody_answers_and_after_three_times_it_is_off() {
        let s = setup(Mode::Ask, Keys::All, &[]);
        let mut c = s.channel();
        for n in 1..=3 {
            assert_eq!(ask(&mut c, &sign(1)).await.as_deref(), Some(NO));
            assert_eq!(s.fwd.is_off(), n == 3, "{n}");
        }
        assert_eq!(*lock(&s.person.said), [Said::TurnedOff]);
        assert_eq!(ask(&mut c, &sign(1)).await.as_deref(), Some(NO));
        assert_eq!(ask(&mut c, &wire::ask_keys()).await.as_deref(), Some(NO));
        s.agent.got();
        assert_eq!(ask(&mut c, &bind()).await.as_deref(), Some(NO));
        assert_eq!(s.agent.got(), [], "off is off for a binding, too");
        assert_eq!(lock(&s.person.asked).len(), 3, "no fourth card");
    }

    #[tokio::test]
    async fn a_card_goes_when_the_server_gives_up() {
        let s = setup(Mode::Ask, Keys::All, &[]);
        let mut c = s.channel();
        c.write_all(&sign(1)).await.unwrap();
        let mut tx = loop {
            if let Some(tx) = lock(&s.person.open).pop() {
                break tx;
            }
            tokio::task::yield_now().await;
        };
        drop(c);
        tx.closed().await;
        assert!(!s.fwd.is_off());
    }

    #[tokio::test]
    async fn a_locked_app_answers_nothing() {
        let s = setup(Mode::On, Keys::All, &[]);
        s.person.locked.store(true, Ordering::SeqCst);
        let mut c = s.channel();
        assert_eq!(ask(&mut c, &wire::ask_keys()).await.as_deref(), Some(NO));
        assert_eq!(ask(&mut c, &sign(1)).await.as_deref(), Some(NO));
        assert_eq!(ask(&mut c, &bind()).await.as_deref(), Some(NO));
        assert_eq!(s.agent.dials.load(Ordering::SeqCst), 0);
        // Locked while the card is up: a yes doesn't count.
        let s = setup(Mode::Ask, Keys::All, &[]);
        let mut c = s.channel();
        c.write_all(&sign(1)).await.unwrap();
        let tx = loop {
            if let Some(tx) = lock(&s.person.open).pop() {
                break tx;
            }
            tokio::task::yield_now().await;
        };
        s.person.locked.store(true, Ordering::SeqCst);
        tx.send(Answer::Connection).unwrap();
        assert_eq!(read(&mut c).await.as_deref(), Some(NO));
        assert!(!s.agent.got().contains(&13));
    }

    #[tokio::test(start_paused = true)]
    async fn broken_messages_end_the_channel() {
        let s = setup(Mode::On, Keys::All, &[]);
        for bad in [&[0u8, 0, 0, 0][..], &[255, 255, 255, 255], &[0, 4, 0, 1]] {
            let mut c = s.channel();
            assert_eq!(ask(&mut c, bad).await, None, "{bad:?}");
        }
        // Cut short, and not a word at all.
        for (part, limit) in [(&[0u8, 0, 0, 9, 11][..], MESSAGE_TIME), (&[], QUIET)] {
            let mut c = s.channel();
            let begun = tokio::time::Instant::now();
            assert_eq!(ask(&mut c, part).await, None);
            let took = begun.elapsed();
            assert!(took >= limit && took < limit * 2, "{took:?}");
        }
    }

    #[tokio::test]
    async fn too_many_channels_are_refused_and_said_once() {
        let s = setup(Mode::On, Keys::All, &[]);
        let mut open = Vec::new();
        for _ in 0..MAX_CHANNELS {
            assert!(s.fwd.admits());
            let mut c = s.channel();
            ask(&mut c, &wire::ask_keys()).await.unwrap();
            open.push(c);
        }
        assert!(!s.fwd.admits() && !s.fwd.admits());
        open.clear();
        while s.fwd.live.load(Ordering::SeqCst) > 0 {
            tokio::task::yield_now().await;
        }
        let more = (0..OPENS_PER_MINUTE).filter(|_| s.fwd.admits()).count();
        assert_eq!(more, OPENS_PER_MINUTE - MAX_CHANNELS);
        assert_eq!(*lock(&s.person.said), [Said::TooMany]);
    }

    #[tokio::test]
    async fn without_an_agent_the_channel_ends_and_it_is_said_once() {
        let s = setup(Mode::On, Keys::All, &[]);
        s.agent.dead.store(true, Ordering::SeqCst);
        for _ in 0..2 {
            let mut c = s.channel();
            assert_eq!(ask(&mut c, &wire::ask_keys()).await, None);
        }
        assert_eq!(*lock(&s.person.said), [Said::NoAgent]);
    }

    /// The server's own `ssh` binds the next hop: it goes to the agent, on this channel's connection only.
    #[tokio::test]
    async fn a_servers_binding_is_passed_on() {
        let s = setup(Mode::On, Keys::All, &[]);
        let mut c = s.channel();
        assert_eq!(
            ask(&mut c, &bind()).await.as_deref(),
            Some(NO),
            "as the agent says"
        );
        ask(&mut c, &wire::ask_keys()).await.unwrap();
        ask(&mut c, &wire::ask_keys()).await.unwrap();
        assert_eq!(s.agent.got(), [27, 27, 11], "its own list, kept a while");
        let mut d = s.channel();
        ask(&mut d, &wire::ask_keys()).await.unwrap();
        assert_eq!(s.agent.got(), [27, 11]);
    }

    /// The agent sees one list in five seconds, however often the server asks.
    #[tokio::test]
    async fn a_flood_of_lists_reaches_the_agent_once() {
        let s = setup(Mode::On, Keys::All, &[]);
        let mut c = s.channel();
        for _ in 0..2_000 {
            ask(&mut c, &wire::ask_keys()).await.unwrap();
        }
        assert_eq!(s.agent.got().iter().filter(|k| **k == 11).count(), 1);
    }

    /// AGENT_FORWARDING_R2, MUST 1: a binding before each list is no way around the five seconds.
    #[tokio::test]
    async fn a_flood_of_bindings_and_lists_reaches_the_agent_a_few_times() {
        let s = setup(Mode::On, Keys::All, &[]);
        let mut c = s.channel();
        for _ in 0..2_000 {
            assert_eq!(ask(&mut c, &bind()).await.as_deref(), Some(NO));
            ask(&mut c, &wire::ask_keys()).await.unwrap();
        }
        let got = s.agent.got();
        assert_eq!(got.iter().filter(|k| **k == 11).count(), 1);
        // Our own binding, and the server's first ones.
        let binds = got.iter().filter(|k| **k == 27).count();
        assert_eq!(binds, 1 + usize::from(MAX_BINDS));
    }

    /// After an automatic reconnect that nobody has typed in, nothing of the server reaches the agent.
    #[tokio::test]
    async fn nobody_here_means_no_binding_either() {
        let s = setup(Mode::On, Keys::All, &[]);
        *lock(&s.fwd.permits) = Permits::new(s.fwd.fwd.rules, false, Instant::now());
        let mut c = s.channel();
        assert_eq!(ask(&mut c, &bind()).await.as_deref(), Some(NO));
        assert_eq!(s.agent.dials.load(Ordering::SeqCst), 0);
        s.fwd.typed();
        ask(&mut c, &bind()).await.unwrap();
        assert_eq!(s.agent.got(), [27, 27]);
    }
}
