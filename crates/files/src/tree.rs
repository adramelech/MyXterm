//! The transfer loop, and folder transfers (FTP_COMMANDER_R1 M1).
//!
//! Transfers start in the order of the FIFO queue, [`PARALLEL_FILES`] at a time where the connection can carry them;
//! two that touch the same file never run together. A folder is one queue item that is *walked lazily*: one folder
//! listing at a time is held, and each regular file in it becomes a file transfer of its own (same temp-file,
//! verification, conflict and cleanup code as a single file), so a tree of any size is never capped by the
//! transfer queue and memory stays bounded by one listing plus the stack of folders still to visit.
//!
//! Rules of the walk: links are never followed (neither a link inside the tree nor a link that replaces a folder
//! while it is walked: every folder is checked to still be the real folder right before it is listed); sockets,
//! devices and pipes are skipped; names that can't exist on the other side are skipped and counted; the walk stops at
//! [`MAX_FOLDER_ENTRIES`] entries or [`MAX_FOLDER_DEPTH`] levels and says so. Empty folders are created. A target
//! folder that already exists is merged into (each file conflict is asked, "apply to all" covers the whole folder);
//! a target that is a file or a link is refused for that folder.
//!
//! Many small files of a copy go together as one stream where the server can do that ([`batch`]); the walk, the
//! questions and the results are the same.
//!
//! A move copies each file, verifies it, commits it and only then removes the source file, and only if it is still
//! the file that was copied. Source folders are removed at the end, deepest first, and only when empty, so anything
//! that failed, was skipped or appeared meanwhile keeps its folder ("moved 41 of 44, 3 left in place").

use super::*;
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::task::Poll;

/// Files copied at once where the connection carries more than one operation (SFTP). More handles, not a wider
/// window: it helps many small files, not a big one.
const PARALLEL_FILES: usize = 2;
/// How often a file that stopped moving is started again.
const RETRIES: u32 = 3;

/// A copy, or a batch of them, that ended.
enum Ended {
    File(Box<(TransferRequest, Result<Done, Stop>)>),
    Batch(batch::Ended),
}

type Copying<'f> = Pin<Box<dyn Future<Output = Ended> + 'f>>;

/// The next copy that ends; waits forever when none runs.
async fn next_ended(running: &mut Vec<Copying<'_>>) -> Ended {
    std::future::poll_fn(|cx| {
        for i in 0..running.len() {
            if let Poll::Ready(r) = running[i].as_mut().poll(cx) {
                drop(running.swap_remove(i));
                return Poll::Ready(r);
            }
        }
        Poll::Pending
    })
    .await
}

/// Takes a step of the loop while the running copies go on moving; those that end meanwhile are put in `ended`.
async fn beside<T>(
    running: &mut Vec<Copying<'_>>,
    ended: &mut VecDeque<Ended>,
    step: impl Future<Output = T>,
) -> T {
    let mut step = std::pin::pin!(step);
    loop {
        tokio::select! {
            biased;
            out = &mut step => return out,
            r = next_ended(running) => ended.push_back(r),
        }
    }
}

/// Runs queued transfers until the queue closes (handle dropped or connection ended) and nothing waits for an answer.
pub(super) async fn run<F: RemoteFs>(
    ctx: &Ctx<'_, F>,
    mut queue_rx: mpsc::Receiver<TransferRequest>,
    mut answer_rx: mpsc::Receiver<Answer>,
    ended: &std::cell::Cell<bool>,
) {
    let mut l = Loop {
        ctx: *ctx,
        ended,
        parked: HashMap::new(),
        rerun: VecDeque::new(),
        backlog: VecDeque::new(),
        later: Vec::new(),
        tries: HashMap::new(),
        running: Vec::new(),
        early: HashMap::new(),
        trees: HashMap::new(),
        walking: None,
        ready: VecDeque::new(),
        batch: None,
        tar: TarState::new(ctx),
    };
    let limit = if ctx.fs.caps().concurrent_ops {
        PARALLEL_FILES
    } else {
        1
    };
    let copy_ctx = l.ctx;
    let mut running: Vec<Copying<'_>> = Vec::with_capacity(limit);
    let mut done: VecDeque<Ended> = VecDeque::new();
    let mut queue_open = true;
    let mut answers_open = true;
    loop {
        while let Some(end) = done.pop_front() {
            let (t, result) = match end {
                Ended::File(end) => *end,
                Ended::Batch(end) => {
                    beside(&mut running, &mut done, heap(|| l.batch_ended(end))).await;
                    continue;
                }
            };
            let id = t.id();
            beside(&mut running, &mut done, heap(|| l.copied(t, result))).await;
            if let Some(a) = l.early.remove(&id) {
                beside(&mut running, &mut done, heap(|| l.answer(a))).await;
            }
        }
        take_in(&mut queue_rx, &mut l.backlog);
        // Answers that arrived while a transfer or a walk step ran.
        while answers_open {
            match answer_rx.try_recv() {
                Ok(a) => {
                    take_in(&mut queue_rx, &mut l.backlog);
                    beside(&mut running, &mut done, heap(|| l.answer(a))).await;
                }
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => answers_open = false,
            }
        }
        if ctx.control.paused() {
            let wake = ctx.control.wake.notified();
            tokio::pin!(wake);
            // Registered before the look: a resume or a cancel between the two isn't missed.
            wake.as_mut().enable();
            beside(&mut running, &mut done, heap(|| l.end_stopped())).await;
            if ctx.control.paused() && done.is_empty() {
                tokio::select! {
                    () = wake => {}
                    r = next_ended(&mut running) => done.push_back(r),
                    t = queue_rx.recv(), if queue_open => match t {
                        Some(t) => l.backlog.push_back(t),
                        None => queue_open = false,
                    },
                    a = answer_rx.recv(), if answers_open => match a {
                        Some(a) => {
                            take_in(&mut queue_rx, &mut l.backlog);
                            beside(&mut running, &mut done, heap(|| l.answer(a))).await;
                        }
                        None => answers_open = false,
                    },
                }
            }
            continue;
        }
        l.take_due();
        if running.len() < limit {
            if let Some(b) = l.next_batch() {
                let probed = l.tar.probed;
                running.push(heap(|| async move {
                    Ended::Batch(batch::run(copy_ctx, b, probed).await)
                }));
                continue;
            }
            let mut next = l.rerun.pop_front();
            if next.is_none() {
                if l.ready.is_empty() {
                    match beside(&mut running, &mut done, heap(|| l.walk_next())).await {
                        Walked::File(t) => next = Some(*t),
                        Walked::Batch => continue,
                        Walked::End => {
                            next = l.backlog.pop_front();
                            if let Some(t) = &next {
                                ctx.control.left(1);
                                (l.ctx.notify)(Event::TransferStarted { id: t.id() });
                            }
                        }
                    }
                }
                // Else the next batch waits for the one that runs, and what was asked for later waits for both.
            }
            if let Some(t) = next {
                if l.must_wait(&t) {
                    l.rerun.push_front(t);
                } else {
                    if let Some(t) = beside(&mut running, &mut done, heap(|| l.prepare(t))).await {
                        ctx.control.set_asked(t.id(), false);
                        l.running.push(t.clone());
                        running.push(heap(|| async move {
                            Ended::File(Box::new(copy(copy_ctx, t).await))
                        }));
                    }
                    continue;
                }
            }
        }
        if !done.is_empty() {
            continue;
        }
        if running.is_empty() && !queue_open && (l.parked.is_empty() || !answers_open) {
            break;
        }
        let due = l.later.iter().map(|(at, _)| *at).min();
        tokio::select! {
            r = next_ended(&mut running) => done.push_back(r),
            t = queue_rx.recv(), if queue_open => match t {
                Some(t) => l.backlog.push_back(t),
                None => queue_open = false,
            },
            a = answer_rx.recv(), if answers_open => match a {
                Some(a) => {
                    take_in(&mut queue_rx, &mut l.backlog);
                    beside(&mut running, &mut done, heap(|| l.answer(a))).await;
                }
                None => answers_open = false,
            },
            () = tokio::time::sleep_until(due.unwrap_or_else(tokio::time::Instant::now)), if due.is_some() => {}
        }
    }
    l.abandon().await;
}

/// What waits is in the backlog, where it can be moved and cancelled ([`Control::enters`] bounds it). Always before an
/// answer: that one may be about a transfer that only just came, and must find it.
fn take_in(queue: &mut mpsc::Receiver<TransferRequest>, backlog: &mut VecDeque<TransferRequest>) {
    while let Ok(t) = queue.try_recv() {
        backlog.push_back(t);
    }
}

/// One folder of a walk: its path on both sides.
#[derive(Debug, Clone)]
struct DirPair {
    remote: String,
    local: PathBuf,
    depth: usize,
    /// It and every folder above it, up to the one that is copied, were made by this transfer.
    fresh: bool,
    /// Its path on the server it is copied from ([`Tree::lender`]); `local` is empty then.
    there: String,
}

