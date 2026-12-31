//! Team folders (TEAM-001), the part without a page: when a folder is looked at, one job at a time off the interface's
//! thread, writing what came in into the saved sessions, and what holds an open back. The rules are in `myxterm-team`; the
//! question before a connection is `teams_ask.rs`, the page `teams_page.rs`.
//!
//! What a person decides is written here at once and beats a look that runs: that one's answer is thrown away and it looks
//! again. No timer runs without a cause: a start, the window coming to the front, a button.

use super::*;
use crate::teams_disk::{self, Disk, POLICY, Stamp};
use myxterm_team::folder::{Folder, Storage};
use myxterm_team::keys::Private;
use myxterm_team::look::{BUDGET, Lists};
use myxterm_team::plan::{Changes, Choice, Ctx};
use myxterm_team::publish::Refused;
use myxterm_team::state::{State, Team};
use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The start is over before a folder is looked at.
const AFTER_START: Duration = Duration::from_secs(3);
/// Coming back to the window looks at the folders at most this often.
const LOOK_AGAIN: Duration = Duration::from_secs(10);
/// Another MyXterm writes now: after this time it is tried once more.
const TAKEN: Duration = Duration::from_secs(5);
/// "Look now" reads this many times what a look by itself reads.
const BY_HAND: usize = 16;
/// The first looks at a folder follow each other until everything was read, but no more than this many: a folder whose files
/// are touched all the time must not keep this computer busy (review R2 S13).
const IN_A_ROW: usize = 100;

/// How many looks have run.
#[cfg(test)]
pub(super) static LOOKS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
thread_local! {
    /// What another MyXterm does between reading and locking, once.
    pub(super) static MEANWHILE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}

#[derive(Default)]
pub(crate) struct Teams {
    /// Shared with the look that runs: a full team is some megabytes, and nothing on the interface's thread copies it for a look.
    pub(super) state: Arc<State>,
    /// `teams.json` was read, and how it was then.
    read: bool,
    stamp: Stamp,
    /// Why it can't be used, in words. Nothing is written until it can be read.
    broken: Option<String>,
    /// Counts what was decided or written here: a look that began before is out of date.
    epoch: u64,
    looking: bool,
    /// A job that writes into a folder runs: nothing is decided meanwhile.
    pub(super) writing: bool,
    /// Asked for while one ran: whether by hand, and a list of people that was agreed to.
    again: Option<(bool, Option<(String, String)>)>,
    /// The session editor was open: its save must not write over what comes in.
    later: bool,
    looked: Option<Instant>,
    /// Looks that followed right after each other because there was more to read.
    row: usize,
    /// The store's revision when the last look was written: with it and the folder unchanged there is nothing to do.
    settled: Option<u64>,
    /// Folders that couldn't be read at the last look: team, and the system's words.
    pub(super) trouble: BTreeMap<String, String>,
    /// When a folder was last read, by team.
    pub(super) at: BTreeMap<String, u64>,
    /// Sessions whose question was answered just now, while they are being opened.
    pub(super) permit: HashSet<String>,
    pub(super) ask: Option<teams_ask::Open>,
}

impl Teams {
    /// Why nothing is known of the teams, in words.
    pub(super) fn broken(&self) -> Option<&str> {
        self.broken.as_deref()
    }

    /// Takes what was read from `teams.json`. What can't be read changes nothing: the sessions keep their marks and their
    /// questions, and the file stays as it is.
    fn learn(&mut self, stamp: Stamp, state: Result<Option<State>, String>) {
        (self.read, self.stamp) = (true, stamp);
        match state {
            Ok(s) => (self.state, self.broken) = (Arc::new(s.unwrap_or_default()), None),
            Err(why) => (self.state, self.broken) = (Arc::default(), Some(why)),
        }
        self.epoch += 1;
        self.settled = None;
    }

    /// Another number: something about the teams may have changed.
    pub(super) fn epoch(&self) -> u64 {
        self.epoch
    }
}

/// What a look needs to know. It works on another thread from the folder to the bytes of `teams.json`.
struct Task {
    state: Arc<State>,
    sessions: Vec<Entry>,
    /// Nothing here has changed since the last look was written.
    idle: bool,
    disk: Disk,
    yes: Option<(String, String)>,
    budget: usize,
    now: u64,
}

