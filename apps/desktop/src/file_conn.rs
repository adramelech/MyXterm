//! One SFTP connection's model (FTP_COMMANDER_R1 M2): the engine handle, its state, and the transfer queue, history
//! and conflict questions. The Files dock and any Commander tab on the same SSH connection observe this one entity,
//! so there is one engine, one queue and one conflict policy per host: a question answered in one view is gone from
//! the other, and both show the same transfers.
//!
//! Listings, errors and counts are requested by the views with their own generation numbers (handed out here, so
//! they never collide) and come back as [`ConnEvent`]s; each view keeps only its own.

use crate::connect::SshTarget;
use crate::edit_copy::{EditAsk, EditState, EditTable, Origin};
use futures::StreamExt;
use gpui::{Context, Entity, EventEmitter, Task};
use myxterm_files::{
    ChangedFile, Channels, Commit, ConflictChoice, Continued, EditAnswer, Event, ExistingFolder,
    FileEntry, Files, FolderSummary, Kept, MAX_EDIT_BYTES, MAX_QUEUED_TRANSFERS, Mode, Remote,
    SourceAfter, Turn, Verified,
};
use myxterm_l10n::{tr, trn};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;

#[path = "ftp_conn.rs"]
pub(crate) mod own;
use myxterm_file_login::Stop;
#[path = "root_conn.rs"]
mod as_root;

/// Finished/failed transfers kept for the strip (bounded: ENGINEERING_RULES §4).
pub(crate) const HISTORY_CAP: usize = 1000;
/// How many of them the views draw (the newest).
pub(crate) const HISTORY_SHOWN: usize = 50;
/// Open "replace in place?" questions kept at most (more are reported in the strip only).
pub(crate) const IN_PLACE_CAP: usize = 20;

/// The "replace in place?" questions, oldest first; only the oldest is shown, and only it can be answered.
#[derive(Debug, Default, Clone)]
pub(crate) struct InPlaceQueue {
    asks: Vec<InPlaceAsk>,
}

impl InPlaceQueue {
    /// Adds a question (one per transfer; beyond [`IN_PLACE_CAP`] the strip's "not replaced" line is all there is).
    pub(crate) fn push(&mut self, ask: InPlaceAsk) {
        if self.asks.len() < IN_PLACE_CAP && !self.asks.iter().any(|a| a.id == ask.id) {
            self.asks.push(ask);
        }
    }

    /// The question on screen.
    pub(crate) fn shown(&self) -> Option<&InPlaceAsk> {
        self.asks.first()
    }

    pub(crate) fn len(&self) -> usize {
        self.asks.len()
    }

    /// Removes and returns the shown question if it is `id`'s; anything else (an old or repeated click) is ignored.
    pub(crate) fn take_shown(&mut self, id: u64) -> Option<InPlaceAsk> {
        (self.asks.first()?.id == id).then(|| self.asks.remove(0))
    }

    pub(crate) fn clear(&mut self) {
        self.asks.clear();
    }
}

/// An upload that would replace a file in place (SCP has no temporary file): waits for an explicit answer. Never
/// answered automatically, never remembered.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct InPlaceAsk {
    /// The transfer the question is about: answers name it, never a list position (review R1 M1).
    pub id: u64,
    pub name: String,
    /// The remote file that would be overwritten.
    pub target: String,
    pub reason: String,
    pub local: PathBuf,
    pub remote_dir: String,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Conn {
    Starting,
    Waiting,
    Ready,
    Unavailable(String),
    /// The server has no SFTP (switch, router, firewall): a calm state, not an error.
    NoSftp(String),
    /// No SFTP, but single-file transfers by typed path over SCP (SFTP-002). No browsing. The reason SFTP failed.
    Scp(String),
    /// Files can't run for this tab on this platform/setup at all (no reconnect offered).
    Unsupported(String),
    /// A files-only session: the user is asked something first; nothing is connected ([`own`]).
    Asking(Box<own::Ask>),
}

/// How the connection reaches its bound host: through the terminal's own connection, or (FTP, S3) a login of its own.
#[derive(Clone)]
pub(crate) enum Source {
    /// The system ssh tab's control master.
    System(Remote),
    /// New channels on the built-in engine tab's connection (SSH-013).
    Engine(std::sync::Arc<dyn Channels>),
    /// An FTP, FTPS or S3 session: [`FileConn::login`] says where and how.
    Own,
}

impl Source {
    /// The connection of the tab that shows `target`: its built-in engine's `link`, or the system ssh's master.
    fn of(target: &SshTarget, link: Option<&myxterm_sshterm::EngineLink>) -> Option<Source> {
        if target.is_builtin() {
            link.map(|l| Source::Engine(std::sync::Arc::new(l.clone())))
        } else {
            target.files_remote().map(Source::System)
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Transfer {
    pub id: u64,
    pub name: String,
    pub upload: bool,
    pub mode: Mode,
    /// Upload: the remote folder; download: the local folder (views refresh it when the last transfer into it ends).
    pub dir: String,
    pub done: u64,
    pub total: u64,
    /// Transfers started together share a batch ("apply to all").
    pub batch: u64,
    /// A folder transfer: (files done, files seen so far).
    pub folder: Option<(u64, u64)>,
    /// What to ask for to start it again.
    pub again: Option<Again>,
    /// It stopped moving and starts again by itself: which try of how many, until data moves again.
    pub retry: Option<(u32, u32)>,
    /// It hasn't had its turn yet, so its place can be changed.
    pub waiting: bool,
}

impl Transfer {
    /// `text` in this transfer's row.
    pub(crate) fn row_text(&self, text: String) -> String {
        with_origin(self.again.as_ref(), text)
    }

    /// What the lists say instead of an amount while it waits to start again.
    pub(crate) fn waits(&self) -> Option<String> {
        self.retry
            .map(|(n, of)| tr!("nothing moved, trying again ({n} of {of})", n = n, of = of))
    }
}

/// What a copy was asked for, to start it again after it failed or was cancelled. An upload starts from zero; a
/// download goes on from what an interrupted try left ([`myxterm_files::Kept`]). An existing target is asked about as
/// always. Moves are not repeated, and neither is a write in place (SCP).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Again {
    Upload(PathBuf, String),
    /// Remote path, size, the local folder, and what a folder does when one of its name is there.
    Download(String, u64, PathBuf, ExistingFolder),
    /// From another server (SFTP-112): that one, the path there, the size, and the folder here.
    Relay(Peer, String, u64, String),
}

/// The server that files are copied from, bound when the copy was started.
#[derive(Debug, Clone)]
pub(crate) struct Peer {
    conn: gpui::WeakEntity<FileConn>,
    lender: myxterm_files::Lender,
    /// `user@host:port`, as shown.
    label: String,
}

impl PartialEq for Peer {
    fn eq(&self, o: &Peer) -> bool {
        self.conn == o.conn && self.label == o.label
    }
}

impl Again {
    fn origin(&self) -> Option<&str> {
        match self {
            Again::Relay(peer, ..) => Some(&peer.label),
            _ => None,
        }
    }
}

/// `text` about a transfer, after the server it comes from when that isn't this computer.
fn with_origin(again: Option<&Again>, text: String) -> String {
    match again.and_then(Again::origin) {
        Some(server) => tr!("from {server} \u{b7} {text}", server = server, text = text),
        None => text,
    }
}

/// A transfer waiting for the user's answer: its target already exists (XFER-102).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ConflictCard {
    pub id: u64,
    pub name: String,
    pub upload: bool,
    pub target: String,
    pub local: (u64, Option<u32>),
    pub remote: (u64, Option<u32>),
    /// The folder transfer the file belongs to ("apply to all" then covers the rest of that folder).
    pub folder: Option<u64>,
    /// The server the new file comes from, when that isn't this computer.
    pub from: Option<String>,
    /// The server replaces it in two steps only: see [`Event::Conflict`].
    pub two_steps: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Outcome {
    /// Where it landed, and what was verified ("SHA-256 verified", "size verified"), plus a move's note.
    Done(String, String),
    /// A folder transfer: where it landed, the summary line, whether everything arrived.
    Folder(String, String, bool),
    Failed(String),
    /// The target existed and was kept.
    Skipped(String),
    /// The server never answered the last step of an upload: the file may or may not be at `target` now (S3). Neither
    /// done nor failed.
    Unknown {
        target: String,
        why: String,
    },
    /// A rename that copies on the server and deletes (S3) didn't end well: how far it came, or that nobody knows.
    Rename(SlowRename, String),
    Cancelled,
}

/// A rename under way that copies the file on the server and then deletes the old one (S3).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SlowRename {
    pub generation: u64,
    /// The folder on the server, the name in it, and the new one.
    pub dir: String,
    pub name: String,
    pub to: String,
    /// "Stop" was pressed.
    pub stopping: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Finished {
    pub id: u64,
    pub name: String,
    pub upload: bool,
    pub outcome: Outcome,
    pub again: Option<Again>,
    /// The connection ended first, for this reason. Its engine is still ending the transfer and says what came of it.
    pub open: Option<String>,
    /// It arrived, and some of its files are others by now where they came from: those, as far as they can be asked
    /// for again.
    pub changed: Option<Vec<(String, Again)>>,
    /// A folder of which something is missing that was to arrive: not only links and answers that left files out.
    pub lost: bool,
}

impl Finished {
    /// `text` in this transfer's row.
    pub(crate) fn row_text(&self, text: String) -> String {
        with_origin(self.again.as_ref(), text)
    }

    /// Whether "Retry" is offered: it did not arrive, or its source changed, and what it was is known. Where nobody
    /// knows whether it arrived, the user looks first.
    pub(crate) fn can_retry(&self) -> bool {
        self.again.is_some() && matches!(self.outcome, Outcome::Failed(_) | Outcome::Cancelled)
            || self.changed.as_ref().is_some_and(|c| !c.is_empty())
    }

    /// The icon and colour of something that arrived; `complete`: all of it.
    pub(crate) fn arrived_mark(&self, complete: bool) -> (&'static str, u32) {
        use crate::theme::color;
        if complete && self.changed.is_none() {
            ("status-ok", color::OK)
        } else if complete {
            ("warning", color::WARN)
        } else {
            ("status-error", color::WARN)
        }
    }
}

/// What the strip says about a finished transfer's verification (XFER-002).
pub(crate) fn check_label(v: &Verified) -> String {
    // The reasons come from the engine and are shown as received (English); the words around them are translated.
    match v {
        Verified::Sha256(_) => tr!("SHA-256 verified").to_string(),
        Verified::Size {
            checksum_unavailable: Some(why),
        } => tr!("size verified (no checksum: {why})", why = why),
        Verified::Size { .. } => tr!("size verified").to_string(),
        Verified::ByName {
            sha256: Some(_), ..
        } => tr!("SHA-256 verified (checked by name)").to_string(),
        Verified::ByName { sha256: None, .. } => tr!("size verified (checked by name)").to_string(),
        Verified::NotVerified { reason } => tr!("written, not verified: {reason}", reason = reason),
    }
}

/// The verification label with a move's note after it.
fn done_note(check: String, s: &SourceAfter) -> String {
    match s {
        SourceAfter::Kept => check,
        SourceAfter::Removed => tr!("{check} · moved", check = check),
        SourceAfter::KeptBecause(why) => {
            tr!(
                "{check} · copied, source kept ({why})",
                check = check,
                why = why
            )
        }
    }
}

/// The files of a folder that are others by now where they came from, the first ones by name.
fn changed_note(s: &FolderSummary) -> Option<String> {
    /// More are in the count only.
    const NAMED: usize = 5;
    let mut names: Vec<_> = (s.changed_files.iter().take(NAMED))
        .map(|f| crate::file_list::display_name(&f.name).into_owned())
        .collect();
    if s.changed > names.len() as u64 {
        names.push("\u{2026}".into());
    }
    (s.changed > 0).then(|| {
        trn!(
            n = s.changed,
            one = "{n} file changed while the folder was copied: {names}",
            other = "{n} files changed while the folder was copied: {names}",
            names = names.join(", ")
        )
    })
}

/// Whether an interrupted download went on, before what was verified.
fn continued_note(note: String, c: Option<Continued>) -> String {
    match c {
        None => note,
        Some(Continued::From(at)) => tr!(
            "continued at {size} · {note}",
            size = crate::file_list::human_size(at),
            note = note
        ),
        Some(Continued::StartedOver) => {
            tr!("copied again from the start · {note}", note = note)
        }
        Some(Continued::Changed) => tr!(
            "started over: the file on the server had changed · {note}",
            note = note
        ),
    }
}

/// Where the user wants a waiting transfer, seen from its row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    /// Before all others that wait.
    Next,
    Up,
    Down,
    End,
}

/// The transfer queue, history and questions of one connection. Plain state, unit-tested.
#[derive(Debug, Default, Clone)]
pub(crate) struct TransferModel {
    pub active: Vec<Transfer>,
    pub history: VecDeque<Finished>,
    /// When the last one ended, in whatever way.
    pub last_end: Option<std::time::Instant>,
    /// Questions about existing targets, oldest first.
    pub conflicts: Vec<ConflictCard>,
    /// "Apply to all in this batch" on the shown conflict card.
    pub apply_all: bool,
    /// The user holds every transfer of this connection.
    pub paused: bool,
    next_batch: u64,
    /// What files replaced by a running transfer had and the new ones haven't: how many files, and what (S3: "tags").
    lost: BTreeMap<u64, (u64, BTreeSet<&'static str>)>,
}

/// A transfer that ended (views refresh the folder it went into).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Ended {
    pub id: u64,
    pub upload: bool,
    pub dir: String,
    /// Nothing of this connection's queue goes into `dir` any more.
    pub last_into_dir: bool,
    pub ok: bool,
    /// Why it did not arrive (failed, cancelled, a folder that is only partly there); `None` when it arrived or the
    /// user chose to keep the existing file. A drag out to Finder answers the OS with it (SFTP-108).
    pub error: Option<String>,
    /// The user (or a closing view) cancelled it.
    pub cancelled: bool,
}

impl TransferModel {
    /// Records transfers just started as one batch: `items` are (id, name, size if known).
    pub(crate) fn started(
        &mut self,
        items: Vec<(u64, String, u64)>,
        upload: bool,
        mode: Mode,
        dir: String,
    ) {
        let batch = self.new_batch();
        self.started_in(batch, items, upload, mode, dir);
    }

    /// A new batch number, for transfers recorded one by one with [`TransferModel::started_in`].
    pub(crate) fn new_batch(&mut self) -> u64 {
        self.next_batch += 1;
        self.next_batch
    }

    /// Records transfers just started as part of `batch` (from [`TransferModel::new_batch`]).
    pub(crate) fn started_in(
        &mut self,
        batch: u64,
        items: Vec<(u64, String, u64)>,
        upload: bool,
        mode: Mode,
        dir: String,
    ) {
        for (id, name, total) in items {
            self.active.push(Transfer {
                id,
                name,
                upload,
                mode,
                dir: dir.clone(),
                done: 0,
                total,
                batch,
                folder: None,
                again: None,
                retry: None,
                waiting: true,
            });
        }
    }

    /// Remembers what transfer `id` was asked for.
    pub(crate) fn remember(&mut self, id: u64, again: Again) {
        if let Some(t) = self.active.iter_mut().rfind(|t| t.id == id) {
            t.again = Some(again);
        }
    }