#[derive(Debug)]
enum Item {
    /// With what the server's list says about it (downloads).
    File(String, Option<Listed>),
    Dir(String),
}

#[derive(Debug, Clone, Copy)]
struct Listed {
    size: u64,
    mtime: Option<u32>,
    mode: Option<u32>,
}

/// What a step of the walk brought.
enum Walked {
    File(Box<TransferRequest>),
    /// A batch is ready, or transfers were paused: look again.
    Batch,
    /// No folder is walking, or the walk just ended.
    End,
}

/// So long small files are gathered at most before those that are there go.
const GATHER: Duration = Duration::from_secs(2);
/// Fewer wait for more, however long it takes.
const GATHER_MIN: usize = 64;
/// Refused channels, or batches that brought nothing, in a row; then it is file by file for this connection.
const TAR_TRIES: u32 = 3;

/// Whether many small files go as one stream on this connection.
struct TarState {
    on: bool,
    /// The server showed that it can.
    probed: bool,
    refused: u32,
    failed: u32,
}

impl TarState {
    fn new<F: RemoteFs>(ctx: &Ctx<'_, F>) -> TarState {
        TarState {
            on: ctx.options.tar && ctx.fs.commands().is_some(),
            probed: false,
            refused: 0,
            failed: 0,
        }
    }

    fn learn(&mut self, tar: batch::Tar) {
        match tar {
            batch::Tar::Works => (self.refused, self.failed) = (0, 0),
            batch::Tar::Unknown => {}
            batch::Tar::Refused => self.refused += 1,
            batch::Tar::Failed => self.failed += 1,
            batch::Tar::Unusable => self.on = false,
        }
        self.on &= self.refused < TAR_TRIES && self.failed < TAR_TRIES;
    }
}

/// Small files found by the walk that will go together. They are not transfers yet: a walk that is stopped forgets
/// them like the names it hadn't come to.
#[derive(Default)]
struct Gather {
    files: Vec<batch::Member>,
    ends: batch::Ends,
    bytes: u64,
    since: Option<tokio::time::Instant>,
}

impl Gather {
    fn push(&mut self, m: batch::Member) {
        self.ends.add(m.t.ends());
        self.bytes += m.size;
        self.since.get_or_insert_with(tokio::time::Instant::now);
        self.files.push(m);
    }

    fn full(&self) -> bool {
        self.files.len() >= batch::MAX_FILES
            || self.bytes + batch::MAX_FILE > batch::MAX_BYTES
            || (self.files.len() >= GATHER_MIN && self.since.is_some_and(|s| s.elapsed() > GATHER))
    }
}

/// The batch that runs.
struct RunningBatch {
    tree: u64,
    ends: batch::Ends,
}

/// A folder transfer in progress.
struct Tree {
    name: String,
    upload: bool,
    /// The files come from another server (`upload` is set, too).
    lender: Option<crate::Lender>,
    mode: Mode,
    /// Where it lands, for the summary.
    at: String,
    /// The folder being expanded and the entries of it not handed out yet.
    cursor: Option<(DirPair, VecDeque<Item>)>,
    /// Folders still to list (depth first).
    pending: Vec<DirPair>,
    /// Source folders visited, in walk order (a move removes them in reverse: children before parents).
    visited: Vec<DirPair>,
    walked: u64,
    walk_done: bool,
    /// Files handed out so far.
    seen: u64,
    summary: FolderSummary,
    /// The big files copied so far and what they were: looked at once more when the folder is done.
    big: Vec<(TransferRequest, Seen)>,
    /// Its remote folder, where small files may go in batches.
    root: Option<String>,
    gather: Gather,
    /// Gathered, but too few: handed out one by one.
    singles: VecDeque<TransferRequest>,
}

impl Tree {
    fn error(&mut self, message: String) {
        self.summary.failed += 1;
        self.note(message);
    }

    /// `t` arrived, and its source is another file by now.
    fn changed(&mut self, t: &TransferRequest, size: u64) {
        let (local, remote) = match t {
            TransferRequest::Download {
                remote, local_dir, ..
            } => (local_dir, remote),
            TransferRequest::Upload {
                local, remote_dir, ..
            } => (local, remote_dir),
            TransferRequest::Relay { .. } => {
                self.summary.changed += 1;
                return self.note(format!("{}: changed while it was copied", t.name()));
            }
            TransferRequest::EditDownload { .. } | TransferRequest::EditUpload { .. } => return,
        };
        self.summary.changed += 1;
        if self.summary.changed_files.len() < MAX_CHANGED_FILES {
            self.summary.changed_files.push(ChangedFile {
                name: t.name(),
                local: local.clone(),
                remote: remote.clone(),
                size,
            });
        }
    }

    fn note(&mut self, message: String) {
        if self.summary.errors.len() < MAX_FOLDER_ERRORS {
            self.summary.errors.push(message);
        }
    }

    /// Ends the walk early (cancel, limit, connection gone); files already handed out still finish or fail.
    fn stop_walk(&mut self) {
        self.cursor = None;
        self.pending.clear();
        self.gather = Gather::default();
        self.singles.clear();
        self.walk_done = true;
    }
}

/// What a parked transfer's question showed: an answer applies only to exactly that.
#[derive(Debug)]
enum Shown {
    /// A conflict: the existing file.
    Conflict(Seen),
    /// An edit upload's question.
    Edit(EditShown),
}

struct Loop<'c, 'a, F> {
    ctx: Ctx<'a, F>,
    ended: &'c std::cell::Cell<bool>,
    /// Transfers waiting for an answer (they wait aside, the queue keeps moving), with what the question showed.
    parked: HashMap<u64, (TransferRequest, Shown)>,
    /// Answered ones, run before anything new.
    rerun: VecDeque<TransferRequest>,
    /// Waiting for their turn, in order (at most [`MAX_QUEUED_TRANSFERS`]).
    backlog: VecDeque<TransferRequest>,
    /// Stopped moving; started again from zero at that time (TRANSFER_QUEUE_R1 M8).
    later: Vec<(tokio::time::Instant, TransferRequest)>,
    /// How often a transfer was started again.
    tries: HashMap<u64, u32>,
    /// What is being copied now.
    running: Vec<TransferRequest>,
    /// Answers to questions of a copy that asked and is still cleaning up: used once it waits.
    early: HashMap<u64, Answer>,
    trees: HashMap<u64, Tree>,
    /// The folder transfer being walked. While it walks, nothing new is taken from the queue (FIFO).
    walking: Option<u64>,
    /// Batches of small files that wait for their turn; one runs at a time.
    ready: VecDeque<batch::Batch>,
    batch: Option<RunningBatch>,
    tar: TarState,
}

