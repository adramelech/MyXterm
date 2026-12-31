//! The pane's side of a forwarded agent (SSH-017, issue #521): what a session wishes, the card that asks, the plate's
//! numbers and the list of uses. One [`AgentUse`] for a connection, shared by every tab on it.

use crate::broker::{NoteLevel, UiBroker};
use myxterm_ssh::agent_forward::rules::{Answer, Mode, Now};
use myxterm_ssh::agent_forward::serve::{
    Forwarded, Keys, Outcome, Person, Question, Said, Use, What,
};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use tokio::sync::oneshot;

/// Uses kept for the connection details, and as many refused ones: a flood of these pushes no real use out.
const KEPT: usize = 50;
/// Names of one server shown on a card.
const NAMES: usize = 3;

/// The session's switch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentWish {
    pub mode: Mode,
    pub keys: Keys,
    pub prod: bool,
}

/// Where a sign-in from the server goes, as far as this computer knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Toward {
    /// The names your known_hosts has for the key. `more`: some lines are hashed and can't be read.
    Known { names: Vec<String>, more: bool },
    /// A server whose key you have never confirmed; its fingerprint.
    Unknown(String),
    /// The request doesn't say (an older `ssh`, or no sign-in).
    NotSaid,
}

/// The question in the pane. Dropping it is a refusal.
#[derive(Debug)]
pub struct AgentCard {
    pub question: Question,
    pub toward: Toward,
    reply: oneshot::Sender<Answer>,
}

impl AgentCard {
    pub fn answer(self, a: Answer) {
        let _ = self.reply.send(a);
    }

    /// UI tests only: a card as the engine would send it, and where its answer goes.
    #[cfg(feature = "test-cards")]
    pub fn for_test(question: Question, toward: Toward) -> (AgentCard, oneshot::Receiver<Answer>) {
        let (reply, rx) = oneshot::channel();
        let card = AgentCard {
            question,
            toward,
            reply,
        };
        (card, rx)
    }

    /// Whether somebody still waits for the answer.
    pub fn is_live(&self) -> bool {
        !self.reply.is_closed()
    }
}

/// What the plate and the connection details show.
#[derive(Debug, Clone, Default)]
pub struct AgentState {
    pub on: bool,
    /// Turned off for the rest of the connection after three refusals.
    pub off: bool,
    pub signed: u32,
    /// The newest first.
    pub uses: Vec<Used>,
    pub refused: Vec<Used>,
}

/// One line of the connection details.
#[derive(Debug, Clone)]
pub struct Used {
    pub what: Use,
    pub toward: Toward,
}

/// A pane's place at its connection's agent.
#[derive(Clone)]
pub struct AgentSeat {
    of: Arc<AgentUse>,
    pane: Weak<UiBroker>,
}

impl std::fmt::Debug for AgentSeat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AgentSeat")
    }
}

impl AgentSeat {
    pub fn state(&self) -> AgentState {
        self.of.state()
    }

    /// The pane has the keyboard: the next question comes here.
    pub fn focused(&self) {
        self.of.focused(&self.pane);
    }

    /// See [`AgentUse::typed`].
    pub fn typed(&self) {
        self.of.typed();
    }

    /// See [`AgentUse::became_prod`].
    pub fn became_prod(&self) {
        self.of.became_prod();
    }
}

#[derive(Default)]
struct Inner {
    /// The tabs of the connection, the one that had the keyboard last at the end.
    panes: Vec<Weak<UiBroker>>,
    forwarded: Weak<Forwarded>,
    uses: VecDeque<Used>,
    refused: VecDeque<Used>,
    signed: u32,
}

/// One for each connection, also when nothing is forwarded: then it is empty.
pub struct AgentUse {
    me: Weak<AgentUse>,
    user: String,
    host: String,
    known_hosts: Vec<PathBuf>,
    inner: Mutex<Inner>,
}

impl std::fmt::Debug for AgentUse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AgentUse")
    }
}

