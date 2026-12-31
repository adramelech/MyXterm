//! What this computer remembers between passes: `sync-state.json` in the profile. It holds what `sessions.toml` holds
//! already, and no secret.

use crate::item::{self, Index, Links, Local, What};
use crate::record::{MAX_VECTOR, Payload, Record, VERSION, Vector, Was};
use myxterm_sessions::env_labels::EnvLabels;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

const FORMAT: u8 = 1;
/// How long the previous values stay.
const UNDO_DAYS: u64 = 30;
/// Most items kept that way: older groups go first.
const UNDO_ITEMS: usize = 2_000;
const MAX_FORMER: usize = 5_000;
/// Most deletion records. Then the folder has to be started anew.
pub const MAX_GONE: usize = 20_000;

/// A version from another computer that isn't taken yet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cand {
    pub rec: Record,
    /// Ids of the computers whose files hold it, or the names of those that are forgotten.
    pub from: Vec<String>,
    /// Came with many others at once.
    #[serde(default)]
    pub held: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Peer {
    pub name: String,
    pub seq: u64,
    pub digest: String,
    /// When it wrote the file, by its own clock: for people only.
    pub time: u64,
    /// The numbers it has seen of others.
    #[serde(default)]
    pub seen: Vector,
}

/// What the last pass found in a file, so that an unchanged one isn't read again.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Known {
    pub size: u64,
    pub stamp: u64,
    pub status: Status,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    /// Read; the computer's id.
    Read(String),
    /// An older copy than was seen before; the computer's id.
    Old(String),
    Damaged,
    /// Under a key this computer had before: that one doesn't know the new passphrase yet.
    OldPassphrase,
    /// Under a key we don't know: the passphrase was changed elsewhere, or it isn't ours.
    OtherKey,
    Newer,
    /// Beyond the limits.
    Refused,
}

/// How an item was before a change, and what the change made of it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Back {
    /// The whole item with its local fields; `None`: there was none.
    pub was: Option<Value>,
    /// Its hash after the change; `None`: deleted.
    pub now: Option<String>,
    pub name: String,
}

/// The changes of one pass, for "Take back".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub at: u64,
    /// The other side of something that was kept as it is here: taking it back changes this computer for the first time.
    #[serde(default)]
    pub theirs: bool,
    pub items: BTreeMap<String, Back>,
}

/// One item of an [`Intent`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Want {
    /// The record when the item has arrived in its store.
    pub rec: Record,
    pub back: Back,
    /// New here: from whom, for the mark (M10).
    #[serde(default)]
    pub fresh: Option<String>,
}

/// What is about to be written into the stores (M2): saved before they are touched, settled after.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Intent {
    pub at: u64,
    pub items: BTreeMap<String, Want>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    format: u8,
    /// The folder on this computer.
    pub folder: String,
    /// The own file's name in it.
    pub file: String,
    /// This computer's id, new at every connect (M1).
    pub dev: String,
    pub name: String,
    pub app: String,
    /// Number of this computer's last edit to any item.
    pub clock: u64,
    /// Number of the own file, reserved before it is written.
    pub seq: u64,
    /// SHA-256 of the own file with that number.
    pub digest: String,
    /// A record changed since the own file was written.
    pub unsent: bool,
    /// The own file was written at least once.
    pub wrote: bool,
    /// Id of the keychain item.
    pub secret: String,
    /// The key slot ([`crate::seal::Keys::slot`]), hex.
    pub slot: String,
    /// Key ids from before a change of the passphrase, hex.
    pub old_keys: Vec<String>,
    pub peers: BTreeMap<String, Peer>,
    /// The "seen" table in the own file as it was last written.
    pub told: Vector,
    pub files: BTreeMap<String, Known>,
    pub records: BTreeMap<String, Record>,
    pub waiting: BTreeMap<String, Vec<Cand>>,
    /// New elsewhere and left out here: passed on, not added.
    pub hidden: BTreeSet<String>,
    pub links: Links,
    /// Names that sessions and snippets had before they were renamed: (key, name). As good as taken (M6).
    pub former: Vec<(String, String)>,
    /// Came from another computer and wasn't looked at yet: item key to computer (M10).
    pub fresh: BTreeMap<String, String>,
    /// Edited on more computers than a version vector can name: these items stay as they are, here and in the folder.
    pub full: BTreeSet<String>,
    pub undo: Vec<Group>,
    pub intent: Option<Intent>,
    /// The day of the last backup before incoming changes.
    pub backup_day: u64,
    /// What this computer knows of the picture files.
    pub pictures: crate::pictures::Known,
    /// Not connected before: everything here is offered to the folder and nothing of it is an edit.
    #[serde(skip)]
    pub first: bool,
}

