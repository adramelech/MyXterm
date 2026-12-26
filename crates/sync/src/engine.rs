//! One pass, in the order that survives a crash at any step (M2):
//!
//! 1. an open intent is settled from what the stores hold;
//! 2. the files are read and merged, on a copy of the state;
//! 3. the state is saved with the intent, then the stores are written, then what arrived is committed;
//! 4. the own file's number and digest are saved, then the file is written.
//!
//! Everything here may block (a cloud folder downloads while it is read), so it runs on a worker.

use crate::folder::{Object, Storage};
use crate::item::Local;
use crate::plan::{Changes, Choice, Ctx, Go, Intake, Notes, PeerFile, Planned, Row, Tally};
use crate::seal::{JoinError, Keys, MAX_FILE, Secrets, Unread};
use crate::state::{Known, State, Status};
use myxterm_vault_format::KdfParams;
use std::collections::{BTreeMap, BTreeSet};
use zeroize::Zeroizing;

/// Most computers in one folder.
pub const MAX_COMPUTERS: usize = 16;
/// Most computers remembered: with ids of earlier connections (M1) more than are there at one time.
const MAX_PEERS: usize = 4 * MAX_COMPUTERS;

/// This computer, as the app gives it.
pub trait Home {
    /// `None`: there is none, or it can't be used.
    fn state(&self) -> Result<Option<State>, String>;
    fn save(&self, state: &State) -> Result<(), String>;
    /// Read from the disk, not from memory, so that another MyXterm's edit counts and its stale memory doesn't.
    fn local(&self) -> Result<Local, String>;
    /// Writes the stores: labels, then sessions, then snippets.
    fn apply(&self, changes: &Changes) -> Result<(), String>;
    fn backup(&self) -> Result<(), String>;
    /// Seconds since 1970.
    fn now(&self) -> u64;
    /// Whether a saved credential may go to any host, or can't be read.
    fn any_host(&self, credential: &str) -> bool;
    /// How many tunnels of the Tunnels page go through each session here.
    fn tunnels(&self) -> Result<BTreeMap<String, usize>, String>;
    fn secret(&self, id: &str) -> Result<Option<Secrets>, String>;
    fn keep_secret(&self, id: &str, s: &Secrets) -> Result<(), String>;
    fn forget_secret(&self, id: &str) -> Result<(), String>;
}

/// Why a pass stopped. Nothing is lost: the next one goes on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// The folder isn't there.
    NoFolder,
    /// It is there and empty, after it had our file.
    Emptied,
    /// Reading or writing the folder failed.
    Folder(String),
    /// The state or a settings file of this computer.
    Here(String),
    /// No backup, so nothing was applied.
    Backup(String),
    /// The keychain has no key, or can't be read.
    Key(String),
}

/// A computer in the folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Computer {
    pub dev: String,
    pub name: String,
    /// By its own clock.
    pub time: u64,
    pub status: Status,
    pub file: String,
}

/// How things stand after a pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub rows: Vec<Row>,
    /// Nothing was sent or taken: this many changes here need a yes.
    pub ask: Option<Tally>,
    /// Many came at once and all wait.
    pub big: bool,
    pub took: Tally,
    pub notes: Notes,
    pub computers: Vec<Computer>,
    /// Files the cloud hasn't brought yet, or that couldn't be read just now.
    pub missing: usize,
    /// Left out here on purpose.
    pub hidden: usize,
    /// Local shells and serial ports; other items that can't be synced.
    pub local_kinds: usize,
    pub unfit: usize,
    /// Changed here and not in the own file yet.
    pub unsent: bool,
    /// Names that "Take back" left as they are, because they were edited since.
    pub left: Vec<String>,
    /// What "Take back" would undo.
    pub back: Option<Last>,
    /// Items that too many computers have edited: not synced any more.
    pub full: usize,
    /// Local ids of what came in and wasn't looked at, and from whom (M10).
    pub fresh: Vec<(crate::item::What, String, String)>,
    /// Local ids of sessions here with a change that waits, and from whom (S4).
    pub waits: Vec<(String, String)>,
}