impl AgentUse {
    pub(crate) fn new(user: &str, host: &str, known_hosts: Vec<PathBuf>) -> Arc<AgentUse> {
        Arc::new_cyclic(|me| AgentUse {
            me: me.clone(),
            user: user.to_string(),
            host: host.to_ascii_lowercase(),
            known_hosts,
            inner: Mutex::default(),
        })
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn join(&self, pane: &Arc<UiBroker>) {
        {
            let mut i = self.inner();
            i.panes.retain(|p| p.strong_count() > 0);
            i.panes.push(Arc::downgrade(pane));
        }
        self.tell(pane);
    }

    pub(crate) fn is_on(&self, forwarded: &Arc<Forwarded>) {
        self.inner().forwarded = Arc::downgrade(forwarded);
        self.changed();
    }

    fn focused(&self, pane: &Weak<UiBroker>) {
        let mut i = self.inner();
        if let Some(at) = i.panes.iter().position(|p| p.ptr_eq(pane)) {
            let p = i.panes.remove(at);
            i.panes.push(p);
        }
    }

    /// A person pressed a key in a pane of the connection. Not for pastes of an AI agent, snippets, input sent to several
    /// panes, or sign-in steps: what holds for a person ends when nobody is there.
    fn typed(&self) {
        let f = self.inner().forwarded.upgrade();
        if let Some(f) = f {
            f.typed();
        }
    }

    /// The session was marked PROD while it was open.
    fn became_prod(&self) {
        let f = self.inner().forwarded.upgrade();
        if let Some(f) = f {
            f.became_prod();
        }
    }

    fn state(&self) -> AgentState {
        let (f, mut s) = {
            let i = self.inner();
            let s = AgentState {
                signed: i.signed,
                uses: i.uses.iter().rev().cloned().collect(),
                refused: i.refused.iter().rev().cloned().collect(),
                ..AgentState::default()
            };
            (i.forwarded.upgrade(), s)
        };
        s.on = f.is_some();
        s.off = f.is_some_and(|f| f.is_off());
        s
    }

    fn keep(&self, u: Used) {
        {
            let mut i = self.inner();
            let list = match u.what.outcome {
                Outcome::Signed => &mut i.uses,
                _ => &mut i.refused,
            };
            if list.len() == KEPT {
                list.pop_front();
            }
            list.push_back(u);
        }
        self.changed();
    }

    fn panes(&self) -> Vec<Arc<UiBroker>> {
        self.inner()
            .panes
            .iter()
            .filter_map(Weak::upgrade)
            .collect()
    }

    /// The plate is on every pane of the connection.
    pub(crate) fn changed(&self) {
        for p in self.panes() {
            self.tell(&p);
        }
    }

    fn tell(&self, pane: &Arc<UiBroker>) {
        if let Some(of) = self.me.upgrade() {
            pane.agent_changed(AgentSeat {
                of,
                pane: Arc::downgrade(pane),
            });
        }
    }

    /// In the pane that had the keyboard last.
    fn note(&self, text: impl Into<String>) {
        if let Some(p) = self.panes().last() {
            p.note(NoteLevel::Warn, text);
        }
    }

    fn toward(&self, what: &What) -> Toward {
        let What::SignIn {
            host_key: Some(key),
            ..
        } = what
        else {
            return Toward::NotSaid;
        };
        let (names, more) = myxterm_ssh::names_of_key(&self.known_hosts, key, NAMES);
        if names.is_empty() && !more {
            return Toward::Unknown(myxterm_ssh::key_blob_fingerprint(key));
        }
        Toward::Known { names, more }
    }
}

/// The two things the rules need to know about this program, told by the app.
static LOCKED: AtomicBool = AtomicBool::new(false);
type AtWork = Box<dyn Fn(&str, &str) -> bool + Send + Sync>;
static AGENTS_AT: Mutex<Option<AtWork>> = Mutex::new(None);

/// The app was locked, or is open again.
pub fn set_locked(locked: bool) {
    LOCKED.store(locked, Ordering::Release);
}

/// Who knows whether an AI agent may run commands as (user, host) now. Its commands can reach the forwarded agent's
/// socket. Asked for each use, so it must be quick.
pub fn ask_about_agents(at_work: impl Fn(&str, &str) -> bool + Send + Sync + 'static) {
    *AGENTS_AT.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::new(at_work));
}

impl Person for AgentUse {
    fn now(&self) -> Now {
        let at = AGENTS_AT.lock().unwrap_or_else(PoisonError::into_inner);
        Now {
            locked: LOCKED.load(Ordering::Acquire),
            agent_near: at.as_ref().is_some_and(|f| f(&self.user, &self.host)),
        }
    }

    fn ask(&self, question: Question) -> oneshot::Receiver<Answer> {
        let (mut tx, rx) = oneshot::channel();
        let (Some(pane), Some(this)) = (self.panes().pop(), self.me.upgrade()) else {
            return rx;
        };
        let of = this.clone();
        tokio::spawn(async move {
            let named = tokio::task::spawn_blocking(move || {
                let toward = this.toward(&question.what);
                (question, toward)
            });
            let Ok((question, toward)) = named.await else {
                return;
            };
            let (reply, mut answer) = oneshot::channel();
            let card = AgentCard {
                question,
                toward,
                reply,
            };
            if !pane.agent_card(card).await {
                return;
            }
            tokio::select! {
                a = &mut answer => {
                    let _ = tx.send(a.unwrap_or(Answer::Refuse));
                }
                // The server gave up, or the minute is over.
                () = tx.closed() => {
                    drop(answer);
                    of.tell(&pane);
                }
            }
        });
        rx
    }

    fn used(&self, what: Use) {
        let Some(this) = self.me.upgrade() else {
            return;
        };
        if what.outcome != Outcome::Signed {
            // Never a task or a look at the disk for each refused request: the server can send thousands.
            let toward = match &what.what {
                What::SignIn {
                    host_key: Some(k), ..
                } => Toward::Unknown(myxterm_ssh::key_blob_fingerprint(k)),
                _ => Toward::NotSaid,
            };
            this.keep(Used { what, toward });
            return;
        }
        {
            let mut i = self.inner();
            i.signed = i.signed.saturating_add(1);
        }
        tokio::task::spawn_blocking(move || {
            let toward = this.toward(&what.what);
            this.keep(Used { what, toward });
        });
    }

    fn said(&self, s: Said) {
        self.note(match s {
            Said::TurnedOff => {
                "Agent forwarding is off for the rest of this connection: three questions in a row were refused or not \
                 answered. Reconnect to use it again."
            }
            Said::TooMany => {
                "The server opened more connections to your SSH agent than MyXterm allows; the rest were refused."
            }
            Said::NoAgent => {
                "The server asked for your SSH agent, but no agent answers on this computer."
            }
        });
        self.changed();
    }
}