impl State {
    /// For a new connection: a new id, nothing known (M1).
    pub fn new(name: &str, app: &str) -> Result<State, String> {
        Ok(State {
            format: FORMAT,
            file: new_file()?,
            dev: crate::random_id()?,
            name: crate::record::computer_name(name),
            app: app.to_owned(),
            secret: format!("sync-{}", crate::random_id()?),
            unsent: true,
            first: true,
            ..State::default()
        })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }

    /// `None` for a state that can't be used: then the way back in is a new connection with its preview.
    pub fn parse(bytes: &[u8]) -> Option<State> {
        let s: State = serde_json::from_slice(bytes).ok()?;
        (s.format == FORMAT && !s.dev.is_empty() && !s.file.is_empty()).then_some(s)
    }

    /// Another id for this computer, because somebody has used the present one beyond its own numbers (M1, M5).
    pub(crate) fn new_id(&mut self, new_file_name: bool) -> Result<(), String> {
        self.dev = crate::random_id()?;
        (self.clock, self.seq) = (0, 0);
        self.unsent = true;
        if new_file_name {
            self.file = new_file()?;
            self.digest.clear();
        }
        Ok(())
    }

    /// Counts one more edit made here into `v`. False: it names too many computers already.
    #[must_use]
    pub(crate) fn bump(&mut self, v: &mut Vector) -> bool {
        if v.len() + usize::from(!v.contains_key(&self.dev)) > MAX_VECTOR {
            return false;
        }
        self.clock += 1;
        v.insert(self.dev.clone(), self.clock);
        true
    }

    /// Gives up syncing one item, so that all the others go on.
    pub(crate) fn leave_out(&mut self, key: &str) {
        self.waiting.remove(key);
        self.full.insert(key.to_owned());
    }

    /// What a later item under the id of `key` is judged against, when `old`, the own record, gives way to a deletion.
    pub(crate) fn was(key: &str, old: &Record, labels: &EnvLabels) -> Option<Was> {
        if old.gone {
            return old.was.clone();
        }
        let (what, _) = What::of(key)?;
        if !matches!(what, What::Session | What::Snippet) || old.body.is_empty() {
            return None;
        }
        let (prod, class) = item::class(item::env(&old.body), labels);
        Some(Was {
            body: item::guarded(what, &old.body),
            prod: what == What::Session && prod,
            class: class.as_str().to_owned(),
        })
    }

    /// Forgets the computers that `keep` doesn't name. Where one of them is the source of a waiting change its name stays.
    pub(crate) fn forget_peers(&mut self, keep: &BTreeSet<String>) {
        let gone: BTreeMap<String, String> = (self.peers.iter())
            .filter(|(d, _)| !keep.contains(*d))
            .map(|(d, p)| (d.clone(), p.name.clone()))
            .collect();
        self.peers.retain(|d, _| keep.contains(d));
        for c in self.waiting.values_mut().flatten() {
            for f in &mut c.from {
                if let Some(name) = gone.get(f) {
                    f.clone_from(name);
                }
            }
        }
    }

    /// The computers whose file is in the folder.
    pub(crate) fn present(&self) -> BTreeSet<String> {
        (self.files.values())
            .filter_map(|k| match &k.status {
                Status::Read(d) | Status::Old(d) => Some(d.clone()),
                _ => None,
            })
            .collect()
    }

    /// The highest number seen of each other computer.
    pub(crate) fn seen(&self) -> Vector {
        (self.peers.iter())
            .filter(|(_, p)| p.seq > 0)
            .map(|(d, p)| (d.clone(), p.seq))
            .collect()
    }

    /// The own file's content, with the next number.
    pub(crate) fn payload(&self, now: u64) -> Payload {
        let mut records = self.records.clone();
        for r in records.values_mut() {
            r.h.clear();
            r.was = None;
        }
        Payload {
            version: VERSION,
            app: self.app.clone(),
            dev: self.dev.clone(),
            name: self.name.clone(),
            seq: self.seq,
            time: now,
            seen: self.seen(),
            records,
        }
    }