    /// Takes what is to be started again of finished transfer `id`, at most `room`: itself, out of the history, or its
    /// files that changed. The row of those stays: the rest of it arrived.
    fn take_again(&mut self, id: u64, room: usize) -> Vec<(String, Again)> {
        let at = (self.history.iter()).position(|f| f.id == id && f.can_retry());
        let Some(at) = at.filter(|_| room > 0) else {
            return Vec::new();
        };
        if let Some(files) = &mut self.history[at].changed {
            return files.drain(..room.min(files.len())).collect();
        }
        (self.history.remove(at))
            .and_then(|f| Some((f.name, f.again?)))
            .into_iter()
            .collect()
    }

    /// Says that files of finished transfer `id` changed while they were copied.
    fn mark_changed(&mut self, id: u64, files: Vec<(String, Again)>) {
        if let Some(f) = self.history.iter_mut().find(|f| f.id == id) {
            // A move is not asked for again.
            let known = f.again.is_some();
            f.changed = Some(if known { files } else { Vec::new() });
        }
    }

    /// Finished ones that failed and can be started again, oldest first. Cancelled ones were the user's choice.
    pub(crate) fn failed(&self) -> Vec<u64> {
        self.history
            .iter()
            .rev()
            .filter(|f| f.can_retry() && matches!(f.outcome, Outcome::Failed(_)))
            .map(|f| f.id)
            .collect()
    }

    /// Nothing to show: no transfer, no history, and no pause the user could forget.
    pub(crate) fn is_empty(&self) -> bool {
        self.active.is_empty() && self.history.is_empty() && !self.paused
    }

    /// The place of `id` among those that wait, and how many do.
    pub(crate) fn turn(&self, id: u64) -> Option<(usize, usize)> {
        let mut waiting = self.active.iter().filter(|t| t.waiting);
        let at = waiting.position(|t| t.id == id)?;
        Some((at, at + 1 + waiting.count()))
    }

    /// Where `id` goes with `step`, by the names of what is on the screen. `None`: it doesn't wait, or is there already.
    fn place(&self, id: u64, step: Step) -> Option<Turn> {
        let waiting: Vec<u64> = (self.active.iter().filter(|t| t.waiting).map(|t| t.id)).collect();
        let at = waiting.iter().position(|w| *w == id)?;
        let last = at + 1 == waiting.len();
        match step {
            Step::Next => (at > 0).then_some(Turn::First),
            Step::Up => Some(Turn::Before(waiting[at.checked_sub(1)?])),
            _ if last => None,
            Step::Down => Some(waiting.get(at + 2).map_or(Turn::Last, |w| Turn::Before(*w))),
            Step::End => Some(Turn::Last),
        }
    }

