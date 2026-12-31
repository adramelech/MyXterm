//! Sync of sessions through a folder (SYNC-001), the part without a page: when it runs, one job at a time off the
//! interface's thread, writing what came in, and what a change means for tabs that are open. The rules are in
//! `myxterm-sync`; the page is `sync_page.rs`.
//!
//! A job has two halves on a background thread; between them the stores are written here, because the workspace has them in
//! memory. No timer runs without a cause: a start, a save, the window coming to the front.

use super::*;
use crate::sync_disk::{Disk, POLICY, Stamp};
use myxterm_sync::engine::{
    Begun, Home as _, JoinFailed, Pending, Report, Step, Sync, Trouble, quiet,
};
use myxterm_sync::folder::{Folder, Object, Storage as _};
use myxterm_sync::item::What;
use myxterm_sync::plan::{Changes, Go, Tally};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// The start is over before the folder is looked at.
const AFTER_START: Duration = Duration::from_secs(3);
/// Several edits in a row are one file.
const AFTER_SAVE: Duration = Duration::from_secs(5);
/// Coming back to the window looks at the folder at most this often.
const LOOK_AGAIN: Duration = Duration::from_secs(10);
/// The quit waits this long for the last changes. What isn't sent goes at the next start.
const AT_QUIT: Duration = Duration::from_secs(2);

/// How many jobs have run.
#[cfg(test)]
pub(super) static JOBS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// An open connection at rest.
pub(super) struct Core {
    pub sync: Sync,
    /// The settings files as the last pass saw them.
    stamp: Option<Stamp>,
    /// The folder when a pass asked a question instead: asked again only when something has changed.
    asked: Option<Vec<Object>>,
    /// Icons came in that no window has drawn yet.
    pictures: bool,
}

impl Core {
    pub(super) fn new(sync: Sync) -> Core {
        Core {
            sync,
            stamp: None,
            asked: None,
            pictures: false,
        }
    }

    /// The user's own icons, after the items that name them. Nothing in it can fail the pass.
    fn exchange_pictures(&mut self, disk: &Disk, folder: &Folder) {
        let came = (self.sync).pictures(disk, &folder.pictures(), &crate::own_icons::Shelf);
        self.pictures |= came > 0;
    }
}

/// What there is to do, in the order it is done.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Job {
    /// `by_hand`: "Sync now", so it says something also when nothing happens.
    Pass {
        go: Go,
        rewrite: bool,
        by_hand: bool,
    },
    Step(Step),
    /// The folder has moved: the one that was picked.
    Folder(std::path::PathBuf),
    /// The person has looked at new items (M10).
    Looked(Vec<(What, String)>),
    /// Read the passphrase from the keychain, to show it.
    ShowKey,
    /// A new passphrase, after taking the file of a computer away (S1).
    NewKey {
        remove: Option<String>,
    },
    /// Only its file goes; it writes a new one when it syncs next.
    Remove(String),
    /// The passphrase that was made on another computer.
    Retype(zeroize::Zeroizing<String>),
    /// Ends the connection. `delete`: this computer's file goes too.
    Stop {
        delete: bool,
    },
}

impl Job {
    pub(super) fn pass() -> Job {
        Job::Pass {
            go: Go::default(),
            rewrite: false,
            by_hand: false,
        }
    }
}

/// An entry as an open tab was opened with it (M13).
struct Bound {
    session: String,
    /// `None`: the session was gone before anybody knew it would come back elsewhere, so the tab follows nothing.
    entry: Option<Entry>,
    via: Option<Entry>,
}

