//! Moving every secret from one store to the other (VAULT-002): from the system's keychain to the vault file or back.
//!
//! Four steps, and whatever stops them in between, at least one store has everything:
//!
//! 1. [`copy`]: each secret is written to the new store and read back from there.
//! 2. The caller switches which store is used, in one atomic write. Until then the old store counts, from then on the new.
//! 3. [`clear`]: the old copies go, each only if the new store has one under the same id.
//! 4. The caller forgets that a move was under way.
//!
//! Stopped before 2: start again with [`copy`], which takes the old store's word for every secret that
//! is there. What only the new store has ([`Copied::stale`]) was removed since the first try, or this isn't the store the move
//! began with (another computer, a keychain that was reset) and it is the last copy: the caller knows which, not this module.
//! Stopped after 2: go on with [`clear`]. The caller keeps the list of ids for that, because a login deleted meanwhile is in
//! no other list. The switch comes right after a [`copy`] that found nothing to do, with no save in between.

use crate::{Error, Result, Secret, SecretStore};

/// What [`copy`] found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Copied {
    /// Written now. The others were there already, from a move that was stopped.
    pub written: usize,
    /// Listed, but without a secret in either store.
    pub without: Vec<String>,
    /// Listed, and only the new store has a secret. It stays until the caller has decided.
    pub stale: Vec<String>,
}

impl Copied {
    /// Both stores have the same secrets under the listed ids, and had them before: now is the time to switch.
    pub fn nothing_to_do(&self) -> bool {
        self.written == 0 && self.stale.is_empty()
    }
}

/// Writes the secrets of `ids` into `to` and compares what `to` gives back. Deletes nothing; `from` stays as it is.
pub fn copy(from: &dyn SecretStore, to: &dyn SecretStore, ids: &[&str]) -> Result<Copied> {
    let mut done = Copied::default();
    let mut all: Vec<(&str, Secret)> = Vec::with_capacity(ids.len());
    let mut gone: Vec<&str> = Vec::new();
    for (id, secret) in ids.iter().zip(from.get_many(ids)?) {
        match secret {
            Some(s) => all.push((id, s)),
            None => gone.push(id),
        }
    }
    for (id, there) in gone.iter().zip(to.get_many(&gone)?) {
        let list = match there {
            Some(_) => &mut done.stale,
            None => &mut done.without,
        };
        list.push((*id).to_string());
    }
    let there: Vec<&str> = all.iter().map(|(id, _)| *id).collect();
    let before = to.get_many(&there)?;
    let new: Vec<(&str, &Secret)> = (all.iter().zip(&before))
        .filter(|((_, s), b)| b.as_ref().is_none_or(|b| b.expose() != s.expose()))
        .map(|((id, s), _)| (*id, s))
        .collect();
    done.written = new.len();
    if !new.is_empty() {
        to.set_many(&new)?;
        drop(before);
        let after = to.get_many(&there)?;
        let differs = (all.iter().zip(&after))
            .find(|((_, s), a)| a.as_ref().is_none_or(|a| a.expose() != s.expose()));
        if let Some(((id, _), _)) = differs {
            return Err(Error::Backend(format!(
                "the copy of {id} isn't what was written"
            )));
        }
    }
    Ok(done)
}