/// What a look that runs was begun with.
struct Begun {
    /// Of the state, of the sessions and of the labels.
    of: (u64, Option<u64>, u64),
    now: u64,
    /// By hand, and a list of people the person has agreed to.
    asked: (bool, Option<(String, String)>),
}

/// What a look has made of it, for exactly the state and the sessions it began with.
struct Seen {
    state: Arc<State>,
    sessions: Changes,
    /// `teams.json`, when it says something new.
    bytes: Option<Vec<u8>>,
    /// Each team and why its folder couldn't be read.
    folders: Vec<(String, Option<String>)>,
    /// There is more to read of a first look.
    rest: bool,
    /// Nothing was new.
    quiet: bool,
}

impl Task {
    fn run(self) -> Result<Seen, String> {
        let yes_to = |t: &Team| {
            let yes = self.yes.as_ref().filter(|(id, _)| *id == t.id);
            yes.map(|(_, hash)| hash.as_str())
        };
        let looks: Vec<Look> = (self.state.teams.iter())
            .map(|t| looked_at(t.clone(), yes_to(t), self.budget, self.now))
            .collect();
        let more = |l: &Look| l.team.joining.as_ref().is_some_and(|j| !j.is_empty());
        let rest = looks.iter().any(|l| l.failed.is_none() && more(l));
        let quiet = self.idle && looks.iter().all(|l| l.same || l.failed.is_some());
        let mut next = State::clone(&self.state);
        let mut folders = Vec::new();
        for l in looks {
            let t = next.teams.iter_mut().find(|t| t.id == l.team.id);
            folders.push((l.team.id.clone(), l.failed));
            if let (Some(t), (_, None)) = (t, &folders[folders.len() - 1]) {
                *t = l.team;
            }
        }
        let mut list = self.sessions.clone();
        if !quiet {
            let tunnels = self.disk.tunnels()?;
            let labels = myxterm_sessions::env_labels::installed();
            for (id, _) in &folders {
                let ch = next.settle(
                    id,
                    &Ctx {
                        sessions: &list,
                        labels: &labels,
                        tunnels: &tunnels,
                        now: self.now,
                    },
                );
                ch.apply(&mut list).map_err(|_| stale())?;
            }
        }
        Ok(Seen {
            bytes: (!quiet && next != *self.state).then(|| next.to_bytes()),
            sessions: Changes::between(&self.sessions, &list),
            state: Arc::new(next),
            folders,
            rest,
            quiet,
        })
    }
}

/// A look at one folder that has ended.
struct Look {
    team: Team,
    /// Nothing in it is new.
    same: bool,
    failed: Option<String>,
}

fn looked_at(mut team: Team, yes: Option<&str>, budget: usize, now: u64) -> Look {
    let mut before = team.clone();
    let done = teams_disk::open(&team.folder)
        .map_err(|e| teams_words::bad_folder(&e))
        .and_then(|f| team.look(&f, yes, budget, now).map_err(|e| e.to_string()));
    before.found.clone_from(&team.found);
    Look {
        same: done.is_ok() && before == team,
        failed: done.err(),
        team,
    }
}

/// The folder of a team, for a job that writes or joins.
pub(super) fn folder(path: &str) -> Result<Folder, Refused> {
    teams_disk::open(path).map_err(|e| Refused::Folder(teams_words::bad_folder(&e)))
}

/// A team's folder and what this computer knows, for a job that writes.
pub(super) struct Bench<'a> {
    pub state: &'a mut State,
    pub now: u64,
}

impl Bench<'_> {
    /// `f` with the team, its folder and this computer's key for it.
    pub fn with(
        &mut self,
        team: &str,
        f: impl FnOnce(&mut Team, &dyn Storage, &Private, u64) -> Result<(), Refused>,
    ) -> Result<(), Refused> {
        let now = self.now;
        let t = (self.state.teams.iter_mut()).find(|t| t.id == team);
        let t = t.ok_or(Refused::NoTeam)?;
        let key = teams_disk::key(&t.secret).map_err(Refused::System)?;
        let folder = folder(&t.folder)?;
        f(t, &folder, &key, now)
    }
}

/// Why team folders can't be used here at all, in words.
pub(super) fn unavailable() -> Option<String> {
    if let Some(why) = settings_page::Policy::current().lock_of(POLICY) {
        return Some(why.to_owned());
    }
    Disk::here().err()
}