#[derive(Default)]
pub(crate) struct SyncState {
    /// A connection exists on this profile, so saves and the window matter.
    pub(super) on: bool,
    pub(super) core: Option<Box<Core>>,
    pub(super) busy: bool,
    queue: Vec<Job>,
    pub(super) report: Report,
    pub(super) trouble: Option<Trouble>,
    /// When the last pass ended well.
    pub(super) at: Option<u64>,
    /// New sessions and snippets nobody has looked at, and from whom (M10).
    fresh: HashMap<(What, String), String>,
    /// Sessions here with a change that waits (S4).
    waits: HashMap<String, String>,
    /// Open tabs whose session was sent elsewhere by another computer (M13).
    bound: HashMap<gpui::EntityId, Bound>,
    /// `myxterm_paths::store::saves()` as last seen.
    saves: u64,
    armed: bool,
    /// The session editor was open: its save must not write over what comes in, so nothing comes in.
    later: bool,
    looked: Option<Instant>,
    /// The page was opened: what came in before counts as seen (S2).
    seen: bool,
    /// What a terminal that is being opened has to say first: the session, and the line.
    say: Option<(String, String)>,
    pub(super) page: sync_page::Page,
}

/// The end of a job's first half.
enum Half {
    /// Nothing has changed anywhere.
    Nothing(Box<Core>),
    /// Another MyXterm syncs this profile now.
    Taken(Option<Box<Core>>),
    /// Not connected any more, and what to say about it.
    Off(Option<(String, bool)>),
    Done(Box<Core>, Option<Box<Report>>),
    /// The passphrase, to be shown.
    Key(Box<Core>, zeroize::Zeroizing<String>),
    /// It isn't the passphrase.
    WrongKey(Box<Core>),
    /// The stores are to be written now.
    Write(Box<Core>, std::fs::File, Box<Pending>),
    Failed(Option<Box<Core>>, Trouble),
}

fn fetch(core: Option<Box<Core>>, disk: &Disk) -> Result<Option<Box<Core>>, Trouble> {
    let state = disk.stamp()[3];
    if let Some(c) = core
        && c.stamp.is_none_or(|s| s[3] == state)
    {
        return Ok(Some(c));
    }
    // The first time, or another MyXterm has gone on from here.
    Ok(Sync::open(disk)?.map(|s| Box::new(Core::new(s))))
}