    /// Finishes an open intent from what the stores hold **now**: an item that arrived is committed, one that didn't
    /// stays as it was before the plan (M2). Runs after every write to the stores and before anything else at start.
    pub fn settle(&mut self, here: &Index) -> usize {
        let Some(intent) = self.intent.take() else {
            return 0;
        };
        let mut done = 0;
        let mut items = BTreeMap::new();
        for (key, w) in intent.items {
            if here.hash(&key) != w.back.now.as_deref() {
                continue;
            }
            done += 1;
            match w.fresh {
                Some(from) => drop(self.fresh.insert(key.clone(), from)),
                None if w.back.now.is_none() => drop(self.fresh.remove(&key)),
                None => {}
            }
            self.hidden.remove(&key);
            self.renamed(&key, &w.rec.name);
            self.records.insert(key.clone(), w.rec);
            self.drop_contained(&key);
            items.insert(key, w.back);
        }
        if done > 0 {
            self.unsent = true;
            self.keep_back(intent.at, items, false);
        }
        done
    }

    /// Remembers the present name of `key` before `name` takes its place.
    pub(crate) fn renamed(&mut self, key: &str, name: &str) {
        let Some(old) = self
            .records
            .get(key)
            .filter(|r| r.name != name && !r.name.is_empty())
        else {
            return;
        };
        if matches!(What::of(key), Some((What::Session | What::Snippet, _))) {
            let was = (key.to_owned(), old.name.clone());
            self.former.retain(|f| *f != was);
            self.former.push(was);
            let over = self.former.len().saturating_sub(MAX_FORMER);
            self.former.drain(..over);
        }
    }

    /// Removes the candidates of `key` that the own record contains by now.
    pub(crate) fn drop_contained(&mut self, key: &str) {
        let Some(mine) = self.records.get(key) else {
            return;
        };
        if let Some(c) = self.waiting.get_mut(key) {
            c.retain(|c| !crate::record::contains(&mine.v, &c.rec.v));
            if c.is_empty() {
                self.waiting.remove(key);
            }
        }
    }

    pub(crate) fn keep_back(&mut self, at: u64, items: BTreeMap<String, Back>, theirs: bool) {
        self.undo.push(Group { at, theirs, items });
        self.undo
            .retain(|g| g.at + UNDO_DAYS * 86_400 >= at || g.at > at);
        let mut left = UNDO_ITEMS;
        let mut keep = 0;
        for g in self.undo.iter().rev() {
            // The last pass can always be taken back, however big it was.
            if keep > 0 && g.items.len() > left {
                break;
            }
            left = left.saturating_sub(g.items.len());
            keep += 1;
        }
        self.undo.drain(..self.undo.len() - keep);
    }

    /// The names of the computers with these ids, for "file of …".
    pub fn names_of(&self, devs: &[String]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for d in devs {
            // One that is forgotten left its name in the place of its id.
            let name = self.peers.get(d).map_or(d, |p| &p.name);
            if !out.contains(name) {
                out.push(name.clone());
            }
        }
        out
    }

    pub fn gone(&self) -> usize {
        self.records.values().filter(|r| r.gone).count()
    }
}

fn new_file() -> Result<String, String> {
    Ok(format!("{}.{}", crate::random_id()?, crate::folder::EXT))
}

/// The whole item here, with its local fields.
pub(crate) fn whole(local: &Local, idx: &Index, key: &str) -> Option<Value> {
    let (what, id) = What::of(key)?;
    let here = idx.items.get(key);
    match what {
        What::Session => serde_json::to_value(local.sessions.get(here?.at)?).ok(),
        What::Snippet => serde_json::to_value(local.snippets.get(here?.at)?).ok(),
        What::Label => serde_json::to_value(local.labels.labels().get(here?.at)?).ok(),
        What::Folder => {
            here?;
            let path = item::folder_path(id);
            let look = local.looks.iter().find(|(p, _)| *p == path).map(|(_, l)| l);
            serde_json::to_value(look.cloned().unwrap_or_default()).ok()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::Was;

    /// What a deleted item was is this computer's own knowledge.
    #[test]
    fn what_only_the_own_state_holds_is_not_sent() {
        let mut st = State::new("A", "0").expect("state");
        let r = Record {
            gone: true,
            h: "hash".into(),
            was: Some(Was::default()),
            ..Record::default()
        };
        st.records.insert("session:x".into(), r);
        let r = &st.payload(1).records["session:x"];
        assert!(r.h.is_empty() && r.was.is_none());
        let kept = State::parse(&st.to_bytes()).expect("state");
        assert!(kept.records["session:x"].was.is_some());
    }
}