/// The step that "Take back" would undo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Last {
    pub at: u64,
    pub items: usize,
    /// Of these: came in, and would be deleted again.
    pub new: usize,
    /// The item with this name was kept as it is here, and taking that back brings the other version.
    pub kept: Option<String>,
}

/// What a person asks for on the Sync page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Decisions about rows.
    Decide(Vec<(String, Choice)>),
    /// Add what was left out here.
    Unhide,
    /// Bring back what was last sent and taken, instead of sending what is here now.
    Revert,
    /// Take the last changes from other computers back.
    TakeBack,
}

/// Changes that the caller writes into the stores before it calls [`Sync::finish`]. Empty ones need no writing.
#[derive(Default)]
pub struct Pending {
    pub changes: Changes,
    pub took: Tally,
    big: bool,
    notes: Notes,
    missing: usize,
    left: Vec<String>,
    /// A person has seen how many there are: they don't count as unseen (S2).
    confirmed: bool,
}

pub enum Begun {
    /// Nothing happened: a person has to answer first.
    Ask(Box<Report>),
    Apply(Box<Pending>),
}

/// The open connection: the state as it is on the disk, and the key.
pub struct Sync {
    pub state: State,
    pub keys: Keys,
    /// What came in since the Sync page was last open (S2).
    pub taken: Tally,
}

fn hex(b: &[u8]) -> String {
    use std::fmt::Write as _;
    b.iter().fold(String::new(), |mut s, x| {
        let _ = write!(s, "{x:02x}");
        s
    })
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    (0..s.len() / 2)
        .map(|n| u8::from_str_radix(s.get(2 * n..2 * n + 2)?, 16).ok())
        .collect()
}

fn folder_trouble(e: &std::io::Error) -> Trouble {
    if e.kind() == std::io::ErrorKind::NotFound {
        Trouble::NoFolder
    } else {
        Trouble::Folder(e.to_string())
    }
}

/// Takes in the files that changed since the last pass, one after the other. Returns how many couldn't be read now.
fn read_files(
    st: &mut State,
    objects: &[Object],
    store: &dyn Storage,
    keys: &Keys,
    intake: &mut Intake,
) -> Result<usize, String> {
    let mut missing = 0;
    st.files.retain(|n, _| objects.iter().any(|o| o.name == *n));
    if st.wrote && !objects.iter().any(|o| o.name == st.file) {
        // Somebody removed it.
        st.unsent = true;
    }
    for o in objects {
        let same = |k: &Known| (k.size, k.stamp) == (o.size, o.stamp);
        if o.ready && st.files.get(&o.name).is_some_and(same) {
            continue;
        }
        let status = if o.size > MAX_FILE {
            Status::Refused
        } else {
            let Ok(bytes) = store.read(&o.name, MAX_FILE) else {
                missing += 1;
                continue;
            };
            let digest = crate::sha(&bytes);
            if o.name == st.file && digest == st.digest {
                Status::Read(st.dev.clone())
            } else {
                match keys.read(&bytes) {
                    Ok(payload) => {
                        let dev = payload.dev.clone();
                        // Whoever wrote this file before isn't there any more if it is another one now.
                        st.files.remove(&o.name);
                        let old = st.peers.get(&dev).is_some_and(|p| payload.seq < p.seq);
                        // A listing has fewer files than there are places, so there is one for each of them.
                        if room(st, &dev) {
                            st.take_in(PeerFile { payload, digest }, intake)?;
                            if old {
                                Status::Old(dev)
                            } else {
                                Status::Read(dev)
                            }
                        } else {
                            Status::Refused
                        }
                    }
                    Err(Unread::Damaged) => Status::Damaged,
                    Err(Unread::Newer) => Status::Newer,
                    Err(Unread::Refused) => Status::Refused,
                    Err(Unread::OtherKey(id)) if st.old_keys.contains(&hex(&id)) => {
                        Status::OldPassphrase
                    }
                    Err(Unread::OtherKey(_)) => Status::OtherKey,
                }
            }
        };
        let known = Known {
            size: o.size,
            stamp: o.stamp,
            status,
        };
        st.files.insert(o.name.clone(), known);
    }
    Ok(missing)
}

