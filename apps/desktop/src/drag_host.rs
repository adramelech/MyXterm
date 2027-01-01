//! What the Files panel and the Commander share to drag server files out of the window (SFTP-108): the gesture from its
//! start to the hand-over to the OS, and the OS drags that still ask for files. The rules are in `drag_out.rs`.

use crate::drag_out::{
    Answer, Binding, DragOutBackend, DragOutChip, DragOutSession, Gesture, Insides, MAX_SESSIONS,
    MAX_STAGED, OsDrag, OsEvent, OsItem, STAGED_FOR, Snapshot, StagedDrag, Staging, chip_label,
    fallback_text, near_edge, outside, plan, platform_backend, rejected_text, too_many,
};
use crate::file_conn::{ConnEvent, FileConn};
use crate::file_list::human_size;
use crate::files_panel::batch_fits;
use gpui::{Context, Entity, MouseButton, MouseUpEvent, Pixels, Point, Subscription, Window};
use myxterm_files::{FileEntry, NoInsides, join_remote, local_name};
use myxterm_l10n::tr;
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

/// After a drop, how long the OS has to ask for the dropped items before the drag session lets go of its objects.
pub(crate) const DRAG_GRACE: Duration = Duration::from_secs(60);

/// The notice after a drag was released outside the window and nothing was saved (M1): why, and the drag-start
/// snapshot that its "Download to…" downloads (`None` when the drag was refused).
pub(crate) struct DragNotice {
    pub text: String,
    pub snapshot: Option<Snapshot>,
}

/// Drags out of one view: the platform side, the current gesture (from its start until the next one), and the OS drags
/// still answering the OS.
pub(crate) struct Outgoing {
    pub backend: Rc<dyn DragOutBackend>,
    pub gesture: Option<Gesture>,
    pub sessions: Vec<DragOutSession>,
    next: u64,
}

impl Outgoing {
    pub(crate) fn new() -> Outgoing {
        Outgoing {
            backend: platform_backend(),
            gesture: None,
            sessions: Vec::new(),
            next: 0,
        }
    }

    /// The view closes: what its OS drags still download is stopped (the OS is answered "cancelled", so nothing may
    /// land there afterwards); the connection may live on elsewhere.
    pub(crate) fn stop(&mut self, cx: &mut gpui::App) {
        self.over(cx);
        for s in self.sessions.drain(..) {
            let ids = s.waiting_ids();
            if let Some(fc) = s.snapshot.binding.connection().filter(|_| !ids.is_empty()) {
                fc.update(cx, |c, _| ids.into_iter().for_each(|id| c.cancel(id)));
            }
        }
    }

    /// The gesture is over: files that were still on their way to be handed over aren't wanted any more.
    pub(crate) fn over(&mut self, cx: &mut gpui::App) -> Option<Gesture> {
        let mut g = self.gesture.take()?;
        if let Staging::Running { waits, .. } = &mut g.staging
            && let Some(fc) = (g.snapshot.as_ref()).and_then(|s| s.binding.connection())
        {
            let waits = std::mem::take(waits);
            fc.update(cx, |c, _| waits.into_iter().for_each(|id| c.cancel(id)));
        }
        Some(g)
    }
}

/// What a drag takes, as it is when it starts.
pub(crate) struct DragStart {
    pub fc: Entity<FileConn>,
    pub label: String,
    pub prod: bool,
    pub dir: String,
    pub entries: Vec<FileEntry>,
    /// The drag can only leave the window: what is in its folders is asked for at once, not when it leaves.
    pub leaves: bool,
}