fn first_half(core: Option<Box<Core>>, job: &Job) -> Half {
    let disk = match Disk::here() {
        Ok(d) => d,
        Err(e) => return Half::Failed(core, Trouble::Here(e)),
    };
    if !disk.connected() {
        return Half::Off(None);
    }
    let lock = match disk.lock() {
        Ok(Some(l)) => l,
        Ok(None) => return Half::Taken(core),
        Err(e) => return Half::Failed(core, Trouble::Here(e)),
    };
    let taken = core.as_ref().map(|c| c.sync.taken).unwrap_or_default();
    let mut core = match fetch(core, &disk) {
        Ok(Some(c)) => c,
        // The state can't be read: it is as if it had never been (M1).
        Ok(None) => {
            let text = tr!(
                "What this computer knew about its sync folder can't be read, so it is not connected any more. Your sessions are untouched. Connect again to go on."
            );
            return Half::Off(Some((text.into(), true)));
        }
        // Without its key a connection can still be ended.
        Err(_) if matches!(job, Job::Stop { .. }) => {
            return match disk.forget_state() {
                Ok(()) => Half::Off(Some((stopped_text(false).into(), false))),
                Err(e) => Half::Failed(None, Trouble::Here(e.to_string())),
            };
        }
        Err(t) => return Half::Failed(None, t),
    };
    core.sync.taken = taken;
    let folder = Folder::new(&core.sync.state.folder);
    match job {
        Job::Pass { go, rewrite, .. } => {
            let stamp = disk.stamp();
            let plain = !go.send && !go.take && !rewrite;
            if plain
                && core.stamp == Some(stamp)
                && let Ok(objects) = folder.list()
                && (quiet(&core.sync.state, &objects) || core.asked.as_ref() == Some(&objects))
            {
                // The picture of an item can arrive after the item.
                if core.asked.is_none() {
                    core.exchange_pictures(&disk, &folder);
                    stamp_of_state(&mut core, &disk);
                }
                return Half::Nothing(core);
            }
            core.asked = None;
            match core.sync.begin_pass(&disk, &folder, *go, *rewrite) {
                Ok(Begun::Ask(r)) => {
                    core.stamp = Some(stamp);
                    core.asked = folder.list().ok();
                    Half::Done(core, Some(r))
                }
                Ok(Begun::Apply(p)) if p.changes.is_empty() => {
                    second_half(core, &disk, lock, *p, Ok(()))
                }
                Ok(Begun::Apply(p)) => Half::Write(core, lock, p),
                Err(t) => failed(core, t),
            }
        }
        Job::Step(step) => match core.sync.begin_step(&disk, step) {
            Ok(p) if p.changes.is_empty() => second_half(core, &disk, lock, p, Ok(())),
            Ok(p) => Half::Write(core, lock, Box::new(p)),
            Err(t) => failed(core, t),
        },
        Job::Looked(items) => {
            for (what, id) in items {
                core.sync.looked_at(&disk, *what, id);
            }
            stamp_of_state(&mut core, &disk);
            Half::Nothing(core)
        }
        Job::Folder(picked) => {
            let dir = match myxterm_sync::folder::choose(picked, &disk.private()) {
                Ok(d) => d,
                Err(e) => {
                    return failed(core, Trouble::Folder(sync_page::bad_folder(e).into()));
                }
            };
            core.sync.state.folder = dir.to_string_lossy().into_owned();
            core.stamp = None;
            match disk.save(&core.sync.state) {
                Ok(()) => Half::Done(core, None),
                Err(e) => failed(core, Trouble::Here(e)),
            }
        }
        Job::ShowKey => match core.sync.passphrase(&disk) {
            Ok(p) => Half::Key(core, p),
            Err(t) => Half::Failed(Some(core), t),
        },
        Job::NewKey { remove } => {
            // The others' files go: what is in them must be here.
            let all = (folder.list()).is_ok_and(|o| quiet(&core.sync.state, &o));
            if !all {
                let why = tr!(
                    "not everything in the folder could be read, so the passphrase wasn't changed"
                );
                return failed(core, Trouble::Folder(why.into()));
            }
            let done = remove
                .as_ref()
                .map_or(Ok(()), |d| core.sync.remove(&disk, &folder, d))
                .and_then(|()| {
                    let cost = myxterm_sync::seal::cost();
                    core.sync.change_passphrase(&disk, &folder, cost)
                });
            if done.is_ok() {
                // Nobody can read them any more. The next pass writes this computer's again.
                myxterm_sync::pictures::clear(&folder.pictures());
            }
            core.stamp = None;
            match done {
                Ok(p) => Half::Key(core, p),
                Err(t) => failed(core, t),
            }
        }
        Job::Remove(dev) => match core.sync.remove(&disk, &folder, dev) {
            Ok(()) => looked(core, &disk),
            Err(t) => failed(core, t),
        },
        Job::Retype(typed) => match core.sync.retype(&disk, &folder, typed, &mut |_, _| true) {
            Ok(()) => {
                core.stamp = None;
                Half::Done(core, None)
            }
            Err(JoinFailed::Join(_)) => Half::WrongKey(core),
            Err(JoinFailed::Trouble(t)) => failed(core, t),
        },
        Job::Stop { delete } => {
            let kept = *delete && folder.remove(&core.sync.state.file).is_err();
            if *delete && folder.list().is_ok_and(|l| l.is_empty()) {
                // The last computer takes the pictures along.
                myxterm_sync::pictures::clear(&folder.pictures());
            }
            if let Err(e) = disk.forget_state() {
                return failed(core, Trouble::Here(e.to_string()));
            }
            // A key left in the keychain opens nothing that is still written.
            if let Err(e) = core.sync.stop(&disk, &folder, false) {
                eprintln!("myxterm: sync: the key stays in the keychain: {e:?}"); // l10n: not-ui stderr log
            }
            Half::Off(Some((stopped_text(kept).into(), kept)))
        }
    }
}

/// The state was saved here, which is no change from elsewhere.
fn stamp_of_state(core: &mut Core, disk: &Disk) {
    if let Some(s) = &mut core.stamp {
        s[3] = disk.stamp()[3];
    }
}