impl<F: RemoteFs> Loop<'_, '_, F> {
    async fn answer(&mut self, a: Answer) {
        let control = self.ctx.control;
        if let Answer::Resolve { id, .. } | Answer::Edit { id, .. } = &a
            && self.running.iter().any(|t| t.id() == *id)
        {
            // One that hasn't asked in this run gets no answer: it would be about a state nobody saw.
            if control.has_asked(*id) {
                self.early.entry(*id).or_insert(a);
            }
            return;
        }
        match a {
            Answer::Cancel(id) => {
                if let Some((t, _)) = self.parked.remove(&id) {
                    self.finished(t, Err(Stop::Cancelled)).await;
                } else if let Some(i) = self.later.iter().position(|(_, t)| t.id() == id) {
                    let (_, t) = self.later.swap_remove(i);
                    self.finished(t, Err(Stop::Cancelled)).await;
                } else if let Some(i) = self.backlog.iter().position(|t| t.id() == id) {
                    if let Some(t) = self.backlog.remove(i) {
                        control.left(1);
                        self.finished(t, Err(Stop::Cancelled)).await;
                    }
                } else if self.trees.contains_key(&id) {
                    // The folder: its waiting questions go away now; a running file stops before its next chunk.
                    let children: Vec<u64> = self
                        .parked
                        .keys()
                        .copied()
                        .filter(|k| control.parent_of(*k) == Some(id))
                        .collect();
                    for child in children {
                        if let Some((t, _)) = self.parked.remove(&child) {
                            self.finished(t, Err(Stop::Cancelled)).await;
                        }
                    }
                    let mut queued = Vec::new();
                    self.rerun.retain(|t| {
                        let mine = t.folder() == Some(id);
                        if mine {
                            queued.push(t.clone());
                        }
                        !mine
                    });
                    self.later.retain(|(_, t)| {
                        let mine = t.folder() == Some(id);
                        if mine {
                            queued.push(t.clone());
                        }
                        !mine
                    });
                    for t in queued {
                        self.finished(t, Err(Stop::Cancelled)).await;
                    }
                    self.drop_batches(|b| b.tree == id, || Stop::Cancelled)
                        .await;
                    if let Some(tree) = self.trees.get_mut(&id) {
                        tree.summary.cancelled = true;
                        tree.stop_walk();
                    }
                    if self.walking == Some(id) {
                        self.walking = None;
                    }
                    self.maybe_finish_tree(id).await;
                }
            }
            Answer::Resolve {
                id,
                choice,
                apply_all,
            } => {
                // Only conflict questions take conflict answers: an edit question never does (R1 M1).
                let conflict = matches!(self.parked.get(&id), Some((_, Shown::Conflict(_))));
                if conflict && let Some((mut t, Shown::Conflict(shown))) = self.parked.remove(&id) {
                    if apply_all {
                        control.remember(id, choice);
                        // The rest of the batch that is already waiting takes the same answer.
                        let batch = control.batch_of(id);
                        let same: Vec<u64> = self
                            .parked
                            .iter()
                            .filter(|(other, (o, _))| {
                                !o.is_edit() && control.batch_of(**other) == batch
                            })
                            .map(|(other, _)| *other)
                            .collect();
                        for other in same {
                            if let Some((o, _)) = self.parked.remove(&other) {
                                self.rerun.push_back(o);
                            }
                        }
                    }
                    t.set_answer(Some((choice, shown)));
                    self.rerun.push_front(t);
                }
            }
            Answer::Move(id, to) => {
                if let Some(at) = self.backlog.iter().position(|t| t.id() == id)
                    && let Some(t) = self.backlog.remove(at)
                {
                    let place = to.from(at, self.backlog.len() + 1);
                    self.backlog.insert(place, t);
                }
            }
            Answer::Edit { id, answer } => match self.parked.remove(&id) {
                Some((t, Shown::Edit(_))) if answer == EditAnswer::Keep => {
                    self.finished(
                        t,
                        Err(Stop::Skipped(
                            "kept your copy; nothing was written on the server".into(),
                        )),
                    )
                    .await;
                }
                Some((mut t, Shown::Edit(shown))) => {
                    let approved = match &mut t {
                        TransferRequest::EditUpload { approvals, .. } => {
                            approvals.approve(&shown, answer)
                        }
                        _ => false,
                    };
                    if approved {
                        self.rerun.push_front(t);
                    } else {
                        // Retargeted: only "keep" ends it.
                        self.parked.insert(id, (t, Shown::Edit(shown)));
                    }
                }
                Some(other) => {
                    self.parked.insert(id, other);
                }
                None => {}
            },
        }
    }

    /// While transfers are paused: ends the waiting ones the user cancelled.
    async fn end_stopped(&mut self) {
        let control = self.ctx.control;
        if self.walking.is_some_and(|id| control.stopped(id)) {
            // Only ends the walk: a stopped folder hands out nothing.
            self.walk_next().await;
        }
        // They would only be looked at when due.
        self.later.retain(|(_, t)| {
            let on = !control.stopped(t.id());
            if !on {
                self.rerun.push_back(t.clone());
            }
            on
        });
        let waiting = self.rerun.len() + self.backlog.len();
        let mut stopped = Vec::with_capacity(waiting.min(16));
        let before = self.backlog.len();
        for queue in [&mut self.rerun, &mut self.backlog] {
            let all = std::mem::take(queue);
            for t in all {
                if control.stopped(t.id()) {
                    stopped.push(t);
                } else {
                    queue.push_back(t);
                }
            }
        }
        control.left(before - self.backlog.len());
        for t in stopped {
            self.finished(t, Err(Stop::Cancelled)).await;
        }
        self.drop_batches(|b| control.stopped(b.tree), || Stop::Cancelled)
            .await;
    }

    /// Ends the files of batches that haven't started.
    async fn drop_batches(
        &mut self,
        which: impl Fn(&batch::Batch) -> bool,
        why: impl Fn() -> Stop,
    ) {
        let (gone, stay) = std::mem::take(&mut self.ready).into_iter().partition(which);
        self.ready = stay;
        let gone: VecDeque<batch::Batch> = gone;
        for b in gone {
            let tree = b.tree;
            for m in b.members {
                self.count(m.t, Err(why())).await;
            }
            self.counted(tree).await;
        }
    }

    /// The next batch, if none runs and nothing else touches its files. Otherwise they go file by file, which waits for
    /// each of them.
    fn next_batch(&mut self) -> Option<batch::Batch> {
        if self.batch.is_some() {
            return None;
        }
        let mut b = self.ready.pop_front()?;
        let busy = (self.running.iter()).any(|r| r.alone() || b.ends.touch(&r.ends()))
            || self.later.iter().any(|(_, r)| b.ends.touch(&r.ends()))
            // Files of an earlier batch that go alone keep their turn.
            || self.rerun.iter().any(|r| b.ends.touch(&r.ends()));
        let control = self.ctx.control;
        let off =
            !self.tar.on || !control.tar.load(Ordering::Relaxed) || control.limiter().is_some();
        if busy || off || self.ended.get() {
            self.rerun.extend(b.members.into_iter().map(|m| m.t));
            return None;
        }
        self.batch = Some(RunningBatch {
            tree: b.tree,
            ends: std::mem::take(&mut b.ends),
        });
        Some(b)
    }

    /// A batch ended: its files are counted, or go file by file.
    async fn batch_ended(&mut self, end: batch::Ended) {
        self.tar.probed |= end.probed;
        self.tar.learn(end.tar);
        let tid = end.tree;
        if let (Some(note), Some(tree)) = (end.note, self.trees.get_mut(&tid)) {
            tree.note(note);
        }
        let mut again = Vec::new();
        let mut over = Vec::new();
        for (m, outcome) in end.files {
            match outcome {
                batch::Outcome::Done(done) => over.push((m.t, Ok(done))),
                batch::Outcome::Failed(stop) => over.push((m.t, Err(stop))),
                batch::Outcome::Untouched => self.rerun.push_back(m.t),
                batch::Outcome::Again => again.push(m),
            }
        }
        if !again.is_empty() {
            let mut ends = batch::Ends::default();
            again.iter().for_each(|m| ends.add(m.t.ends()));
            self.ready.push_front(batch::Batch {
                tree: tid,
                upload: end.upload,
                root: end.root,
                members: again,
                ends,
            });
        }
        for (t, result) in over {
            self.count(t, result).await;
        }
        self.batch = None;
        self.counted(tid).await;
    }

    /// Stalled transfers whose wait is over run before anything new.
    fn take_due(&mut self) {
        let now = tokio::time::Instant::now();
        let mut due = Vec::new();
        self.later.retain(|(at, t)| {
            let is = *at <= now;
            if is {
                due.push(t.clone());
            }
            !is
        });
        for t in due.into_iter().rev() {
            self.rerun.push_front(t);
        }
    }

    /// Whether `t` can't run beside what runs now, or before what waits to be tried again: asked for later, it must
    /// not write first and then be replaced by the older one (QUEUE2_FTPLAB_R1 B1).
    fn must_wait(&self, t: &TransferRequest) -> bool {
        let moving = |r: &TransferRequest| r.folder().is_some() && r.mode() == Mode::Move;
        // Something asked for after moving a folder finds the folder moved.
        let clash = |r: &TransferRequest| t.shares_file(r) || (t.folder().is_none() && moving(r));
        let batches =
            (self.batch.iter().map(|b| &b.ends)).chain(self.ready.iter().map(|b| &b.ends));
        let mut batches = batches.peekable();
        if batches.peek().is_some() {
            let ends = t.ends();
            if t.alone() || batches.any(|b| b.touch(&ends)) {
                return true;
            }
        }
        (self.running.iter()).any(|r| t.alone() || r.alone() || clash(r))
            || self.later.iter().any(|(_, r)| clash(r))
    }

    /// Looks at what is about to run. `Some`: a file to copy; otherwise it was a folder (its walk starts) or it ended.
    async fn prepare(&mut self, t: TransferRequest) -> Option<TransferRequest> {
        let stop = if self.ended.get() {
            Stop::Failed("the SSH connection ended".into())
        } else if self.ctx.control.stopped(t.id()) {
            Stop::Cancelled
        } else if t.folder().is_some() {
            return Some(t);
        } else if let Err(message) = private_folder(self.ctx.fs, &t).await {
            Stop::Failed(message)
        } else {
            match self.folder_root(&t).await {
                Ok(true) if matches!(t, TransferRequest::Upload { direct: true, .. }) => {
                    Stop::Failed("in-place writes are chosen per file, never for a folder".into())
                }
                Ok(true) => {
                    self.start_tree(t).await;
                    return None;
                }
                Ok(false) => return Some(t),
                Err(message) => Stop::Failed(message),
            }
        };
        self.finished(t, Err(stop)).await;
        None
    }