    /// Applies an engine event. Returns the transfer that ended, if this event ended one.
    pub(crate) fn on_event(&mut self, e: &Event) -> Option<Ended> {
        match e {
            Event::TransferStarted { id } => {
                if let Some(t) = self.active.iter_mut().find(|t| t.id == *id) {
                    t.waiting = false;
                }
                None
            }
            Event::TransferOrder { ids } => {
                let waits = |t: &Transfer| t.waiting.then_some(t.id);
                myxterm_files::in_queue_order(&mut self.active, waits, ids);
                None
            }
            Event::TransferProgress {
                id, done, total, ..
            } => {
                if let Some(t) = self.active.iter_mut().find(|t| t.id == *id) {
                    t.done = *done;
                    t.total = *total;
                    t.retry = None;
                    t.waiting = false;
                }
                None
            }
            Event::TransferRetry {
                id, attempt, of, ..
            } => {
                if let Some(t) = self.active.iter_mut().find(|t| t.id == *id) {
                    // From zero, until the next progress says where it went on.
                    t.done = 0;
                    t.retry = Some((*attempt, *of));
                }
                None
            }
            Event::FolderProgress {
                id,
                files_done,
                files_seen,
                ..
            } => {
                if let Some(t) = self.active.iter_mut().find(|t| t.id == *id) {
                    t.folder = Some((*files_done, *files_seen));
                }
                None
            }
            Event::TransferDone {
                id,
                local_or_remote,
                verified,
                commit,
                source,
                continued,
                changed,
                name,
                ..
            } => {
                let mut check = check_label(verified);
                if *commit == Commit::Direct {
                    // R1 B6: never reported as an ordinary upload.
                    check = tr!("{check} · written in place, not atomic", check = check);
                }
                if let Some(lost) = self.lost_note(*id) {
                    check = format!("{check} \u{b7} {lost}");
                }
                let mut note = continued_note(done_note(check, source), *continued);
                if *changed {
                    note = tr!(
                        "it grew while it was copied, the copy has its first part · {note}",
                        note = note
                    );
                }
                let ended = self.end(*id, Outcome::Done(local_or_remote.clone(), note));
                if *changed {
                    let again = self.history.iter().find(|f| f.id == *id);
                    let again = again.and_then(|f| f.again.clone());
                    self.mark_changed(*id, again.into_iter().map(|a| (name.clone(), a)).collect());
                }
                ended
            }
            Event::FolderDone {
                id,
                at,
                summary,
                upload,
                ..
            } => {
                let mut line = summary.describe();
                if let Some(note) = changed_note(summary) {
                    line = format!("{line} \u{b7} {note}");
                }
                if let Some(lost) = self.lost_note(*id) {
                    line = format!("{line} \u{b7} {lost}");
                }
                // Cut off with the connection, and nothing is in doubt: like a file, it can be asked for again.
                if summary.unknown == 0
                    && !summary.complete()
                    && let Some(why) = self.open(*id)
                {
                    let why = format!("{why} \u{b7} {line}");
                    return self.end(*id, Outcome::Failed(why));
                }
                let ended = self.end(*id, Outcome::Folder(at.clone(), line, summary.complete()));
                if let Some(f) = self.history.iter_mut().find(|f| f.id == *id) {
                    f.lost = summary.failed + summary.unknown + summary.names_skipped > 0
                        || summary.stopped.is_some();
                }
                if summary.changed > 0 {
                    let again = |f: &ChangedFile| {
                        let again = if *upload {
                            Again::Upload(f.local.clone(), f.remote.clone())
                        } else {
                            Again::Download(
                                f.remote.clone(),
                                f.size,
                                f.local.clone(),
                                ExistingFolder::KeepBoth,
                            )
                        };
                        (f.name.clone(), again)
                    };
                    self.mark_changed(*id, summary.changed_files.iter().map(again).collect());
                }
                ended
            }
            Event::SettingsLost { id, what, .. } => {
                if self.active.iter().any(|t| t.id == *id) {
                    let lost = self.lost.entry(*id).or_default();
                    lost.0 += 1;
                    lost.1.extend(what);
                }
                None
            }
            Event::TransferFailed { id, message, .. } => {
                self.end(*id, Outcome::Failed(message.clone()))
            }
            Event::TransferUnknown {
                id,
                target,
                message,
                ..
            } => self.end(
                *id,
                Outcome::Unknown {
                    target: target.clone(),
                    why: message.clone(),
                },
            ),
            Event::TransferCancelled { id, .. } => self.end(*id, Outcome::Cancelled),
            Event::TransferSkipped { id, reason, .. } => {
                self.end(*id, Outcome::Skipped(reason.clone()))
            }
            // Nothing was written; the question is the connection's (it knows the local file).
            Event::NeedsDirectWrite { id, target, .. } => self.end(
                *id,
                Outcome::Skipped(tr!(
                    "{target} exists; not replaced unless you choose to",
                    target = target
                )),
            ),
            Event::Conflict {
                id,
                name,
                upload,
                target,
                local_size,
                local_mtime,
                remote_size,
                remote_mtime,
                folder,
                two_steps,
            } => {
                // Only for transfers started on this connection (bounded by `active`): a file of a folder transfer
                // is known through its folder.
                let known = (self.active.iter()).find(|t| t.id == *id || Some(t.id) == *folder);
                if let Some(t) = known {
                    let from = t.again.as_ref().and_then(Again::origin);
                    let from = from.map(str::to_owned);
                    if self.conflicts.is_empty() {
                        self.apply_all = false;
                    }
                    let card = ConflictCard {
                        id: *id,
                        name: name.clone(),
                        upload: *upload,
                        target: target.clone(),
                        local: (*local_size, *local_mtime),
                        remote: (*remote_size, *remote_mtime),
                        folder: *folder,
                        from,
                        two_steps: *two_steps,
                    };
                    // Asked again: the file there changed since. The card shows what is there now, in its place.
                    match self.conflicts.iter_mut().find(|c| c.id == *id) {
                        Some(old) => {
                            *old = card;
                            self.apply_all = false;
                        }
                        None => self.conflicts.push(card),
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// Ends `id` with `outcome` (edit transfers end with their own events).
    pub(crate) fn finish(&mut self, id: u64, outcome: Outcome) -> Option<Ended> {
        self.end(id, outcome)
    }

    /// What the files replaced by `id` had and the new ones haven't, once.
    fn lost_note(&mut self, id: u64) -> Option<String> {
        let (files, what) = self.lost.remove(&id)?;
        let what: Vec<&str> = (what.into_iter())
            .map(|w| match w {
                "tags" => tr!(ctx = "s3 object", "tags"),
                other => other,
            })
            .collect();
        Some(trn!(
            n = files,
            one = "{n} replaced file lost its {what}",
            other = "{n} replaced files lost their {what}",
            what = what.join(", ")
        ))
    }

    /// See [`Finished::open`].
    fn open(&self, id: u64) -> Option<&str> {
        let f = self.history.iter().find(|f| f.id == id)?;
        f.open.as_deref()
    }

    fn end(&mut self, id: u64, outcome: Outcome) -> Option<Ended> {
        self.lost.remove(&id);
        let Some(pos) = self.active.iter().position(|t| t.id == id) else {
            // The last word on a transfer whose connection ended before it.
            if let Some(f) = self.history.iter_mut().find(|f| f.id == id)
                && let Some(why) = f.open.take()
            {
                f.outcome = match outcome {
                    // Not by the user.
                    Outcome::Cancelled => Outcome::Failed(why),
                    o => o,
                };
            }
            return None;
        };
        let t = self.active.remove(pos);
        // A folder's questions go with it.
        self.conflicts
            .retain(|c| c.id != id && c.folder != Some(id));
        let ok = matches!(outcome, Outcome::Done(..) | Outcome::Folder(..));
        let cancelled = outcome == Outcome::Cancelled;
        let error = match &outcome {
            Outcome::Failed(m) => Some(m.clone()),
            Outcome::Unknown { why, .. } | Outcome::Rename(_, why) => Some(why.clone()),
            Outcome::Folder(_, summary, false) => Some(summary.clone()),
            Outcome::Done(..) | Outcome::Folder(..) | Outcome::Skipped(_) | Outcome::Cancelled => {
                None
            }
        };
        self.ended(Finished {
            id,
            name: t.name.clone(),
            upload: t.upload,
            outcome,
            again: t.again.clone(),
            open: None,
            changed: None,
            lost: false,
        });
        self.history.truncate(HISTORY_CAP);
        let last_into_dir = !self
            .active
            .iter()
            .any(|o| o.upload == t.upload && o.dir == t.dir);
        Some(Ended {
            id,
            upload: t.upload,
            dir: t.dir,
            last_into_dir,
            ok,
            error,
            cancelled,
        })
    }

    fn batch_of(&self, card: &ConflictCard) -> Option<u64> {
        let key = card.folder.unwrap_or(card.id);
        self.active.iter().find(|t| t.id == key).map(|t| t.batch)
    }

    /// The question for `id` was answered (here or in the other view): it disappears everywhere. With `all` the
    /// engine gives the same answer to the rest of its batch, so those questions go too.
    pub(crate) fn answered(&mut self, id: u64, all: bool) {
        let batch = self
            .conflicts
            .iter()
            .find(|c| c.id == id && all)
            .and_then(|c| self.batch_of(c));
        let gone: Vec<u64> = self
            .conflicts
            .iter()
            .filter(|c| c.id == id || (batch.is_some() && self.batch_of(c) == batch))
            .map(|c| c.id)
            .collect();
        self.conflicts.retain(|c| !gone.contains(&c.id));
        self.apply_all = false;
    }

    /// Other transfers of `id`'s batch still waiting or running (what "apply to all" would cover). For a file of a
    /// folder transfer, the rest of its folder counts as one more.
    pub(crate) fn batch_rest(&self, card: &ConflictCard) -> usize {
        let key = card.folder.unwrap_or(card.id);
        let Some(batch) = self.active.iter().find(|t| t.id == key).map(|t| t.batch) else {
            return 0;
        };
        let others = self
            .active
            .iter()
            .filter(|t| t.batch == batch && t.id != key)
            .count();
        others + usize::from(card.folder.is_some())
    }

    /// The rename that `r` was didn't end well. It stays on screen like a transfer.
    fn rename_ended(&mut self, r: SlowRename, why: String) {
        self.ended(Finished {
            // Transfers count up from one.
            id: u64::MAX - r.generation,
            name: r.name.clone(),
            upload: true,
            outcome: Outcome::Rename(r, why),
            again: None,
            open: None,
            changed: None,
            lost: false,
        });
        self.history.truncate(HISTORY_CAP);
    }

    /// Puts it on top of the history.
    fn ended(&mut self, f: Finished) {
        self.history.push_front(f);
        self.last_end = Some(std::time::Instant::now());
    }

    /// The connection went away: everything still running failed, and nobody can answer the questions. `staged`: an
    /// upload appears in one last step (S3), so it may be there until the engine, which ends it, says what came of it.
    /// No amount of bytes sent tells that.
    pub(crate) fn connection_lost(&mut self, why: &str, staged: bool) {
        for t in std::mem::take(&mut self.active) {
            let asked = self.conflicts.iter().any(|c| c.id == t.id);
            let open = staged && t.upload && !asked;
            let outcome = if open {
                Outcome::Unknown {
                    target: format!("{}/{}", t.dir.trim_end_matches('/'), t.name),
                    why: why.to_string(),
                }
            } else {
                Outcome::Failed(why.to_string())
            };
            self.ended(Finished {
                id: t.id,
                name: t.name,
                upload: t.upload,
                outcome,
                again: t.again,
                open: open.then(|| why.to_string()),
                changed: None,
                lost: false,
            });
        }
        // The next connection starts with nothing held.
        self.paused = false;
        self.lost.clear();
        self.history.truncate(HISTORY_CAP);
        self.conflicts.clear();
    }
}

/// What the connection tells the views. Listing-type events carry the requesting view's generation.
#[derive(Debug, Clone)]
pub(crate) enum ConnEvent {
    /// The connection's state or engine changed (Ready, lost, reconnected). Views re-read [`FileConn::conn`].
    State,
    /// The server said its own host name (for OSC 7 matching).
    RemoteHost(String),
    /// Where the terminal on this connection is, read from the server's `/proc` (shells without OSC 7).
    TermFolder(myxterm_files::TermFolder),
    /// Answer to [`FileConn::temp_folder`].
    TempFolder(Option<String>),
    Listing {
        generation: u64,
        path: String,
        entries: Vec<FileEntry>,
        /// What the server's listing had but can't be shown (FTP, S3).
        not_shown: myxterm_files::NotShown,
    },
    Error {
        generation: u64,
        message: String,
    },
    NotADirectory {
        generation: u64,
        path: String,
        size: u64,
    },
    Counted {
        generation: u64,
        items: u64,
        truncated: bool,
    },
    /// Answer to [`FileConn::insides`].
    Insides {
        generation: u64,
        found: Result<std::sync::Arc<Vec<Vec<myxterm_files::Inside>>>, myxterm_files::NoInsides>,
    },
    /// Answer to [`FileConn::preview`]. Shared: every view on the connection is told.
    Preview {
        generation: u64,
        result: Result<std::sync::Arc<myxterm_files::Preview>, String>,
    },
    /// What came of [`FileConn::tab_read`] or [`FileConn::tab_save`], for the tab that asked (editor_view.rs).
    TabEdit {
        id: u64,
        what: TabEdit,
    },
    /// A file operation requested with `generation` failed (its fresh listing follows).
    OperationFailed {
        generation: u64,
        message: String,
    },
    /// A transfer ended.
    TransferEnded(Ended),
    /// Something about a file being edited in a local editor that the views say in their notice line (the editor
    /// didn't start, the file is already open …).
    EditNotice(String),
    /// Something else for the views' notice line.
    Notice(String),
    /// "Remember this password" after a successful sign-in of a connection of its own: the credential is stored; the workspace assigns it to
    /// the saved session.
    AssignCredential {
        session: String,
        credential: String,
        label: String,
    },
}

/// A file edited in a tab of MyXterm (EDIT-001): it is in memory only, here and in the engine.
#[derive(Debug, Clone)]
pub(crate) enum TabEdit {
    Read(myxterm_files::EditRead),
    /// The save reaches the file itself now: see [`myxterm_files::Event::EditBegins`].
    Begins(myxterm_files::EditStep),
    /// The answer to [`FileConn::tab_look`] and [`FileConn::tab_put_back`].
    Looked(myxterm_files::EditFound),
    /// The server's file is what was saved; how that was checked, in words.
    Saved(Box<myxterm_files::EditBaseline>, String),
    /// Nothing is written until [`FileConn::tab_answer`].
    Asks(EditAsk),
    /// Nothing was written: that was the answer, or it was stopped.
    Kept,
    Failed(String),
}

/// A download a UI test asked for: `(remote, name, size)` items and the local folder.
#[cfg(test)]
pub(crate) type TestDownload = (Vec<(String, String, u64)>, PathBuf);

/// An upload a UI test asked for.
#[cfg(test)]
pub(crate) type TestUpload = (Vec<PathBuf>, String, myxterm_files::Fresh);

/// A copy from another server as a test sees it: from where, (path, name, size) of each, into which folder.
#[cfg(test)]
pub(crate) type TestRelay = (String, Vec<(String, String, u64)>, String);

pub(crate) struct FileConn {
    source: Option<Source>,
    /// This one among all of them, also after it was made anew.
    number: u64,
    /// See [`SshTarget::way`].
    way: (String, String),
    /// The sign-in of a connection of its own.
    login: Option<myxterm_file_login::SignIn>,
    /// The built-in engine tab's connection.
    link: Option<myxterm_sshterm::EngineLink>,
    /// This is the connection of Files as root (SFTP-101).
    root: Option<as_root::RootFiles>,
    /// `user@host:port` as the session names it.
    pub label: String,
    /// The bound session's environment (`prod`, `staging` …).
    pub environment: Option<String>,
    /// That of the edited session, which leads elsewhere: the next connection is to there, and takes it (`ftp_conn`).
    next_environment: Option<Option<String>>,
    client: Option<Rc<Files>>,
    pub conn: Conn,
    /// SFTP was up at least once (a later loss keeps the dock open to show it: files_auto).
    pub ever_ready: bool,
    pub home: String,
    pub transfers: TransferModel,
    /// What interrupted downloads had received, for the next try. Outlives the engine, ends with this connection.
    kept: std::sync::Arc<Kept>,
    /// Verify transfers by SHA-256 too (off: size + mtime).
    pub checksum: bool,
    /// What `hostname` printed on the bound host.
    pub remote_host: Option<String>,
    next_generation: u64,
    /// Generations of file operations in flight, oldest first (their failures name the requester).
    ops: VecDeque<u64>,
    /// Local file and remote folder of each running top-level upload (for an in-place question); removed when it
    /// ends, so bounded by the engine's queue cap.
    upload_sources: std::collections::HashMap<u64, (PathBuf, String)>,
    /// Uploads waiting for "replace in place?" (SCP mode), oldest first.
    pub in_place: InPlaceQueue,
    /// Stopped by the user's Disconnect of the terminal (see [`FileConn::disconnect`]).
    pub user_disconnected: bool,
    /// Remote files open in a local editor (SFTP-006). Uploads go only through this connection (R1 M7). Dropped
    /// with the connection: clean copies are deleted then, changed ones kept for the next start.
    pub edits: EditTable,
    /// A look at the copies is running (one at a time).
    edit_look: bool,
    /// Reads and saves of editor tabs that are under way.
    tab_edits: BTreeSet<u64>,
    /// The folder the dock's downloads go to, once the user chose one ("Download to…"); `None` = Downloads.
    /// Remembered for this tab's connection only (in memory: a stale path never outlives the tab).
    pub download_dir: Option<PathBuf>,
    /// Counts the engines, and the times one was given up: what an older one still says goes to
    /// [`FileConn::handle_late`].
    run: u64,
    /// Changes whenever the engine is replaced or lost (connect, reconnect, disconnect, unavailable): a drag out
    /// started before writes nothing after (SFTP-108, design §4.1).
    epoch: u64,
    /// The SSH connection was made for these files only: there is no terminal beside them (SFTP-110).
    pub files_only: bool,
    /// See [`FileConn::write_guard`].
    write_guard: Option<bool>,
    /// Renames that copy the file on the server (S3), so they can take long and be stopped. Oldest first.
    renames: Vec<SlowRename>,
    /// The connection is new, and hasn't looked at what earlier ones left on the server.
    adopts: bool,
    /// Downloads requested, as (items, folder), with or without an engine (UI tests).
    #[cfg(test)]
    pub test_downloads: Vec<TestDownload>,
    /// Copies from another server: its label, (path, name, size) each, and the folder.
    #[cfg(test)]
    pub test_relays: Vec<TestRelay>,
    /// `Some`: uploads under free names are noted here and get made-up numbers (UI tests).
    #[cfg(test)]
    pub test_uploads: Option<Vec<TestUpload>>,
    #[cfg(test)]
    pub test_previews: std::cell::RefCell<Vec<(String, u64)>>,
    /// What editor tabs asked for while there was no engine, by its number (UI tests).
    #[cfg(test)]
    pub test_tabs: std::cell::RefCell<Vec<(u64, TestTab)>>,
    #[cfg(test)]
    test_keys: Option<Vec<String>>,
}

/// What an editor tab asked for in a UI test.
#[cfg(test)]
#[derive(Debug, Clone)]
pub(crate) enum TestTab {
    Read(String),
    Save(myxterm_files::Contents),
    /// The old file's other path, if it has one.
    Look(Option<String>),
    PutBack(String),
    Answer(EditAnswer),
    /// Path, from, length.
    Part(String, u64, usize),
}

impl EventEmitter<ConnEvent> for FileConn {}

/// See [`FileConn::write_guard`].
fn guard_after(so_far: Option<bool>, commit: Commit) -> Option<bool> {
    match commit {
        Commit::Object => Some(so_far.unwrap_or(true)),
        Commit::ObjectChecked => Some(false),
        _ => so_far,
    }
}

fn next_number() -> u64 {
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    LAST.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// How a connection got to its server. `user@host:port` alone doesn't say which machine that is: behind another jump host
/// the same address is another one.
#[derive(Debug, Clone)]
pub(crate) struct Way {
    conn: u64,
    /// For a person: `user@host:port`, and what lies before it.
    pub words: String,
    whole: String,
    /// The host keys on the way, the server's last. `None`: the system's ssh checked them and doesn't say.
    pub keys: Option<Vec<String>>,
}

impl Way {
    /// `now` leads to the same server for certain: the same way, and the same host keys. Where the keys aren't known, only
    /// the same tab's connection does.
    pub(crate) fn same(&self, now: &Way) -> bool {
        self.whole == now.whole
            && match (&self.keys, &now.keys) {
                (Some(then), Some(now)) => then == now,
                (None, None) => self.conn == now.conn,
                _ => false,
            }
    }

    /// The server's own key.
    pub(crate) fn key(&self) -> Option<&str> {
        self.keys.as_ref()?.last().map(String::as_str)
    }
}

/// Where the engine's events go.
type Notify = Box<dyn Fn(Event) + Send + Sync>;

/// What Settings › Files says for copies that start now.
fn from_settings(f: &Files) {
    f.set_keep_dates(crate::downloads::keep_dates());
    f.set_one_stream(crate::downloads::one_stream());
    f.set_limiter(crate::downloads::limiter());
}

impl FileConn {
    /// The connection of `target`'s pane. Built-in-engine tabs pass their pane's `link` (SFTP opens on that
    /// connection); system ssh tabs pass `None` and share the control master.
    pub(crate) fn new(
        target: &SshTarget,
        link: Option<myxterm_sshterm::EngineLink>,
        environment: Option<String>,
        cx: &mut Context<Self>,
    ) -> FileConn {
        let source = Source::of(target, link.as_ref());
        let mut c = FileConn::blank(source, target.label(), environment, cx);
        c.files_only = target.files.is_some();
        c.way = target.way();
        c.link = link.filter(|_| target.is_builtin());
        c.connect(cx);
        c
    }

    /// A connection with no engine yet.
    fn blank(
        source: Option<Source>,
        label: String,
        environment: Option<String>,
        _: &mut Context<Self>,
    ) -> FileConn {
        FileConn {
            source,
            number: next_number(),
            way: (label.clone(), label.clone()),
            login: None,
            link: None,
            root: None,
            label,
            environment,
            next_environment: None,
            client: None,
            conn: Conn::Starting,
            ever_ready: false,
            home: String::new(),
            transfers: TransferModel::default(),
            kept: std::sync::Arc::default(),
            checksum: true, // B1: SHA-256 by default; "size verified" where the server can't run it
            remote_host: None,
            next_generation: 0,
            ops: VecDeque::new(),
            upload_sources: std::collections::HashMap::new(),
            in_place: InPlaceQueue::default(),
            user_disconnected: false,
            edits: EditTable::default(),
            edit_look: false,
            tab_edits: BTreeSet::new(),
            download_dir: None,
            run: 0,
            epoch: 0,
            files_only: false,
            write_guard: None,
            renames: Vec::new(),
            adopts: false,
            #[cfg(test)]
            test_downloads: Vec::new(),
            #[cfg(test)]
            test_relays: Vec::new(),
            #[cfg(test)]
            test_uploads: None,
            #[cfg(test)]
            test_previews: Default::default(),
            #[cfg(test)]
            test_tabs: Default::default(),
            #[cfg(test)]
            test_keys: None,
        }
    }

    /// A connection in state `conn` with no engine behind it, its copies under `root` (UI tests).
    #[cfg(test)]
    pub(crate) fn for_test(
        label: &str,
        environment: Option<String>,
        conn: Conn,
        root: PathBuf,
    ) -> FileConn {
        FileConn {
            source: None,
            number: next_number(),
            way: (label.into(), label.into()),
            login: None,
            link: None,
            root: None,
            label: label.into(),
            environment,
            next_environment: None,
            client: None,
            ever_ready: conn == Conn::Ready,
            conn,
            home: "/".into(),
            transfers: TransferModel::default(),
            kept: std::sync::Arc::default(),
            checksum: true,
            remote_host: None,
            next_generation: 0,
            ops: VecDeque::new(),
            upload_sources: std::collections::HashMap::new(),
            in_place: InPlaceQueue::default(),
            user_disconnected: false,
            edits: EditTable::with_root(root),
            edit_look: false,
            tab_edits: BTreeSet::new(),
            download_dir: None,
            run: 0,
            epoch: 0,
            files_only: false,
            write_guard: None,
            renames: Vec::new(),
            adopts: false,
            test_downloads: Vec::new(),
            #[cfg(test)]
            test_relays: Vec::new(),
            test_uploads: Some(Vec::new()),
            #[cfg(test)]
            test_previews: Default::default(),
            #[cfg(test)]
            test_tabs: Default::default(),
            #[cfg(test)]
            test_keys: None,
        }
    }

    /// Something was asked of the server and isn't answered.
    #[cfg(test)]
    pub(crate) fn has_ops(&self) -> bool {
        !self.ops.is_empty()
    }

    /// A files-only tab made its SSH connection anew: these files are on that one from now on.
    pub(crate) fn rebind_to(
        &mut self,
        target: &SshTarget,
        link: Option<myxterm_sshterm::EngineLink>,
        cx: &mut Context<Self>,
    ) {
        self.source = Source::of(target, link.as_ref());
        self.link = link.filter(|_| target.is_builtin());
        self.label = target.label();
        self.way = target.way();
        self.connect(cx);
    }

    /// The built-in engine's connection under these files; `None` with the system's ssh, which doesn't say.
    pub(crate) fn link(&self) -> Option<&myxterm_sshterm::EngineLink> {
        self.link.as_ref()
    }

    /// The pane's built-in-engine connection was replaced (reconnect): SFTP moves to the new one.
    pub(crate) fn rebind(&mut self, link: myxterm_sshterm::EngineLink, cx: &mut Context<Self>) {
        self.source = Some(Source::Engine(std::sync::Arc::new(link.clone())));
        self.link = Some(link);
        self.connect(cx);
    }

    /// The terminal this connection rides on was disconnected by the user: transfers in flight are cancelled (the
    /// engine is dropped, which stops them; what downloads had received is kept for Retry) and Files says why. A reconnect of the
    /// terminal rebinds it ([`FileConn::rebind`]); Files' own Reconnect starts it again.
    pub(crate) fn disconnect(&mut self, cx: &mut Context<Self>) {
        self.epoch += 1;
        let why = tr!("the terminal was disconnected");
        self.run += 1;
        let staged = self.staged();
        self.transfers.connection_lost(why, staged);
        self.renames_lost(why);
        self.edits_connection_lost(why);
        self.client = None;
        self.ops.clear();
        self.in_place.clear();
        self.upload_sources.clear();
        self.conn = Conn::Unavailable(
            tr!("Disconnected: reconnect the terminal to use Files again.").into(),
        );
        self.user_disconnected = true;
        cx.emit(ConnEvent::State);
    }

    /// File operations (delete, move, chmod, new folder …) sent and not yet answered: a Disconnect stops them
    /// part-way.
    pub(crate) fn ops_in_flight(&self) -> usize {
        self.ops.len()
    }

    /// An upload appears on the server in one last step.
    fn staged(&self) -> bool {
        self.login_caps().is_some_and(|c| c.staged_upload)
    }

    /// S3: whether every upload so far was one that this server refuses when the name changed meanwhile (`true`), or for
    /// at least one MyXterm could only look right before it wrote. The weaker word stays for the connection: the proof
    /// for one kind of upload says nothing about another.
    pub(crate) fn write_guard(&self) -> Option<bool> {
        self.write_guard
    }

    pub(crate) fn can_reconnect(&self) -> bool {
        self.source.is_some()
    }

    pub(crate) fn is_prod(&self) -> bool {
        self.environment
            .as_deref()
            .is_some_and(myxterm_sessions::is_prod_env)
    }

    /// The pane's saved session has another environment now (BUG-072): the Files dock and any Commander on this
    /// connection re-read it, so their PROD confirmations follow the session as it is.
    pub(crate) fn set_environment(&mut self, environment: Option<String>, cx: &mut Context<Self>) {
        if self.environment != environment {
            self.environment = environment;
            self.login_environment_changed(cx);
            cx.emit(ConnEvent::State);
            cx.notify();
        }
    }

    /// Which engine instance this is (see the field); compared by a drag out's binding.
    pub(crate) fn epoch(&self) -> u64 {
        self.epoch
    }

    /// The engine was lost (tests: a reconnect without an engine).
    #[cfg(test)]
    pub(crate) fn bump_epoch_for_test(&mut self) {
        self.epoch += 1;
    }

    /// The engine, for views to send requests (listings, operations) with their own generations.
    pub(crate) fn files(&self) -> Option<&Files> {
        self.client
            .as_deref()
            .filter(|_| matches!(self.conn, Conn::Ready | Conn::Scp(_)))
    }

    /// A generation number for a request; unique across all views of this connection.
    pub(crate) fn generation(&mut self) -> u64 {
        self.next_generation += 1;
        self.next_generation
    }

    /// Starts (or restarts, after a disconnect) the engine for the bound host. The old engine, if any, is dropped,
    /// which stops its thread, transfers and `ssh` child.
    pub(crate) fn connect(&mut self, cx: &mut Context<Self>) {
        if self.login.is_some() {
            return self.login_connect(cx);
        }
        if self.is_root() {
            return; // only a person's press starts it
        }
        self.reset(tr!("the connection ended"));
        let Some(source) = self.source.clone() else {
            // Windows OpenSSH has no ControlMaster, so a system ssh tab has no connection to share.
            self.conn = Conn::Unsupported(if cfg!(windows) {
                tr!("On Windows, Files share the connection of built-in-engine tabs: tick \"Built-in SSH engine\" in this session's Advanced SSH settings. The terminal works as usual.").into()
            } else {
                tr!("There's no private control-socket directory, so Files can't share the terminal's sign-in. The terminal works as usual.")
                    .into()
            });
            cx.emit(ConnEvent::State);
            return;
        };
        let label = self.label.clone();
        let files_only = self.files_only;
        self.run(
            |notify| match source {
                Source::System(remote) if files_only => Files::start_files_only(remote, notify),
                Source::System(remote) => Files::start(remote, notify),
                Source::Engine(channels) if files_only => {
                    Files::start_files_only_on(channels, label, notify)
                }
                Source::Engine(channels) => Files::start_on(channels, label, notify),
                Source::Own => unreachable!("a connection of its own has its own steps"),
            },
            cx,
        );
    }

    /// The old engine, if any, is gone, and everything that ran on it failed with `why`.
    fn reset(&mut self, why: &str) {
        self.epoch += 1;
        self.run += 1;
        self.write_guard = None;
        self.user_disconnected = false;
        let staged = self.staged();
        self.transfers.connection_lost(why, staged);
        self.renames_lost(why);
        self.edits_connection_lost(why);
        self.client = None;
        self.ops.clear();
        self.in_place.clear();
        self.upload_sources.clear();
    }

    /// Renames under way when the connection ended. They run one after another: only the first was started.
    fn renames_lost(&mut self, why: &str) {
        let first = self.ops.front().copied();
        for r in std::mem::take(&mut self.renames) {
            let why = if first == Some(r.generation) {
                tr!(
                    safety,
                    "{why}; the old name, the new one or both may be there: look before you try again",
                    why = why
                )
            } else {
                tr!("{why}; it was not started", why = why)
            };
            self.transfers.rename_ended(r, why);
        }
    }

    /// The app ends, or the view: the engine is told to stop, and clears up behind it.
    pub(crate) fn let_go(&mut self) {
        self.client = None;
    }

    /// Runs the engine `start` makes, and listens to it until it has ended, also when it was given up for the next one:
    /// it still says what it couldn't clear up.
    fn run(&mut self, start: impl FnOnce(Notify) -> Files, cx: &mut Context<Self>) {
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<Event>();
        let client = start(Box::new(move |e| {
            let _ = tx.unbounded_send(e);
        }));
        client.set_checksum(self.checksum);
        client.set_kept(self.kept.clone());
        self.client = Some(Rc::new(client));
        self.conn = Conn::Starting;
        cx.emit(ConnEvent::State);
        let run = self.run;
        let server = (self.login.as_ref()).map_or_else(String::new, |l| l.target().address());
        cx.spawn(async move |this, cx| {
            while let Some(e) = rx.next().await {
                let heard = this.update(cx, |c, cx| {
                    if c.run == run {
                        c.handle(e, cx)
                    } else {
                        c.handle_late(e, &server, cx)
                    }
                });
                if heard.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// What the engine of an earlier connection to `server` still says: only what became of what it had begun. It
    /// changes nothing about the connection that is open.
    fn handle_late(&mut self, e: Event, server: &str, cx: &mut Context<Self>) {
        if self.login.is_none() {
            // What a download had received is kept by now: its row says how much ([`FileConn::failed_text`]).
            if matches!(
                e,
                Event::TransferFailed { .. } | Event::TransferCancelled { .. }
            ) {
                cx.notify();
            }
            return;
        }
        match e {
            Event::UnfinishedUpload { upload, state } => {
                self.unfinished_told(upload, state, server, false, cx)
            }
            Event::FtpSignedIn(s) => self.signed_in_late((*s).into(), cx),
            Event::S3SignedIn(s) => self.signed_in_late((*s).into(), cx),
            e => {
                self.transfers.on_event(&e);
            }
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn told_for_test(&mut self, e: Event, cx: &mut Context<Self>) {
        self.handle(e, cx);
    }

    pub(crate) fn handle(&mut self, e: Event, cx: &mut Context<Self>) {
        if self.on_root_event(&e, cx) {
            return;
        }
        match e {
            Event::Waiting => {
                self.conn = Conn::Waiting;
                cx.emit(ConnEvent::State);
            }
            Event::Ready { home } => {
                self.conn = Conn::Ready;
                self.ever_ready = true;
                self.home = home;
                cx.emit(ConnEvent::State);
            }
            Event::ReplaceCut { target, old, new } => {
                let shown = |p: &str| crate::file_list::display_name(p).into_owned();
                let (path, host) = (shown(&target), self.label.clone());
                let mut says = tr!(
                    safety,
                    "There is no {path} on {host} now: the connection ended while it was replaced.",
                    path = path,
                    host = host
                );
                if let Some(p) = old {
                    let line = tr!(safety, "The old file is {path}.", path = shown(&p));
                    says = format!("{says} {line}");
                }
                if let Some(p) = new {
                    let line = tr!(safety, "The new one is {path}.", path = shown(&p));
                    says = format!("{says} {line}");
                }
                cx.emit(ConnEvent::Notice(says));
            }
            Event::RemoteHost { name } => {
                self.remote_host = Some(name.clone());
                cx.emit(ConnEvent::RemoteHost(name));
            }
            Event::TermFolder(t) => cx.emit(ConnEvent::TermFolder(t)),
            Event::TempFolder(t) => cx.emit(ConnEvent::TempFolder(t)),
            Event::Unavailable { reason } => {
                self.epoch += 1;
                let staged = self.staged();
                // Cut between the two steps of a replacement: the list says where the files are.
                let mut why = reason.clone();
                for [path, old, new] in self.kept.replacing() {
                    let shown = |p: &str| crate::file_list::display_name(p).into_owned();
                    let line = tr!(
                        safety,
                        "{path} may be missing: then the old file is {old} and the new one {new}",
                        path = shown(&path),
                        old = shown(&old),
                        new = shown(&new)
                    );
                    why = format!("{why}. {line}");
                }
                self.transfers.connection_lost(&why, staged);
                self.edits_connection_lost(&reason);
                if self.in_place.len() + self.ops.len() > 0 {
                    self.transfers.last_end = Some(std::time::Instant::now());
                }
                self.in_place.clear();
                self.upload_sources.clear();
                self.renames_lost(&reason);
                self.conn = Conn::Unavailable(reason);
                self.ops.clear();
                self.login_over();
                cx.emit(ConnEvent::State);
            }
            Event::FtpSignedIn(s) => self.login_signed_in((*s).into(), cx),
            Event::S3SignedIn(s) => self.login_signed_in((*s).into(), cx),
            Event::FtpStopped(stop) => self.login_stopped(Stop::Ftp(stop), cx),
            Event::S3Stopped(stop) => self.login_stopped(Stop::S3(stop), cx),
            Event::NoSftp { reason } => {
                self.conn = Conn::NoSftp(reason);
                cx.emit(ConnEvent::State);
            }
            Event::ScpMode { reason } => {
                self.conn = Conn::Scp(reason);
                cx.emit(ConnEvent::State);
            }
            Event::Listing {
                generation,
                path,
                entries,
                not_shown,
            } => {
                self.op_over(generation);
                self.adopt_leftovers();
                cx.emit(ConnEvent::Listing {
                    generation,
                    path,
                    entries,
                    not_shown,
                });
            }
            Event::Error {
                generation,
                message,
            } => {
                self.op_over(generation);
                cx.emit(ConnEvent::Error {
                    generation,
                    message,
                });
            }
            Event::NotADirectory {
                generation,
                path,
                size,
            } => cx.emit(ConnEvent::NotADirectory {
                generation,
                path,
                size,
            }),
            Event::Counted {
                generation,
                items,
                truncated,
            } => cx.emit(ConnEvent::Counted {
                generation,
                items,
                truncated,
            }),
            Event::Insides { generation, found } => cx.emit(ConnEvent::Insides {
                generation,
                found: found.map(std::sync::Arc::new),
            }),
            Event::Preview { generation, result } => cx.emit(ConnEvent::Preview {
                generation,
                result: result.map(std::sync::Arc::new),
            }),
            Event::S3Region { bucket, region } => self.region_told(bucket, region),
            Event::UnfinishedUpload { upload, state } => {
                let server = self.server();
                self.unfinished_told(upload, state, &server, true, cx)
            }
            Event::OperationFailed { message } => {
                // Operations are served in order and each is followed by its listing: the oldest one in flight.
                let generation = self.ops.front().copied().unwrap_or(0);
                if let Some(i) = (self.renames.iter()).position(|r| r.generation == generation) {
                    // It took a while, so the folder may be another one by now: how far it came gets a row that stays.
                    let r = self.renames.remove(i);
                    self.transfers.rename_ended(r, message);
                    return cx.notify();
                }
                cx.emit(ConnEvent::OperationFailed {
                    generation,
                    message,
                });
            }
            other => {
                let Some(other) = self.on_tab_edit(other, cx) else {
                    return cx.notify();
                };
                if let Some(ended) = self.on_edit_event(&other, cx) {
                    if let Some(ended) = ended {
                        cx.emit(ConnEvent::TransferEnded(ended));
                    }
                    cx.notify();
                    return;
                }
                if let Event::NeedsDirectWrite {
                    id,
                    name,
                    target,
                    reason,
                } = &other
                    && let Some((local, remote_dir)) = self.upload_sources.remove(id)
                {
                    let why = tr!("nothing was written: {reason}", reason = reason);
                    self.in_place.push(InPlaceAsk {
                        id: *id,
                        name: name.clone(),
                        target: target.clone(),
                        reason: reason.clone(),
                        local,
                        remote_dir,
                    });
                    // The shared text says that the file exists; on an FTP server without rename nothing may be there.
                    if self.login.is_some()
                        && let Some(ended) = self.transfers.finish(*id, Outcome::Skipped(why))
                    {
                        cx.emit(ConnEvent::TransferEnded(ended));
                    }
                }
                if let Event::TransferDone { commit, .. } = &other {
                    self.write_guard = guard_after(self.write_guard, *commit);
                }
                if let Some(ended) = self.transfers.on_event(&other) {
                    self.upload_sources.remove(&ended.id);
                    cx.emit(ConnEvent::TransferEnded(ended));
                }
            }
        }
        cx.notify();
    }

    // ---- Requests (each view passes its own generation) ----

    pub(crate) fn list(&mut self, path: String, generation: u64) -> bool {
        match self.files() {
            Some(f) => {
                f.list(path, generation);
                true
            }
            None => false,
        }
    }

    /// Asks the server where the terminal on this connection is (answered with [`ConnEvent::TermFolder`]).
    pub(crate) fn probe_terminal_folder(&mut self) {
        if let Some(f) = self.files() {
            f.probe_terminal_folder();
        }
    }

    /// Tests: what the engine would say.
    #[cfg(test)]
    pub(crate) fn event_for_test(&mut self, e: Event, cx: &mut Context<Self>) {
        self.handle(e, cx);
    }

    /// Asks for the login's folder for temporary files ([`ConnEvent::TempFolder`]).
    pub(crate) fn temp_folder(&mut self) {
        if let Some(f) = self.files() {
            f.temp_folder();
        }
    }

    /// How transfer `id` ended, while the history still has it.
    pub(crate) fn outcome(&self, id: u64) -> Option<&Outcome> {
        (self.transfers.history.iter())
            .find(|f| f.id == id)
            .map(|f| &f.outcome)
    }

    pub(crate) fn mkdir(&mut self, dir: String, name: String, generation: u64) {
        if let Some(f) = self.files() {
            f.mkdir(dir, name, generation);
            self.ops.push_back(generation);
        }
    }

    pub(crate) fn operate(&mut self, dir: String, op: myxterm_files::Op, generation: u64) {
        if let Some(f) = self.files() {
            let slow = match &op {
                myxterm_files::Op::Rename { from, to } if self.staged() => {
                    Some((dir.clone(), from.clone(), to.clone()))
                }
                _ => None,
            };
            f.operate(dir, op, generation);
            self.ops.push_back(generation);
            self.renames.extend(slow.map(|(dir, name, to)| SlowRename {
                generation,
                dir,
                name,
                to,
                stopping: false,
            }));
        }
    }

    fn op_over(&mut self, generation: u64) {
        self.ops.retain(|g| *g != generation);
        self.renames.retain(|r| r.generation != generation);
    }

    /// See [`SlowRename`].
    pub(crate) fn renames(&self) -> &[SlowRename] {
        &self.renames
    }

    /// "Stop" on a rename. What came of it follows as a notice and a fresh listing.
    pub(crate) fn stop_rename(&mut self, generation: u64, cx: &mut Context<Self>) {
        let Some(r) = (self.renames.iter_mut()).find(|r| r.generation == generation) else {
            return;
        };
        r.stopping = true;
        if let Some(f) = self.files() {
            f.cancel_operation(generation);
        }
        cx.notify();
    }

    /// Reads the start of `path` into memory to show it. `false`: there is no connection to read it over.
    pub(crate) fn preview(&self, path: String, generation: u64) -> bool {
        self.preview_most(path, generation, myxterm_preview::wanted)
    }

    /// As [`FileConn::preview`]; `wanted` says from the first bytes how many are read.
    pub(crate) fn preview_most(
        &self,
        path: String,
        generation: u64,
        wanted: fn(&[u8]) -> u64,
    ) -> bool {
        #[cfg(test)]
        self.test_previews
            .borrow_mut()
            .push((path.clone(), generation));
        match (self.files(), &self.conn) {
            (Some(f), Conn::Ready) => f.preview(path, generation, wanted),
            _ => return cfg!(test) && matches!(self.conn, Conn::Ready),
        }
        true
    }

    pub(crate) fn forget_preview(&self, generation: u64) {
        if let Some(f) = self.files() {
            f.forget_preview(generation);
        }
    }

    #[cfg(test)]
    pub(crate) fn last_generation_for_test(&self) -> u64 {
        self.next_generation
    }

    /// Asks what is inside the folders `names` of `dir`; answered by [`ConnEvent::Insides`] with this number.
    pub(crate) fn insides(&mut self, dir: String, names: Vec<String>) -> u64 {
        let generation = self.generation();
        if let Some(f) = self.files() {
            f.insides(dir, names, generation);
        }
        generation
    }

    pub(crate) fn count(&mut self, dir: String, names: Vec<String>, generation: u64) {
        if let Some(f) = self.files() {
            f.count(dir, names, generation);
        }
    }

    /// Downloads remote files or folders into `local_dir` as one batch. `existing` says what a folder does when a
    /// folder of its name is already there (the dock copies beside it; the Commander merges, asking per file).
    pub(crate) fn download(
        &mut self,
        items: Vec<(String, String, u64)>,
        local_dir: PathBuf,
        mode: Mode,
        existing: ExistingFolder,
        cx: &mut Context<Self>,
    ) {
        #[cfg(test)]
        self.test_downloads.push((items.clone(), local_dir.clone()));
        let Some(f) = self.files() else { return };
        from_settings(f);
        let remotes: Vec<String> = items.iter().map(|(r, _, _)| r.clone()).collect();
        let ids = f.download_batch_with(remotes, local_dir.clone(), mode, existing);
        let started = ids
            .iter()
            .zip(&items)
            .map(|(id, (_, name, size))| (*id, name.clone(), *size))
            .collect();
        self.transfers
            .started(started, false, mode, local_dir.display().to_string());
        if mode == Mode::Copy {
            for (id, (remote, _, size)) in ids.into_iter().zip(items) {
                self.transfers.remember(
                    id,
                    Again::Download(remote, size, local_dir.clone(), existing),
                );
            }
        }
        cx.notify();
    }

    /// A new batch for downloads whose folders arrive one by one (a drag out: SFTP-108): (engine batch, transfer
    /// model batch). `None` without SFTP.
    pub(crate) fn begin_batch(&mut self) -> Option<(u64, u64)> {
        #[cfg(test)]
        if self.client.is_none() && self.conn == Conn::Ready {
            return Some((0, self.transfers.new_batch()));
        }
        let f = self.files()?;
        from_settings(f);
        let engine = f.begin_batch();
        Some((engine, self.transfers.new_batch()))
    }

    /// Downloads one remote file or folder `remote` (`name`, `size` from the listing) into `local_dir` as part of
    /// `batch` (from [`FileConn::begin_batch`]): the dock's download (copy; a folder lands beside a local folder of
    /// its name, never in it). Returns its transfer id; `None` without SFTP.
    pub(crate) fn download_in(
        &mut self,
        batch: (u64, u64),
        remote: String,
        name: String,
        size: u64,
        local_dir: PathBuf,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        #[cfg(test)]
        let id = if self.client.is_none() && self.conn == Conn::Ready {
            // UI tests: no engine; record the request under a made-up id.
            self.test_downloads
                .push((vec![(remote, name.clone(), size)], local_dir.clone()));
            10_000 + self.test_downloads.len() as u64
        } else {
            self.files()?.download_in(
                batch.0,
                remote,
                local_dir.clone(),
                Mode::Copy,
                ExistingFolder::KeepBoth,
            )
        };
        #[cfg(not(test))]
        let id = self.files()?.download_in(
            batch.0,
            remote,
            local_dir.clone(),
            Mode::Copy,
            ExistingFolder::KeepBoth,
        );
        self.transfers.started_in(
            batch.1,
            vec![(id, name, size)],
            false,
            Mode::Copy,
            local_dir.display().to_string(),
        );
        cx.notify();
        Some(id)
    }

    /// Uploads local files or folders into `remote_dir` as one batch.
    pub(crate) fn upload(
        &mut self,
        paths: Vec<PathBuf>,
        remote_dir: String,
        mode: Mode,
        cx: &mut Context<Self>,
    ) {
        let Some(f) = self.files() else { return };
        if paths.is_empty() || remote_dir.is_empty() {
            return;
        }
        let names: Vec<String> = paths
            .iter()
            .map(|p| {
                p.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            })
            .collect();
        from_settings(f);
        let ids = f.upload_batch_as(paths.clone(), remote_dir.clone(), mode);
        for (id, path) in ids.iter().zip(&paths) {
            self.upload_sources
                .insert(*id, (path.clone(), remote_dir.clone()));
        }
        let started = ids
            .iter()
            .zip(names)
            .map(|(id, name)| (*id, name, 0))
            .collect();
        self.transfers
            .started(started, true, mode, remote_dir.clone());
        if mode == Mode::Copy {
            for (id, path) in ids.into_iter().zip(paths) {
                self.transfers
                    .remember(id, Again::Upload(path, remote_dir.clone()));
            }
        }
        cx.notify();
    }

    /// Why files can't be copied between this server and another one; `None`: they can.
    pub(crate) fn no_relay(&self) -> Option<String> {
        if self.is_root() || self.login().is_some() || matches!(self.conn, Conn::Scp(_)) {
            return Some(tr!("Copying from server to server needs SFTP on both.").into());
        }
        (self.conn != Conn::Ready).then(|| tr!("The connection isn't ready.").into())
    }

    /// This connection (`me`) as the one that files are copied from.
    fn peer(&self, me: &gpui::Entity<FileConn>) -> Option<Peer> {
        self.no_relay().is_none().then_some(())?;
        Some(Peer {
            conn: me.downgrade(),
            lender: self.files()?.lender(),
            label: self.label.clone(),
        })
    }

    /// Copies files and folders of another server, (path, name, size) each, into `remote_dir` of this one, through this
    /// computer's memory (SFTP-112).
    pub(crate) fn copy_from(
        &mut self,
        from: &gpui::Entity<FileConn>,
        items: Vec<(String, String, u64)>,
        remote_dir: String,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        #[cfg(test)]
        self.test_relays.push((
            from.read(cx).label.clone(),
            items.clone(),
            remote_dir.clone(),
        ));
        #[cfg(test)]
        if self.client.is_none() && self.conn == Conn::Ready {
            return Ok(()); // UI tests: no engine
        }
        if let Some(why) = self.no_relay().or_else(|| from.read(cx).no_relay()) {
            return Err(why);
        }
        let peer = from.read(cx).peer(from);
        let peer = peer.ok_or_else(|| tr!("The connection isn't ready.").to_owned())?;
        self.start_relay(peer, items, remote_dir, cx);
        Ok(())
    }

    fn start_relay(
        &mut self,
        from: Peer,
        items: Vec<(String, String, u64)>,
        remote_dir: String,
        cx: &mut Context<Self>,
    ) {
        let Some(f) = self.files() else { return };
        from_settings(f);
        let paths = items.iter().map(|(path, ..)| path.clone()).collect();
        let ids = f.copy_from(&from.lender, paths, remote_dir.clone());
        let started = (ids.iter().zip(&items))
            .map(|(id, (_, name, size))| (*id, name.clone(), *size))
            .collect();
        self.transfers
            .started(started, true, Mode::Copy, remote_dir.clone());
        for (id, (path, _, size)) in ids.into_iter().zip(items) {
            let again = Again::Relay(from.clone(), path, size, remote_dir.clone());
            self.transfers.remember(id, again);
        }
        cx.notify();
    }

    /// Transfers here that read from `other`: they end with its connection.
    pub(crate) fn reads_from(&self, other: gpui::EntityId) -> usize {
        let from = |t: &&Transfer| matches!(&t.again, Some(Again::Relay(p, ..)) if p.conn.entity_id() == other);
        self.transfers.active.iter().filter(from).count()
    }

    /// Uploads under names that are free in `remote_dir` ([`Files::upload_new`]): nothing is asked or replaced.
    /// `again`: a failed one can be started again from the history. Returns the transfers, in the order of `paths`;
    /// none when there is no connection.
    pub(crate) fn upload_new(
        &mut self,
        paths: Vec<PathBuf>,
        remote_dir: String,
        how: myxterm_files::Fresh,
        again: bool,
        cx: &mut Context<Self>,
    ) -> Vec<u64> {
        #[cfg(test)]
        let test = self.test_uploads.as_mut().map(|t| {
            t.push((paths.clone(), remote_dir.clone(), how));
            let first = 1000 * t.len() as u64;
            (0..paths.len() as u64).map(|i| first + i).collect()
        });
        #[cfg(not(test))]
        let test = None;
        let ids: Vec<u64> = match test {
            Some(ids) => ids,
            None => match self.files() {
                Some(f) => {
                    from_settings(f);
                    f.upload_new(paths.clone(), remote_dir.clone(), how)
                }
                None => return Vec::new(),
            },
        };
        let started = (ids.iter().zip(&paths))
            .map(|(id, p)| {
                let name = p.file_name().map(|n| n.to_string_lossy().into_owned());
                (*id, name.unwrap_or_default(), 0)
            })
            .collect();
        self.transfers
            .started(started, true, Mode::Copy, remote_dir.clone());
        if again {
            for (id, path) in ids.iter().zip(paths) {
                self.transfers
                    .remember(*id, Again::Upload(path, remote_dir.clone()));
            }
        }
        cx.notify();
        ids
    }

    /// The user chose to replace the file of the shown in-place question `id` (SCP): the upload runs again, written
    /// straight onto the file. The conflict policy still applies to the existing file. An id that isn't the shown
    /// question any more (answered, or a double click) does nothing.
    pub(crate) fn replace_in_place(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.files().is_none() {
            return;
        }
        let Some(ask) = self.in_place.take_shown(id) else {
            return;
        };
        let Some(f) = self.files() else { return };
        let id = f.upload_direct(ask.local.clone(), ask.remote_dir.clone());
        self.upload_sources
            .insert(id, (ask.local, ask.remote_dir.clone()));
        self.transfers
            .started(vec![(id, ask.name, 0)], true, Mode::Copy, ask.remote_dir);
        cx.notify();
    }

    /// The user kept the existing file of the shown in-place question `id`: nothing is written.
    pub(crate) fn keep_in_place(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.in_place.take_shown(id).is_some() {
            cx.notify();
        }
    }

    /// Answers the conflict card for `id`. On PROD "apply to all" never extends an Overwrite to other files (B3).
    pub(crate) fn resolve(&mut self, id: u64, choice: ConflictChoice, cx: &mut Context<Self>) {
        let all =
            self.transfers.apply_all && !(self.is_prod() && choice == ConflictChoice::Overwrite);
        if let Some(f) = &self.client {
            f.resolve(id, choice, all);
        }
        self.transfers.answered(id, all);
        cx.notify();
    }

    pub(crate) fn cancel(&mut self, id: u64) {
        if let Some(f) = &self.client {
            f.cancel(id);
        }
    }

    /// Asks the engine to give a waiting transfer another place in the queue. The rows move when it says so
    /// ([`Event::TransferOrder`]): a start or a cancel may be on its way here, and then the order isn't what it looks like.
    pub(crate) fn move_waiting(&mut self, id: u64, step: Step, cx: &mut Context<Self>) {
        let Some(to) = self.transfers.place(id, step) else {
            return;
        };
        if let Some(f) = &self.client {
            f.move_waiting(id, to);
        }
        #[cfg(test)]
        if self.client.is_none() {
            let waiting = self.transfers.active.iter().filter(|t| t.waiting);
            let mut ids = waiting.map(|t| t.id).collect();
            myxterm_files::move_in_queue(&mut ids, |id| *id, id, to);
            let ids = ids.into();
            self.transfers.on_event(&Event::TransferOrder { ids });
        }
        cx.notify();
    }

    /// Files can take transfers now.
    pub(crate) fn takes_transfers(&self) -> bool {
        matches!(self.conn, Conn::Ready | Conn::Scp(_))
    }

    /// Holds every transfer of this connection, or lets them go on.
    pub(crate) fn toggle_paused(&mut self, cx: &mut Context<Self>) {
        if !self.takes_transfers() {
            return;
        }
        self.transfers.paused = !self.transfers.paused;
        if let Some(f) = &self.client {
            f.set_paused(self.transfers.paused);
        }
        cx.notify();
    }

    /// Starts finished transfers `ids` again with every question asked anew (see [`Again`]); what the queue has no
    /// room for stays in the list.
    pub(crate) fn retry(&mut self, ids: &[u64], cx: &mut Context<Self>) {
        if !self.takes_transfers() {
            return;
        }
        for id in ids {
            let room = MAX_QUEUED_TRANSFERS.saturating_sub(self.transfers.active.len());
            for (name, again) in self.transfers.take_again(*id, room) {
                match again {
                    Again::Upload(path, dir) => self.upload(vec![path], dir, Mode::Copy, cx),
                    Again::Download(remote, size, dir, existing) => {
                        self.download(vec![(remote, name, size)], dir, Mode::Copy, existing, cx);
                    }
                    Again::Relay(peer, path, size, dir) => {
                        // That server's connection as it is now; without one the copy says that it ended.
                        let now = (peer.conn.upgrade()).and_then(|c| c.read(cx).peer(&c));
                        self.start_relay(now.unwrap_or(peer), vec![(path, name, size)], dir, cx);
                    }
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn toggle_checksum(&mut self, cx: &mut Context<Self>) {
        self.checksum = !self.checksum;
        if let Some(f) = &self.client {
            f.set_checksum(self.checksum);
        }
        cx.notify();
    }

    /// What the list says of failed transfer `f`: how much of a download is still here for its Retry, first (a narrow
    /// row cuts the end off), and `why`. Asked with every draw, because a part can go: another download of the file
    /// takes it, the oldest of too many is removed.
    pub(crate) fn failed_text(&self, f: &Finished, why: &str) -> String {
        let kept = match &f.again {
            Some(Again::Download(remote, _, dir, _)) => self.kept.received(remote, dir),
            _ => None,
        };
        match kept {
            Some(n) => tr!(
                "{size} kept, Retry goes on from there · {why}",
                size = crate::file_list::human_size(n),
                why = why
            ),
            None => why.to_string(),
        }
    }

    /// An interrupted download is in the list whose Retry goes on from what it had.
    pub(crate) fn keeps_downloads(&self) -> bool {
        self.transfers.history.iter().any(|f| match &f.again {
            Some(Again::Download(remote, _, dir, _)) => self.kept.received(remote, dir).is_some(),
            _ => false,
        })
    }

    pub(crate) fn clear_history(&mut self, cx: &mut Context<Self>) {
        self.transfers.history.clear();
        // Their Retry went with the list; one that is running keeps its own part.
        self.kept.clear();
        cx.notify();
    }

    /// Tests: a download that was interrupted, with `received` bytes that its Retry goes on with.
    #[cfg(test)]
    pub(crate) fn interrupted_for_test(&mut self, received: u64) {
        let dir = std::env::temp_dir();
        let m = &mut self.transfers;
        m.started(
            vec![(1, "image.iso".into(), received * 2)],
            false,
            Mode::Copy,
            "/tmp".into(),
        );
        let again = Again::Download(
            "/srv/image.iso".into(),
            received * 2,
            dir.clone(),
            ExistingFolder::Merge,
        );
        m.remember(1, again);
        m.connection_lost("the connection stalled", false);
        self.kept.pretend("/srv/image.iso", &dir, received);
    }

    /// The app ends: parts of interrupted downloads don't stay in the user's folders.
    pub(crate) fn drop_kept(&self) {
        self.kept.close();
    }

    pub(crate) fn toggle_apply_all(&mut self, cx: &mut Context<Self>) {
        self.transfers.apply_all = !self.transfers.apply_all;
        cx.notify();
    }

    // ---- Edit in a local editor (SFTP-006, SFTP_EDIT_R1) ----

    /// How it is connected now.
    pub(crate) fn way(&self) -> Way {
        #[cfg(test)]
        if let Some(keys) = &self.test_keys {
            let (words, whole) = self.way.clone();
            return Way {
                conn: self.number,
                words,
                whole,
                keys: Some(keys.clone()),
            };
        }
        Way {
            conn: self.number,
            words: self.way.0.clone(),
            whole: self.way.1.clone(),
            keys: self.link.as_ref().and_then(|l| l.host_keys()),
        }
    }

    /// Another way to the same `user@host:port` (UI tests).
    #[cfg(test)]
    pub(crate) fn way_for_test(&mut self, via: &str, key: &str) {
        let words = format!("{} via {via}", self.label);
        self.way = (words.clone(), words);
        self.test_keys = Some(vec![key.to_owned()]);
    }

    pub(crate) fn origin(&self) -> Origin {
        Origin {
            host: self.label.clone(),
            server_name: self.remote_host.clone(),
        }
    }

    /// The engine, only while SFTP is up (edits need its checked replace: never SCP).
    fn sftp_client(&self) -> Option<Rc<Files>> {
        self.client.clone().filter(|_| self.conn == Conn::Ready)
    }

    // ---- Edit in a tab (EDIT-001) ----

    /// Reads `path` for an editor tab; answered with [`ConnEvent::TabEdit`].
    pub(crate) fn tab_read(&mut self, path: String) -> Result<u64, String> {
        #[cfg(test)]
        if let Some(id) = self.test_tab(|| TestTab::Read(path.clone())) {
            return Ok(id);
        }
        let client = self.tab_client()?;
        let id = client.read_edit(path);
        self.tab_edits.insert(id);
        Ok(id)
    }

    /// Writes `contents` onto the file of `baseline`, which belongs to the server at the end of `from`.
    pub(crate) fn tab_save(
        &mut self,
        contents: myxterm_files::Contents,
        baseline: &myxterm_files::EditBaseline,
        from: &Way,
    ) -> Result<u64, String> {
        self.leads_to(from)?;
        #[cfg(test)]
        if let Some(id) = self.test_tab(|| TestTab::Save(contents.clone())) {
            return Ok(id);
        }
        let client = self.tab_client()?;
        let id = client.save_edit(contents, baseline.clone());
        self.tab_edits.insert(id);
        Ok(id)
    }

    /// See [`Files::look_edit`].
    pub(crate) fn tab_look(
        &mut self,
        baseline: &myxterm_files::EditBaseline,
        sent: myxterm_files::Contents,
        aside: Option<String>,
        from: &Way,
    ) -> Result<u64, String> {
        self.leads_to(from)?;
        #[cfg(test)]
        if let Some(id) = self.test_tab(|| TestTab::Look(aside.clone())) {
            return Ok(id);
        }
        let client = self.tab_client()?;
        let id = client.look_edit(baseline.clone(), sent, aside);
        self.tab_edits.insert(id);
        Ok(id)
    }

    /// See [`Files::put_back`].
    pub(crate) fn tab_put_back(
        &mut self,
        baseline: &myxterm_files::EditBaseline,
        aside: String,
        from: &Way,
    ) -> Result<u64, String> {
        self.leads_to(from)?;
        #[cfg(test)]
        if let Some(id) = self.test_tab(|| TestTab::PutBack(aside.clone())) {
            return Ok(id);
        }
        let client = self.tab_client()?;
        let id = client.put_back(baseline.clone(), aside);
        self.tab_edits.insert(id);
        Ok(id)
    }

    /// It is up, and at its end is the server that a file was read from by `from`.
    fn leads_to(&self, from: &Way) -> Result<(), String> {
        if let Some(why) = edit_blocked(&self.conn) {
            return Err(why);
        }
        match from.same(&self.way()) {
            true => Ok(()),
            false => Err(tr!("this isn't the server the file was opened on").into()),
        }
    }

    #[cfg(test)]
    fn test_tab(&mut self, what: impl Fn() -> TestTab) -> Option<u64> {
        if self.client.is_some() || self.conn != Conn::Ready {
            return None;
        }
        let mut all = self.test_tabs.borrow_mut();
        let id = 1_000_000 + all.len() as u64;
        all.push((id, what()));
        self.tab_edits.insert(id);
        Some(id)
    }

    /// The answer to one of [`FileConn::test_tabs`].
    #[cfg(test)]
    pub(crate) fn tab_said(&mut self, id: u64, what: TabEdit, cx: &mut Context<Self>) {
        if !matches!(what, TabEdit::Asks(_) | TabEdit::Begins(_)) {
            self.tab_edits.remove(&id);
        }
        cx.emit(ConnEvent::TabEdit { id, what });
        cx.notify();
    }

    fn tab_client(&self) -> Result<Rc<Files>, String> {
        if let Some(why) = edit_blocked(&self.conn) {
            return Err(why);
        }
        // Root's files are edited from "Files as root" only, which has questions of its own.
        if self.is_root() {
            return Err(tr!("Files as root aren't edited in a tab").into());
        }
        (self.sftp_client()).ok_or_else(|| tr!("Files isn't connected").into())
    }

    /// An editor tab whose connection ended could save over this one: it is up, and to the same address and environment. Whether
    /// that is the same machine, [`Way::same`] says.
    pub(crate) fn takes_over(&self, from: &Origin, environment: Option<&str>) -> bool {
        self.conn == Conn::Ready
            && !self.is_root()
            && self.login().is_none()
            && self.environment.as_deref() == environment
            && same_server(from, &self.origin())
    }

    /// Whether `id` is still under way.
    pub(crate) fn tab_waits(&self, id: u64) -> bool {
        self.tab_edits.contains(&id)
    }

    pub(crate) fn tab_answer(&mut self, id: u64, answer: EditAnswer) {
        #[cfg(test)]
        if self.client.is_none() {
            (self.test_tabs.borrow_mut()).push((id, TestTab::Answer(answer)));
        }
        if let Some(c) = self
            .client
            .as_ref()
            .filter(|_| self.tab_edits.contains(&id))
        {
            c.answer_save(id, answer);
        }
    }

    /// The tab doesn't wait for `id` any more: it stops. The server's file is the old one or the new one.
    pub(crate) fn tab_stop(&mut self, id: u64) {
        if self.tab_edits.remove(&id)
            && let Some(c) = &self.client
        {
            c.cancel_save(id);
        }
    }

    /// Bytes of a file that is too big to be opened whole; answered as [`FileConn::preview`].
    pub(crate) fn preview_part(
        &self,
        path: String,
        from: u64,
        len: usize,
        generation: u64,
    ) -> bool {
        #[cfg(test)]
        if self.client.is_none() && self.conn == Conn::Ready {
            let part = TestTab::Part(path, from, len);
            self.test_tabs.borrow_mut().push((generation, part));
            return true;
        }
        match self.sftp_client() {
            Some(c) => c.preview_part(path, from, len, generation),
            None => return false,
        }
        true
    }

    /// Takes the events of editor tabs, and gives any other back.
    fn on_tab_edit(&mut self, e: Event, cx: &mut Context<Self>) -> Option<Event> {
        let (Event::EditRead { id, .. }
        | Event::EditUploaded { id, .. }
        | Event::EditBegins { id, .. }
        | Event::EditLooked { id, .. }
        | Event::EditQuestion { id, .. }
        | Event::TransferFailed { id, .. }
        | Event::TransferSkipped { id, .. }
        | Event::TransferCancelled { id, .. }
        | Event::TransferProgress { id, .. }) = &e
        else {
            return Some(e);
        };
        let id = *id;
        if !self.tab_edits.contains(&id) {
            return Some(e);
        }
        let what = match e {
            Event::TransferProgress { .. } => return None,
            Event::EditQuestion {
                kind, path, detail, ..
            } => {
                let ask = EditAsk {
                    id,
                    kind,
                    path,
                    detail,
                };
                let what = TabEdit::Asks(ask);
                cx.emit(ConnEvent::TabEdit { id, what });
                return None;
            }
            Event::EditBegins { step, .. } => {
                let what = TabEdit::Begins(step);
                cx.emit(ConnEvent::TabEdit { id, what });
                return None;
            }
            Event::EditLooked { found, .. } => TabEdit::Looked(found),
            Event::EditRead { read, .. } => TabEdit::Read(read),
            Event::EditUploaded {
                baseline, verified, ..
            } => TabEdit::Saved(Box::new(baseline), check_label(&verified)),
            Event::TransferFailed { message, .. } => TabEdit::Failed(message),
            _ => TabEdit::Kept,
        };
        self.tab_edits.remove(&id);
        cx.emit(ConnEvent::TabEdit { id, what });
        None
    }

    /// Copies the remote file `remote` (`size` from the listing) into a private folder and opens it in the editor
    /// when it has arrived. A file already being edited opens its copy again (no second download). `Err`: why not,
    /// for the view to say.
    pub(crate) fn edit_open(
        &mut self,
        remote: String,
        name: String,
        size: u64,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if let Some(why) = edit_blocked(&self.conn) {
            return Err(why);
        }
        if size > MAX_EDIT_BYTES {
            return Err(too_large_to_edit());
        }
        if let Some(t) = self.edits.by_remote(&remote, None) {
            if t.baseline.is_some() {
                let (key, file) = (t.key, t.file().to_path_buf());
                self.launch_editor(key, file, cx);
            }
            return Ok(());
        }
        let Some(client) = self.sftp_client() else {
            return Err(tr!("Files isn't connected").into());
        };
        let origin = self.origin();
        let t = self.edits.start(&remote, &name, origin)?;
        let id = client.download_edit(remote, t.file().to_path_buf());
        t.transfer = Some(id);
        let dir = t.dir().display().to_string();
        self.transfers
            .started(vec![(id, name, size)], false, Mode::Copy, dir);
        cx.notify();
        Ok(())
    }

    /// Opens a tracked copy in the editor (off the UI thread); a failure becomes a notice in the views.
    fn launch_editor(&mut self, key: u64, file: PathBuf, cx: &mut Context<Self>) {
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        let setting = crate::edit_copy::editor_for(&name);
        let task = cx
            .background_executor()
            .spawn(async move { crate::platform::open_in_editor(&setting, &file) });
        cx.spawn(async move |this, cx| {
            if let Err(e) = task.await {
                eprintln!("myxterm: edit #{key}: the editor didn't start"); // l10n: not-ui log text
                let _ = this.update(cx, |_, cx| {
                    cx.emit(ConnEvent::EditNotice(tr!(
                        "The copy is ready, but the editor didn't start: {e}",
                        e = e
                    )))
                });
            }
        })
        .detach();
    }

    /// The edit transfers' events: `None` when `e` isn't about an edit transfer; else handled here, with the
    /// transfer it ended, if it ended one.
    fn on_edit_event(&mut self, e: &Event, cx: &mut Context<Self>) -> Option<Option<Ended>> {
        match e {
            Event::EditDownloaded {
                id,
                local,
                baseline,
                verified,
                ..
            } => {
                let t = self.edits.by_transfer(*id)?;
                t.transfer = None;
                let key = t.key;
                let ended = self.transfers.finish(
                    *id,
                    Outcome::Done(
                        local.clone(),
                        tr!(
                            "copied for editing · {check}",
                            check = check_label(verified)
                        ),
                    ),
                );
                // A link to a file already being edited: one copy per server file, the open one.
                if let Some(other) = self.edits.by_remote(&baseline.path, Some(key)) {
                    let (okey, ofile) = (other.key, other.file().to_path_buf());
                    self.edits.remove(key);
                    self.launch_editor(okey, ofile, cx);
                    cx.emit(ConnEvent::EditNotice(
                        tr!("That file is already open for editing: your copy was opened again")
                            .into(),
                    ));
                    return Some(ended);
                }
                let t = self.edits.get_mut(key)?;
                t.downloaded(baseline.clone());
                let file = t.file().to_path_buf();
                self.launch_editor(key, file, cx);
                Some(ended)
            }
            Event::EditUploaded {
                id,
                baseline,
                verified,
                ..
            } => {
                let t = self.edits.by_transfer(*id)?;
                t.transfer = None;
                t.uploaded(baseline.clone(), check_label(verified));
                let ended = self.transfers.finish(
                    *id,
                    Outcome::Done(baseline.path.clone(), check_label(verified)),
                );
                // A save made during the upload is noticed now.
                self.check_edits(cx);
                Some(ended)
            }
            Event::EditQuestion {
                id,
                kind,
                path,
                detail,
                ..
            } => {
                let t = self.edits.by_transfer(*id)?;
                t.question = Some(EditAsk {
                    id: *id,
                    kind: kind.clone(),
                    path: path.clone(),
                    detail: detail.clone(),
                });
                t.state = EditState::Asking;
                // Not ended: the engine waits for the answer.
                Some(None)
            }
            Event::TransferFailed { id, message, .. } => {
                let t = self.edits.by_transfer(*id)?;
                let key = t.key;
                t.transfer = None;
                t.question = None;
                if t.state == EditState::Opening {
                    // Nothing to lose: the engine removed what it wrote.
                    self.edits.remove(key);
                } else {
                    eprintln!("myxterm: edit #{key}: not uploaded"); // l10n: not-ui log text
                    t.state = EditState::Failed(message.clone());
                }
                Some(self.transfers.on_event(e))
            }
            Event::TransferSkipped { id, .. } | Event::TransferCancelled { id, .. } => {
                let t = self.edits.by_transfer(*id)?;
                let key = t.key;
                t.transfer = None;
                t.question = None;
                if t.state == EditState::Opening {
                    self.edits.remove(key);
                } else if matches!(e, Event::TransferSkipped { .. }) {
                    // "Keep my copy": nothing was written; this version doesn't ask again until it changes.
                    t.state = EditState::Changed;
                    t.not_now();
                } else {
                    t.state = EditState::Failed("cancelled".into());
                }
                Some(self.transfers.on_event(e))
            }
            _ => None,
        }
    }

    /// The connection went: copies still downloading go (nothing to lose); uploads in flight did not happen.
    fn edits_connection_lost(&mut self, why: &str) {
        // The tabs see that theirs isn't under way any more ([`FileConn::tab_waits`]).
        self.tab_edits.clear();
        let opening: Vec<u64> = self
            .edits
            .items
            .iter()
            .filter(|t| t.state == EditState::Opening)
            .map(|t| t.key)
            .collect();
        for k in opening {
            self.edits.remove(k);
        }
        for t in &mut self.edits.items {
            if t.transfer.take().is_some() || t.question.take().is_some() {
                t.state = EditState::Failed(tr!("{why}; the copy is kept", why = why));
            }
        }
    }

    /// Looks at every copy (off the UI thread; only a changed size or time is read again) and raises the save card
    /// for a new version. Called on window activation, when the Files panel takes the keyboard, and on "Check now".
    pub(crate) fn check_edits(&mut self, cx: &mut Context<Self>) {
        self.delete_stuck(cx);
        let jobs = self.edits.to_look();
        if jobs.is_empty() || self.edit_look {
            return;
        }
        self.edit_look = true;
        let task = cx.background_executor().spawn(async move {
            jobs.into_iter()
                .map(|(key, file, last)| (key, crate::edit_copy::look(&file, last)))
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let looks = task.await;
            let _ = this.update(cx, |c, cx| {
                c.edit_look = false;
                c.edits.apply(looks);
                cx.notify();
            });
        })
        .detach();
    }

    /// Upload (the save card, the strip): the copy goes onto the server path it came from, checked against what was
    /// copied (the engine asks when the server's file changed). Only through this connection, to the same server.
    pub(crate) fn edit_upload(&mut self, key: u64, cx: &mut Context<Self>) {
        let now = self.origin();
        let client = self.sftp_client();
        let Some(t) = self.edits.get_mut(key) else {
            return;
        };
        t.uploads += 1;
        let Some(base) = t.baseline.clone() else {
            return;
        };
        if matches!(t.state, EditState::Uploading | EditState::Asking) {
            return;
        }
        t.save = None;
        t.discard_ask = false;
        if !same_server(&t.origin, &now) {
            t.state = EditState::Failed(
                tr!("not connected to the same server as when it was opened; the copy is kept")
                    .into(),
            );
            cx.notify();
            return;
        }
        let Some(client) = client else {
            t.state = EditState::Failed(
                if self.root.is_some() {
                    tr!("Files as root has ended; press Files as root again, then Upload (the copy is kept)")
                } else {
                    tr!("Files isn't connected; reconnect, then press Upload again (the copy is kept)")
                }
                .into(),
            );
            cx.notify();
            return;
        };
        let id = client.upload_edit(t.file().to_path_buf(), base.clone());
        t.transfer = Some(id);
        t.state = EditState::Uploading;
        let size = t.local.as_ref().map_or(0, |l| l.1);
        let name = t.name.clone();
        self.transfers.started(
            vec![(id, name, size)],
            true,
            Mode::Copy,
            myxterm_files::parent_remote(&base.path),
        );
        cx.notify();
    }

    /// The answer to an engine question (Overwrite theirs / Create it again / Upload anyway = proceed; Keep my copy).
    pub(crate) fn edit_answer(&mut self, key: u64, answer: EditAnswer, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let Some(t) = self.edits.get_mut(key) else {
            return;
        };
        let Some(q) = t.question.take() else { return };
        if let Some(c) = client {
            c.answer_edit(q.id, answer);
        }
        t.state = match answer {
            // The latter isn't offered for a file in another program.
            EditAnswer::Proceed | EditAnswer::InPlace => EditState::Uploading,
            EditAnswer::Keep => EditState::Changed,
        };
        cx.notify();
    }

    /// "Not now" on the save card.
    pub(crate) fn edit_not_now(&mut self, key: u64, cx: &mut Context<Self>) {
        if let Some(t) = self.edits.get_mut(key) {
            t.not_now();
            cx.notify();
        }
    }

    /// Stop tracking: a copy equal to the server's file goes at once with its folder; a changed one asks first
    /// ("Discard your changes?").
    pub(crate) fn edit_stop(&mut self, key: u64, cx: &mut Context<Self>) {
        let Some(t) = self.edits.get_mut(key) else {
            return;
        };
        t.forget_stamp();
        t.look_now();
        if t.dirty() {
            t.save = None;
            t.discard_ask = true;
        } else {
            self.edit_discard(key, cx);
        }
        cx.notify();
    }

    /// Deletes the copy (after "Discard" on a changed one, or a clean Stop tracking). A transfer of it stops first.
    pub(crate) fn edit_discard(&mut self, key: u64, cx: &mut Context<Self>) {
        if let Some(id) = self.edits.get(key).and_then(|t| t.transfer)
            && let Some(c) = &self.client
        {
            c.cancel(id);
        }
        self.edits.remove(key);
        cx.notify();
    }

    /// "Discard your changes?" answered Cancel.
    pub(crate) fn edit_keep(&mut self, key: u64, cx: &mut Context<Self>) {
        if let Some(t) = self.edits.get_mut(key) {
            t.discard_ask = false;
            cx.notify();
        }
    }
}

/// Why this connection can't edit, or `None`.
pub(crate) fn edit_blocked(conn: &Conn) -> Option<String> {
    match conn {
        Conn::Ready => None,
        Conn::Scp(_) => Some(
            tr!(
                "Editing needs SFTP: over SCP a file can't be replaced safely. Download it instead."
            )
            .into(),
        ),
        _ => Some(tr!("Files isn't connected").into()),
    }
}

pub(crate) fn too_large_to_edit() -> String {
    tr!(
        "Too large to edit here (over {mib} MiB): download it instead",
        mib = MAX_EDIT_BYTES >> 20
    )
}

/// R1 M7: the same session (`user@host:port`), and the same server name when both are known.
pub(crate) fn same_server(then: &Origin, now: &Origin) -> bool {
    then.host == now.host
        && match (&then.server_name, &now.server_name) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        }
}

#[cfg(test)]
mod tests {
    /// XFER-001: what waits changes places as in the engine; what runs keeps its row.
    #[test]
    fn waiting_transfers_change_places_and_running_ones_dont() {
        let mut m = TransferModel::default();
        let items = (1..=5).map(|i| (i, format!("f{i}"), 10)).collect();
        m.started(items, true, Mode::Copy, "/d".into());
        let ids = |m: &TransferModel| m.active.iter().map(|t| t.id).collect::<Vec<_>>();
        assert_eq!(m.turn(1), Some((0, 5)));
        m.on_event(&Event::TransferStarted { id: 1 });
        m.on_event(&Event::TransferStarted { id: 3 });
        assert_eq!(
            (m.turn(1), m.turn(2), m.turn(5)),
            (None, Some((0, 3)), Some((2, 3)))
        );
        // 1 and 3 run; 2, 4, 5 wait.
        for step in [Step::Next, Step::Up, Step::Down, Step::End] {
            assert_eq!((m.place(1, step), m.place(9, step)), (None, None));
        }
        assert_eq!((m.place(2, Step::Next), m.place(2, Step::Up)), (None, None));
        assert_eq!(
            (m.place(5, Step::Down), m.place(5, Step::End)),
            (None, None)
        );
        assert_eq!(m.place(5, Step::Next), Some(Turn::First));
        assert_eq!(m.place(5, Step::Up), Some(Turn::Before(4)));
        assert_eq!(m.place(2, Step::Down), Some(Turn::Before(5)));
        assert_eq!(m.place(4, Step::Down), Some(Turn::Last));
        assert_eq!(m.place(2, Step::End), Some(Turn::Last));
        assert_eq!(ids(&m), [1, 2, 3, 4, 5], "asking moves nothing");
        // The engine has 4 as started already, and a sixth not yet.
        m.started(vec![(6, "f6".into(), 10)], true, Mode::Copy, "/d".into());
        m.on_event(&Event::TransferOrder { ids: vec![5, 2] });
        assert_eq!(ids(&m), [1, 5, 3, 2, 4, 6]);
        m.on_event(&Event::TransferStarted { id: 4 });
        m.on_event(&Event::TransferOrder {
            ids: vec![6, 2, 77, 5],
        });
        assert_eq!(ids(&m), [1, 6, 3, 2, 4, 5]);
    }

    /// XFER-001: one is cancelled, or starts, and what was asked for next is about a list that the engine doesn't have any
    /// more. The screen ends up with the engine's order whatever was asked.
    #[test]
    fn the_rows_have_the_engines_order_after_late_events() {
        use std::collections::VecDeque;
        let model = || {
            let mut m = TransferModel::default();
            let items = (1..=3).map(|i| (i, format!("f{i}"), 10)).collect();
            m.started(items, true, Mode::Copy, "/d".into());
            m
        };
        let ask =
            |m: &TransferModel, id, step, engine: &mut VecDeque<u64>, late: &mut Vec<Event>| {
                let to = m.place(id, step).expect("a place");
                myxterm_files::move_in_queue(engine, |id| *id, id, to);
                let ids = engine.iter().copied().collect();
                late.push(Event::TransferOrder { ids });
            };
        let ends = |mut m: TransferModel, engine: VecDeque<u64>, late: Vec<Event>| {
            for e in &late {
                m.on_event(e);
            }
            let rows = m.active.iter().filter(|t| t.waiting).map(|t| t.id);
            assert_eq!(rows.collect::<VecDeque<_>>(), engine);
            engine
        };
        // 2 is cancelled, then 3 goes "one up": above 2, which is on the screen but not in the queue.
        let (m, mut engine) = (model(), VecDeque::from([1, 3]));
        let mut late = vec![Event::TransferCancelled {
            id: 2,
            name: "f2".into(),
        }];
        ask(&m, 3, Step::Up, &mut engine, &mut late);
        assert_eq!(ends(m, engine, late), [1, 3]);
        // 1 has started, then 1 goes "one down" and 3 "one up".
        let (m, mut engine) = (model(), VecDeque::from([2, 3]));
        let mut late = vec![Event::TransferStarted { id: 1 }];
        ask(&m, 1, Step::Down, &mut engine, &mut late);
        ask(&m, 3, Step::Up, &mut engine, &mut late);
        assert_eq!(ends(m, engine, late), [3, 2]);
    }

    use super::*;
    use myxterm_files::FolderSummary;

    fn conflict(id: u64, folder: Option<u64>) -> Event {
        Event::Conflict {
            id,
            name: format!("f{id}"),
            upload: true,
            target: format!("/srv/f{id}"),
            local_size: 1,
            local_mtime: None,
            remote_size: 2,
            remote_mtime: None,
            folder,
            two_steps: false,
        }
    }

    /// XFER-106: the switch in Settings reaches the engine.
    #[test]
    fn copies_are_told_whether_small_files_may_go_as_one_stream() {
        let link = std::sync::Arc::new(myxterm_sshterm::EngineLink::default());
        let f = Files::start_on(link, "test", |_| {});
        for on in [false, true] {
            crate::downloads::set_one_stream(on);
            from_settings(&f);
            assert_eq!(f.one_stream(), on);
        }
    }

    #[test]
    fn transfers_start_progress_and_end_into_history() {
        let mut m = TransferModel::default();
        m.started(
            vec![(1, "a".into(), 10), (2, "b".into(), 20)],
            true,
            Mode::Copy,
            "/srv".into(),
        );
        m.on_event(&Event::TransferProgress {
            id: 1,
            name: "a".into(),
            done: 5,
            total: 10,
        });
        assert_eq!(m.active[0].done, 5);
        m.on_event(&Event::TransferRetry {
            id: 1,
            name: "a".into(),
            message: "no data moved".into(),
            attempt: 2,
            of: 3,
            wait: std::time::Duration::from_secs(15),
        });
        assert_eq!(m.active[0].done, 0, "from the start");
        assert!(m.active[0].waits().is_some_and(|w| w.contains("2 of 3")));
        m.on_event(&Event::TransferProgress {
            id: 1,
            name: "a".into(),
            done: 5,
            total: 10,
        });
        assert!(m.active[0].waits().is_none());
        let ended = m
            .on_event(&Event::TransferFailed {
                id: 1,
                name: "a".into(),
                message: "nope".into(),
            })
            .expect("ended");
        assert!(!ended.ok && !ended.last_into_dir, "b still goes into /srv");
        let ended = m
            .on_event(&Event::TransferSkipped {
                id: 2,
                name: "b".into(),
                reason: "exists".into(),
            })
            .expect("ended");
        assert!(ended.last_into_dir);
        assert!(m.active.is_empty());
        assert_eq!(m.history.len(), 2);
        assert!(
            m.on_event(&Event::TransferCancelled {
                id: 9,
                name: "x".into()
            })
            .is_none()
        );
    }

    #[test]
    fn one_answer_clears_the_question_for_every_view() {
        // Both views render this one model: a card answered in one is gone from the other by construction.
        let mut m = TransferModel::default();
        m.started(vec![(7, "dir".into(), 0)], true, Mode::Copy, "/srv".into());
        m.on_event(&conflict(70, Some(7)));
        m.on_event(&conflict(71, Some(7)));
        m.on_event(&conflict(70, Some(7)));
        assert_eq!(m.conflicts.len(), 2, "a repeated question is shown once");
        assert_eq!(
            m.batch_rest(&m.conflicts[0].clone()),
            1,
            "the rest of the folder"
        );
        m.answered(70, false);
        assert_eq!(m.conflicts.len(), 1);
        // Questions about transfers this connection didn't start are ignored.
        m.on_event(&conflict(99, None));
        assert_eq!(m.conflicts.len(), 1);
        // The folder ends: its remaining questions go with it.
        m.on_event(&Event::FolderDone {
            id: 7,
            name: "dir".into(),
            upload: true,
            at: "/srv/dir".into(),
            summary: FolderSummary {
                files: 2,
                folders: 1,
                ..FolderSummary::default()
            },
        });
        assert!(m.conflicts.is_empty());
        match &m.history[0].outcome {
            Outcome::Folder(at, line, complete) => {
                assert_eq!(at, "/srv/dir");
                assert_eq!(line, "2 files, 1 folder");
                assert!(complete);
            }
            other => panic!("{other:?}"),
        }
    }

    fn ask(id: u64, name: &str) -> InPlaceAsk {
        InPlaceAsk {
            id,
            name: name.into(),
            target: format!("/cfg/{name}"),
            reason: "SCP writes straight onto the file name".into(),
            local: PathBuf::from(format!("/tmp/{name}")),
            remote_dir: "/cfg".into(),
        }
    }

    #[test]
    fn in_place_answers_name_the_file_not_a_list_position() {
        let mut q = InPlaceQueue::default();
        q.push(ask(10, "a.cfg"));
        q.push(ask(11, "b.cfg"));
        q.push(ask(10, "a.cfg"));
        assert_eq!(q.len(), 2, "one question per transfer");
        assert_eq!(q.take_shown(10).map(|a| a.name), Some("a.cfg".into()));
        // A double click (or a click that lands after the list moved) is a no-op, never an answer for b.cfg.
        assert!(q.take_shown(10).is_none());
        assert_eq!(q.shown().map(|a| a.id), Some(11));
        // Only the question on screen can be answered.
        q.push(ask(12, "c.cfg"));
        assert!(q.take_shown(12).is_none());
        assert_eq!(q.take_shown(11).map(|a| a.id), Some(11));
        assert_eq!(q.take_shown(12).map(|a| a.id), Some(12));
        for i in 0..100 {
            q.push(ask(100 + i, "x"));
        }
        assert_eq!(q.len(), IN_PLACE_CAP, "bounded");
    }

    #[test]
    fn an_unverified_scp_upload_never_reads_as_verified() {
        let label = check_label(&Verified::NotVerified {
            reason: "read-back over SCP failed".into(),
        });
        assert!(label.starts_with("written, not verified"), "{label}");
        assert!(!label.contains("size verified"), "{label}");
    }

    #[test]
    fn an_in_place_question_ends_the_upload_without_writing() {
        // SCP mode: the device has the file and SCP can only write in place, so the engine stopped before writing.
        let mut m = TransferModel::default();
        m.started(
            vec![(3, "fw.bin".into(), 0)],
            true,
            Mode::Copy,
            "flash:".into(),
        );
        let ended = m
            .on_event(&Event::NeedsDirectWrite {
                id: 3,
                name: "fw.bin".into(),
                target: "flash:/fw.bin".into(),
                reason: "SCP writes straight onto the file name".into(),
            })
            .expect("ended");
        assert!(!ended.ok);
        assert!(m.active.is_empty(), "nothing keeps spinning in the strip");
        assert!(
            matches!(&m.history[0].outcome, Outcome::Skipped(w) if w.contains("flash:/fw.bin")),
            "{:?}",
            m.history[0].outcome
        );
    }

    #[test]
    fn a_lost_connection_fails_what_runs_and_drops_questions() {
        let mut m = TransferModel::default();
        m.started(vec![(1, "a".into(), 1)], false, Mode::Move, "/tmp".into());
        m.on_event(&conflict(1, None));
        m.connection_lost("the SSH connection ended", false);
        assert!(m.active.is_empty() && m.conflicts.is_empty());
        assert_eq!(
            m.history[0].outcome,
            Outcome::Failed("the SSH connection ended".into())
        );
    }

    #[test]
    fn a_continued_download_says_so() {
        let note = |c| continued_note("SHA-256 verified".into(), c);
        assert_eq!(note(None), "SHA-256 verified");
        assert_eq!(
            note(Some(Continued::From(3 << 20))),
            "continued at 3.0 MB · SHA-256 verified"
        );
        assert_eq!(
            note(Some(Continued::StartedOver)),
            "copied again from the start · SHA-256 verified"
        );
        assert_eq!(
            note(Some(Continued::Changed)),
            "started over: the file on the server had changed · SHA-256 verified"
        );
    }

    /// The row of a failed download says how much is kept as long as it is, whichever event ended the download; an
    /// upload, or a download of which nothing is kept, only why it failed.
    #[gpui::test]
    fn a_failed_download_says_what_is_kept(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext as _;
        let dir = std::env::temp_dir();
        let fc = cx.new(|_| {
            FileConn::for_test("ops@files.example", None, Conn::Ready, dir.join("unused"))
        });
        let drawn = Rc::new(std::cell::Cell::new(0));
        let seen = drawn.clone();
        cx.update(|cx| {
            cx.observe(&fc, move |_, _| seen.set(seen.get() + 1))
                .detach()
        });
        let rows = |cx: &mut gpui::TestAppContext| {
            fc.read_with(cx, |c, _| {
                (c.transfers.history.iter().rev())
                    .map(|f| match &f.outcome {
                        Outcome::Failed(why) => c.failed_text(f, why),
                        o => format!("{o:?}"),
                    })
                    .collect::<Vec<_>>()
            })
        };
        fc.update(cx, |c, _| {
            let m = &mut c.transfers;
            m.started(vec![(1, "a".into(), 9)], false, Mode::Copy, "/tmp".into());
            m.started(vec![(2, "b".into(), 9)], true, Mode::Copy, "/srv".into());
            let again = Again::Download("/srv/a".into(), 9, dir.clone(), ExistingFolder::Merge);
            m.remember(1, again);
            m.remember(2, Again::Upload("/tmp/b".into(), "/srv".into()));
            m.connection_lost("it ended", false);
        });
        assert_eq!(rows(cx), ["it ended", "it ended"]);
        // The engine that was given up ends the download last: only then its part is there, and the list is drawn again.
        let before = drawn.get();
        fc.update(cx, |c, cx| {
            c.kept.pretend("/srv/a", &dir, 5 << 20);
            let name = String::new();
            c.handle_late(Event::TransferCancelled { id: 1, name }, "", cx);
        });
        assert_eq!(drawn.get(), before + 1);
        assert_eq!(
            rows(cx),
            [
                "5.0 MB kept, Retry goes on from there · it ended",
                "it ended"
            ]
        );
        fc.read_with(cx, |c, _| c.kept.clear());
        assert_eq!(rows(cx), ["it ended", "it ended"]);
    }

    /// QUEUE2_FTPLAB_R1 B5: a question asked again shows the new state, and "apply to all" takes the other cards of
    /// the same batch with it, not those of another.
    #[test]
    fn answered_questions_go_with_their_batch() {
        let mut m = TransferModel::default();
        let item = |id| vec![(id, format!("f{id}"), 1)];
        let batch = m.new_batch();
        m.started_in(batch, item(1), true, Mode::Copy, "/srv".into());
        m.started_in(batch, item(2), true, Mode::Copy, "/srv".into());
        m.started(item(3), true, Mode::Copy, "/srv".into());
        let ask = |id, remote_size| Event::Conflict {
            id,
            name: format!("f{id}"),
            upload: true,
            target: format!("/srv/f{id}"),
            local_size: 1,
            local_mtime: None,
            remote_size,
            remote_mtime: None,
            folder: None,
            two_steps: false,
        };
        for id in 1..=3 {
            m.on_event(&ask(id, 10));
        }
        m.apply_all = true;
        m.on_event(&ask(1, 20));
        assert_eq!(m.conflicts.len(), 3);
        assert_eq!(m.conflicts[0].remote.0, 20, "what is there now");
        assert!(!m.apply_all, "chosen for what the card showed before");
        m.answered(1, true);
        let left: Vec<u64> = m.conflicts.iter().map(|c| c.id).collect();
        assert_eq!(left, [3]);
        m.answered(3, false);
        assert!(m.conflicts.is_empty());
    }

    #[test]
    fn moves_say_whether_the_source_went() {
        let mut m = TransferModel::default();
        m.started(
            vec![(1, "a".into(), 1), (2, "b".into(), 1)],
            false,
            Mode::Move,
            "/tmp".into(),
        );
        let done = |id, source| Event::TransferDone {
            id,
            name: "x".into(),
            local_or_remote: "/tmp/x".into(),
            bytes: 1,
            verified: Verified::Sha256("ab".into()),
            commit: myxterm_files::Commit::Local,
            source,
            continued: None,
            changed: false,
        };
        m.on_event(&done(1, SourceAfter::Removed));
        m.on_event(&done(2, SourceAfter::KeptBecause("it changed".into())));
        let lines: Vec<String> = m
            .history
            .iter()
            .map(|f| match &f.outcome {
                Outcome::Done(_, check) => check.clone(),
                o => format!("{o:?}"),
            })
            .collect();
        assert_eq!(
            lines,
            [
                "SHA-256 verified · copied, source kept (it changed)",
                "SHA-256 verified · moved"
            ]
        );
    }

    #[test]
    fn only_copies_that_did_not_arrive_can_be_retried() {
        let mut m = TransferModel::default();
        let up = |n: &str| Again::Upload(n.into(), "/srv".into());
        let items = (1..=5).map(|i| (i, format!("f{i}"), 0)).collect();
        m.started(items, true, Mode::Copy, "/srv".into());
        for id in [1, 2, 3, 5] {
            m.remember(id, up(&format!("/tmp/f{id}")));
        }
        let name = String::new;
        m.on_event(&Event::TransferFailed {
            id: 1,
            name: name(),
            message: "no data moved".into(),
        });
        m.on_event(&Event::TransferCancelled {
            id: 2,
            name: name(),
        });
        m.on_event(&Event::TransferSkipped {
            id: 3,
            name: name(),
            reason: "exists".into(),
        });
        m.paused = true;
        // 4 is a move (nothing remembered), 5 was waiting.
        m.connection_lost("the SSH connection ended", false);
        assert!(!m.paused, "the next connection isn't paused");
        assert_eq!(m.failed(), [1, 5], "oldest first; not the cancelled one");
        assert_eq!(m.take_again(2, 0), [], "no room");
        assert_eq!(m.take_again(2, 9), [("f2".into(), up("/tmp/f2"))]);
        assert_eq!(m.take_again(2, 9), [], "once");
        assert_eq!(m.take_again(3, 9), []);
        assert_eq!(m.take_again(4, 9), []);
        assert_eq!(m.history.len(), 4);
    }

    /// BUG-246: files that changed while their folder was copied are named, the row isn't green, and Retry copies them.
    #[test]
    fn files_that_changed_are_named_and_copied_again() {
        let dir = PathBuf::from("/home/x/d");
        let file = |name: &str| ChangedFile {
            name: name.into(),
            local: dir.clone(),
            remote: format!("/srv/d/{name}"),
            size: 21,
        };
        let over = |changed: u64, names: &[&str]| Event::FolderDone {
            id: 1,
            name: "d".into(),
            upload: false,
            at: "/home/x/d".into(),
            summary: FolderSummary {
                files: 9,
                folders: 1,
                changed,
                changed_files: names.iter().map(|n| file(n)).collect(),
                ..FolderSummary::default()
            },
        };
        let run = |e: &Event, copy: bool| {
            let mut m = TransferModel::default();
            let mode = if copy { Mode::Copy } else { Mode::Move };
            m.started(vec![(1, "d".into(), 0)], false, mode, "/home/x".into());
            if copy {
                let home = "/home/x".into();
                let again = Again::Download("/srv/d".into(), 0, home, ExistingFolder::Merge);
                m.remember(1, again);
            }
            let ended = m.on_event(e).expect("it ended");
            assert!(ended.ok && ended.error.is_none(), "{ended:?}");
            m
        };
        let line = |m: &TransferModel| match &m.history[0].outcome {
            Outcome::Folder(_, line, true) | Outcome::Done(_, line) => line.clone(),
            o => panic!("{o:?}"),
        };
        let mark = |m: &TransferModel| m.history[0].arrived_mark(true).0;

        let mut m = run(&over(2, &["a\u{202e}.log", "b.bin"]), true);
        let said = line(&m);
        let want = "2 files changed while the folder was copied: ";
        assert!(said.contains(want) && said.ends_with(", b.bin"), "{said}");
        assert!(!said.contains('\u{202e}'), "{said:?}");
        assert_eq!(mark(&m), "warning");
        assert!(m.history[0].can_retry());
        assert!(m.failed().is_empty(), "nothing failed");
        let again = |n: &str| {
            let remote = format!("/srv/d/{n}");
            let again = Again::Download(remote, 21, dir.clone(), ExistingFolder::KeepBoth);
            (n.to_string(), again)
        };
        assert_eq!(m.take_again(1, 1), [again("a\u{202e}.log")]);
        assert_eq!(m.take_again(1, 9), [again("b.bin")]);
        assert!(!m.history[0].can_retry(), "once");
        assert_eq!((line(&m), mark(&m)), (said, "warning"), "the row stays");

        let m = run(&over(7, &["1", "2", "3", "4", "5", "6", "7"]), true);
        assert!(
            line(&m).ends_with(": 1, 2, 3, 4, 5, \u{2026}"),
            "{}",
            line(&m)
        );
        let m = run(&over(1, &["x"]), false);
        assert_eq!(mark(&m), "warning");
        assert!(!m.history[0].can_retry(), "a move is not repeated");
        let m = run(&over(0, &[]), true);
        assert_eq!(mark(&m), "status-ok");
        assert!(!m.history[0].can_retry());

        let one = Event::TransferDone {
            id: 1,
            name: "a.log".into(),
            local_or_remote: "/home/x/a.log".into(),
            bytes: 1,
            verified: Verified::Sha256("ab".into()),
            commit: Commit::Local,
            source: SourceAfter::Kept,
            continued: None,
            changed: true,
        };
        let mut m = run(&one, true);
        assert!(line(&m).starts_with("it grew while it was copied"));
        assert_eq!(mark(&m), "warning");
        assert_eq!(m.take_again(1, 9).len(), 1);
    }

    /// PROTO-007: an upload whose last answer never came is a state of its own, and is never sent again from here.
    #[test]
    fn an_unknown_outcome_is_no_failure_and_not_retried() {
        let mut m = TransferModel::default();
        let items = (1..=6).map(|i| (i, format!("f{i}"), 10)).collect();
        m.started(items, true, Mode::Copy, "/b".into());
        for id in 1..=6 {
            m.remember(id, Again::Upload("/tmp/f".into(), "/b".into()));
        }
        let ended = m
            .on_event(&Event::TransferUnknown {
                id: 1,
                name: "f1".into(),
                target: "/b/f1".into(),
                message: "no answer".into(),
            })
            .expect("it ended");
        assert!(!ended.ok && !ended.cancelled);
        assert_eq!(ended.error.as_deref(), Some("no answer"));
        for id in [2, 3] {
            m.on_event(&Event::TransferFailed {
                id,
                name: String::new(),
                message: "no".into(),
            });
        }
        assert_eq!(m.failed(), [2, 3]);
        assert_eq!(m.take_again(1, 9), []);
        // The connection ends. Whatever was sent, any of them may be there until the engine says.
        m.started(vec![(7, "empty".into(), 0)], true, Mode::Copy, "/b".into());
        m.remember(7, Again::Upload("/tmp/f".into(), "/b".into()));
        m.on_event(&Event::TransferProgress {
            id: 4,
            name: String::new(),
            done: 10,
            total: 10,
        });
        m.connection_lost("gone", true);
        assert_eq!(m.failed(), [2, 3]);
        let unknown = |m: &TransferModel| -> Vec<u64> {
            let is =
                |f: &&Finished| matches!(&f.outcome, Outcome::Unknown { .. }) && !f.can_retry();
            m.history.iter().filter(is).map(|f| f.id).collect()
        };
        assert_eq!(unknown(&m), [7, 6, 5, 4, 1]);
        // It says so late, after the connection: once for each.
        for id in [4, 7] {
            let told = m.on_event(&Event::TransferUnknown {
                id,
                name: String::new(),
                target: "/b/f".into(),
                message: "no answer".into(),
            });
            assert!(told.is_none(), "it ended with the connection");
        }
        for id in [5, 6, 7] {
            m.on_event(&Event::TransferCancelled {
                id,
                name: String::new(),
            });
        }
        assert_eq!(m.failed(), [2, 3, 5, 6]);
        assert_eq!(unknown(&m), [7, 4, 1]);
        let of = |id| m.history.iter().find(|f| f.id == id).map(|f| &f.outcome);
        assert_eq!(of(5), Some(&Outcome::Failed("gone".into())));
    }

    /// A folder that was cut off: "failed" and Retry only when no file of it is in doubt.
    #[test]
    fn a_folder_cut_off_with_the_connection_waits_for_the_engines_word() {
        for (unknown, retry) in [(0, true), (1, false)] {
            let mut m = TransferModel::default();
            m.started(vec![(1, "d".into(), 0)], true, Mode::Copy, "/b".into());
            m.remember(1, Again::Upload("/tmp/d".into(), "/b".into()));
            m.connection_lost("gone", true);
            assert!(!m.history[0].can_retry());
            m.on_event(&Event::FolderDone {
                id: 1,
                name: "d".into(),
                upload: true,
                at: "/b/d".into(),
                summary: FolderSummary {
                    unknown,
                    stopped: Some("ended".into()),
                    ..FolderSummary::default()
                },
            });
            assert_eq!(m.history[0].can_retry(), retry);
        }
    }

    /// Proof for one kind of upload is none for the next: the weaker word stays.
    #[test]
    fn writes_are_guarded_only_while_every_one_was() {
        let seen = [Commit::Object, Commit::ObjectChecked, Commit::Object];
        let mut said = Vec::new();
        seen.into_iter().fold(None, |g, c| {
            said.push(guard_after(g, c));
            said[said.len() - 1]
        });
        assert_eq!(said, [Some(true), Some(false), Some(false)]);
        assert_eq!(guard_after(None, Commit::Direct), None);
    }

    /// What a replaced file lost is on its row; in a folder, how many files did.
    #[test]
    fn what_a_replacement_lost_is_on_the_row() {
        let mut m = TransferModel::default();
        let items = (1..=3).map(|i| (i, format!("f{i}"), 10)).collect();
        m.started(items, true, Mode::Copy, "/b".into());
        let lost = |id| Event::SettingsLost {
            id,
            target: "/b/f".into(),
            what: vec!["tags"],
        };
        for id in [1, 1, 2, 9] {
            m.on_event(&lost(id));
        }
        let summary = FolderSummary::default();
        m.on_event(&Event::FolderDone {
            id: 1,
            name: "f1".into(),
            upload: true,
            at: "/b/f1".into(),
            summary,
        });
        let Outcome::Folder(_, line, _) = &m.history[0].outcome else {
            panic!()
        };
        assert!(line.contains("2 replaced files lost their tags"), "{line}");
        m.connection_lost("gone", true);
        assert!(m.lost.is_empty());
    }

    #[test]
    fn history_is_bounded() {
        let mut m = TransferModel::default();
        for i in 0..(HISTORY_CAP as u64 + 10) {
            m.started(vec![(i, "f".into(), 0)], true, Mode::Copy, "/".into());
            m.on_event(&Event::TransferCancelled {
                id: i,
                name: "f".into(),
            });
        }
        assert_eq!(m.history.len(), HISTORY_CAP);
    }
}