/// Whether the computer `dev` may be remembered. Ids are made anew at every connection, so those that no file in the folder
/// names make room (M5: nobody may use up the places for ever).
fn room(st: &mut State, dev: &str) -> bool {
    if !st.peers.contains_key(dev) && st.peers.len() >= MAX_PEERS {
        let present = st.present();
        st.forget_peers(&present);
    }
    st.peers.contains_key(dev) || st.peers.len() < MAX_PEERS
}

fn computers(st: &State) -> Vec<Computer> {
    let mut out: Vec<Computer> = Vec::new();
    for (file, k) in &st.files {
        let dev = match &k.status {
            Status::Read(d) | Status::Old(d) if *d == st.dev => continue,
            Status::Read(d) | Status::Old(d) => d.clone(),
            _ if *file == st.file => continue,
            _ => String::new(),
        };
        let peer = st.peers.get(&dev);
        let new = Computer {
            name: peer.map(|p| p.name.clone()).unwrap_or_default(),
            time: peer.map_or(0, |p| p.time),
            status: k.status.clone(),
            file: file.clone(),
            dev,
        };
        // A conflicted copy beside the computer's file isn't another computer.
        match out
            .iter_mut()
            .find(|c| !c.dev.is_empty() && c.dev == new.dev)
        {
            Some(c) if matches!(new.status, Status::Read(_)) => *c = new,
            Some(_) => {}
            None => out.push(new),
        }
    }
    out
}

/// Whether nothing in the folder changed and nothing waits to be sent: listed, not read.
pub fn quiet(st: &State, objects: &[Object]) -> bool {
    !st.unsent
        && st.intent.is_none()
        && objects.len() == st.files.len()
        && objects.iter().all(|o| {
            (st.files.get(&o.name)).is_some_and(|k| (k.size, k.stamp) == (o.size, o.stamp))
        })
}