    /// A copy ended: done, failed, or it waits (for an answer, or to be tried again).
    async fn copied(&mut self, mut t: TransferRequest, result: Result<Done, Stop>) {
        let id = t.id();
        self.running.retain(|r| r.id() != id);
        let result = match result {
            Err(Stop::Park(shown)) => {
                t.set_answer(None);
                if self.early.contains_key(&id)
                    || self.ctx.control.policy_for(id) == ConflictPolicy::Ask
                {
                    self.parked.insert(id, (t, Shown::Conflict(shown)));
                } else {
                    // "Apply to all" was answered for another file while this one was asking.
                    self.rerun.push_back(t);
                }
                return;
            }
            Err(Stop::Ask(shown)) => {
                self.parked.insert(id, (t, Shown::Edit(*shown)));
                return;
            }
            Err(Stop::Stalled(message)) => match self.try_later(&t, &message) {
                Some(at) => {
                    self.later.push((at, t));
                    return;
                }
                None => Err(Stop::Failed(match self.tries.get(&id) {
                    Some(n) => format!("{message} (tried again {n} times)"),
                    None => message,
                })),
            },
            r => r,
        };
        self.finished(t, result).await;
    }

    /// When a stalled transfer starts again; `None` when it doesn't. Only on SFTP: elsewhere a new copy may need a new
    /// sign-in, which nobody asked for. Edits and writes in place are never repeated by themselves.
    fn try_later(&mut self, t: &TransferRequest, message: &str) -> Option<tokio::time::Instant> {
        let control = self.ctx.control;
        let id = t.id();
        if t.alone()
            || self.ended.get()
            || control.stopped(id)
            || !self.ctx.fs.caps().concurrent_ops
        {
            return None;
        }
        let n = self.tries.entry(id).or_insert(0);
        if *n == RETRIES {
            return None;
        }
        let wait = Duration::from_millis(control.retry_ms.load(Ordering::Relaxed) * 3u64.pow(*n));
        *n += 1;
        (self.ctx.notify)(Event::TransferRetry {
            id: t.folder().unwrap_or(id),
            name: t.name(),
            message: message.to_owned(),
            attempt: *n,
            of: RETRIES,
            wait,
        });
        Some(tokio::time::Instant::now() + wait)
    }

    /// Whether a top-level request names a folder (`Ok(true)`), a file (`Ok(false)`), or a link to a folder (refused:
    /// folder copies never follow links).
    async fn folder_root(&self, t: &TransferRequest) -> Result<bool, String> {
        match t {
            // Edit transfers are single files and check what they name themselves.
            TransferRequest::EditDownload { .. } | TransferRequest::EditUpload { .. } => Ok(false),
            TransferRequest::Download { remote, .. } => {
                let Ok(m) = self.ctx.fs.lstat(remote).await else {
                    return Ok(false); // the file transfer reports the error
                };
                if m.is_symlink() {
                    let follows_to_dir = self.ctx.fs.stat(remote).await.is_ok_and(|m| m.is_dir());
                    return if follows_to_dir {
                        Err(format!(
                            "{remote} is a link to a folder; links are not followed when copying folders (open it and copy what is inside)"
                        ))
                    } else {
                        Ok(false)
                    };
                }
                Ok(m.is_dir())
            }
            TransferRequest::Relay { from, path, .. } => {
                crate::relay::takes(self.ctx.fs)?;
                let m = from.look(path, false).await?;
                if m.is_symlink() && from.look(path, true).await.is_ok_and(|m| m.is_dir()) {
                    return Err(format!(
                        "{path} is a link to a folder; links are not followed when copying folders (open it and copy what is inside)"
                    ));
                }
                Ok(m.is_dir())
            }
            TransferRequest::Upload { local, .. } => {
                let Ok(m) = tokio::fs::symlink_metadata(local).await else {
                    return Ok(false);
                };
                if m.file_type().is_symlink() {
                    return if tokio::fs::metadata(local).await.is_ok_and(|m| m.is_dir()) {
                        Err(format!(
                            "{} is a link to a folder; links are not followed when copying folders (open it and copy what is inside)",
                            local.display()
                        ))
                    } else {
                        Ok(false)
                    };
                }
                Ok(m.is_dir())
            }
        }
    }

    async fn start_tree(&mut self, t: TransferRequest) {
        let ctx = self.ctx;
        let id = t.id();
        let name = t.name();
        let upload = matches!(
            t,
            TransferRequest::Upload { .. } | TransferRequest::Relay { .. }
        );
        let lender = match &t {
            TransferRequest::Relay { from, .. } => Some(from.clone()),
            _ => None,
        };
        let root: Result<(DirPair, bool), String> = match &t {
            TransferRequest::Download {
                remote,
                local_dir,
                existing,
                ..
            } => {
                async {
                    let canon = ctx
                        .fs
                        .canonicalize(remote)
                        .await
                        .map_err(|e| format!("{remote}: {e}"))?;
                    let local_n = local_name(&name).ok_or_else(|| {
                        format!("“{name}” can't be a folder name on this computer")
                    })?;
                    let (local, created) = match existing {
                        ExistingFolder::Merge => {
                            let local = local_dir.join(&local_n);
                            let created = ensure_local_dir(&local).await?;
                            (local, created)
                        }
                        ExistingFolder::KeepBoth => {
                            (fresh_local_dir(local_dir, &local_n).await?, true)
                        }
                    };
                    Ok((
                        DirPair {
                            remote: canon,
                            local,
                            depth: 0,
                            fresh: created,
                            there: String::new(),
                        },
                        created,
                    ))
                }
                .await
            }
            TransferRequest::Upload {
                local,
                remote_dir,
                fresh,
                ..
            } => {
                async {
                    let (remote, created) = if fresh.is_some() {
                        (fresh_remote_dir(ctx.fs, remote_dir, &name).await?, true)
                    } else {
                        let remote = join_remote(remote_dir, &name)
                            .ok_or_else(|| format!("“{name}” isn't a valid name on the server"))?;
                        let created = ensure_remote_dir(ctx.fs, &remote).await?;
                        (remote, created)
                    };
                    Ok((
                        DirPair {
                            remote,
                            local: local.clone(),
                            depth: 0,
                            fresh: created,
                            there: String::new(),
                        },
                        created,
                    ))
                }
                .await
            }
            TransferRequest::Relay {
                from,
                path,
                remote_dir,
                ..
            } => {
                async {
                    let there = from.real(path).await?;
                    let remote = join_remote(remote_dir, &name)
                        .ok_or_else(|| format!("“{name}” isn't a valid name on the server"))?;
                    let created = ensure_remote_dir(ctx.fs, &remote).await?;
                    // Two connections can lead to one server: a folder copied into itself would never end.
                    let real = (ctx.fs.canonicalize(&remote).await)
                        .map_err(|e| format!("{remote}: {e}"))?;
                    let inside = real == there
                        || (real.strip_prefix(there.trim_end_matches('/')))
                            .is_some_and(|r| r.starts_with('/'));
                    let itself = match inside {
                        true => crate::relay::same_server(ctx.fs, from, &real).await,
                        false => Ok(false),
                    };
                    if itself != Ok(false) {
                        if created {
                            remove_remote_dir(ctx.fs, &remote).await;
                        }
                        itself?;
                        return Err(format!(
                            "{real} is in the folder that is copied; choose another folder"
                        ));
                    }
                    Ok((
                        DirPair {
                            remote,
                            local: PathBuf::new(),
                            depth: 0,
                            fresh: created,
                            there,
                        },
                        created,
                    ))
                }
                .await
            }
            TransferRequest::EditDownload { .. } | TransferRequest::EditUpload { .. } => {
                Err("an edit transfer is never a folder".into())
            }
        };
        let (pair, _created) = match root {
            Ok(r) => r,
            Err(message) => {
                self.finished(t, Err(Stop::Failed(message))).await;
                return;
            }
        };
        let at = if upload {
            pair.remote.clone()
        } else {
            pair.local.display().to_string()
        };
        // The script reads the folder as one line, and nothing else than an absolute path is one folder for SFTP and
        // the shell.
        let batches = self.tar.on
            && lender.is_none()
            && self.ctx.control.tar.load(Ordering::Relaxed)
            && self.ctx.control.limiter().is_none()
            && t.mode() == Mode::Copy
            && pair.remote.starts_with('/')
            && !pair.remote.contains(char::is_control);
        let tree = Tree {
            root: batches.then(|| pair.remote.clone()),
            gather: Gather::default(),
            singles: VecDeque::new(),
            name,
            upload,
            lender,
            mode: t.mode(),
            at,
            cursor: None,
            pending: vec![pair],
            visited: Vec::new(),
            walked: 0,
            walk_done: false,
            seen: 0,
            summary: FolderSummary {
                folders: 1,
                ..FolderSummary::default()
            },
            big: Vec::new(),
        };
        self.trees.insert(id, tree);
        self.walking = Some(id);
    }