/// Deletes the copies of `ids` in the old store. An id that the new store doesn't have stays and is given back: the caller
/// decides, since it may be a login that was deleted after the switch or one that never had a copy.
pub fn clear(old: &dyn SecretStore, new: &dyn SecretStore, ids: &[&str]) -> Result<Vec<String>> {
    let (mut go, mut kept) = (Vec::new(), Vec::new());
    for (id, there) in ids.iter().zip(new.get_many(ids)?) {
        match there {
            Some(_) => go.push(*id),
            None => kept.push((*id).to_string()),
        }
    }
    old.delete_many(&go)?;
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemoryStore;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A store that fails after some calls that change it, or gives back something else.
    struct Stops {
        inner: MemoryStore,
        left: AtomicUsize,
        lies: bool,
    }

    impl Stops {
        fn after(n: usize) -> Stops {
            Stops {
                inner: MemoryStore::new(),
                left: AtomicUsize::new(n),
                lies: false,
            }
        }
        fn step(&self) -> Result<()> {
            let left = self.left.load(Ordering::Relaxed);
            if left == 0 {
                return Err(Error::Backend("stopped here".into()));
            }
            self.left.store(left - 1, Ordering::Relaxed);
            Ok(())
        }
    }

    impl SecretStore for Stops {
        fn get(&self, id: &str) -> Result<Option<Secret>> {
            let s = self.inner.get(id)?;
            Ok(if self.lies {
                s.map(|_| Secret::from_slice(b"x"))
            } else {
                s
            })
        }
        fn set(&self, id: &str, secret: &Secret) -> Result<()> {
            self.step()?;
            self.inner.set(id, secret)
        }
        fn delete(&self, id: &str) -> Result<bool> {
            self.step()?;
            self.inner.delete(id)
        }
    }

    const IDS: [&str; 4] = ["c-1", "c-2", "c-3", "otp.1"];

    fn fill(s: &MemoryStore) {
        for id in IDS {
            s.set(id, &Secret::from_slice(format!("fixture {id}").as_bytes()))
                .unwrap();
        }
    }

    fn has_all(s: &dyn SecretStore) -> bool {
        IDS.iter().all(|id| {
            let want = format!("fixture {id}");
            (s.get(id).unwrap()).is_some_and(|s| s.expose() == want.as_bytes())
        })
    }

    #[test]
    fn stopped_at_any_step_one_store_has_everything_and_the_next_try_ends_it() {
        for n in 0..=IDS.len() {
            // While copying.
            let from = MemoryStore::new();
            fill(&from);
            let to = Stops::after(n);
            let r = copy(&from, &to, &IDS);
            assert_eq!(r.is_ok(), n == IDS.len(), "{n}");
            assert!(has_all(&from));
            to.left.store(100, Ordering::Relaxed);
            assert_eq!(copy(&from, &to, &IDS).unwrap().written, IDS.len() - n);
            assert!(has_all(&to));
            // While clearing, after the switch.
            let old = Stops::after(n);
            fill(&old.inner);
            assert_eq!(clear(&old, &to, &IDS).is_ok(), n == IDS.len(), "{n}");
            assert!(has_all(&to));
            old.left.store(100, Ordering::Relaxed);
            assert!(clear(&old, &to, &IDS).unwrap().is_empty());
            assert!(old.inner.is_empty() && has_all(&to));
        }
    }

    /// Between two tries the person changed a password: until the switch the old store counts.
    #[test]
    fn a_password_changed_between_two_tries_wins() {
        let (from, to) = (MemoryStore::new(), MemoryStore::new());
        fill(&to);
        fill(&from);
        from.set("c-2", &Secret::from_slice(b"newer")).unwrap();
        assert_eq!(copy(&from, &to, &IDS).unwrap().written, 1);
        assert_eq!(to.get("c-2").unwrap().unwrap().expose(), b"newer");
    }

    /// The same with a password that was removed: the caller hears of it before the switch.
    #[test]
    fn a_password_removed_between_two_tries_is_named() {
        let (from, to) = (MemoryStore::new(), MemoryStore::new());
        fill(&to);
        fill(&from);
        assert!(copy(&from, &to, &IDS).unwrap().nothing_to_do());
        from.delete("c-2").unwrap();
        to.delete("c-3").unwrap();
        from.delete("c-3").unwrap();
        let r = copy(&from, &to, &IDS).unwrap();
        assert!(!r.nothing_to_do());
        assert_eq!(
            (r.stale, r.without),
            (vec!["c-2".into()], vec!["c-3".into()])
        );
    }

    /// The move goes on with another computer's keychain, or one that was reset: what was copied may be all there is.
    #[test]
    fn an_empty_old_store_takes_nothing_away() {
        let (from, to) = (MemoryStore::new(), MemoryStore::new());
        fill(&to);
        let r = copy(&from, &to, &IDS).unwrap();
        assert!(has_all(&to));
        assert_eq!((r.stale.len(), r.nothing_to_do()), (IDS.len(), false));
    }

    #[test]
    fn what_the_new_store_does_not_have_is_never_deleted() {
        let (from, to) = (MemoryStore::new(), MemoryStore::new());
        fill(&from);
        copy(&from, &to, &IDS[..3]).unwrap();
        assert_eq!(clear(&from, &to, &IDS).unwrap(), ["otp.1"]);
        assert_eq!(from.len(), 1);
        // Nor is anything reported as moved that had no secret.
        let r = copy(&from, &to, &["c-9"]).unwrap();
        assert_eq!((r.written, r.without), (0, vec!["c-9".to_string()]));
    }

    #[test]
    fn a_store_that_gives_back_something_else_is_found_out_before_the_switch() {
        let from = MemoryStore::new();
        fill(&from);
        let mut to = Stops::after(100);
        to.lies = true;
        assert!(copy(&from, &to, &IDS).is_err());
        assert!(has_all(&from));
    }
}
