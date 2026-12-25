//! What this computer remembers between passes: `sync-state.json` in the profile. It holds what `sessions.toml` holds
//! already, and no secret.

use crate::item::{self, Index, Links, Local, What};
use crate::record::{MAX_VECTOR, Payload, Record, VERSION, Vector};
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
    /// Ids of the computers whose files hold it.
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
    pub undo: Vec<Group>,
    pub intent: Option<Intent>,
    /// The day of the last backup before incoming changes.
    pub backup_day: u64,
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

    /// Counts one more edit made here into `v`.
    pub(crate) fn bump(&mut self, v: &mut Vector) -> Result<(), String> {
        if !v.contains_key(&self.dev) && v.len() >= MAX_VECTOR {
            return Err(
                "too many computers have edited one item; connect with a new folder".into(),
            );
        }
        self.clock += 1;
        v.insert(self.dev.clone(), self.clock);
        Ok(())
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
        records.values_mut().for_each(|r| r.h.clear());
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
            self.keep_back(intent.at, items);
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

    pub(crate) fn keep_back(&mut self, at: u64, items: BTreeMap<String, Back>) {
        self.undo.push(Group { at, items });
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
        devs.iter()
            .map(|d| {
                self.peers
                    .get(d)
                    .map_or_else(|| "?".into(), |p| p.name.clone())
            })
            .collect()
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
