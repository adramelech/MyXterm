//! Which saved secrets may still be sent, over many hosts (the board of hosts, OPERATIONS_R1 M2).
//!
//! A saved password that is wrong must not go to host after host until the account is locked. So one sign-in at a time
//! uses a login, whichever hosts it is for, and after the first one that isn't taken the login is stopped: until a
//! person allows it again nothing sends it. The same holds for an account of a host, whatever is used to sign in to it,
//! and for an SSH agent that waits for somebody.
//!
//! What a sign-in uses is asked in one place, [`uses`], from the plan that was resolved for it.

use crate::plan::{AuthPlan, Endpoint};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

/// Something that a refused sign-in counts against.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Key {
    /// A saved login, by its id.
    Login(String),
    /// A user of a host, by its address: accounts are locked there.
    Account(String),
    /// The SSH agent: it can ask somebody.
    Agent,
}

/// What a sign-in with `auth` to `at` uses. The only place that knows which ways of signing in send a secret: every
/// kind is named here, so a new one can't be forgotten.
pub fn uses(auth: &AuthPlan, at: &Endpoint) -> Vec<Key> {
    match auth {
        AuthPlan::Agent => vec![Key::Agent],
        // Nothing secret leaves this computer, and a refused key locks no account.
        AuthPlan::KeyFiles { .. } => Vec::new(),
        AuthPlan::StoredPassword { credential, .. } => vec![
            Key::Login(credential.clone()),
            Key::Account(at.display().to_lowercase()),
        ],
    }
}

/// Where a key was stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stopped {
    pub key: Key,
    /// The host whose sign-in failed.
    pub at: String,
}

#[derive(Default)]
struct Inner {
    busy: HashSet<Key>,
    stopped: HashMap<Key, String>,
}

#[derive(Default)]
pub struct Ledger {
    inner: Mutex<Inner>,
    changed: tokio::sync::Notify,
}

impl Ledger {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The first of `keys` that is stopped.
    pub fn stopped(&self, keys: &[Key]) -> Option<Stopped> {
        let inner = self.lock();
        keys.iter().find_map(|k| {
            let at = inner.stopped.get(k)?.clone();
            Some(Stopped { key: k.clone(), at })
        })
    }

    /// Somebody wants these used again. One sign-in shows whether they are right: the others still wait for it.
    pub fn allow(&self, keys: &[Key]) {
        let mut inner = self.lock();
        for k in keys {
            inner.stopped.remove(k);
        }
    }

    /// Waits until no other sign-in uses one of `keys`. `at` names the host of this one.
    pub async fn enter(self: &Arc<Self>, keys: Vec<Key>, at: String) -> Result<Pass, Stopped> {
        loop {
            // Listening before looking: a change in between isn't missed.
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if let Some(s) = self.stopped(&keys) {
                return Err(s);
            }
            {
                let mut inner = self.lock();
                if !keys.iter().any(|k| inner.busy.contains(k)) {
                    inner.busy.extend(keys.iter().cloned());
                    drop(inner);
                    return Ok(Pass {
                        ledger: self.clone(),
                        keys,
                        at,
                        good: false,
                    });
                }
            }
            changed.await;
        }
    }
}

/// The right to use some keys now. Dropped without [`Pass::fine`] they are stopped: nobody knows what became of what
/// was sent.
pub struct Pass {
    ledger: Arc<Ledger>,
    keys: Vec<Key>,
    at: String,
    good: bool,
}

impl Pass {
    /// It was taken, or nothing was sent.
    pub fn fine(mut self) {
        self.good = true;
    }
}

impl Drop for Pass {
    fn drop(&mut self) {
        let mut inner = self.ledger.lock();
        for k in &self.keys {
            inner.busy.remove(k);
            if !self.good {
                inner.stopped.insert(k.clone(), self.at.clone());
            }
        }
        drop(inner);
        self.ledger.changed.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn password(credential: &str, host: &str) -> Vec<Key> {
        let auth = AuthPlan::StoredPassword {
            credential: credential.into(),
            label: credential.into(),
        };
        uses(&auth, &Endpoint::new(host, 22, "ops"))
    }

    /// Scenario A of the review: hosts of a wrong login and hosts of a right one, mixed.
    #[tokio::test]
    async fn a_wrong_login_goes_out_once_whatever_others_do() {
        let l = Arc::new(Ledger::default());
        let mut sent = HashMap::new();
        for i in 0..50 {
            for (login, right) in [("a", false), ("b", true)] {
                let keys = password(login, &format!("{login}{i}"));
                if let Ok(p) = l.enter(keys, format!("{login}{i}")).await {
                    *sent.entry(login).or_insert(0) += 1;
                    match right {
                        true => p.fine(),
                        false => drop(p),
                    }
                }
            }
        }
        assert_eq!((sent["a"], sent["b"]), (1, 50));
        let s = l.stopped(&password("a", "x")).expect("stopped");
        assert_eq!((s.key, s.at.as_str()), (Key::Login("a".into()), "a0"));
        // Scenario B: allowed again it goes out once more, not to every host that waits.
        l.allow(&password("a", "a7"));
        assert!(l.enter(password("a", "a7"), "a7".into()).await.is_ok());
        assert!(l.enter(password("a", "a8"), "a8".into()).await.is_err());
    }

    /// Many at once: the others wait for the first, and none of them sends what it was refused.
    #[tokio::test]
    async fn one_at_a_time() {
        let l = Arc::new(Ledger::default());
        let first = l.enter(password("a", "h0"), "h0".into()).await;
        let first = first.unwrap_or_else(|s| panic!("{s:?}"));
        let waiting: Vec<_> = (1..8)
            .map(|i| {
                let l = l.clone();
                tokio::spawn(async move {
                    let p = l.enter(password("a", &format!("h{i}")), "x".into()).await;
                    p.map(Pass::fine).is_ok()
                })
            })
            .collect();
        // Another login doesn't wait.
        let other = l.enter(password("b", "h9"), "h9".into()).await;
        assert!(other.map(Pass::fine).is_ok());
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        assert!(waiting.iter().all(|t| !t.is_finished()));
        drop(first);
        for t in waiting {
            assert!(!t.await.expect("task"));
        }
        // Another login for the account that refused one: held too.
        let s = l.stopped(&password("c", "H0")).expect("the account");
        assert!(matches!(s.key, Key::Account(_)));
    }

    #[test]
    fn a_key_file_counts_for_nothing_and_the_agent_for_itself() {
        let at = Endpoint::new("h", 22, "ops");
        assert!(uses(&AuthPlan::KeyFiles { files: vec![] }, &at).is_empty());
        assert_eq!(uses(&AuthPlan::Agent, &at), [Key::Agent]);
    }

    /// Each kind of sign-in is named: one that is added doesn't compile before somebody decided what it uses.
    #[test]
    fn no_kind_of_sign_in_is_left_to_a_wildcard() {
        let me = include_str!("ledger.rs");
        let f = me.split_once("pub fn uses(").expect("it").1;
        let f = f.split_once("\n}\n").expect("its end").0;
        assert!(f.contains("AuthPlan::StoredPassword") && !f.contains("_ =>"));
    }
}