fn with_ctx<T>(
    home: &dyn Home,
    local: &Local,
    f: impl FnOnce(&Ctx<'_>) -> T,
) -> Result<T, Trouble> {
    let tunnels = home.tunnels().map_err(Trouble::Here)?;
    Ok(f(&Ctx {
        local,
        now: home.now(),
        any_host: &|c| home.any_host(c),
        tunnels: &tunnels,
    }))
}

impl Sync {
    /// Opens the connection of this profile. `Ok(None)`: not connected, or the state is lost; the way in is
    /// [`Joining`], with its preview (M1).
    pub fn open(home: &dyn Home) -> Result<Option<Sync>, Trouble> {
        let Some(state) = home.state().map_err(Trouble::Here)? else {
            return Ok(None);
        };
        let secret = home.secret(&state.secret).map_err(Trouble::Key)?;
        let secret = secret.ok_or_else(|| Trouble::Key("no key in the keychain".into()))?;
        let slot = unhex(&state.slot).unwrap_or_default();
        let keys = Keys::from_slot(&slot, &secret.data_key).map_err(Trouble::Key)?;
        Ok(Some(Sync {
            state,
            keys,
            taken: Tally::default(),
        }))
    }

    /// Finishes what a crash has left open. Before anything else.
    fn settle(&mut self, home: &dyn Home) -> Result<Local, Trouble> {
        let local = home.local().map_err(Trouble::Here)?;
        self.state.name_odd(&local);
        if self.state.intent.is_some() {
            let idx = local.index(&self.state.links);
            self.state.settle(&idx);
            home.save(&self.state).map_err(Trouble::Here)?;
        }
        Ok(local)
    }

    /// The state goes to the disk with its intent before a store is written; a failed backup leaves everything as it was.
    fn begin(
        &mut self,
        home: &dyn Home,
        st: State,
        changes: Changes,
        always_backup: bool,
    ) -> Result<Pending, Trouble> {
        let before = std::mem::replace(&mut self.state, st);
        let day = home.now() / 86_400;
        if !changes.is_empty() && (always_backup || self.state.backup_day != day) {
            if let Err(e) = home.backup() {
                self.state = before;
                return Err(Trouble::Backup(e));
            }
            self.state.backup_day = day;
        }
        if changes.is_empty() || self.state.intent.is_some() {
            home.save(&self.state).map_err(Trouble::Here)?;
        }
        Ok(Pending {
            changes,
            ..Pending::default()
        })
    }

    /// After the stores were written, or not (`applied`): commits what has arrived and sends what changed here.
    pub fn finish(
        &mut self,
        home: &dyn Home,
        store: &dyn Storage,
        p: Pending,
        applied: Result<(), String>,
    ) -> Result<Report, Trouble> {
        let local = home.local().map_err(Trouble::Here)?;
        self.state.name_odd(&local);
        if !p.changes.is_empty() {
            self.state.settle(&local.index(&self.state.links));
            home.save(&self.state).map_err(Trouble::Here)?;
        }
        applied.map_err(Trouble::Here)?;
        if !p.confirmed {
            self.taken.new += p.took.new;
            self.taken.changed += p.took.changed;
            self.taken.gone += p.took.gone;
        }
        self.send(home, store)?;
        Ok(Report {
            took: p.took,
            big: p.big,
            notes: p.notes,
            missing: p.missing,
            left: p.left,
            ..self.report(home, &local)?
        })
    }

    /// [`Sync::finish`] with the writing in between, for callers that may block.
    fn through(
        &mut self,
        home: &dyn Home,
        store: &dyn Storage,
        p: Pending,
    ) -> Result<Report, Trouble> {
        let applied = if p.changes.is_empty() {
            Ok(())
        } else {
            home.apply(&p.changes)
        };
        self.finish(home, store, p, applied)
    }

    /// Writes the own file, if a record changed. Its number is saved first, so a crash skips one and never uses one
    /// twice.
    fn send(&mut self, home: &dyn Home, store: &dyn Storage) -> Result<(), Trouble> {
        if !self.state.unsent {
            return Ok(());
        }
        self.state.seq += 1;
        let payload = self.state.payload(home.now()).to_bytes();
        let bytes = self.keys.seal(&payload).map_err(Trouble::Folder)?;
        self.state.digest = crate::sha(&bytes);
        home.save(&self.state).map_err(Trouble::Here)?;
        let name = self.state.file.clone();
        store
            .replace(&name, &bytes)
            .map_err(|e| folder_trouble(&e))?;
        (self.state.unsent, self.state.wrote) = (false, true);
        self.state.told = self.state.seen();
        if let Some(o) = (store.list().ok()).and_then(|l| l.into_iter().find(|o| o.name == name)) {
            let known = Known {
                size: o.size,
                stamp: o.stamp,
                status: Status::Read(self.state.dev.clone()),
            };
            self.state.files.insert(name, known);
        }
        home.save(&self.state).map_err(Trouble::Here)
    }

    fn report(&self, home: &dyn Home, local: &Local) -> Result<Report, Trouble> {
        let st = &self.state;
        let idx = local.index(&st.links);
        let back: std::collections::HashMap<&str, &str> = st
            .links
            .iter()
            .map(|(a, b)| (b.as_str(), a.as_str()))
            .collect();
        let rows = with_ctx(home, local, |c| st.rows(c))?;
        let waits = (rows.iter())
            .filter(|r| r.here && r.what == crate::item::What::Session)
            .filter_map(|r| {
                let (_, id) = crate::item::What::of(&r.key)?;
                let from = r.offers.first()?.files.first().cloned().unwrap_or_default();
                Some(((*back.get(id).unwrap_or(&id)).to_owned(), from))
            })
            .collect();
        Ok(Report {
            rows,
            waits,
            computers: computers(st),
            hidden: st.hidden.len(),
            local_kinds: idx.local_kinds,
            unfit: idx
                .skipped
                .len()
                .saturating_sub(idx.local_kinds + idx.teams),
            unsent: st.unsent,
            back: st.undo.last().map(|g| Last {
                at: g.at,
                items: g.items.len(),
                new: (g.items.values())
                    .filter(|b| b.was.is_none() && b.now.is_some())
                    .count(),
                kept: (g.items.values().next())
                    .filter(|_| g.theirs)
                    .map(|b| crate::names::plain(&b.name, 80)),
            }),
            full: st.full.len(),
            fresh: (st.fresh.iter())
                .filter(|(k, _)| idx.items.contains_key(*k))
                .filter_map(|(k, from)| {
                    let (what, id) = crate::item::What::of(k)?;
                    let id = back.get(id).copied().unwrap_or(id);
                    Some((what, id.to_owned(), from.clone()))
                })
                .collect(),
            ..Report::default()
        })
    }

    /// The report of the present state, without touching the folder.
    pub fn look(&self, home: &dyn Home) -> Result<Report, Trouble> {
        let local = home.local().map_err(Trouble::Here)?;
        self.report(home, &local)
    }

    /// Takes in what is new and works out what may be applied. `rewrite`: the folder was emptied and the person wants this
    /// computer's data in it again. Nothing has happened when it returns [`Begun::Ask`].
    pub fn begin_pass(
        &mut self,
        home: &dyn Home,
        store: &dyn Storage,
        go: Go,
        rewrite: bool,
    ) -> Result<Begun, Trouble> {
        let local = self.settle(home)?;
        let objects = store.list().map_err(|e| folder_trouble(&e))?;
        if objects.is_empty() && self.state.wrote && !rewrite {
            return Err(Trouble::Emptied);
        }
        // On a copy: when a question comes first, nothing of this has happened.
        let mut st = self.state.clone();
        let mut intake = Intake::default();
        let missing =
            read_files(&mut st, &objects, store, &self.keys, &mut intake).map_err(Trouble::Here)?;
        let taken = self.taken;
        let planned =
            with_ctx(home, &local, |c| st.plan(intake, c, go, taken))?.map_err(Trouble::Here)?;
        let ready = match planned {
            Planned::Ask(t) => {
                return Ok(Begun::Ask(Box::new(Report {
                    ask: Some(t),
                    missing,
                    ..self.report(home, &local)?
                })));
            }
            Planned::Ready(r) => r,
        };
        let p = self.begin(home, st, ready.changes, go.take)?;
        Ok(Begun::Apply(Box::new(Pending {
            took: ready.took,
            big: ready.big,
            notes: ready.notes,
            missing,
            confirmed: go.take,
            ..p
        })))
    }

    pub fn pass(
        &mut self,
        home: &dyn Home,
        store: &dyn Storage,
        go: Go,
        rewrite: bool,
    ) -> Result<Report, Trouble> {
        match self.begin_pass(home, store, go, rewrite)? {
            Begun::Ask(r) => Ok(*r),
            Begun::Apply(p) => self.through(home, store, *p),
        }
    }

    /// Works out what a person's step changes here.
    pub fn begin_step(&mut self, home: &dyn Home, step: &Step) -> Result<Pending, Trouble> {
        let local = self.settle(home)?;
        let mut st = self.state.clone();
        let mut left = Vec::new();
        let changes = with_ctx(home, &local, |c| match step {
            Step::Decide(picks) => st.decide(picks, c),
            Step::Unhide => st.unhide(c),
            Step::Revert => st.revert(c),
            Step::TakeBack => {
                let (changes, l) = st.take_back(c);
                left = l;
                changes
            }
        })?;
        let p = self.begin(home, st, changes, *step != Step::Unhide)?;
        Ok(Pending { left, ..p })
    }

    pub fn step(
        &mut self,
        home: &dyn Home,
        store: &dyn Storage,
        step: &Step,
    ) -> Result<Report, Trouble> {
        let p = self.begin_step(home, step)?;
        let r = self.through(home, store, p)?;
        if *step != Step::TakeBack {
            return Ok(r);
        }
        // What was taken back is an edit like any other: it goes to the others now.
        let go = Go {
            send: true,
            ..Go::default()
        };
        Ok(Report {
            left: r.left,
            ..self.pass(home, store, go, false)?
        })
    }

    /// Sends what changed here and takes nothing: for the end of a run. Many deletions aren't sent without a yes.
    pub fn push(&mut self, home: &dyn Home, store: &dyn Storage) -> Result<(), Trouble> {
        let local = self.settle(home)?;
        let mut st = self.state.clone();
        let planned = with_ctx(home, &local, |c| {
            st.plan(Intake::default(), c, Go::default(), Tally::default())
        })?;
        if let Planned::Ready(_) = planned.map_err(Trouble::Here)? {
            // Whatever could be taken now is found again by the next pass.
            st.intent = None;
            self.state = st;
            self.send(home, store)?;
        }
        Ok(())
    }

    /// The person looked at these items (opened the editor, connected, used the snippet): their mark goes (M10).
    pub fn looked_at(&mut self, home: &dyn Home, what: crate::item::What, id: &str) {
        let key = what.key(crate::item::shared(&self.state.links, id));
        if self.state.fresh.remove(&key).is_some() {
            let _ = home.save(&self.state);
        }
    }

    /// The passphrase, to show it again.
    pub fn passphrase(&self, home: &dyn Home) -> Result<Zeroizing<String>, Trouble> {
        let s = home.secret(&self.state.secret).map_err(Trouble::Key)?;
        s.map(|s| s.passphrase)
            .ok_or_else(|| Trouble::Key("no key in the keychain".into()))
    }

    /// Takes over a key: the keychain first, then the state that names it, and memory only when both are on the disk.
    fn use_keys(
        &mut self,
        home: &dyn Home,
        mut keys: Keys,
        passphrase: Zeroizing<String>,
    ) -> Result<(), Trouble> {
        let id = format!("sync-{}", crate::random_id().map_err(Trouble::Key)?);
        let secret = Secrets {
            data_key: keys.data_key(),
            passphrase,
        };
        let slot = keys.slot().map_err(Trouble::Key)?;
        home.keep_secret(&id, &secret).map_err(Trouble::Key)?;
        let mut st = self.state.clone();
        let old = std::mem::replace(&mut st.secret, id.clone());
        st.slot = hex(&slot);
        st.old_keys.push(hex(&self.keys.key_id()));
        let over = st.old_keys.len().saturating_sub(MAX_COMPUTERS);
        st.old_keys.drain(..over);
        // Whoever comes back does so under the new key. Nobody of before keeps a place.
        st.forget_peers(&BTreeSet::new());
        st.unsent = true;
        if let Err(e) = home.save(&st) {
            let _ = home.forget_secret(&id);
            return Err(Trouble::Here(e));
        }
        self.state = st;
        self.keys = keys;
        // The old one opens nothing that is still needed. Left behind it does no harm.
        let _ = home.forget_secret(&old);
        Ok(())
    }

    /// A new passphrase: the own file goes under it and the other computers' files are removed, so they have to type it
    /// before they take part again. Call after a [`Sync::pass`] that took everything in.
    pub fn change_passphrase(
        &mut self,
        home: &dyn Home,
        store: &dyn Storage,
        kdf: KdfParams,
    ) -> Result<Zeroizing<String>, Trouble> {
        let passphrase = crate::seal::new_passphrase().map_err(Trouble::Key)?;
        let slot = unhex(&self.state.slot).unwrap_or_default();
        let mut keys = Keys::from_slot(&slot, &self.keys.data_key()).map_err(Trouble::Key)?;
        keys.rekey(&passphrase, kdf).map_err(Trouble::Key)?;
        self.use_keys(home, keys, passphrase.clone())?;
        self.send(home, store)?;
        for o in store.list().map_err(|e| folder_trouble(&e))? {
            let ours = (self.state.files.get(&o.name)).is_some_and(|k| {
                matches!(
                    k.status,
                    Status::Read(_) | Status::Old(_) | Status::OldPassphrase
                )
            });
            if o.name != self.state.file && ours {
                store.remove(&o.name).map_err(|e| folder_trouble(&e))?;
                self.state.files.remove(&o.name);
            }
        }
        home.save(&self.state).map_err(Trouble::Here)?;
        Ok(passphrase)
    }

    /// The passphrase was changed on another computer and is typed here.
    pub fn retype(
        &mut self,
        home: &dyn Home,
        store: &dyn Storage,
        passphrase: &str,
        go: &mut dyn FnMut(usize, usize) -> bool,
    ) -> Result<(), JoinFailed> {
        let passphrase =
            crate::seal::clean_passphrase(passphrase).ok_or(JoinError::WrongPassphrase)?;
        let mut objects = store.list().map_err(|e| folder_trouble(&e))?;
        objects.retain(|o| {
            (self.state.files.get(&o.name)).is_some_and(|k| k.status == Status::OtherKey)
        });
        let keys = Keys::join(&some_files(store, &objects), &passphrase, go)?;
        self.use_keys(home, keys, passphrase)?;
        // They are read again with the new key.
        self.state.files.clear();
        Ok(())
    }

    /// Removes another computer's file. It keeps what it has, and writes again unless the passphrase changes too.
    pub fn remove(
        &mut self,
        home: &dyn Home,
        store: &dyn Storage,
        dev: &str,
    ) -> Result<(), Trouble> {
        let files: Vec<String> = (self.state.files.iter())
            .filter(|(_, k)| matches!(&k.status, Status::Read(d) | Status::Old(d) if d == dev))
            .map(|(n, _)| n.clone())
            .filter(|n| *n != self.state.file)
            .collect();
        for n in files {
            store.remove(&n).map_err(|e| folder_trouble(&e))?;
            self.state.files.remove(&n);
        }
        home.save(&self.state).map_err(Trouble::Here)
    }

    /// Ends the connection. What is here stays here. The caller removes the state file after it.
    pub fn stop(
        self,
        home: &dyn Home,
        store: &dyn Storage,
        delete_file: bool,
    ) -> Result<(), Trouble> {
        if delete_file {
            store
                .remove(&self.state.file)
                .map_err(|e| folder_trouble(&e))?;
        }
        home.forget_secret(&self.state.secret).map_err(Trouble::Key)
    }
}

/// The files to try a passphrase on: the newest, few enough that nobody waits for a flood of them.
fn some_files(store: &dyn Storage, objects: &[Object]) -> Vec<Vec<u8>> {
    (objects.iter())
        .filter(|o| o.size <= MAX_FILE)
        .take(MAX_COMPUTERS)
        .filter_map(|o| store.read(&o.name, MAX_FILE).ok())
        .collect()
}

/// Why connecting failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JoinFailed {
    Join(JoinError),
    Trouble(Trouble),
}