    /// The walking folder's next file transfer, expanding folders as needed. Small files are gathered on the way.
    async fn walk_next(&mut self) -> Walked {
        let ctx = self.ctx;
        let Some(tid) = self.walking else {
            return Walked::End;
        };
        loop {
            let ended = self.ended.get();
            let Some(tree) = self.trees.get_mut(&tid) else {
                self.walking = None;
                return Walked::End;
            };
            if ended || ctx.control.stopped(tid) {
                if ended {
                    tree.summary.stopped = Some("the SSH connection ended".into());
                } else {
                    tree.summary.cancelled = true;
                }
                tree.stop_walk();
                self.walking = None;
                self.maybe_finish_tree(tid).await;
                return Walked::End;
            }
            if let Some(mut t) = tree.singles.pop_front() {
                t.set_id(ctx.control.register_child(tid));
                tree.seen += 1;
                return Walked::File(Box::new(t));
            }
            if ctx.control.paused() && tree.root.is_some() {
                // Gathering takes many steps.
                return Walked::Batch;
            }
            if tree.gather.full() {
                self.ready.push_back(gathered(ctx.control, tid, tree));
                return Walked::Batch;
            }
            if let Some((pair, items)) = tree.cursor.as_mut() {
                let Some(item) = items.pop_front() else {
                    tree.cursor = None;
                    continue;
                };
                let pair = pair.clone();
                match item {
                    Item::File(name, listed) => {
                        let (mode, upload) = (tree.mode, tree.upload);
                        let mut t = if let Some(from) = &tree.lender {
                            let Some(path) = join_remote(&pair.there, &name) else {
                                tree.summary.names_skipped += 1;
                                continue;
                            };
                            TransferRequest::Relay {
                                id: 0,
                                from: from.clone(),
                                path,
                                remote_dir: pair.remote,
                                answer: None,
                                folder: Some(tid),
                            }
                        } else if upload {
                            TransferRequest::Upload {
                                // Set once it is handed out.
                                id: 0,
                                local: pair.local.join(&name),
                                remote_dir: pair.remote,
                                answer: None,
                                mode,
                                folder: Some(tid),
                                direct: false,
                                fresh: None,
                            }
                        } else {
                            match join_remote(&pair.remote, &name) {
                                Some(remote) => TransferRequest::Download {
                                    id: 0,
                                    remote,
                                    local_dir: pair.local,
                                    answer: None,
                                    mode,
                                    folder: Some(tid),
                                    existing: ExistingFolder::Merge,
                                },
                                None => {
                                    tree.summary.names_skipped += 1;
                                    continue;
                                }
                            }
                        };
                        if let Some(root) = tree.root.as_deref().filter(|_| self.tar.on)
                            && let Some(m) = small(&t, root, listed, pair.fresh).await
                        {
                            #[cfg(test)]
                            let m = batch::Member {
                                mode: m.mode.filter(|_| !ctx.options.fail.no_modes),
                                ..m
                            };
                            if !tree.gather.ends.touch(&m.t.ends()) {
                                tree.gather.push(m);
                                continue;
                            }
                            // A disk may take the two names for one: the first goes first.
                            if let Some((_, items)) = tree.cursor.as_mut() {
                                items.push_front(Item::File(name, listed));
                            }
                            if tree.gather.files.len() < batch::MIN_FILES {
                                tree.singles = alone(tree);
                                continue;
                            }
                            self.ready.push_back(gathered(ctx.control, tid, tree));
                            return Walked::Batch;
                        }
                        t.set_id(ctx.control.register_child(tid));
                        tree.seen += 1;
                        return Walked::File(Box::new(t));
                    }
                    Item::Dir(name) => {
                        if pair.depth + 1 > MAX_FOLDER_DEPTH {
                            tree.summary.stopped = Some(format!(
                                "folders nested deeper than {MAX_FOLDER_DEPTH} levels were not copied"
                            ));
                            continue;
                        }
                        let made = if tree.upload {
                            match join_remote(&pair.remote, &name) {
                                Some(remote) => {
                                    #[cfg(test)]
                                    if let Some(made) = ctx.control.before_mkdir.get() {
                                        made(&remote);
                                    }
                                    ensure_remote_dir(ctx.fs, &remote)
                                        .await
                                        .map(|made| DirPair {
                                            remote,
                                            local: pair.local.join(&name),
                                            depth: pair.depth + 1,
                                            fresh: pair.fresh && made,
                                            there: match tree.lender {
                                                Some(_) => join_remote(&pair.there, &name)
                                                    .unwrap_or_default(),
                                                None => String::new(),
                                            },
                                        })
                                }
                                None => Err(format!("“{name}” isn't a valid name on the server")),
                            }
                        } else {
                            match (join_remote(&pair.remote, &name), local_name(&name)) {
                                (Some(remote), Some(local)) => {
                                    let local = pair.local.join(local);
                                    ensure_local_dir(&local).await.map(|made| DirPair {
                                        remote,
                                        local,
                                        depth: pair.depth + 1,
                                        fresh: pair.fresh && made,
                                        there: String::new(),
                                    })
                                }
                                _ => {
                                    Err(format!("“{name}” can't be a folder name on this computer"))
                                }
                            }
                        };
                        match made {
                            Ok(child) => {
                                tree.summary.folders += 1;
                                tree.pending.push(child);
                            }
                            Err(e) => tree.error(e),
                        }
                        continue;
                    }
                }
            }
            let Some(dir) = tree.pending.pop() else {
                if tree.gather.files.len() >= batch::MIN_FILES {
                    self.ready.push_back(gathered(ctx.control, tid, tree));
                    return Walked::Batch;
                }
                tree.singles = alone(tree);
                if !tree.singles.is_empty() {
                    continue;
                }
                tree.walk_done = true;
                self.walking = None;
                self.maybe_finish_tree(tid).await;
                return Walked::End;
            };
            let listed = if let Some(from) = &tree.lender {
                from.list(&dir.there).await
            } else if tree.upload {
                list_local_dir(&dir.local).await
            } else {
                list_remote_dir(ctx.fs, &dir.remote).await
            };
            match listed {
                Ok(listing) => {
                    tree.summary.links_skipped += listing.links;
                    tree.summary.special_skipped += listing.special;
                    tree.summary.names_skipped += listing.bad_names;
                    tree.walked += listing.links + listing.special + listing.bad_names;
                    tree.summary.dots_unlisted |= listing.dots;
                    for name in listing.staging {
                        tree.note(format!(
                            "{}/{name}: a temporary folder of an upload that broke off; not copied, it can be deleted",
                            dir.remote
                        ));
                    }
                    if listing.cut {
                        tree.summary.stopped = Some(format!(
                            "{} has more entries than MyXterm reads; the rest was not copied",
                            dir.remote
                        ));
                    }
                    let mut items = VecDeque::with_capacity(listing.items.len());
                    for item in listing.items {
                        tree.walked += 1;
                        if tree.walked > MAX_FOLDER_ENTRIES {
                            tree.summary.stopped = Some(format!(
                                "more than {MAX_FOLDER_ENTRIES} items; the rest was not copied"
                            ));
                            break;
                        }
                        items.push_back(item);
                    }
                    let over = tree.walked > MAX_FOLDER_ENTRIES;
                    tree.visited.push(dir.clone());
                    tree.cursor = Some((dir, items));
                    if over {
                        tree.pending.clear();
                    }
                }
                Err(e) => tree.error(e),
            }
        }
    }

    /// A transfer ended: report it (top level) or count it into its folder.
    async fn finished(&mut self, t: TransferRequest, result: Result<Done, Stop>) {
        let folder = t.folder();
        self.count(t, result).await;
        if let Some(parent) = folder {
            self.counted(parent).await;
        }
    }

    /// Files of folder transfer `parent` were counted: says how far it is, or that it is over.
    async fn counted(&mut self, parent: u64) {
        if let Some(tree) = self.trees.get(&parent) {
            let s = &tree.summary;
            (self.ctx.notify)(Event::FolderProgress {
                id: parent,
                name: tree.name.clone(),
                files_done: s.files + s.skipped + s.failed + s.unknown,
                files_seen: tree.seen,
                bytes_done: s.bytes,
            });
        }
        self.maybe_finish_tree(parent).await;
    }