fn stopped_text(kept: bool) -> &'static str {
    if kept {
        tr!(
            "Sync is off. Your sessions stay here. This computer's file couldn't be deleted from the folder; you can delete it yourself."
        )
    } else {
        tr!("Sync is off. Your sessions stay here.")
    }
}

fn looked(core: Box<Core>, disk: &Disk) -> Half {
    match core.sync.look(disk) {
        Ok(r) => Half::Done(core, Some(Box::new(r))),
        Err(t) => failed(core, t),
    }
}

/// The next cause tries again, also when no file has changed.
fn failed(mut core: Box<Core>, t: Trouble) -> Half {
    core.stamp = None;
    Half::Failed(Some(core), t)
}

fn second_half(
    mut core: Box<Core>,
    disk: &Disk,
    lock: std::fs::File,
    p: Pending,
    applied: Result<(), String>,
) -> Half {
    let folder = Folder::new(&core.sync.state.folder);
    // Taken before the stores are read again: an edit made meanwhile makes a difference.
    let mut stamp = disk.stamp();
    let done = core.sync.finish(disk, &folder, p, applied);
    if done.is_ok() {
        core.exchange_pictures(disk, &folder);
    }
    stamp[3] = disk.stamp()[3];
    drop(lock);
    match done {
        Ok(r) => {
            core.stamp = Some(stamp);
            Half::Done(core, Some(Box::new(r)))
        }
        Err(t) => failed(core, t),
    }
}

/// Why sync can't be used here at all, in words.
pub(super) fn unavailable() -> Option<String> {
    if let Some(why) = settings_page::Policy::current().lock_of(POLICY) {
        return Some(why.to_owned());
    }
    Disk::here().err()
}

/// "New from Laptop", in the session tree and the snippets.
pub(super) fn new_from(from: &str) -> String {
    tr!(ctx = "sync mark", "New from {computer}", computer = from)
}

/// The mark in a row. Short, so the name keeps its place; the tooltip says from whom.
pub(super) fn new_mark(from: &str) -> gpui::Stateful<gpui::Div> {
    let whole = new_from(from);
    div()
        .id("sync-new")
        .debug_selector(|| "sync-new".into())
        .flex_none()
        .whitespace_nowrap()
        .tooltip(crate::files_panel::tip(whole, &[]))
        .text_size(px(size::CAPTION))
        .text_color(c(color::TEXT_SECONDARY))
        .child(tr!(ctx = "sync mark", "New"))
}