impl From<JoinError> for JoinFailed {
    fn from(e: JoinError) -> Self {
        JoinFailed::Join(e)
    }
}

impl From<Trouble> for JoinFailed {
    fn from(e: Trouble) -> Self {
        JoinFailed::Trouble(e)
    }
}

/// A connection that is being made. Nothing is written, here or in the folder, until [`Joining::finish`].
pub struct Joining {
    state: State,
    keys: Keys,
    intake: Intake,
    missing: usize,
    pub passphrase: Zeroizing<String>,
}

/// What connecting would do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Preview {
    /// Into this computer at once.
    pub takes: Tally,
    /// The same on both sides.
    pub same: usize,
    /// From this computer to the folder.
    pub sends: usize,
    /// One here and one there with the same address and another name or folder.
    pub alike: usize,
    pub local_kinds: usize,
    pub unfit: usize,
    /// These wait after connecting.
    pub rows: Vec<Row>,
    pub computers: Vec<Computer>,
    pub notes: Notes,
    pub missing: usize,
}

impl Joining {
    /// For an empty folder: a new passphrase.
    pub fn new(name: &str, app: &str, folder: &str, kdf: KdfParams) -> Result<Joining, Trouble> {
        let passphrase = crate::seal::new_passphrase().map_err(Trouble::Key)?;
        let keys = Keys::create(&passphrase, kdf).map_err(Trouble::Key)?;
        let mut state = State::new(name, app).map_err(Trouble::Here)?;
        folder.clone_into(&mut state.folder);
        Ok(Joining {
            state,
            keys,
            intake: Intake::default(),
            missing: 0,
            passphrase,
        })
    }