    /// [`Loop::finished`] without telling how far its folder is.
    async fn count(&mut self, t: TransferRequest, result: Result<Done, Stop>) {
        let ctx = self.ctx;
        let (id, name) = (t.id(), t.name());
        self.tries.remove(&id);
        ctx.control.set_asked(id, false);
        let notify = ctx.notify;
        let Some(parent) = t.folder() else {
            ctx.control.finish(id);
            notify(match result {
                Ok(Done {
                    at,
                    verified,
                    edit: Some(baseline),
                    ..
                }) if matches!(t, TransferRequest::EditDownload { .. }) => Event::EditDownloaded {
                    id,
                    name,
                    local: at,
                    baseline,
                    verified,
                },
                Ok(Done {
                    verified,
                    commit,
                    edit: Some(baseline),
                    ..
                }) => Event::EditUploaded {
                    id,
                    name,
                    baseline,
                    verified,
                    commit,
                },
                Ok(done) => {
                    let source = if t.mode() == Mode::Move {
                        settle_source(ctx.fs, &t, &done).await
                    } else {
                        SourceAfter::Kept
                    };
                    Event::TransferDone {
                        id,
                        name,
                        local_or_remote: done.at,
                        bytes: done.bytes,
                        verified: done.verified,
                        commit: done.commit,
                        source,
                        continued: done.continued,
                        changed: done.changed,
                    }
                }
                Err(Stop::Cancelled) => Event::TransferCancelled { id, name },
                Err(Stop::Skipped(reason)) => Event::TransferSkipped { id, name, reason },
                Err(
                    Stop::Failed(message)
                    | Stop::Stalled(message)
                    | Stop::Cut(message)
                    | Stop::StartOver(message)
                    | Stop::Changed(message)
                    | Stop::FailedKeep(message),
                ) => Event::TransferFailed { id, name, message },
                Err(Stop::Unknown { target, message }) => Event::TransferUnknown {
                    id,
                    name,
                    target,
                    message,
                },
                Err(Stop::NeedsDirect { target, reason }) => Event::NeedsDirectWrite {
                    id,
                    name,
                    target,
                    reason,
                },
                Err(Stop::Park(_) | Stop::Ask(_)) => {
                    unreachable!("parked transfers are not finished")
                }
            });
            return;
        };
        let moved = match &result {
            Ok(done) if t.mode() == Mode::Move => Some(settle_source(ctx.fs, &t, done).await),
            _ => None,
        };
        ctx.control.finish(id);
        let Some(tree) = self.trees.get_mut(&parent) else {
            return;
        };
        match result {
            Ok(done) => {
                tree.summary.files += 1;
                tree.summary.bytes += done.bytes;
                match moved {
                    Some(SourceAfter::Removed) => bump_moved(&mut tree.summary, true),
                    Some(SourceAfter::KeptBecause(why)) => {
                        bump_moved(&mut tree.summary, false);
                        tree.note(format!("{name}: copied, source kept: {why}"));
                    }
                    _ => {}
                }
                if done.changed {
                    tree.changed(&t, done.bytes);
                } else if done.bytes > batch::MAX_FILE && tree.mode == Mode::Copy {
                    tree.big.push((t, done.source));
                }
            }
            Err(stop) => {
                // A move leaves the source of every file that didn't arrive where it is.
                if tree.mode == Mode::Move {
                    bump_moved(&mut tree.summary, false);
                }
                match stop {
                    Stop::Cancelled => tree.summary.cancelled = true,
                    Stop::Skipped(_) => tree.summary.skipped += 1,
                    Stop::Failed(m)
                    | Stop::Stalled(m)
                    | Stop::Cut(m)
                    | Stop::StartOver(m)
                    | Stop::Changed(m)
                    | Stop::FailedKeep(m) => tree.error(format!("{name}: {m}")),
                    Stop::Unknown { message: m, .. } => {
                        tree.summary.unknown += 1;
                        tree.note(format!("{name}: {m}"));
                    }
                    Stop::NeedsDirect { reason, .. } => tree.error(format!(
                        "{name}: {reason}; nothing was written (in-place writes are chosen per file)"
                    )),

                    Stop::Park(_) | Stop::Ask(_) => {
                        unreachable!("parked transfers are not finished")
                    }
                }
            }
        }
    }

    /// Reports a folder transfer once its walk is over and none of its files waits or runs.
    async fn maybe_finish_tree(&mut self, tid: u64) {
        let control = self.ctx.control;
        let Some(tree) = self.trees.get(&tid) else {
            return;
        };
        if !tree.walk_done || self.walking == Some(tid) {
            return;
        }
        let busy = self
            .parked
            .keys()
            .any(|k| control.parent_of(*k) == Some(tid))
            || (self.rerun.iter())
                .chain(&self.running)
                .chain(self.later.iter().map(|(_, t)| t))
                .any(|t| t.folder() == Some(tid))
            || self.batch.as_ref().is_some_and(|b| b.tree == tid)
            || self.ready.iter().any(|b| b.tree == tid);
        if busy {
            return;
        }
        let Some(mut tree) = self.trees.remove(&tid) else {
            return;
        };
        if tree.mode == Mode::Move && !tree.summary.cancelled {
            // Deepest first; a folder that still holds anything (failed, skipped, links, new files) stays.
            let visited = std::mem::take(&mut tree.visited);
            for dir in visited.iter().rev() {
                let removed = if tree.upload {
                    remove_local_dir(&dir.local).await
                } else {
                    remove_remote_dir(self.ctx.fs, &dir.remote).await
                };
                bump_moved(&mut tree.summary, removed);
            }
        }
        // Not while anything else waits for an answer that won't come: the copies are complete either way.
        if !tree.summary.cancelled && !self.ended.get() && !control.stopped(tid) {
            let big = std::mem::take(&mut tree.big);
            let looks = big
                .iter()
                .map(|(t, copied)| source_now(self.ctx.fs, t, *copied));
            let wide = if self.ctx.fs.caps().concurrent_ops {
                batch::WIDE
            } else {
                1
            };
            let now = tokio::select! {
                now = batch::each(wide, looks) => now,
                () = until_stopped(control, tid) => Vec::new(),
                () = tokio::time::sleep(LAST_LOOK) => Vec::new(),
            };
            for ((t, _), size) in big.iter().zip(now) {
                if let Some(size) = size {
                    tree.changed(t, size);
                }
            }
        }
        control.finish(tid);
        (self.ctx.notify)(Event::FolderDone {
            id: tid,
            name: tree.name,
            upload: tree.upload,
            at: tree.at,
            summary: tree.summary,
        });
    }

    /// The handle or the connection is gone: nobody can answer the questions still waiting.
    async fn abandon(&mut self) {
        let parked: Vec<TransferRequest> = self.parked.drain().map(|(_, (t, _))| t).collect();
        for t in parked {
            self.finished(
                t,
                Err(Stop::Failed(
                    "the connection ended before the question was answered; nothing was written"
                        .into(),
                )),
            )
            .await;
        }
        let rest: Vec<TransferRequest> = (self.rerun.drain(..))
            .chain(self.later.drain(..).map(|(_, t)| t))
            .chain(self.backlog.drain(..))
            .collect();
        for t in rest {
            self.finished(t, Err(Stop::Failed("the connection ended".into())))
                .await;
        }
        self.drop_batches(|_| true, || Stop::Failed("the connection ended".into()))
            .await;
        self.walking = None;
        let ids: Vec<u64> = self.trees.keys().copied().collect();
        for id in ids {
            if let Some(tree) = self.trees.get_mut(&id) {
                tree.stop_walk();
                if tree.summary.stopped.is_none() && !tree.summary.cancelled {
                    tree.summary.stopped = Some("the connection ended".into());
                }
            }
            self.maybe_finish_tree(id).await;
        }
    }
}

/// What was gathered, as transfers of folder `tid` that go together.
fn gathered(control: &Control, tid: u64, tree: &mut Tree) -> batch::Batch {
    let mut gather = std::mem::take(&mut tree.gather);
    for m in &mut gather.files {
        m.t.set_id(control.register_child(tid));
        tree.seen += 1;
    }
    batch::Batch {
        tree: tid,
        upload: tree.upload,
        root: tree.root.clone().unwrap_or_default(),
        members: gather.files,
        ends: gather.ends,
    }
}

/// Too few to go together.
fn alone(tree: &mut Tree) -> VecDeque<TransferRequest> {
    let files = std::mem::take(&mut tree.gather).files;
    files.into_iter().map(|m| m.t).collect()
}

/// `t` as a file of a batch: small, with a time, a path that is safe as a line of a list, and a target that needs no
/// question. `fresh`: its target folder was made by this transfer.
async fn small(
    t: &TransferRequest,
    root: &str,
    listed: Option<Listed>,
    fresh: bool,
) -> Option<batch::Member> {
    let (rel, facts) = match t {
        TransferRequest::Download {
            remote, local_dir, ..
        } => {
            let facts = listed?;
            let rel = remote.strip_prefix(root.trim_end_matches('/'))?;
            let rel = rel.strip_prefix('/')?.to_owned();
            if facts.size > batch::MAX_FILE || !batch::plain(&rel) {
                return None;
            }
            // "Couldn't look" isn't "free".
            let target = local_dir.join(local_name(&t.name())?);
            let there = tokio::fs::symlink_metadata(target).await;
            if !there.is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
                return None;
            }
            (rel, facts)
        }
        TransferRequest::Upload { local, .. } if fresh => {
            let m = tokio::fs::symlink_metadata(local).await.ok()?;
            if !m.file_type().is_file() {
                return None;
            }
            #[cfg(unix)]
            let mode = Some(std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o777);
            #[cfg(not(unix))]
            let mode = None;
            let facts = Listed {
                size: m.len(),
                mtime: mtime_secs(&m),
                mode,
            };
            (String::new(), facts)
        }
        _ => return None,
    };
    (facts.size <= batch::MAX_FILE).then_some(batch::Member {
        t: t.clone(),
        rel,
        size: facts.size,
        mtime: facts.mtime?,
        mode: facts.mode,
    })
}