impl Workspace {
    /// In `new`: looks whether this profile is connected, after the first frame.
    pub(super) fn sync_at_start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.syncs.saves = myxterm_paths::store::saves();
        cx.on_next_frame(window, |_, _, cx| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(AFTER_START).await;
                let _ = this.update(cx, |ws, cx| ws.sync_begin(cx));
            })
            .detach();
        });
    }

    pub(super) fn sync_begin(&mut self, cx: &mut Context<Self>) {
        self.syncs.on = unavailable().is_none() && Disk::here().is_ok_and(|d| d.connected());
        if self.syncs.on {
            self.sync_do(Job::pass(), cx);
        }
    }

    /// Runs after every change of the workspace: a save arms one timer.
    pub(super) fn sync_after_change(&mut self, cx: &mut Context<Self>) {
        if !self.syncs.on {
            return;
        }
        if self.syncs.later && self.editor.is_none() {
            self.syncs.later = false;
            self.sync_do(Job::pass(), cx);
        }
        let saves = myxterm_paths::store::saves();
        if saves != self.syncs.saves {
            self.syncs.saves = saves;
            self.sync_soon(cx);
        }
    }

    fn sync_soon(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.syncs.armed, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(AFTER_SAVE).await;
            let _ = this.update(cx, |ws, cx| {
                ws.syncs.armed = false;
                ws.sync_do(Job::pass(), cx);
            });
        })
        .detach();
    }

    /// The main window came to the front: the folder is listed, and read only when something in it is new.
    pub(super) fn sync_activated(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        let fresh = (self.syncs.looked).is_some_and(|t| now.duration_since(t) < LOOK_AGAIN);
        if self.syncs.on && !fresh {
            self.syncs.looked = Some(now);
            self.sync_do(Job::pass(), cx);
        }
    }

    /// Does `job`, or puts it behind the one that runs.
    pub(super) fn sync_do(&mut self, job: Job, cx: &mut Context<Self>) {
        if !self.syncs.on || unavailable().is_some() {
            return;
        }
        if self.syncs.busy {
            if !self.syncs.queue.contains(&job) {
                self.syncs.queue.push(job);
            }
            return;
        }
        if self.editor.is_some() && !matches!(job, Job::Looked(_)) {
            self.syncs.later = true;
            return;
        }
        self.syncs.busy = true;
        #[cfg(test)]
        JOBS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut core = self.syncs.core.take();
        if let Some(c) = core
            .as_mut()
            .filter(|_| std::mem::take(&mut self.syncs.seen))
        {
            c.sync.taken = Tally::default();
        }
        let after = job.clone();
        let half = cx.background_spawn(async move { first_half(core, &job) });
        cx.spawn(async move |this, cx| {
            let mut half = half.await;
            if let Half::Write(core, lock, p) = half {
                let applied = this.update(cx, |ws, cx| ws.sync_write(&p.changes, cx));
                // The window is gone: the next start finds out what has arrived.
                let Ok(applied) = applied else { return };
                half = (cx.background_spawn(async move {
                    match Disk::here() {
                        Ok(disk) => second_half(core, &disk, lock, *p, applied),
                        Err(e) => Half::Failed(None, Trouble::Here(e)),
                    }
                }))
                .await;
            }
            let _ = this.update(cx, |ws, cx| ws.sync_done(half, &after, cx));
        })
        .detach();
        cx.notify();
    }

    fn sync_done(&mut self, mut half: Half, job: &Job, cx: &mut Context<Self>) {
        if let Half::Nothing(core) | Half::Done(core, _) = &mut half
            && std::mem::take(&mut core.pictures)
        {
            crate::own_icons::load(cx).detach();
        }
        let s = &mut self.syncs;
        s.busy = false;
        let by_hand = matches!(job, Job::Pass { by_hand: true, .. });
        let mut more = None;
        match half {
            Half::Nothing(core) => {
                s.core = Some(core);
                if matches!(job, Job::Pass { .. }) {
                    (s.trouble, s.at) = (None, Some(crate::file_list::now_secs()));
                }
                if by_hand {
                    s.page.say(tr!("Nothing new.").into(), false);
                }
            }
            Half::Taken(core) => {
                s.core = core;
                if by_hand {
                    s.page.say(
                        tr!("Another MyXterm is syncing now. Try again in a moment.").into(),
                        true,
                    );
                }
                more = Some(false);
            }
            Half::Off(said) => {
                self.sync_off();
                if let Some((text, bad)) = said {
                    self.syncs.page.say(text, bad);
                }
            }
            Half::Done(core, report) => {
                s.core = Some(core);
                (s.trouble, s.at) = (None, Some(crate::file_list::now_secs()));
                if *job == Job::Step(Step::TakeBack) {
                    // What was taken back is an edit like any other: it goes to the others now.
                    more = Some(true);
                }
                match report {
                    Some(r) => self.sync_show(*r, by_hand, cx),
                    // A new key: everything is read again.
                    None => self.syncs.queue.insert(0, Job::pass()),
                }
            }
            Half::Key(core, key) => {
                s.core = Some(core);
                s.trouble = None;
                s.page.key = Some(key);
                if matches!(job, Job::NewKey { .. }) {
                    self.syncs.queue.insert(0, Job::pass());
                }
            }
            Half::WrongKey(core) => {
                s.core = Some(core);
                s.page.say(sync_page::wrong_key().into(), true);
            }
            Half::Failed(core, trouble) => {
                s.core = core;
                if self.editor.is_some() {
                    s.later = true;
                } else {
                    s.trouble = Some(trouble);
                }
            }
            // Written above.
            Half::Write(core, ..) => s.core = Some(core),
        }
        match more {
            Some(true) => self.sync_do(
                Job::Pass {
                    go: Go {
                        send: true,
                        ..Go::default()
                    },
                    rewrite: false,
                    by_hand: false,
                },
                cx,
            ),
            Some(false) => self.sync_soon(cx),
            None => {}
        }
        if !self.syncs.busy && !self.syncs.queue.is_empty() {
            let next = self.syncs.queue.remove(0);
            self.sync_do(next, cx);
        }
        cx.notify();
    }

    /// Takes over what a pass says.
    pub(super) fn sync_show(&mut self, r: Report, by_hand: bool, cx: &mut Context<Self>) {
        let s = &mut self.syncs;
        s.fresh = (r.fresh.iter())
            .map(|(w, id, from)| ((*w, id.clone()), from.clone()))
            .collect();
        s.waits = r.waits.iter().cloned().collect();
        s.page.keep(&r, by_hand);
        s.report = r;
        self.sync_suggestions(cx);
        #[cfg(feature = "agents")]
        self.agents_sync_profiles(cx);
        cx.notify();
    }

    /// Not connected any more.
    pub(super) fn sync_off(&mut self) {
        let page = std::mem::take(&mut self.syncs.page);
        self.syncs = SyncState {
            saves: self.syncs.saves,
            bound: std::mem::take(&mut self.syncs.bound),
            page,
            ..SyncState::default()
        };
    }

    /// Writes what came in: labels, then sessions, then snippets, each with one write. What was edited here meanwhile is
    /// left alone (`Changes` compares).
    pub(super) fn sync_write(
        &mut self,
        ch: &Changes,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.editor.is_some() {
            return Err("the session editor is open".into()); // l10n: not-ui it is tried again after the editor closes
        }
        // Also those that go away: one of the same id may come back and lead elsewhere (code review N6).
        let gone = ch.sessions_gone();
        self.sync_bind(&[&ch.rerouted[..], &gone].concat());
        let done = self.sync_write_stores(ch, cx);
        self.sync_safety(cx);
        self.syncs.saves = myxterm_paths::store::saves();
        cx.refresh_windows();
        done
    }

    fn sync_write_stores(&mut self, ch: &Changes, cx: &mut Context<Self>) -> Result<(), String> {
        use myxterm_sessions::env_labels::{self, EnvLabels};
        if ch.has_labels() {
            let path = env_labels::path().ok_or("no data folder")?; // l10n: not-ui checked before
            // As they are on the disk, where another MyXterm may have changed them.
            let mut next = EnvLabels::load(&path).map_err(|e| e.to_string())?;
            ch.labels(&mut next);
            next.save(&path).map_err(|e| e.to_string())?;
            myxterm_paths::store::count_save();
            env_labels::install(next);
        }
        if ch.has_sessions() {
            let gone = ch.sessions_gone();
            if !gone.is_empty() {
                self.keep_removed(&gone, &[])?;
            }
            // Before the sessions: a tunnel never starts to a place it wasn't made for.
            if !ch.rerouted.is_empty() {
                self.sync_tunnels(&ch.rerouted, cx)?;
            }
            // A listener other computers can reach was allowed for the old place.
            let mut asked = false;
            for id in &ch.rerouted {
                asked |= self.forward_consent.set_session(id, &[]);
            }
            if asked {
                self.forward_consent.save()?;
            }
            knock_first::forget(&ch.rerouted)?;
            let store = self.store.as_mut();
            let store = store.ok_or_else(|| tr!("The saved sessions can't be read.").to_owned())?;
            store
                .rewrite(|s, f, l| ch.sessions(s, f, l))
                .map_err(|e| e.to_string())?;
        }
        if ch.has_snippets() {
            self.snippets()?
                .rewrite(|l| ch.snippets(l))
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Tunnels through these sessions wait for a person from now on (code review N4).
    pub(super) fn sync_tunnels(
        &mut self,
        ids: &[String],
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        use myxterm_tunnels::TunnelStore;
        if let Some(t) = self.tunnels.clone() {
            return t.update(cx, |t, cx| t.rerouted(ids, cx));
        }
        let path = TunnelStore::default_path().ok_or("no data folder")?; // l10n: not-ui checked before
        (TunnelStore::load(path).and_then(|mut s| s.rerouted(ids)))
            .map(drop)
            .map_err(|e| e.to_string())
    }

    /// The end of the run: what was changed here and not sent goes now, if the folder answers in time.
    pub(super) fn sync_at_quit(&mut self) {
        let Some(mut core) = self.syncs.core.take().filter(|_| self.syncs.on) else {
            return;
        };
        let Ok(disk) = Disk::here() else { return };
        if core.asked.is_some() || (core.stamp == Some(disk.stamp()) && !core.sync.state.unsent) {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            if let Ok(Some(_lock)) = disk.lock() {
                let folder = Folder::new(&core.sync.state.folder);
                if let Err(e) = core.sync.push(&disk, &folder) {
                    eprintln!("myxterm: sync at quit: {e:?}"); // l10n: not-ui stderr log
                }
            }
            let _ = tx.send(());
        });
        let _ = rx.recv_timeout(AT_QUIT);
    }

    // --- Marks (M10, S4) ---

    pub(super) fn sync_mark(&self, what: What, id: &str) -> Option<&str> {
        if self.syncs.fresh.is_empty() {
            return None;
        }
        (self.syncs.fresh.get(&(what, id.to_owned()))).map(String::as_str)
    }

    /// The person has looked at it: its editor was opened, or it was used. Whom it was from.
    pub(super) fn sync_looked(
        &mut self,
        what: What,
        id: &str,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let key = (what, id.to_owned());
        let from = self.syncs.fresh.remove(&key)?;
        match what {
            What::Snippet => self.sync_suggestions(cx),
            #[cfg(feature = "agents")]
            What::Session => self.agents_sync_profiles(cx),
            _ => {}
        }
        self.sync_do(Job::Looked(vec![key]), cx);
        Some(from)
    }

    /// The person opens `id`: one line for its tab, when there is something to know. It isn't new any more.
    pub(super) fn sync_connecting(&mut self, id: &str, cx: &mut Context<Self>) -> Option<String> {
        let said = self.sync_note(id);
        self.sync_looked(What::Session, id, cx);
        said
    }

    /// The same for a session that opens in a terminal, which says it itself ([`Self::sync_said`]).
    pub(super) fn sync_opening(&mut self, id: &str, cx: &mut Context<Self>) {
        self.syncs.say = self.sync_connecting(id, cx).map(|t| (id.to_owned(), t));
    }

    /// What a terminal of `id` says first. One that "Open all", a queue or the start opens leaves the session new: nobody
    /// has looked at it (code review S2).
    pub(super) fn sync_said(&mut self, id: &str) -> Option<String> {
        match self.syncs.say.take() {
            Some((of, text)) if of == id => Some(text),
            _ => self.sync_note(id),
        }
    }

    fn sync_note(&self, id: &str) -> Option<String> {
        if let Some(from) = self.sync_mark(What::Session, id) {
            return Some(tr!(
                "This session is new from {computer}. Check that it is the host you mean.",
                computer = from
            ));
        }
        let from = self.syncs.waits.get(id)?;
        Some(tr!(
            "A change from {computer} waits for this session: Settings > Sync.",
            computer = from
        ))
    }

    // --- Open tabs (M13) ---

    /// Before `ids` go to another place: every open tab of them keeps the entry it was opened with, and so does a tab
    /// that goes through one of them.
    pub(super) fn sync_bind(&mut self, ids: &[String]) {
        let open = self.sync_open_tabs();
        self.syncs
            .bound
            .retain(|view, _| open.iter().any(|(v, _)| v == view));
        for (view, session) in open {
            if self.syncs.bound.contains_key(&view) {
                continue;
            }
            let entry = self.entry_by_id(&session).cloned();
            let through = (entry.as_ref()).and_then(|e| e.desktop.tunnel_via.as_ref());
            if !ids.contains(&session) && !through.is_some_and(|t| ids.contains(t)) {
                continue;
            }
            let via = (entry.as_ref()).and_then(|e| self.vnc_via(e)).cloned();
            self.syncs.bound.insert(
                view,
                Bound {
                    session,
                    entry,
                    via,
                },
            );
        }
    }

    /// Every open tab or pane of a saved session.
    pub(super) fn sync_open_tabs(&self) -> Vec<(gpui::EntityId, String)> {
        // SFTP-110: the pane behind a files-only SSH tab is what reconnects.
        let mut out: Vec<(gpui::EntityId, String)> = (self.tabs.iter())
            .filter_map(|t| match t {
                Tab::Commander(v) => self.ssh_files.get(&v.entity_id()),
                _ => None,
            })
            .filter_map(|c| Some((c.pane.entity_id(), c.session.clone()?)))
            .collect();
        let mut add = |view: gpui::EntityId, ids: &HashMap<gpui::EntityId, String>| {
            if let Some(id) = ids.get(&view) {
                out.push((view, id.clone()));
            }
        };
        for tab in &self.tabs {
            match tab {
                Tab::Rdp(v) => add(v.entity_id(), &self.rdp_ids),
                Tab::Vnc(v) => add(v.entity_id(), &self.vnc_ids),
                Tab::Web(v) => add(v.entity_id(), &self.web_ids),
                Tab::Commander(v) if !self.ssh_files.contains_key(&v.entity_id()) => {
                    add(v.entity_id(), &self.files_ids)
                }
                _ => {}
            }
        }
        for tab in &self.tabs {
            if let Tab::Terminal(t) = tab {
                out.extend((t.panes.iter()).filter_map(|p| {
                    let id = p.session.clone()?;
                    Some((p.view.entity_id(), id))
                }));
            }
        }
        out
    }

    /// The entry an open tab follows: the saved one, or, when another computer sent the session elsewhere, the one it was
    /// opened with. Its name follows, and its environment too, so PROD guards rise at once; but nothing said about another
    /// place takes PROD off ([`tab_place::keeps_prod`]).
    pub(super) fn tab_entry(&self, view: gpui::EntityId, id: &str) -> Option<Entry> {
        let now = self.entry_by_id(id);
        let Some(b) = self.syncs.bound.get(&view).filter(|b| b.session == id) else {
            return now.cloned();
        };
        let (now, then) = (now?, b.entry.as_ref()?);
        let keeps = tab_place::keeps_prod(then.is_prod(), || {
            crate::place::of(now) == crate::place::of(then)
        });
        Some(Entry {
            name: now.name.clone(),
            environment: if keeps { then } else { now }.environment.clone(),
            ..then.clone()
        })
    }

    /// The SSH session a remote desktop's tab goes through, with the same rule.
    pub(super) fn tab_via(&self, view: gpui::EntityId, entry: &Entry) -> Option<Entry> {
        match self.syncs.bound.get(&view) {
            Some(b) => b.via.clone(),
            None => self.vnc_via(entry).cloned(),
        }
    }

    /// Tab `view` follows its session again.
    pub(super) fn sync_unbind_tab(&mut self, view: gpui::EntityId) {
        self.syncs.bound.remove(&view);
    }

    /// The person edited session `id` here: open tabs follow it again, but not one that was opened with another session
    /// of that id.
    pub(super) fn sync_unbind(&mut self, id: &str) {
        (self.syncs.bound).retain(|_, b| b.session != id || b.entry.is_none());
    }

    /// The Sync page was opened: what came in before counts as seen (S2).
    pub(super) fn sync_seen(&mut self) {
        self.syncs.seen = true;
    }
}