/// A view that server files can be dragged out of.
pub(crate) trait DragsOut: Sized + 'static {
    fn outgoing(&mut self) -> &mut Outgoing;

    /// A row drag started: takes the snapshot (folder, planned entries, connection) everything later acts on, arms the
    /// OS backend while the starting mouse event is being dispatched (M3), and returns the chip.
    fn drag_starts(
        &mut self,
        start: DragStart,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> DragOutChip {
        let plan = plan(start.entries);
        let binding = Binding::new(&start.fc, cx);
        let refused = match &binding {
            None => Some(
                tr!(
                    ctx = "drag out",
                    "Files isn't connected; nothing can be saved."
                )
                .into(),
            ),
            Some(_) if plan.items.is_empty() => Some(if plan.rejected.is_empty() {
                tr!(ctx = "drag out", "Nothing here can be saved.").into()
            } else {
                rejected_text(plan.rejected.len())
            }),
            Some(_) => {
                let busy = start.fc.read(cx).transfers.active.len();
                batch_fits(plan.items.len(), busy).err()
            }
        };
        let near = Rc::new(Cell::new(false));
        let label = chip_label(&plan.items, &start.label);
        let snapshot = binding
            .filter(|_| refused.is_none())
            .map(|binding| Snapshot {
                binding,
                dir: start.dir,
                items: plan.items,
                rejected: plan.rejected.len(),
            });
        let out = self.outgoing();
        let backend = out.backend.clone();
        // Some systems don't get PROD files: their own question about an existing file can't name the server.
        let os_why = (start.prod && backend.hands_off())
            .then(|| backend.refuses_prod(window))
            .flatten();
        let usable = snapshot.is_some()
            && backend.hands_off()
            && os_why.is_none()
            && out.sessions.len() < MAX_SESSIONS;
        let staging = match usable && backend.wants_files(window) {
            true => Staging::Planned,
            false => Staging::No,
        };
        let stages = matches!(staging, Staging::Planned);
        let armed = if usable && !stages {
            backend.arm(window)
        } else {
            None
        };
        let folders: Vec<String> = (snapshot.iter().flat_map(|s| &s.items))
            .filter(|e| e.is_dir)
            .map(|e| e.name.clone())
            .collect();
        let looks = stages || armed.is_some() && backend.needs_insides();
        let insides = if looks && !folders.is_empty() {
            Insides::Wanted(folders)
        } else {
            Insides::Known(Default::default())
        };
        let heard = cx.subscribe(&start.fc, |v: &mut Self, _, e, cx| v.drag_hears(e, cx));
        self.outgoing().over(cx);
        self.outgoing().gesture = Some(Gesture {
            snapshot,
            refused: refused.clone(),
            armed,
            insides,
            staging,
            tried_os: os_why.is_some(),
            handed_off: false,
            os_why,
            heard: Some(heard),
            near_edge: near.clone(),
        });
        if start.leaves {
            self.prepare(cx);
        }
        DragOutChip::new(label, start.prod, near).with_refusal(refused)
    }

    /// The drag may leave the window soon: asks for what the hand-off needs, once.
    fn prepare(&mut self, cx: &mut Context<Self>) {
        self.ask_insides(cx);
        self.stage(cx);
    }

    /// Downloads the files for a system that takes only files that exist, once their size is known.
    fn stage(&mut self, cx: &mut Context<Self>) {
        let Some(g) = &mut self.outgoing().gesture else {
            return;
        };
        let (Staging::Planned, Some(s)) = (&g.staging, &g.snapshot) else {
            return;
        };
        let inside = match &g.insides {
            Insides::Known(all) => all.iter().flatten().map(|e| e.size).sum::<u64>(),
            Insides::Failed(why) => {
                (g.os_why, g.staging) = (Some(why.clone()), Staging::Over);
                return;
            }
            Insides::Wanted(_) | Insides::Asked(_) => return,
        };
        let files = s.items.iter().filter(|e| !e.is_dir).map(|e| e.size);
        let started = if files.sum::<u64>().saturating_add(inside) > MAX_STAGED {
            Err(tr!(
                ctx = "drag out notice",
                "At most {size} can be dragged to another program on Wayland, so nothing was saved.",
                size = human_size(MAX_STAGED)
            ))
        } else {
            staged(s, cx)
        };
        match started {
            Ok(staging) => g.staging = staging,
            Err(why) => (g.os_why, g.staging) = (Some(why), Staging::Over),
        }
    }

    /// The pointer leaves the window: the files to hand over, if every one is here. Asked once per drag.
    fn staged_files(&mut self, cx: &mut Context<Self>) -> Option<Vec<(PathBuf, bool)>> {
        let g = self.outgoing().gesture.as_mut()?;
        match std::mem::replace(&mut g.staging, Staging::Over) {
            Staging::Running {
                waits,
                files,
                folder,
            } if waits.is_empty() => {
                g.handed_off = true;
                // Nobody says when the other program has copied them.
                cx.spawn(async move |_, cx| {
                    cx.background_executor().timer(STAGED_FOR).await;
                    drop(folder);
                })
                .detach();
                Some(files)
            }
            Staging::No => {
                g.staging = Staging::No;
                None
            }
            other => {
                // Kept as it is: the end of the gesture stops what still runs.
                g.staging = other;
                if g.os_why.is_none() {
                    g.os_why = Some(
                        tr!(
                            ctx = "drag out notice",
                            "The files weren't on this computer yet when the pointer left the window, so nothing was saved."
                        )
                        .into(),
                    );
                }
                None
            }
        }
    }

    /// Asks the server once what is in the dragged folders, if that has to be known.
    fn ask_insides(&mut self, cx: &mut Context<Self>) {
        let Some(g) = &mut self.outgoing().gesture else {
            return;
        };
        let (Insides::Wanted(folders), Some(s)) = (&mut g.insides, &g.snapshot) else {
            return;
        };
        let (folders, dir) = (std::mem::take(folders), s.dir.clone());
        g.insides = match s.binding.check(cx) {
            Ok(fc) => Insides::Asked(fc.update(cx, |c, _| c.insides(dir, folders))),
            Err(why) => Insides::Failed(why),
        };
    }

    /// The pointer moved during a drag out. The first time it is outside the window, the gesture goes to the OS (once
    /// per gesture, M4): the in-app drag stops only when the OS took it; otherwise it keeps going and a release outside
    /// shows the notice. While the server is still asked what is in a folder, it stays in the app.
    fn drag_moved(&mut self, pos: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let out = self.outgoing();
        let backend = out.backend.clone();
        let Some(g) = out.gesture.as_mut() else {
            return;
        };
        if g.handed_off {
            return;
        }
        let vp = window.viewport_size();
        let edge = near_edge(pos, vp);
        if g.near_edge.get() != edge {
            g.near_edge.set(edge);
            window.refresh();
        }
        if g.tried_os {
            return;
        }
        if edge || outside(pos, vp) {
            self.prepare(cx);
        }
        let Some(g) = self.outgoing().gesture.as_mut() else {
            return;
        };
        let stages = !matches!(g.staging, Staging::No);
        if stages || !outside(pos, vp) || matches!(g.insides, Insides::Asked(_)) {
            return;
        }
        g.tried_os = true;
        let Some(snapshot) = g.snapshot.clone() else {
            return;
        };
        if !backend.hands_off() {
            return;
        }
        let failed = || Some(fallback_text(true));
        let Some(armed) = g.armed.take() else {
            g.os_why = failed();
            return;
        };
        let insides = match &g.insides {
            Insides::Known(all) => all.clone(),
            Insides::Failed(why) => {
                g.os_why = Some(why.clone());
                return;
            }
            Insides::Wanted(_) | Insides::Asked(_) => return,
        };
        let mut insides = insides.iter();
        let items: Vec<OsItem> = (snapshot.items.iter())
            .map(|e| OsItem {
                remote_name: e.name.clone(),
                is_dir: e.is_dir,
                size: if e.is_dir { 0 } else { e.size },
                modified: e.mtime.map(u64::from),
                inside: match e.is_dir {
                    true => insides.next().cloned().unwrap_or_default(),
                    false => Vec::new(),
                },
            })
            .collect();
        match backend.begin(window, armed, &items) {
            Ok(os) => {
                g.handed_off = true;
                let heard = g.heard.take();
                cx.stop_active_drag(window);
                self.drag_taken(snapshot, os, heard, cx);
            }
            Err(why) => g.os_why = why.or_else(failed),
        }
    }

    /// A mouse button went up. Ends the gesture; a drag out released outside the window and not taken by the OS leaves a
    /// notice.
    fn drag_ends(
        &mut self,
        e: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<DragNotice> {
        if e.button != MouseButton::Left {
            return None;
        }
        let out = self.outgoing();
        let (g, takes) = (out.over(cx)?, out.backend.hands_off());
        if g.handed_off || !cx.has_active_drag() || !outside(e.position, window.viewport_size()) {
            return None;
        }
        let text = match (&g.snapshot, g.refused) {
            (_, Some(why)) => why,
            (Some(s), None) => {
                let mut t = match (g.os_why, &g.insides) {
                    (Some(why), _) => why,
                    (None, Insides::Asked(_)) => tr!(
                        ctx = "drag out notice",
                        "The server hadn't listed the folder yet when you let go, so nothing was saved."
                    )
                    .into(),
                    (None, _) => fallback_text(takes),
                };
                if s.rejected > 0 {
                    t.push(' ');
                    t.push_str(&rejected_text(s.rejected));
                }
                t
            }
            (None, None) => return None,
        };
        Some(DragNotice {
            text,
            snapshot: g.snapshot,
        })
    }

    /// The OS took a drag: a session answers its write requests from now on.
    fn drag_taken(
        &mut self,
        snapshot: Snapshot,
        os: OsDrag,
        heard: Option<Subscription>,
        cx: &mut Context<Self>,
    ) {
        let out = self.outgoing();
        out.next += 1;
        let id = out.next;
        let OsDrag { mut events, keep } = os;
        let mut session = DragOutSession::new(id, snapshot, keep);
        session.heard = heard;
        out.sessions.push(session);
        // Ends when the OS objects (which hold the senders) are gone, or with the view.
        cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            while let Some(e) = events.next().await {
                if this.update(cx, |p, cx| p.on_os_event(id, e, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// The OS asked for an item, or its drag ended. A request for a session that is gone is answered "cancelled"
    /// (dropping its callback does that).
    fn on_os_event(&mut self, id: u64, e: OsEvent, cx: &mut Context<Self>) {
        let Some(s) = self.outgoing().sessions.iter_mut().find(|s| s.id == id) else {
            return;
        };
        match e {
            OsEvent::Write { index, dir, done } => {
                // The binding is checked for every write: a reconnect since the drag started writes nothing.
                let ready = s.snapshot.binding.check(cx).and_then(|fc| {
                    let batch = match s.batch {
                        Some(b) => Some(b),
                        None => fc.update(cx, |c, _| c.begin_batch()),
                    }
                    .ok_or_else(|| crate::drag_out::changed_text(&s.snapshot.binding.label))?;
                    s.batch = Some(batch);
                    Ok((fc, batch))
                });
                s.write(index, &dir, done, |item, remote, dir| {
                    let (fc, batch) = ready?;
                    let size = if item.is_dir { 0 } else { item.size };
                    fc.update(cx, |c, cx| {
                        c.download_in(
                            batch,
                            remote.to_string(),
                            item.name.clone(),
                            size,
                            dir.to_path_buf(),
                            cx,
                        )
                    })
                    .ok_or_else(|| {
                        tr!(
                            ctx = "drag out",
                            "Files isn't connected; nothing can be saved."
                        )
                        .into()
                    })
                });
            }
            OsEvent::Ended { dropped } => s.os_ended(dropped),
        }
        self.reap_drag_sessions(cx);
        cx.notify();
    }

    /// What the connection of a drag says: a transfer that the OS waits for ended, the connection changed, or a folder's
    /// contents are known.
    fn drag_hears(&mut self, e: &ConnEvent, cx: &mut Context<Self>) {
        match e {
            ConnEvent::State => self.drag_sessions_check_binding(cx),
            ConnEvent::TransferEnded(ended) => {
                let answer = match (&ended.error, ended.cancelled) {
                    (_, true) => Answer::Cancelled,
                    (Some(why), false) => Answer::Failed(why.clone()),
                    (None, false) => Answer::Done,
                };
                if let Some(g) = &mut self.outgoing().gesture
                    && let Staging::Running { waits, .. } = &mut g.staging
                    && let Some(at) = waits.iter().position(|id| *id == ended.id)
                {
                    waits.swap_remove(at);
                    if answer != Answer::Done {
                        let why = ended.error.clone().unwrap_or_default();
                        g.staging = Staging::Over;
                        g.os_why = Some(tr!(
                            ctx = "drag out notice",
                            "The files couldn't be downloaded for the drag, so nothing was saved: {why}",
                            why = why
                        ));
                    }
                    return;
                }
                let mut waiting = self.outgoing().sessions.iter_mut();
                if let Some(s) = waiting.find(|s| s.waits_for(ended.id)) {
                    s.transfer_ended(ended.id, answer);
                    self.reap_drag_sessions(cx);
                }
            }
            ConnEvent::Insides { generation, found } => {
                let Some(g) = &mut self.outgoing().gesture else {
                    return;
                };
                if !matches!(g.insides, Insides::Asked(n) if n == *generation) {
                    return;
                }
                g.insides = match found {
                    Ok(all) => Insides::Known(all.clone()),
                    Err(NoInsides::TooMany) => Insides::Failed(too_many()),
                    Err(NoInsides::TooSlow) => Insides::Failed(
                        tr!(
                            ctx = "drag out notice",
                            "The server took too long to list the folder, so nothing was saved."
                        )
                        .into(),
                    ),
                    Err(NoInsides::Unreadable(why)) => Insides::Failed(tr!(
                        ctx = "drag out notice",
                        "The folder can't be listed, so nothing was saved: {why}",
                        why = why
                    )),
                };
                self.stage(cx);
            }
            _ => {}
        }
    }

    /// A session whose connection is no longer the one its drag started on fails what it waits for.
    fn drag_sessions_check_binding(&mut self, cx: &mut Context<Self>) {
        for s in &mut self.outgoing().sessions {
            if s.waiting() > 0 && s.snapshot.binding.check(cx).is_err() {
                let why = crate::drag_out::lost_text(&s.snapshot.binding.label);
                // The OS is told "failed": nothing may land afterwards (review S4).
                let ids = s.waiting_ids();
                if let Some(fc) = s.snapshot.binding.connection() {
                    fc.update(cx, |c, _| ids.into_iter().for_each(|id| c.cancel(id)));
                }
                s.fail_all(&why);
            }
        }
        self.reap_drag_sessions(cx);
    }

    /// Lets go of sessions that have nothing left to answer (their OS objects go with them), and starts a grace timer
    /// for each dropped session that just went quiet: it ends only after a whole grace period with nothing pending and no
    /// request (review C1).
    fn reap_drag_sessions(&mut self, cx: &mut Context<Self>) {
        let sessions = &mut self.outgoing().sessions;
        sessions.retain(|s| !s.finished());
        for s in sessions {
            let Some(token) = s.grace_timer() else {
                continue;
            };
            let id = s.id;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(DRAG_GRACE).await;
                let _ = this.update(cx, |p, cx| {
                    if let Some(s) = p.outgoing().sessions.iter_mut().find(|s| s.id == id) {
                        s.grace_over(token);
                    }
                    p.reap_drag_sessions(cx);
                });
            })
            .detach();
        }
    }
}

/// Starts the downloads of `s` into a private folder.
fn staged(s: &Snapshot, cx: &mut gpui::App) -> Result<Staging, String> {
    let fc = s.binding.check(cx)?;
    let lost = || crate::drag_out::changed_text(&s.binding.label);
    let folder = StagedDrag::new().map_err(|e| crate::drag_out::no_folder(&e))?;
    let batch = fc.update(cx, |c, _| c.begin_batch()).ok_or_else(lost)?;
    let (mut waits, mut files) = (Vec::new(), Vec::new());
    for e in &s.items {
        let (Some(remote), Some(name)) = (join_remote(&s.dir, &e.name), local_name(&e.name)) else {
            continue;
        };
        files.push((folder.0.join(name), e.is_dir));
        let size = if e.is_dir { 0 } else { e.size };
        let dir = folder.0.clone();
        let id = fc.update(cx, |c, cx| {
            c.download_in(batch, remote, e.name.clone(), size, dir, cx)
        });
        waits.push(id.ok_or_else(lost)?);
    }
    Ok(Staging::Running {
        waits,
        files,
        folder,
    })
}

/// A stand-in for the OS, for the tests of both views.
#[cfg(test)]
pub(crate) mod fake {
    use crate::drag_out::{DragOutBackend, OsDrag, OsEvent, OsItem};
    use futures::channel::mpsc::UnboundedSender;
    use gpui::Window;
    use std::any::Any;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    /// A stand-in for the OS: records arms and hand-offs, and lets the test send the OS's requests.
    #[derive(Default)]
    pub(crate) struct FakeOs {
        pub hands_off: bool,
        /// `begin` fails (the OS refused the drag).
        pub refuse: bool,
        /// Windows: it wants the names in folders at once, and gets no PROD files.
        pub wants_all: bool,
        /// Wayland: it takes files that exist.
        pub wants_files: bool,
        pub armed: Cell<u32>,
        pub begun: RefCell<Vec<Vec<OsItem>>>,
        pub tx: RefCell<Option<UnboundedSender<OsEvent>>>,
        /// OS objects of a drag still alive (a session keeps them until every request was answered, M5).
        pub alive: Rc<Cell<i32>>,
    }

    struct FakeOsObjects(Rc<Cell<i32>>);
    impl Drop for FakeOsObjects {
        fn drop(&mut self) {
            self.0.set(self.0.get() - 1);
        }
    }

    impl DragOutBackend for FakeOs {
        fn hands_off(&self) -> bool {
            self.hands_off
        }
        fn arm(&self, _: &Window) -> Option<Box<dyn Any>> {
            self.armed.set(self.armed.get() + 1);
            Some(Box::new(()))
        }
        fn needs_insides(&self) -> bool {
            self.wants_all
        }
        fn wants_files(&self, _: &Window) -> bool {
            self.wants_files
        }
        fn refuses_prod(&self, _: &Window) -> Option<String> {
            self.wants_all.then(|| "not PROD".into())
        }
        fn begin(
            &self,
            _: &Window,
            _: Box<dyn Any>,
            items: &[OsItem],
        ) -> Result<OsDrag, Option<String>> {
            self.begun.borrow_mut().push(items.to_vec());
            if self.refuse {
                return Err(None);
            }
            let (tx, rx) = futures::channel::mpsc::unbounded();
            *self.tx.borrow_mut() = Some(tx);
            self.alive.set(self.alive.get() + 1);
            Ok(OsDrag {
                events: Box::pin(rx),
                keep: Box::new(FakeOsObjects(self.alive.clone())),
            })
        }
    }
}