fn bump_moved(s: &mut FolderSummary, removed: bool) {
    let (r, l) = s.moved.unwrap_or((0, 0));
    s.moved = Some(if removed { (r + 1, l) } else { (r, l + 1) });
}

/// A folder, created if missing. `Ok(true)` = created, `Ok(false)` = it was already there (merged into). A file or a
/// link with that name is refused: nothing is written through a link.
/// Creates a new folder `name` in `dir`, or `name (1)`, `name (2)` … when that name is taken by anything (a folder,
/// a file, a link). Each try is one `create_dir`, which fails rather than reuse an existing entry, so the folder
/// returned is always one this call created (never merged into, never reached through a link).
async fn fresh_local_dir(dir: &Path, name: &str) -> Result<PathBuf, String> {
    for i in 0..10_000u32 {
        let candidate = if i == 0 {
            dir.join(name)
        } else {
            // A folder has no extension: `logs.d (1)`, not `logs (1).d`.
            dir.join(format!("{name} ({i})"))
        };
        match tokio::fs::create_dir(&candidate).await {
            Ok(()) => return Ok(candidate),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("couldn't create {}: {e}", candidate.display())),
        }
    }
    Err(format!(
        "no free folder name for {name} in {}",
        dir.display()
    ))
}

async fn ensure_local_dir(path: &Path) -> Result<bool, String> {
    match tokio::fs::create_dir(path).await {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            match tokio::fs::symlink_metadata(path).await {
                Ok(m) if m.file_type().is_dir() => Ok(false),
                Ok(m) if m.file_type().is_symlink() => Err(format!(
                    "{} is a link; nothing was copied into it",
                    path.display()
                )),
                Ok(_) => Err(format!(
                    "a file named {} is in the way; that folder was not copied",
                    path.display()
                )),
                Err(e) => Err(format!("{}: {e}", path.display())),
            }
        }
        Err(e) => Err(format!("couldn't create {}: {e}", path.display())),
    }
}

/// Remote counterpart of [`ensure_local_dir`].
async fn ensure_remote_dir<F: RemoteFs>(fs: &F, path: &str) -> Result<bool, String> {
    if let Ok(m) = fs.lstat(path).await {
        return if m.is_symlink() {
            Err(format!("{path} is a link; nothing was copied into it"))
        } else if m.is_dir() {
            Ok(false)
        } else {
            Err(format!(
                "a file named {path} is in the way; that folder was not copied"
            ))
        };
    }
    match fs.mkdir(path).await {
        Ok(()) => Ok(true),
        Err(e) => match fs.lstat(path).await {
            // Created by someone else in the meantime: merge, unless it isn't a real folder.
            Ok(m) if m.is_dir() && !m.is_symlink() => Ok(false),
            _ => Err(format!("couldn't create {path}: {e}")),
        },
    }
}

/// Remote counterpart of [`fresh_local_dir`]: `name`, or `name (1)` … when anything has that name.
async fn fresh_remote_dir<F: RemoteFs>(fs: &F, dir: &str, name: &str) -> Result<String, String> {
    for i in 0..1000u32 {
        let candidate = match i {
            0 => name.to_string(),
            i => format!("{name} ({i})"),
        };
        let path = join_remote(dir, &candidate)
            .ok_or_else(|| format!("“{name}” isn't a valid name on the server"))?;
        if fs.lstat(&path).await.is_ok() {
            continue;
        }
        match fs.mkdir(&path).await {
            Ok(()) => return Ok(path),
            // Made by somebody else in the meantime: the next name.
            Err(_) if fs.lstat(&path).await.is_ok() => continue,
            Err(e) => return Err(format!("couldn't create {path}: {e}")),
        }
    }
    Err(format!("no free folder name for {name} in {dir}"))
}

/// Before an upload into a private folder ([`Fresh::private_folder`]): makes it, or checks that the one there is a real
/// folder that nobody else gets into (another upload of this program made it).
async fn private_folder<F: RemoteFs>(fs: &F, t: &TransferRequest) -> Result<(), String> {
    let TransferRequest::Upload {
        remote_dir,
        fresh: Some(Fresh {
            private_folder: true,
            ..
        }),
        ..
    } = t
    else {
        return Ok(());
    };
    if fs.lstat(remote_dir).await.is_err() {
        fs.mkdir(remote_dir)
            .await
            .map_err(|e| format!("couldn't create {remote_dir}: {e}"))?;
        fs.set_mode(remote_dir, 0o700)
            .await
            .map_err(|e| format!("couldn't make {remote_dir} private: {e}"))?;
    }
    let m = fs
        .lstat(remote_dir)
        .await
        .map_err(|e| format!("{remote_dir}: {e}"))?;
    if !m.is_dir() || m.is_symlink() {
        return Err(format!("{remote_dir} isn't a folder; nothing was written"));
    }
    if m.permissions.is_none_or(|p| p & 0o077 != 0) {
        return Err(format!(
            "{remote_dir} isn't private to this account; nothing was written"
        ));
    }
    Ok(())
}

#[derive(Debug)]
pub(crate) struct Listing {
    items: Vec<Item>,
    links: u64,
    special: u64,
    bad_names: u64,
    /// The server may have left out names that start with a dot.
    dots: bool,
    /// The folder has more entries than the listing read.
    cut: bool,
    /// Temporary folders that batches left behind.
    staging: Vec<String>,
}

impl Listing {
    /// Its files and folders: name, whether it is a folder, size and time of change.
    pub(crate) fn entries(self) -> impl Iterator<Item = (String, bool, u64, Option<u32>)> {
        self.items.into_iter().map(|i| match i {
            Item::Dir(name) => (name, true, 0, None),
            Item::File(name, about) => {
                let (size, mtime) = about.map_or((0, None), |a| (a.size, a.mtime));
                (name, false, size, mtime)
            }
        })
    }
}

/// One remote folder's entries, after checking it is still the real folder the walk built the path for (not a link
/// swapped in: the walk only builds canonical paths, so a canonical path that differs means a link).
pub(crate) async fn list_remote_dir<F: RemoteFs>(fs: &F, path: &str) -> Result<Listing, String> {
    let m = fs.lstat(path).await.map_err(|e| format!("{path}: {e}"))?;
    let canon = fs
        .canonicalize(path)
        .await
        .map_err(|e| format!("{path}: {e}"))?;
    if !m.is_dir() || m.is_symlink() || canon != path {
        return Err(format!(
            "{path} is no longer the folder it was (a link?); not followed"
        ));
    }
    let mut out = Listing {
        items: Vec::new(),
        links: 0,
        special: 0,
        bad_names: 0,
        dots: false,
        cut: false,
        staging: Vec::new(),
    };
    let listed = fs.list(path).await.map_err(|e| format!("{path}: {e}"))?;
    out.bad_names = listed.not_shown.entries;
    out.cut = listed.not_shown.more;
    out.dots = listed.not_shown.dots;
    for e in listed.entries {
        let name = e.name;
        if name == "." || name == ".." {
            continue;
        }
        if name.contains('/') || name.contains('\0') || name.is_empty() {
            out.bad_names += 1;
            continue;
        }
        let m = e.meta;
        if m.is_symlink() {
            out.links += 1;
        } else if m.is_dir() && crate::is_staging_name(&name) {
            out.staging.push(name);
        } else if m.is_dir() {
            out.items.push(Item::Dir(name));
        } else if m.is_regular() {
            let listed = m.size.map(|size| Listed {
                size,
                mtime: m.mtime,
                mode: m.permissions,
            });
            out.items.push(Item::File(name, listed));
        } else {
            out.special += 1;
        }
    }
    // Files first, then folders, each by name: a stable, predictable order.
    sort_items(&mut out.items);
    Ok(out)
}