    /// For a folder that other computers use.
    pub fn join(
        name: &str,
        app: &str,
        folder: &str,
        store: &dyn Storage,
        passphrase: &str,
        go: &mut dyn FnMut(usize, usize) -> bool,
    ) -> Result<Joining, JoinFailed> {
        let passphrase =
            crate::seal::clean_passphrase(passphrase).ok_or(JoinError::WrongPassphrase)?;
        let objects = store.list().map_err(|e| folder_trouble(&e))?;
        let keys = Keys::join(&some_files(store, &objects), &passphrase, go)?;
        let mut state = State::new(name, app).map_err(Trouble::Here)?;
        folder.clone_into(&mut state.folder);
        let mut intake = Intake::default();
        let missing =
            read_files(&mut state, &objects, store, &keys, &mut intake).map_err(Trouble::Here)?;
        Ok(Joining {
            state,
            keys,
            intake,
            missing,
            passphrase,
        })
    }

    pub fn preview(&self, home: &dyn Home, link: bool) -> Result<Preview, Trouble> {
        let local = home.local().map_err(Trouble::Here)?;
        let mut st = self.state.clone();
        let go = Go {
            send: true,
            take: true,
            link,
        };
        let intake = self.intake.clone();
        let planned = with_ctx(home, &local, |c| st.plan(intake, c, go, Tally::default()))?;
        let Planned::Ready(r) = planned.map_err(Trouble::Here)? else {
            return Ok(Preview::default());
        };
        let idx = local.index(&st.links);
        let sends = (idx.items.keys())
            .filter(|k| {
                (st.records.get(*k)).is_some_and(|r| r.v.contains_key(&st.dev) && r.v.len() == 1)
                    && !st.waiting.contains_key(*k)
            })
            .count();
        let rows = with_ctx(home, &local, |c| st.rows(c))?;
        let differ = rows.iter().filter(|r| r.here).count();
        Ok(Preview {
            takes: r.took,
            same: idx.items.len() - sends - differ.min(idx.items.len() - sends),
            sends,
            alike: r.alike,
            local_kinds: idx.local_kinds,
            unfit: idx
                .skipped
                .len()
                .saturating_sub(idx.local_kinds + idx.teams),
            rows,
            computers: computers(&st),
            notes: r.notes,
            missing: self.missing,
        })
    }