pub(super) fn busy_text() -> String {
    tr!("MyXterm is writing into a team folder. Try again in a moment.").into()
}

fn taken_text() -> String {
    tr!("Another MyXterm is working with your team folders. Try again in a moment.").into()
}

impl Workspace {
    /// In `new`: reads what is known, after the first frame.
    pub(super) fn teams_at_start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.on_next_frame(window, |_, _, cx| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(AFTER_START).await;
                let _ = this.update(cx, |ws, cx| ws.teams_begin(cx));
            })
            .detach();
        });
    }

    pub(super) fn teams_begin(&mut self, cx: &mut Context<Self>) {
        // Read off the interface's thread, once: later it is read again only when another MyXterm has written it.
        let read = cx.background_spawn(async {
            let disk = Disk::here().ok()?;
            Some((disk.stamp(), disk.state()))
        });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            let _ = this.update(cx, |ws, cx| {
                if let Some((stamp, state)) = read.filter(|_| !ws.teams.read) {
                    ws.teams.learn(stamp, state);
                }
                ws.teams_go_on(cx);
            });
        })
        .detach();
    }

    fn teams_go_on(&mut self, cx: &mut Context<Self>) {
        if self.teams_fresh().is_ok() && !self.teams.state.teams.is_empty() {
            #[cfg(feature = "agents")]
            self.agents_sync_profiles(cx);
            self.teams_look(false, cx);
        }
    }

    /// Reads `teams.json` unless it is known already. Another MyXterm may have written it.
    pub(super) fn teams_fresh(&mut self) -> Result<Disk, String> {
        if let Some(why) = unavailable() {
            return Err(why);
        }
        let disk = Disk::here()?;
        let stamp = disk.stamp();
        // One that couldn't be read is tried again: another program may only have held it for a moment (review R3 S3).
        if !self.teams.read || stamp != self.teams.stamp || self.teams.broken.is_some() {
            let state = disk.state();
            self.teams.learn(stamp, state);
        }
        match &self.teams.broken {
            None => Ok(disk),
            Some(why) => Err(why.clone()),
        }
    }

    /// The team of a session, when it is known here.
    pub(super) fn team_of(&self, e: &Entry) -> Option<&Team> {
        self.teams.state.team(&e.team.as_ref()?.team)
    }

    /// Whether an AI agent may be offered this session (review S5): of a team only when the person has compared its code.
    /// New and moved ones are refused where agents connect.
    #[cfg_attr(not(feature = "agents"), allow(dead_code))]
    pub(super) fn team_lets_agents(&self, e: &Entry) -> bool {
        e.team.is_none() || self.team_of(e).is_some_and(|t| t.checked)
    }

    /// The main window came to the front.
    pub(super) fn teams_activated(&mut self, cx: &mut Context<Self>) {
        if self.teams.state.teams.is_empty() && self.teams.broken.is_none() {
            return;
        }
        let now = Instant::now();
        let fresh = (self.teams.looked).is_some_and(|t| now.duration_since(t) < LOOK_AGAIN);
        if !fresh {
            self.teams.looked = Some(now);
            self.teams_look(false, cx);
        }
    }

    /// Runs after every change of the workspace.
    pub(super) fn teams_after_change(&mut self, cx: &mut Context<Self>) {
        if self.teams.later && self.editor.is_none() {
            self.teams.later = false;
            self.teams_look(false, cx);
        }
    }

    /// Looks at every team's folder.
    pub(super) fn teams_look(&mut self, by_hand: bool, cx: &mut Context<Self>) {
        self.teams.row = 0;
        self.teams_look_with(by_hand, None, cx);
    }

    /// `yes`: the team and the list of people the person has agreed to.
    pub(super) fn teams_look_with(
        &mut self,
        by_hand: bool,
        yes: Option<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        if self.teams.looking || self.teams.writing {
            let (hand, old) = self.teams.again.take().unwrap_or_default();
            self.teams.again = Some((by_hand || hand, yes.or(old)));
            return;
        }
        if self.editor.is_some() {
            self.teams.later = true;
            return;
        }
        let Ok(disk) = self.teams_fresh() else { return };
        let Some(store) = self
            .store
            .as_ref()
            .filter(|_| !self.teams.state.teams.is_empty())
        else {
            return;
        };
        let revision = store.revision();
        let task = Task {
            state: self.teams.state.clone(),
            sessions: store.entries().to_vec(),
            idle: self.teams.settled == Some(revision),
            disk,
            yes,
            budget: if by_hand { BUDGET * BY_HAND } else { BUDGET },
            now: crate::file_list::now_secs(),
        };
        self.teams.looking = true;
        #[cfg(test)]
        LOOKS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let begun = Begun {
            of: self.teams_of(),
            now: task.now,
            asked: (by_hand, task.yes.clone()),
        };
        let seen = cx.background_spawn(async move { task.run() });
        cx.spawn(async move |this, cx| {
            let seen = seen.await;
            let _ = this.update(cx, |ws, cx| ws.teams_seen(seen, begun, cx));
        })
        .detach();
        cx.notify();
    }

    fn teams_seen(&mut self, seen: Result<Seen, String>, begun: Begun, cx: &mut Context<Self>) {
        self.teams.looking = false;
        let again = self.teams.again.take();
        if self.editor.is_some() {
            self.teams.later = true;
            return;
        }
        let ended = seen.and_then(|s| self.teams_take_in(s, &begun, cx));
        let rest = match ended {
            Ok(Some(rest)) => rest && self.teams.row <= IN_A_ROW,
            // What was asked for stays asked for: a list agreed to is named by its hash.
            Ok(None) => {
                let (hand, yes) = again.unwrap_or_default();
                let (by_hand, agreed) = begun.asked;
                return self.teams_look_with(hand || by_hand, yes.or(agreed), cx);
            }
            Err(e) => {
                eprintln!("myxterm: teams: {e}"); // l10n: not-ui stderr log
                false
            }
        };
        if rest || again.is_some() {
            let (hand, yes) = again.unwrap_or_default();
            self.teams_look_with(hand, yes, cx);
        }
        cx.notify();
    }

    /// The numbers of what a look is made from.
    fn teams_of(&self) -> (u64, Option<u64>, u64) {
        (
            self.teams.epoch,
            self.store.as_ref().map(|s| s.revision()),
            myxterm_sessions::env_labels::generation(),
        )
    }

    /// Takes over what a look has found; `true`: there is more to read. `None`: somebody decided something meanwhile, here or
    /// in another MyXterm, or a session or a label was changed, so that it doesn't fit any more and nothing was taken.
    fn teams_take_in(
        &mut self,
        s: Seen,
        begun: &Begun,
        cx: &mut Context<Self>,
    ) -> Result<Option<bool>, String> {
        self.teams_fresh()?;
        if self.teams_of() != begun.of {
            return Ok(None);
        }
        if s.quiet {
            self.teams.state = s.state;
        } else {
            let Some((disk, _lock)) = self.teams_locked()? else {
                self.teams_try_again(begun.asked.clone(), cx);
                return Err(taken_text());
            };
            if self.teams_of() != begun.of {
                return Ok(None);
            }
            self.teams_put(&disk, s.state, &s.sessions, s.bytes, cx)?;
            self.teams.settled = self.store.as_ref().map(|s| s.revision());
        }
        self.teams.row += 1;
        for (id, failed) in s.folders {
            match failed {
                Some(e) => {
                    self.teams.trouble.insert(id, e);
                }
                None => {
                    self.teams.trouble.remove(&id);
                    self.teams.at.insert(id, begun.now);
                }
            }
        }
        Ok(Some(s.rest))
    }

    /// The state as it is on the disk, and the right to write it: nobody else does until the file is dropped. `None`: another
    /// MyXterm writes now. Read only before the lock, what that one wrote in between would be overwritten.
    fn teams_locked(&mut self) -> Result<Option<(Disk, File)>, String> {
        let disk = self.teams_fresh()?;
        #[cfg(test)]
        if let Some(f) = MEANWHILE.take() {
            f();
        }
        let Some(lock) = disk.lock()? else {
            return Ok(None);
        };
        self.teams_fresh()?;
        Ok(Some((disk, lock)))
    }

    /// Writes what `f` makes of the state and of the sessions. `f` gets the state as it is on the disk now, and gives the
    /// sessions as they are to be.
    pub(super) fn teams_write(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&Ctx<'_>, &mut State) -> Result<Vec<Entry>, String>,
    ) -> Result<(), String> {
        if self.editor.is_some() {
            return Err(tr!("Close the session editor first.").into());
        }
        let Some((disk, _lock)) = self.teams_locked()? else {
            self.teams_try_again((false, None), cx);
            return Err(taken_text());
        };
        let tunnels = disk.tunnels()?;
        let gone_store = || tr!("The saved sessions can't be read.").to_owned();
        let store = self.store.as_ref().ok_or_else(gone_store)?;
        let labels = myxterm_sessions::env_labels::installed();
        let mut next = State::clone(&self.teams.state);
        let list = f(
            &Ctx {
                sessions: store.entries(),
                labels: &labels,
                tunnels: &tunnels,
                now: crate::file_list::now_secs(),
            },
            &mut next,
        )?;
        let ch = Changes::between(store.entries(), &list);
        let bytes = (next != *self.teams.state).then(|| next.to_bytes());
        self.teams_put(&disk, Arc::new(next), &ch, bytes, cx)
    }

    /// Writes both, with the lock held: the sessions first, then `bytes`, which are `next`.
    fn teams_put(
        &mut self,
        disk: &Disk,
        next: Arc<State>,
        ch: &Changes,
        bytes: Option<Vec<u8>>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if !ch.is_empty() {
            self.teams_write_sessions(disk, &next, ch, cx)?;
        }
        if let Some(bytes) = bytes {
            // The marks in the sessions hold without it, and the next look finds the same again.
            disk.save_bytes(&bytes)?;
        }
        self.teams.state = next;
        self.teams.stamp = disk.stamp();
        self.teams.epoch += 1;
        if !ch.is_empty() {
            self.sync_safety(cx);
            #[cfg(feature = "agents")]
            {
                self.agents_rerouted(&[ch.rerouted(), ch.gone()].concat());
                self.agents_sync_profiles(cx);
            }
            cx.refresh_windows();
        }
        cx.notify();
        Ok(())
    }

    /// Before the sessions: what must be true already when one of them leads elsewhere.
    fn teams_write_sessions(
        &mut self,
        disk: &Disk,
        next: &State,
        ch: &Changes,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let (gone, rerouted) = (ch.gone(), ch.rerouted());
        // What goes off with a new place can be put back also when MyXterm ends right after the sessions were written. The rest
        // of the state comes after them: written first, sessions that never came in would look as if they had been deleted.
        if !rerouted.is_empty() {
            let mut kept = State::clone(&self.teams.state);
            for t in &mut kept.teams {
                let Some(n) = next.team(&t.id) else { continue };
                for (id, h) in &mut t.sessions {
                    if let Some(off) = n.sessions.get(id).and_then(|n| n.off.as_ref()) {
                        h.off = Some(off.clone());
                    }
                }
            }
            disk.save(&kept)?;
        }
        if !gone.is_empty() {
            self.keep_removed(&gone, &[])?;
        }
        self.sync_bind(&[&rerouted[..], &gone].concat());
        if !rerouted.is_empty() {
            self.sync_tunnels(&rerouted, cx)?;
            // A listener other computers can reach was allowed for the old place.
            let mut asked = false;
            for id in &rerouted {
                asked |= self.forward_consent.set_session(id, &[]);
            }
            if asked {
                self.forward_consent.save()?;
            }
            knock_first::forget(&rerouted)?;
        }
        let store = (self.store.as_mut())
            .ok_or_else(|| tr!("The saved sessions can't be read.").to_owned())?;
        (store.rewrite(|s, _, _| ch.apply(s)))
            .map_err(|e| e.to_string())?
            .map_err(|_| stale())
    }

    fn teams_try_again(
        &mut self,
        (hand, yes): (bool, Option<(String, String)>),
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TAKEN).await;
            let _ = this.update(cx, |ws, cx| ws.teams_look_with(hand, yes, cx));
        })
        .detach();
    }

    /// Does what the person answered, all with one write. Each: team, session of the team, the answer, and the version that
    /// was shown.
    pub(super) fn teams_decide(
        &mut self,
        what: &[(String, String, Choice, Option<String>)],
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.teams.writing {
            return Err(busy_text());
        }
        self.teams_write(cx, |ctx, next| {
            let mut list = ctx.sessions.to_vec();
            for (team, id, choice, seen) in what {
                let now = Ctx {
                    sessions: &list,
                    ..*ctx
                };
                let ch = next.decide(team, id, *choice, seen.as_deref(), &now);
                let ch = ch.map_err(|_| stale())?;
                ch.apply(&mut list).map_err(|_| stale())?;
            }
            Ok(list)
        })
    }

    /// A job that writes into a folder or the keychain: `f` runs on another thread with a copy of the state. `then` runs here,
    /// after what `f` changed was saved.
    pub(super) fn teams_job<T: Send + 'static>(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Bench<'_>) -> Result<T, Refused> + Send + 'static,
        then: impl FnOnce(&mut Workspace, Result<T, String>, &mut Context<Workspace>) + 'static,
    ) {
        if self.teams.writing {
            return then(self, Err(busy_text()), cx);
        }
        let (disk, lock) = match self.teams_locked() {
            Ok(Some(d)) => d,
            Ok(None) => return then(self, Err(taken_text()), cx),
            Err(e) => return then(self, Err(e), cx),
        };
        self.teams.writing = true;
        // A look that runs now read the folder before this.
        self.teams.epoch += 1;
        let state = self.teams.state.clone();
        let now = crate::file_list::now_secs();
        let ran = cx.background_spawn(async move {
            let mut state = State::clone(&state);
            let mut bench = Bench {
                state: &mut state,
                now,
            };
            let done = f(&mut bench).map_err(|e| teams_words::refused(&e));
            // Also after an error: what was written before it is true.
            let saved = disk.save(&state);
            let stamp = disk.stamp();
            drop(lock);
            (state, stamp, done.and_then(|t| saved.map(|()| t)))
        });
        cx.spawn(async move |this, cx| {
            let (state, stamp, done) = ran.await;
            let _ = this.update(cx, |ws, cx| {
                let t = &mut ws.teams;
                (t.state, t.stamp, t.writing) = (Arc::new(state), stamp, false);
                t.epoch += 1;
                t.settled = None;
                then(ws, done, cx);
                let (hand, yes) = ws.teams.again.take().unwrap_or_default();
                ws.teams_look_with(hand, yes, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Sessions that wait for an answer, and things to know about the folders: for the number at the page.
    pub(super) fn teams_waiting(&self) -> usize {
        (self.teams.state.teams.iter())
            .map(|t| {
                let lists = usize::from(matches!(t.found.lists, Lists::Ask(_)));
                t.sessions.values().filter(|h| h.waiting.is_some()).count() + lists
            })
            .sum()
    }

    /// Whether a question about session `id` was answered just now.
    pub(super) fn teams_let_through(&self, id: &str) -> bool {
        self.teams.permit.contains(id)
    }

    /// What the editor says under the notes of a team's session, and whether the team has changed them since they were seen
    /// (review R2 S12): "the address has moved, connect to … by hand" is an attack that needs no other field.
    pub(super) fn team_notes_text(&self, e: &Entry) -> Option<(String, bool)> {
        let t = self.team_of(e)?;
        let n = t.notes_of(e)?;
        let team = teams_words::plain(&t.name);
        let who = match n.by.map(teams_words::plain) {
            Some(p) => tr!(
                "These notes are from your team \u{201c}{team}\u{201d}, signed by {person}.",
                team = team,
                person = p
            ),
            None => tr!(
                "These notes are from your team \u{201c}{team}\u{201d}.",
                team = team
            ),
        };
        let changed = tr!("They have changed since you looked at them last.");
        Some(if n.changed {
            (format!("{who} {changed}"), true)
        } else {
            (who, false)
        })
    }

    /// The person has seen the notes of session `id` as they are now.
    pub(super) fn teams_notes_seen(&mut self, id: &str, cx: &mut Context<Self>) {
        let mark = self.entry_by_id(id).and_then(|e| e.team.clone());
        let Some(m) = mark.filter(|_| !self.teams.writing) else {
            return;
        };
        let entry = self.entry_by_id(id);
        let changed = entry.and_then(|e| self.team_of(e)?.notes_of(e));
        if !changed.is_some_and(|n| n.changed) {
            return;
        }
        let seen = self.teams_write(cx, |ctx, next| {
            next.notes_seen(&m.team, &m.id);
            Ok(ctx.sessions.to_vec())
        });
        if let Err(e) = seen {
            eprintln!("myxterm: teams: {e}"); // l10n: not-ui stderr log
        }
    }

    /// Whether the team has removed this session, and it is here all the same: an older file of the sessions was put back.
    pub(super) fn team_removed(&self, e: &Entry) -> bool {
        let m = e.team.as_ref();
        (m.and_then(|m| self.team_of(e)?.sessions.get(&m.id))).is_some_and(|h| h.gone)
    }

    /// The sidebar's mark for a session of a team that nobody has opened, or that the team has moved, removed or written
    /// other notes for.
    pub(super) fn team_mark(&self, e: &Entry) -> Option<gpui::Stateful<gpui::Div>> {
        use myxterm_sessions::Ask;
        let m = e.team.as_ref()?;
        let notes = || self.team_of(e).and_then(|t| t.notes_of(e));
        let (text, tip) = match m.ask {
            Ask::No if self.team_removed(e) => (
                tr!(ctx = "team mark", "Removed"),
                tr!(
                    "Removed by the team. It is still here because an older file of your sessions came back."
                ),
            ),
            Ask::No if notes().is_some_and(|n| n.changed) => (
                tr!(ctx = "team mark", "Notes"),
                tr!("Your team has changed the notes of this session."),
            ),
            Ask::No => return None,
            Ask::New => (
                tr!(ctx = "sync mark", "New"),
                tr!("New from your team: MyXterm asks before it connects."),
            ),
            Ask::Changed => (
                tr!(ctx = "team mark", "Moved"),
                tr!("Your team has moved it: MyXterm asks before it connects."),
            ),
        };
        Some(
            div()
                .id("team-mark")
                .debug_selector(|| "team-mark".into())
                .flex_none()
                .whitespace_nowrap()
                .tooltip(crate::files_panel::tip(tip.to_owned(), &[]))
                .text_size(px(size::CAPTION))
                .text_color(c(color::TEXT_SECONDARY))
                .child(text),
        )
    }

    /// Folder `path` among the sessions was renamed: when it is a team's, new sessions go there from now on.
    pub(super) fn teams_folder_renamed(&mut self, path: &[String], name: &str) {
        let [root] = path else { return };
        let ours: HashSet<String> = (self.saved_entries().iter())
            .filter(|e| e.folder.first().is_some_and(|f| f == name))
            .filter_map(|e| Some(e.team.as_ref()?.team.clone()))
            .collect();
        let Ok(Some((disk, _lock))) = self.teams_locked() else {
            return;
        };
        let mut changed = false;
        for t in &mut Arc::make_mut(&mut self.teams.state).teams {
            if t.root == *root && (ours.contains(&t.id) || t.sessions.values().all(|h| !h.here)) {
                name.clone_into(&mut t.root);
                changed = true;
            }
        }
        if changed {
            self.teams.epoch += 1;
            // Without it the next look takes the new folder for the person's own choice, session by session.
            if let Err(e) = disk.save(&self.teams.state) {
                eprintln!("myxterm: teams: {e}"); // l10n: not-ui stderr log
            }
            self.teams.stamp = disk.stamp();
        }
    }

    /// The top folders among the sessions.
    pub(super) fn teams_tops(&self) -> HashSet<String> {
        (self.store.as_ref().into_iter())
            .flat_map(|s| s.folders())
            .filter_map(|f| f.first().cloned())
            .collect()
    }

    /// A change of the session list was undone; `before`: its top folders until then. A team's folder that got its old name
    /// back with that has it for new sessions too.
    pub(super) fn teams_undone(&mut self, before: &HashSet<String>) {
        if self.teams.state.teams.is_empty() {
            return;
        }
        let now = self.teams_tops();
        let new: Vec<&String> = now.difference(before).collect();
        let back: Vec<(String, String)> = (self.teams.state.teams.iter())
            .filter(|t| before.contains(&t.root) && !now.contains(&t.root))
            .filter_map(|t| {
                let ours = |e: &&Entry| e.team.as_ref().is_some_and(|m| m.team == t.id);
                let tops: HashSet<&String> = (self.saved_entries().iter())
                    .filter(ours)
                    .filter_map(|e| e.folder.first())
                    .collect();
                let to = match (tops.len(), &new[..]) {
                    (1, _) => tops.into_iter().next()?,
                    (0, [one]) => one,
                    _ => return None,
                };
                (new.contains(&to)).then(|| (t.root.clone(), to.clone()))
            })
            .collect();
        for (from, to) in back {
            self.teams_folder_renamed(&[from], &to);
        }
    }
}

pub(super) fn stale() -> String {
    tr!("Something has changed meanwhile. Look again and decide.").into()
}