/// One local folder's entries (no link is followed: `file_type` of a directory entry is the link's own type).
async fn list_local_dir(path: &Path) -> Result<Listing, String> {
    let m = tokio::fs::symlink_metadata(path)
        .await
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if !m.file_type().is_dir() {
        return Err(format!(
            "{} is no longer the folder it was (a link?); not followed",
            path.display()
        ));
    }
    let mut rd = tokio::fs::read_dir(path)
        .await
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = Listing {
        items: Vec::new(),
        links: 0,
        special: 0,
        bad_names: 0,
        dots: false,
        cut: false,
        staging: Vec::new(),
    };
    loop {
        let e = match rd.next_entry().await {
            Ok(Some(e)) => e,
            Ok(None) => break,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let Ok(name) = e.file_name().into_string() else {
            out.bad_names += 1; // not UTF-8: can't be named on the server without guessing
            continue;
        };
        if join_remote("/", &name).is_none() {
            out.bad_names += 1;
            continue;
        }
        match e.file_type().await {
            Ok(ft) if ft.is_symlink() => out.links += 1,
            Ok(ft) if ft.is_dir() => out.items.push(Item::Dir(name)),
            Ok(ft) if ft.is_file() => out.items.push(Item::File(name, None)),
            Ok(_) => out.special += 1,
            Err(_) => out.bad_names += 1,
        }
    }
    sort_items(&mut out.items);
    Ok(out)
}

fn sort_items(items: &mut [Item]) {
    items.sort_by(|a, b| match (a, b) {
        (Item::File(x, _), Item::File(y, _)) | (Item::Dir(x), Item::Dir(y)) => x.cmp(y),
        (Item::File(..), Item::Dir(_)) => std::cmp::Ordering::Less,
        (Item::Dir(_), Item::File(..)) => std::cmp::Ordering::Greater,
    });
}

/// A move's last step for one file. Where the target can only be looked at after the commit, a look that didn't find
/// this upload keeps the source: it may be the only copy.
async fn settle_source<F: RemoteFs>(fs: &F, t: &TransferRequest, done: &Done) -> SourceAfter {
    match &done.verified {
        Verified::NotVerified { reason } if fs.caps().staged_upload => {
            SourceAfter::KeptBecause(reason.clone())
        }
        _ => remove_source(fs, t, done.source).await,
    }
}

/// A move's last step for one file: remove the source, but only while it is still the regular file that was copied
/// (same size and modification time). Anything else keeps it and says why.
async fn remove_source<F: RemoteFs>(fs: &F, t: &TransferRequest, copied: Seen) -> SourceAfter {
    match t {
        TransferRequest::Download { remote, .. } => match fs.lstat(remote).await {
            Ok(m) if m.is_symlink() => SourceAfter::KeptBecause(
                "it is a link; only the file it points to was copied".into(),
            ),
            Ok(m) if m.is_regular() && m.seen() == copied => {
                match fs.remove_exact(remote, m.version.as_deref()).await {
                    Ok(()) => SourceAfter::Removed,
                    Err(e) => SourceAfter::KeptBecause(format!("couldn't remove it: {e}")),
                }
            }
            Ok(_) => SourceAfter::KeptBecause("it changed after it was copied".into()),
            Err(e) => SourceAfter::KeptBecause(format!("couldn't check it: {e}")),
        },
        TransferRequest::Upload { local, .. } => match tokio::fs::symlink_metadata(local).await {
            Ok(m) if m.file_type().is_symlink() => SourceAfter::KeptBecause(
                "it is a link; only the file it points to was copied".into(),
            ),
            Ok(m) if m.file_type().is_file() && Seen::new(m.len(), mtime_secs(&m)) == copied => {
                match tokio::fs::remove_file(local).await {
                    Ok(()) => SourceAfter::Removed,
                    Err(e) => SourceAfter::KeptBecause(format!("couldn't remove it: {e}")),
                }
            }
            Ok(_) => SourceAfter::KeptBecause("it changed after it was copied".into()),
            Err(e) => SourceAfter::KeptBecause(format!("couldn't check it: {e}")),
        },
        // Edit transfers are copies, and so is what comes from another server.
        TransferRequest::Relay { .. }
        | TransferRequest::EditDownload { .. }
        | TransferRequest::EditUpload { .. } => SourceAfter::Kept,
    }
}

/// How long the last look at the big files of a folder may take. Other transfers wait for it.
const LAST_LOOK: Duration = Duration::from_secs(10);

/// The size of the source of `t` if it is another file than the one that was `copied`. One that is gone, or can't be
/// looked at, says nothing about the copy.
async fn source_now<F: RemoteFs>(fs: &F, t: &TransferRequest, copied: Seen) -> Option<u64> {
    let now = match t {
        TransferRequest::Download { remote, .. } => fs.lstat(remote).await.ok()?.seen(),
        TransferRequest::Upload { local, .. } => {
            let m = tokio::fs::symlink_metadata(local).await.ok()?;
            Seen::new(m.len(), mtime_secs(&m))
        }
        TransferRequest::Relay { from, path, .. } => from.look(path, false).await.ok()?.seen(),
        TransferRequest::EditDownload { .. } | TransferRequest::EditUpload { .. } => return None,
    };
    (now != copied).then_some(now.size)
}

/// Removes a source folder of a move if it is empty (and still a real folder). `true` when removed.
async fn remove_local_dir(path: &Path) -> bool {
    match tokio::fs::symlink_metadata(path).await {
        Ok(m) if m.file_type().is_dir() => tokio::fs::remove_dir(path).await.is_ok(),
        _ => false,
    }
}

pub(crate) async fn remove_remote_dir<F: RemoteFs>(fs: &F, path: &str) -> bool {
    match fs.lstat(path).await {
        Ok(m) if m.is_dir() && !m.is_symlink() => fs.rmdir(path).await.is_ok(),
        // The last file took it along.
        Err(e) if e.kind == ErrorKind::NotFound => fs.caps().implicit_folders,
        _ => false,
    }
}

/// Copies one file. Files of a folder report their progress under the folder's id, one of them at a time.
async fn copy<F: RemoteFs>(
    ctx: Ctx<'_, F>,
    t: TransferRequest,
) -> (TransferRequest, Result<Done, Stop>) {
    let copying = &ctx.control.copying;
    let key = t.folder().map(|f| (f, t.id()));
    if let (Some(key), Ok(mut c)) = (key, copying.lock()) {
        c.insert(key);
    }
    let result = copy_file(ctx, &t).await;
    if let (Some(key), Ok(mut c)) = (key, copying.lock()) {
        c.remove(&key);
    }
    (t, result)
}

async fn copy_file<F: RemoteFs>(ctx: Ctx<'_, F>, t: &TransferRequest) -> Result<Done, Stop> {
    let control = ctx.control;
    let id = t.id();
    let leads = move |parent| {
        (control.copying.lock()).is_ok_and(|c| c.range((parent, 0)..).next() == Some(&(parent, id)))
    };
    let name = t.name();
    let folder = t.folder();
    let notify = ctx.notify;
    let remap = move |e: Event| match (e, folder) {
        (
            Event::TransferProgress {
                name, done, total, ..
            },
            Some(parent),
        ) => {
            if leads(parent) {
                notify(Event::TransferProgress {
                    id: parent,
                    name,
                    done,
                    total,
                });
            }
        }
        (e, _) => notify(e),
    };
    let ctx = Ctx {
        notify: &remap,
        ..ctx
    };
    let strict = folder.is_some();
    match t {
        TransferRequest::Download {
            id,
            remote,
            local_dir,
            answer,
            mode,
            ..
        } => {
            let kind = match (strict, mode) {
                (true, _) => DownloadKind::InFolder,
                (false, Mode::Move) => DownloadKind::Moved,
                (false, Mode::Copy) => DownloadKind::File,
            };
            heap(|| download(&ctx, remote, local_dir, *id, &name, *answer, kind)).await
        }
        TransferRequest::Upload {
            id,
            local,
            remote_dir,
            answer,
            direct,
            fresh,
            ..
        } => {
            let kind = match (strict, *direct, fresh) {
                (true, ..) => UploadKind::InFolder,
                (false, true, _) => UploadKind::InPlace,
                (false, false, Some(f)) => UploadKind::New(f.mode),
                (false, false, None) => UploadKind::File,
            };
            let from = Origin::Here(local);
            heap(|| upload(&ctx, from, remote_dir, *id, &name, *answer, kind)).await
        }
        TransferRequest::Relay {
            id,
            from,
            path,
            remote_dir,
            answer,
            ..
        } => {
            let kind = match strict {
                true => UploadKind::InFolder,
                false => UploadKind::File,
            };
            let ctx = Ctx {
                relayed: true,
                ..ctx
            };
            let from = Origin::There(from, path);
            heap(|| upload(&ctx, from, remote_dir, *id, &name, *answer, kind)).await
        }
        TransferRequest::EditDownload {
            id,
            remote,
            local_file,
        } => edit::download_edit(&ctx, remote, local_file, *id, &name).await,
        TransferRequest::EditUpload {
            id,
            local,
            baseline,
            approvals,
        } => edit::upload_edit(&ctx, local, baseline, approvals, *id, &name).await,
    }
}