    /// Connects: the key goes into the keychain and a backup is made. The caller writes the changes and calls
    /// [`Sync::finish`], which writes the first file; then the decisions of the preview, as a [`Step::Decide`].
    pub fn begin(mut self, home: &dyn Home, link: bool) -> Result<(Sync, Pending), Trouble> {
        let slot = self.keys.slot().map_err(Trouble::Key)?;
        self.state.slot = hex(&slot);
        let secret = Secrets {
            data_key: self.keys.data_key(),
            passphrase: self.passphrase.clone(),
        };
        let local = home.local().map_err(Trouble::Here)?;
        let go = Go {
            send: true,
            take: true,
            link,
        };
        let mut st = self.state;
        let intake = self.intake;
        let planned = with_ctx(home, &local, |c| st.plan(intake, c, go, Tally::default()))?
            .map_err(Trouble::Here)?;
        let Planned::Ready(ready) = planned else {
            return Err(Trouble::Here("no plan".into()));
        };
        st.first = false;
        home.keep_secret(&st.secret, &secret)
            .map_err(Trouble::Key)?;
        let id = st.secret.clone();
        let mut sync = Sync {
            state: st.clone(),
            keys: self.keys,
            taken: Tally::default(),
        };
        let p = sync.begin(home, st, ready.changes, true).inspect_err(|_| {
            let _ = home.forget_secret(&id);
        })?;
        let p = Pending {
            took: ready.took,
            notes: ready.notes,
            missing: self.missing,
            confirmed: true,
            ..p
        };
        Ok((sync, p))
    }

    pub fn finish(
        self,
        home: &dyn Home,
        store: &dyn Storage,
        link: bool,
        picks: &[(String, Choice)],
    ) -> Result<(Sync, Report), Trouble> {
        let (mut sync, p) = self.begin(home, link)?;
        let mut r = sync.through(home, store, p)?;
        if !picks.is_empty() {
            let d = sync.step(home, store, &Step::Decide(picks.to_vec()))?;
            r = Report {
                took: r.took,
                notes: r.notes,
                ..d
            };
        }
        Ok((sync, r))
    }
}
