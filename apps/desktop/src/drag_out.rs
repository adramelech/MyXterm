//! Dragging entries out of the Files dock to the desktop, Finder or Explorer (SFTP-108, issues #369 and #326).
//! Design: `docs/design/FILES_DRAG_OUT.md`; review: FABLE_FILES_DRAG_OUT_2026-12-19 (M1-M5).
//!
//! A row drag carries a [`DraggedRemote`]; nothing in the app accepts it. When the gesture starts, the dock takes a
//! [`Snapshot`]: the folder, the planned entries (names this system can't use are left out, [`plan`]) and the
//! connection as it was then ([`Binding`]). Everything later acts on that snapshot, never on the current selection,
//! folder or a reconnected engine.
//!
//! Where the OS can take the drag ([`DragOutBackend::hands_off`]), the gesture is handed to it once, when the pointer
//! first leaves the window. The OS then asks for each dropped item and the engine's normal download writes it
//! (temporary file, verify, no-replace commit): on macOS straight into the folder it was dropped in, with the conflict
//! card, and so on Linux with X11; on Windows into a private folder ([`StagedDrag`]) that Explorer copies from, because
//! Explorer never says where the drop went. A [`DragOutSession`] tracks those writes and answers each OS callback exactly
//! once. Wayland takes files that exist only: a small selection is downloaded into such a folder while it is dragged
//! ([`Staging`]). Where nobody takes the drag, releasing it outside the window shows a notice whose "Download to…"
//! downloads exactly the snapshot (M1).
//!
//! The views' side of a gesture is in `drag_host.rs`. This module is plain Rust (the app forbids `unsafe`); the calls
//! of the OS live in `myxterm-drag-out`.

use crate::assets::icon;
use crate::file_conn::{Conn, FileConn};
use crate::theme::{self, c, color, size};
use futures::Stream;
use gpui::{App, Context, Entity, WeakEntity, Window, div, prelude::*, px};
use myxterm_files::{FileEntry, Inside, join_remote, local_name};
use myxterm_l10n::{tr, trn};
use std::any::Any;
use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::rc::Rc;

/// At most this many OS drag sessions wait for their promises per dock (design §4.4); more drags show the notice.
pub(crate) const MAX_SESSIONS: usize = 4;

/// How close to a window edge (px) the chip starts saying how else to save the entries (design §7, S4).
pub(crate) const EDGE_HINT_PX: f32 = 24.0;

/// What a row drag of the Files dock carries in the app. No in-app drop target accepts it: the Commander takes
/// `DraggedFiles`, the dock and the terminal take OS paths only, so a remote entry is never uploaded to another host
/// by accident.
#[derive(Debug, Clone)]
pub(crate) struct DraggedRemote {
    /// The remote folder the entries are in (the list's path when the row was drawn).
    pub dir: String,
    /// The dragged entries: every selected one when the dragged row is selected, else that row alone.
    pub names: Vec<String>,
}

/// The connection a drag started on, as it was then. A later reconnect is never used silently (design §4.1).
#[derive(Clone)]
pub(crate) struct Binding {
    fc: WeakEntity<FileConn>,
    epoch: u64,
    /// `user@host:port`, for texts.
    pub label: String,
}

impl Binding {
    /// The binding of `fc` now, if its SFTP is ready.
    pub(crate) fn new(fc: &Entity<FileConn>, cx: &App) -> Option<Binding> {
        let c = fc.read(cx);
        (c.conn == Conn::Ready).then(|| Binding {
            fc: fc.downgrade(),
            epoch: c.epoch(),
            label: c.label.clone(),
        })
    }

    /// The connection, whatever became of it.
    pub(crate) fn connection(&self) -> Option<Entity<FileConn>> {
        self.fc.upgrade()
    }

    /// The same connection, still ready, on the same engine instance; else why not (for the user).
    pub(crate) fn check(&self, cx: &App) -> Result<Entity<FileConn>, String> {
        let changed = || changed_text(&self.label);
        let fc = self.fc.upgrade().ok_or_else(changed)?;
        let c = fc.read(cx);
        if c.conn == Conn::Ready && c.epoch() == self.epoch {
            Ok(fc)
        } else {
            Err(changed())
        }
    }
}

/// The text of a refused write: the connection is not the one the drag started on.
pub(crate) fn changed_text(host: &str) -> String {
    tr!(
        ctx = "drag out",
        "The connection to {host} changed after the drag started; nothing was saved. Drag again.",
        host = host
    )
}

/// The entries of a drag, planned at its start.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Plan {
    /// What will be downloaded, in the order given.
    pub items: Vec<FileEntry>,
    /// Names this system can't use as file names (left out and named in the notice).
    pub rejected: Vec<String>,
}

/// Plans a drag of `entries`: `.` and `..` are never dragged; a name [`local_name`] refuses (`/`, NUL, a Windows
/// device name on Windows …) is left out and reported. The names the OS finally gets are produced by `local_name`
/// again when they are handed over (M2), never taken from here.
pub(crate) fn plan(entries: Vec<FileEntry>) -> Plan {
    let mut items = Vec::with_capacity(entries.len());
    let mut rejected = Vec::new();
    for e in entries {
        if e.name == "." || e.name == ".." {
            continue;
        }
        // On Windows a device name is refused outright (BUG-210, M2): `local_name` would rename it ("_CON"), and a
        // drag hands the OS the remote names.
        let device = cfg!(windows) && myxterm_files::windows_device_name(&e.name);
        if !device && local_name(&e.name).is_some() && join_remote("/", &e.name).is_some() {
            items.push(e);
        } else {
            rejected.push(e.name);
        }
    }
    Plan { items, rejected }
}

/// "2 entries have names this system can't use; they were not included."
pub(crate) fn rejected_text(n: usize) -> String {
    trn!(
        ctx = "drag out",
        n = n,
        one = "{n} entry has a name this system can't use; it was not included.",
        other = "{n} entries have names this system can't use; they were not included."
    )
}

/// The entries `names` of `entries` in the order of `names` (a drag's names, looked up in the listing they came
/// from). Names no longer in the listing are dropped.
pub(crate) fn entries_named(entries: &[FileEntry], names: &[String]) -> Vec<FileEntry> {
    let by_name: HashMap<&str, &FileEntry> = entries.iter().map(|e| (e.name.as_str(), e)).collect();
    names
        .iter()
        .filter_map(|n| by_name.get(n.as_str()).map(|e| (*e).clone()))
        .collect()
}

/// What a drag downloads, taken when it starts (M1): the folder, the planned entries and the connection.
#[derive(Clone)]
pub(crate) struct Snapshot {
    pub binding: Binding,
    pub dir: String,
    pub items: Vec<FileEntry>,
    pub rejected: usize,
}

impl Snapshot {
    /// The remote path of item `i`.
    pub(crate) fn remote(&self, i: usize) -> Option<String> {
        join_remote(&self.dir, &self.items.get(i)?.name)
    }
}

/// One item of an OS drag: what the OS needs to show and name it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OsItem {
    /// The remote name; the OS gets `local_name` of it, computed when it asks (M2).
    pub remote_name: String,
    pub is_dir: bool,
    pub size: u64,
    /// Seconds since 1970.
    pub modified: Option<u64>,
    /// What is inside a folder, where the OS wants all names at once ([`DragOutBackend::needs_insides`]).
    pub inside: Vec<Inside>,
}

/// How a request of the OS ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Answer {
    /// The item is there (or the user chose to keep the file already there).
    Done,
    /// Nothing (or, for a folder, not everything) arrived: why, for the OS to show.
    Failed(String),
    /// Cancelled by the user, or the dock closed: the OS shows no error.
    Cancelled,
}

/// An OS callback: called exactly once on every path (done, failed, cancelled, connection lost, session dropped).
/// Dropping it unanswered counts as cancelled: the backend's implementation guarantees it.
pub(crate) type Done = Box<dyn FnOnce(Answer)>;

/// What the OS tells a drag session.
#[cfg_attr(
    not(any(unix, windows)),
    allow(dead_code, reason = "only the backends and tests build these")
)]
pub(crate) enum OsEvent {
    /// The OS wants item `index` written into folder `dir` (a promise was dropped there).
    Write {
        index: usize,
        dir: PathBuf,
        done: Done,
    },
    /// The OS drag ended: `dropped` false = Esc or refused, nothing will be asked for.
    Ended { dropped: bool },
}

/// A drag the OS took over.
pub(crate) struct OsDrag {
    pub events: Pin<Box<dyn Stream<Item = OsEvent>>>,
    /// The OS objects the session must keep alive until every promise is answered (M5): the promise delegate, the
    /// dragging source. Dropped only with the session.
    pub keep: Box<dyn Any>,
}

/// The platform side of a drag out. The dock asks it to [`arm`](Self::arm) when a gesture starts and to
/// [`begin`](Self::begin) once, when the pointer first leaves the window.
pub(crate) trait DragOutBackend {
    /// Whether the OS can take a drag out (else a release outside shows the notice).
    fn hands_off(&self) -> bool;
    /// Whether the contents of dragged folders must be known before the hand-off.
    fn needs_insides(&self) -> bool {
        false
    }
    /// Why entries of a PROD server aren't handed to this OS.
    fn refuses_prod(&self, _: &Window) -> Option<String> {
        None
    }
    /// Whether the OS takes only files that exist already ([`Staging`]).
    fn wants_files(&self, _: &Window) -> bool {
        false
    }
    /// Called while the event that started the gesture is being dispatched: keeps what `begin` needs (macOS: the
    /// validated mouse event, M3). `None`: the OS drag can't start for this gesture.
    fn arm(&self, window: &Window) -> Option<Box<dyn Any>>;
    /// Hands the gesture to the OS. Never panics or aborts; an error leaves the in-app drag running. The error is what
    /// to tell the user, if there is something better than "couldn't be handed to the system".
    fn begin(
        &self,
        window: &Window,
        armed: Box<dyn Any>,
        items: &[OsItem],
    ) -> Result<OsDrag, Option<String>>;
}

/// No OS drag (macOS with `MACOS_FILE_PROMISES` off): a release outside the window shows the notice.
pub(crate) struct NoOsDrag;

impl DragOutBackend for NoOsDrag {
    fn hands_off(&self) -> bool {
        false
    }
    fn arm(&self, _: &Window) -> Option<Box<dyn Any>> {
        None
    }
    fn begin(&self, _: &Window, _: Box<dyn Any>, _: &[OsItem]) -> Result<OsDrag, Option<String>> {
        Err(None)
    }
}

/// The system's own drag (`myxterm-drag-out`): file promises on macOS, virtual files on Windows, direct save on X11. The event is kept by
/// `arm` in the `on_drag` constructor and used by `begin` (review M3); the objects of the OS stay in [`OsDrag::keep`]
/// until every request is answered (M5).
#[cfg(any(unix, windows))]
pub(crate) struct SystemDrag;

#[cfg(any(unix, windows))]
impl DragOutBackend for SystemDrag {
    fn hands_off(&self) -> bool {
        myxterm_drag_out::supported()
    }
    fn needs_insides(&self) -> bool {
        myxterm_drag_out::needs_insides()
    }
    fn refuses_prod(&self, window: &Window) -> Option<String> {
        // On macOS and X11 the app's own card asks about an existing file, and names the server.
        (cfg!(windows) || myxterm_drag_out::wants_files(window)).then(|| {
            tr!(
                ctx = "drag out notice",
                "Files of a PROD server aren't handed to other programs: their question about an existing file can't name the server. Nothing was saved."
            )
            .into()
        })
    }
    fn wants_files(&self, window: &Window) -> bool {
        myxterm_drag_out::wants_files(window)
    }
    fn arm(&self, window: &Window) -> Option<Box<dyn Any>> {
        myxterm_drag_out::arm(window).map(|a| Box::new(a) as Box<dyn Any>)
    }
    fn begin(
        &self,
        window: &Window,
        armed: Box<dyn Any>,
        items: &[OsItem],
    ) -> Result<OsDrag, Option<String>> {
        use futures::StreamExt;
        use myxterm_drag_out::{Message, Outcome};
        let armed = armed
            .downcast::<myxterm_drag_out::Armed>()
            .map_err(|_| None)?;
        let items: Vec<myxterm_drag_out::Item> = items.iter().map(os_item).collect();
        #[cfg(target_os = "macos")]
        let (session, staged) = (
            myxterm_drag_out::begin(window, *armed, &items, local_name).map_err(|_| None)?,
            (),
        );
        #[cfg(all(unix, not(target_os = "macos")))]
        let (session, staged) = {
            let _ = window;
            (
                myxterm_drag_out::begin(*armed, &items, local_name).map_err(|_| None)?,
                (),
            )
        };
        #[cfg(windows)]
        let (session, staged) = {
            let _ = window;
            myxterm_drag_out::listing::entries(&items, local_name).map_err(not_listed)?;
            let staged = StagedDrag::new().map_err(|e| Some(no_folder(&e)))?;
            let folder = staged.0.clone();
            (
                myxterm_drag_out::begin(*armed, &items, local_name, folder).map_err(|_| None)?,
                staged,
            )
        };
        let events = session.messages.map(|m| match m {
            Message::Write { index, dir, reply } => OsEvent::Write {
                index,
                dir,
                done: Box::new(move |a: Answer| {
                    reply.send(match a {
                        Answer::Done => Outcome::Done,
                        Answer::Failed(why) => Outcome::Failed(why),
                        Answer::Cancelled => Outcome::Cancelled,
                    })
                }),
            },
            Message::Ended { dropped } => OsEvent::Ended { dropped },
        });
        Ok(OsDrag {
            events: Box::pin(events),
            // The OS objects go first: they still read from the folder.
            keep: Box::new((session.keep, staged)),
        })
    }
}

#[cfg(any(unix, windows))]
fn os_item(i: &OsItem) -> myxterm_drag_out::Item {
    myxterm_drag_out::Item {
        remote_name: i.remote_name.clone(),
        is_dir: i.is_dir,
        size: i.size,
        modified: i.modified,
        inside: (i.inside.iter())
            .map(|e| myxterm_drag_out::Inside {
                path: e.path.clone(),
                is_dir: e.is_dir,
                size: e.size,
                modified: e.mtime.map(u64::from),
            })
            .collect(),
    }
}

/// Why Explorer can't be given this list.
#[cfg(windows)]
fn not_listed(why: myxterm_drag_out::listing::Refused) -> Option<String> {
    use myxterm_drag_out::listing::Refused;
    match why {
        Refused::TooMany => Some(too_many()),
        Refused::TooLong => Some(
            tr!(
                ctx = "drag out notice",
                "A path in it is too long for Explorer, so nothing was saved."
            )
            .into(),
        ),
        Refused::SameName => Some(
            tr!(
                ctx = "drag out notice",
                "Two of the names are the same name on Windows, so nothing was saved."
            )
            .into(),
        ),
        Refused::BadName => Some(
            tr!(
                ctx = "drag out notice",
                "It has a name that Windows can't use, so nothing was saved."
            )
            .into(),
        ),
        Refused::Nothing => None,
    }
}

pub(crate) fn no_folder(why: &std::io::Error) -> String {
    tr!(
        ctx = "drag out notice",
        "The folder for the files of a drag can't be made, so nothing was saved: {why}",
        why = why
    )
}

/// More files than fit into one drag.
pub(crate) fn too_many() -> String {
    tr!(
        ctx = "drag out notice",
        "More than {max} files and folders are too many for one drag, so nothing was saved.",
        max = myxterm_files::MAX_INSIDES
    )
}

/// The private folder that the files of one drag wait in until another program has copied them. Removed when this goes.
pub(crate) struct StagedDrag(pub PathBuf);

/// The folder of all of them, in the cache folder.
const STAGED_DRAGS: &str = "drag-out";
/// What an earlier run left is removed at the next start once it is this old: another copy of MyXterm may be running.
const STAGED_DRAG_KEPT: std::time::Duration = std::time::Duration::from_secs(24 * 3600);

impl StagedDrag {
    pub(crate) fn new() -> std::io::Result<StagedDrag> {
        crate::rdp_files::staging_dir_in(STAGED_DRAGS).map(StagedDrag)
    }
}

impl Drop for StagedDrag {
    fn drop(&mut self) {
        // It can be gigabytes.
        let dir = std::mem::take(&mut self.0);
        std::thread::spawn(move || crate::rdp_files::remove_staged_in(STAGED_DRAGS, &dir));
    }
}

/// Whether `p` is a file of a drag out of MyXterm: dropped on a window of MyXterm it isn't taken, or a file of one server
/// would go to another by accident.
pub(crate) fn is_staged(p: &Path) -> bool {
    crate::rdp_files::staging_root_of(STAGED_DRAGS).is_some_and(|r| p.starts_with(r))
}

/// The paths of `paths` that don't come from a drag of MyXterm's own.
pub(crate) fn from_elsewhere(mut paths: Vec<PathBuf>) -> Vec<PathBuf> {
    paths.retain(|p| !is_staged(p));
    paths
}

/// Removes what drags of earlier runs left behind. Run once per start.
pub(crate) fn sweep_staged_drags() {
    crate::rdp_files::sweep_staging_in(STAGED_DRAGS, STAGED_DRAG_KEPT);
}

/// macOS hands drags to Finder as file promises. The release decision (review S1): set this to `false` to ship
/// the shared part only; macOS then shows the "Download to…" notice.
const MACOS_FILE_PROMISES: bool = true;

/// This platform's backend.
pub(crate) fn platform_backend() -> Rc<dyn DragOutBackend> {
    if !cfg!(target_os = "macos") || MACOS_FILE_PROMISES {
        #[cfg(any(unix, windows))]
        return Rc::new(SystemDrag);
    }
    Rc::new(NoOsDrag)
}

/// The notice text after a release outside the window, per OS (M1): the dragged entries were not saved; the button
/// beside it downloads them. `os_failed`: the OS could take drags but this one didn't start.
pub(crate) fn fallback_text(os_failed: bool) -> String {
    if os_failed {
        return tr!(
            ctx = "drag out notice",
            "This drag couldn't be handed to the system, so nothing was saved."
        )
        .into();
    }
    if cfg!(target_os = "macos") {
        tr!(
            ctx = "drag out notice",
            "Dragging files out of MyXterm isn't supported on macOS yet."
        )
        .into()
    } else if cfg!(windows) {
        tr!(
            ctx = "drag out notice",
            "MyXterm runs as administrator, and Windows lets no other program take files from it. Nothing was saved."
        )
        .into()
    } else {
        tr!(
            ctx = "drag out notice",
            "The program under the pointer doesn't take files from MyXterm, so nothing was saved."
        )
        .into()
    }
}

/// The chip's hint near a window edge (S4: a full-screen window has no outside to drop on).
pub(crate) fn edge_hint() -> String {
    let keys = if cfg!(target_os = "macos") {
        "⇧↩"
    } else {
        "Shift+Enter"
    };
    tr!(
        ctx = "drag chip",
        "To save them on this computer: Download to… ({keys})",
        keys = keys
    )
}

/// The chip that follows the pointer during a drag out: "3 items from admin@db1", the PROD plate on PROD, and a
/// second line with why nothing will be saved, or (near a window edge) how else to save them.
pub(crate) struct DragOutChip {
    label: String,
    prod: bool,
    /// Why the drag can't save anything (shown instead of the hint).
    refused: Option<String>,
    near_edge: Rc<Cell<bool>>,
}

impl DragOutChip {
    pub(crate) fn new(label: String, prod: bool, near_edge: Rc<Cell<bool>>) -> DragOutChip {
        DragOutChip {
            label,
            prod,
            refused: None,
            near_edge,
        }
    }

    /// A chip for a drag that saves nothing, saying why.
    pub(crate) fn refused(why: String) -> DragOutChip {
        DragOutChip {
            label: tr!(ctx = "drag chip", "Nothing to save").into(),
            prod: false,
            refused: (!why.is_empty()).then_some(why),
            near_edge: Rc::new(Cell::new(false)),
        }
    }

    pub(crate) fn with_refusal(mut self, why: Option<String>) -> DragOutChip {
        self.refused = why;
        self
    }
}

impl Render for DragOutChip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let second = self.refused.clone().map(|t| (t, color::WARN)).or_else(|| {
            self.near_edge
                .get()
                .then(|| (edge_hint(), color::TEXT_SECONDARY))
        });
        div()
            .max_w(px(360.0))
            .px_2()
            .py(px(3.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .rounded(px(size::R_MD))
            .bg(c(color::RAISED))
            .border_1()
            .border_color(c(if self.refused.is_some() {
                color::WARN
            } else {
                color::ACCENT
            }))
            .shadow(theme::elevation(2))
            .text_size(px(size::UI_SECONDARY))
            .text_color(c(color::TEXT))
            .child(
                div()
                    .h(px(18.0))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(icon("file", 14.0, color::TEXT_SECONDARY))
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(self.label.clone()),
                    )
                    .when(self.prod, |d| {
                        d.child(crate::workspace::plate("PROD".into(), color::PROD, true))
                    }),
            )
            .when_some(second, |d, (text, col)| {
                d.child(div().text_color(c(col)).child(text))
            })
    }
}

/// The chip's first line: the one name, or "{n} items from {host}".
pub(crate) fn chip_label(items: &[FileEntry], host: &str) -> String {
    match items {
        [one] => crate::file_list::display_name(&one.name).into_owned(),
        many => trn!(
            ctx = "drag chip",
            n = many.len(),
            one = "{n} item from {host}",
            other = "{n} items from {host}",
            host = host
        ),
    }
}

/// One drag gesture of the dock, from the drag start until the next one (the hand-off flag lives as long, M4).
pub(crate) struct Gesture {
    /// What a release outside downloads; `None` when the drag was refused at its start.
    pub snapshot: Option<Snapshot>,
    /// Why nothing will be downloaded (no usable entry, the transfer queue is full …).
    pub refused: Option<String>,
    /// The backend's armed state, taken by the one `begin`.
    pub armed: Option<Box<dyn Any>>,
    /// What is inside the dragged folders.
    pub insides: Insides,
    /// The files for a system that takes only files that exist.
    pub staging: Staging,
    /// The OS hand-off was tried (once per gesture, whatever the pointer does afterwards).
    pub tried_os: bool,
    /// The OS took the drag; the in-app drag was stopped.
    pub handed_off: bool,
    /// Why the OS, which can take drags, didn't get this one: the notice says so.
    pub os_why: Option<String>,
    /// Hears what the connection says about this drag.
    pub heard: Option<gpui::Subscription>,
    /// The pointer is near a window edge (the chip shows [`edge_hint`]).
    pub near_edge: Rc<Cell<bool>>,
}

/// Files for a system that takes only files that exist (Wayland): downloaded while they are dragged, and handed over only
/// when every one is there and checked.
pub(crate) enum Staging {
    /// This system asks for them itself.
    No,
    /// To be downloaded once their size is known and they are about to leave the window.
    Planned,
    /// The transfers still running, and the files they make.
    Running {
        waits: Vec<u64>,
        files: Vec<(PathBuf, bool)>,
        folder: StagedDrag,
    },
    /// Handed over, or refused (then [`Gesture::os_why`] says why).
    Over,
}

/// More than this isn't downloaded for a drag: it takes too long while the user holds a button.
pub(crate) const MAX_STAGED: u64 = 100 << 20;
/// How long another program has to copy the files after they were handed to it.
pub(crate) const STAGED_FOR: std::time::Duration = std::time::Duration::from_secs(600);

/// What is known about the insides of the dragged folders, for a system that wants all names at once.
pub(crate) enum Insides {
    /// To be asked for once the pointer is about to leave the window: these folders.
    Wanted(Vec<String>),
    /// Asked for under this number.
    Asked(u64),
    /// One list for each dragged folder, in their order; empty when nobody needs them.
    Known(std::sync::Arc<Vec<Vec<Inside>>>),
    /// Why there is no list.
    Failed(String),
}

/// Whether `p` (window coordinates) is outside a window of `size`.
pub(crate) fn outside(p: gpui::Point<gpui::Pixels>, size: gpui::Size<gpui::Pixels>) -> bool {
    let (x, y) = (f32::from(p.x), f32::from(p.y));
    x < 0.0 || y < 0.0 || x >= f32::from(size.width) || y >= f32::from(size.height)
}

/// Whether `p` is inside the window but within [`EDGE_HINT_PX`] of an edge.
pub(crate) fn near_edge(p: gpui::Point<gpui::Pixels>, size: gpui::Size<gpui::Pixels>) -> bool {
    let (x, y) = (f32::from(p.x), f32::from(p.y));
    let (w, h) = (f32::from(size.width), f32::from(size.height));
    !outside(p, size)
        && (x < EDGE_HINT_PX || y < EDGE_HINT_PX || w - x <= EDGE_HINT_PX || h - y <= EDGE_HINT_PX)
}

/// One OS drag the dock handed over: maps the OS's write requests to engine transfers and answers each request
/// exactly once (design §4.4, M5). It owns the OS objects ([`OsDrag::keep`]) until every request was answered.
pub(crate) struct DragOutSession {
    pub id: u64,
    pub snapshot: Snapshot,
    /// The engine batch and the transfer model's batch every item of this drop shares ("apply to all"), made on
    /// the first write.
    pub batch: Option<(u64, u64)>,
    /// Requests waiting for their transfer: (transfer id, the OS callback).
    pending: Vec<(u64, Done)>,
    /// Write requests received.
    requested: usize,
    /// The OS drag ended; `dropped` says whether anything was dropped.
    ended: Option<bool>,
    /// A whole grace period passed with nothing pending and no request since (the OS asked for none or not all).
    /// Measured from the last activity, never from the end of the drag (review C1): AppKit writes at most four
    /// promises at once and asks for the next only when one is answered.
    grace_over: bool,
    /// Bumped by every request, answer and the end of the drag; a grace timer counts only if nothing happened
    /// since it was started.
    activity: u64,
    /// The activity a grace timer is already running for.
    grace_timer: Option<u64>,
    /// Hears what the drag's own connection says, also when the view shows another one by now.
    pub heard: Option<gpui::Subscription>,
    /// The OS objects; dropped after the answers (field order: `pending` is answered in `Drop` first).
    keep: Option<Box<dyn Any>>,
}

impl DragOutSession {
    pub(crate) fn new(id: u64, snapshot: Snapshot, keep: Box<dyn Any>) -> DragOutSession {
        DragOutSession {
            id,
            snapshot,
            batch: None,
            pending: Vec::new(),
            requested: 0,
            ended: None,
            grace_over: false,
            activity: 0,
            grace_timer: None,
            heard: None,
            keep: Some(keep),
        }
    }

    /// The OS asks for item `index` in folder `dir`. `start` checks the binding and starts the download, returning
    /// its transfer id; any refusal answers `done` with the reason now.
    pub(crate) fn write(
        &mut self,
        index: usize,
        dir: &Path,
        done: Done,
        start: impl FnOnce(&FileEntry, &str, &Path) -> Result<u64, String>,
    ) {
        self.touch();
        self.requested += 1;
        let Some((item, remote)) = self
            .snapshot
            .items
            .get(index)
            .zip(self.snapshot.remote(index))
        else {
            done(Answer::Failed(
                tr!(
                    ctx = "drag out",
                    "The system asked for an entry that wasn't dragged; nothing was saved."
                )
                .into(),
            ));
            return;
        };
        // The folder the user dropped on (a link to a folder is fine: the user chose it, S1); we write only
        // directly inside it, under our own name.
        if !dir.is_dir() {
            done(Answer::Failed(tr!(
                ctx = "drag out",
                "{dir} isn't a folder here; nothing was saved.",
                dir = dir.display()
            )));
            return;
        }
        match start(item, &remote, dir) {
            Ok(id) => self.pending.push((id, done)),
            Err(why) => done(Answer::Failed(why)),
        }
    }

    /// Transfer `id` ended. Returns whether it was one of this session's.
    pub(crate) fn transfer_ended(&mut self, id: u64, answer: Answer) -> bool {
        let Some(pos) = self.pending.iter().position(|(t, _)| *t == id) else {
            return false;
        };
        let (_, done) = self.pending.remove(pos);
        done(answer);
        self.touch();
        true
    }

    /// The connection went away: every waiting request fails with `why`; later requests fail on the binding check.
    pub(crate) fn fail_all(&mut self, why: &str) {
        for (_, done) in self.pending.drain(..) {
            done(Answer::Failed(why.to_string()));
        }
        // The session stays for its grace period, so requests the OS still has queued get the binding text, not
        // a silent cancel (review C1).
        self.touch();
    }

    /// The OS drag ended.
    pub(crate) fn os_ended(&mut self, dropped: bool) {
        self.ended = Some(dropped);
        self.touch();
    }

    /// Something happened: any running grace period starts again.
    fn touch(&mut self) {
        self.activity += 1;
        self.grace_over = false;
    }

    /// A grace timer to start now, with its token: after a drop, once nothing is pending, one per quiet spell.
    pub(crate) fn grace_timer(&mut self) -> Option<u64> {
        let quiet = self.ended == Some(true) && self.pending.is_empty() && !self.finished();
        if !quiet || self.grace_timer == Some(self.activity) {
            return None;
        }
        self.grace_timer = Some(self.activity);
        Some(self.activity)
    }

    /// The grace timer started with `token` fired. It counts only if nothing happened since and nothing waits.
    pub(crate) fn grace_over(&mut self, token: u64) {
        if token == self.activity && self.pending.is_empty() {
            self.grace_over = true;
        }
    }

    /// Whether the OS drag ended.
    #[cfg(test)]
    pub(crate) fn ended(&self) -> bool {
        self.ended.is_some()
    }

    /// Whether a request waits for transfer `id`.
    pub(crate) fn waits_for(&self, id: u64) -> bool {
        self.pending.iter().any(|(t, _)| *t == id)
    }

    /// The transfers requests wait for (cancelled when the dock closes).
    pub(crate) fn waiting_ids(&self) -> Vec<u64> {
        self.pending.iter().map(|(t, _)| *t).collect()
    }

    /// Requests still waiting for their transfer.
    pub(crate) fn waiting(&self) -> usize {
        self.pending.len()
    }

    /// Whether the session can go: the OS drag ended, nothing waits, and nothing more will be asked for.
    pub(crate) fn finished(&self) -> bool {
        let Some(dropped) = self.ended else {
            return false;
        };
        self.pending.is_empty()
            && (!dropped || self.requested >= self.snapshot.items.len() || self.grace_over)
    }

    /// Whether this session still holds its OS objects (tests).
    #[cfg(test)]
    pub(crate) fn holds_os_objects(&self) -> bool {
        self.keep.is_some()
    }
}

impl Drop for DragOutSession {
    /// Panel closed, app quit: every waiting request is answered as cancelled, then the OS objects go.
    fn drop(&mut self) {
        for (_, done) in self.pending.drain(..) {
            done(Answer::Cancelled);
        }
        self.keep.take();
    }
}

/// "connection to {host} lost; nothing more was saved".
pub(crate) fn lost_text(host: &str) -> String {
    tr!(
        ctx = "drag out",
        "The connection to {host} was lost; nothing more was saved.",
        host = host
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn entry(name: &str, is_dir: bool) -> FileEntry {
        FileEntry {
            name: name.into(),
            is_dir,
            is_symlink: false,
            size: if is_dir { 0 } else { 7 },
            mtime: Some(1_700_000_000),
            permissions: Some(if is_dir { 0o40755 } else { 0o100644 }),
        }
    }

    /// The folder of a drag is its own and goes with it; what an earlier run left goes only once it is old.
    #[test]
    fn a_staged_drag_is_private_and_removed() {
        let (a, b) = (StagedDrag::new().expect("a"), StagedDrag::new().expect("b"));
        assert_ne!(a.0, b.0);
        assert!(is_staged(&a.0.join("x")));
        std::fs::write(b.0.join("x"), "x").expect("write");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&a.0).expect("meta").permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        sweep_staged_drags();
        assert!(
            a.0.is_dir() && b.0.is_dir(),
            "another copy of the app may use them"
        );
        let gone = b.0.clone();
        drop(b);
        for _ in 0..200 {
            if !gone.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!gone.exists());
    }

    #[test]
    fn the_plan_keeps_usable_names_and_reports_the_rest() {
        let mut names = vec![
            "..", ".", "a.txt", "dir", "bad/name", "nul\0x", "CON", "con .txt", "COM¹", "ok",
        ];
        if !cfg!(windows) {
            // Windows device names are fine elsewhere (BUG-210 applies on Windows only).
            names.retain(|n| !["CON", "con .txt", "COM¹"].contains(n));
        }
        let p = plan(names.iter().map(|n| entry(n, *n == "dir")).collect());
        let kept: Vec<&str> = p.items.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(kept, ["a.txt", "dir", "ok"]);
        let mut rejected = vec!["bad/name", "nul\0x"];
        if cfg!(windows) {
            rejected.extend(["CON", "con .txt", "COM¹"]);
        }
        assert_eq!(p.rejected, rejected);
        assert!(rejected_text(2).starts_with('2'), "{}", rejected_text(2));
    }

    /// BUG-210's rule applies to a drag too: on Windows rules, device names with spaces, superscripts and
    /// extensions are refused before anything reaches the OS (M2).
    #[test]
    fn windows_device_names_are_never_planned_on_windows() {
        for n in [
            "CON .txt",
            "nul  .tar.gz",
            "COM0",
            "COM¹",
            "CONIN$",
            "conout$.txt",
        ] {
            assert!(myxterm_files::windows_device_name(n), "{n}");
            if cfg!(windows) {
                assert!(plan(vec![entry(n, false)]).items.is_empty(), "{n}");
            }
        }
    }

    #[test]
    fn names_are_looked_up_in_drag_order_and_missing_ones_dropped() {
        let entries = [entry("a", false), entry("b", true), entry("c", false)];
        let got = entries_named(&entries, &["c".into(), "gone".into(), "a".into()]);
        let names: Vec<&str> = got.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["c", "a"]);
    }

    #[test]
    fn outside_and_near_edge_follow_the_viewport() {
        use gpui::{point, px, size};
        let vp = size(px(800.0), px(600.0));
        assert!(!outside(point(px(0.0), px(0.0)), vp));
        assert!(outside(point(px(-1.0), px(10.0)), vp));
        assert!(outside(point(px(10.0), px(600.0)), vp));
        assert!(outside(point(px(800.0), px(10.0)), vp));
        assert!(near_edge(point(px(5.0), px(300.0)), vp));
        assert!(near_edge(point(px(400.0), px(590.0)), vp));
        assert!(!near_edge(point(px(400.0), px(300.0)), vp));
        assert!(!near_edge(point(px(-5.0), px(300.0)), vp));
    }

    /// Answers recorded per request: each must get exactly one.
    #[derive(Default)]
    struct Answers(RefCell<Vec<(usize, Option<Answer>)>>);

    /// A fake OS callback for request `n`: records its answer, or records `None` if dropped unanswered (which the
    /// real backend turns into "cancelled").
    fn done(log: &Rc<Answers>, n: usize) -> Done {
        struct Guard(Rc<Answers>, usize, bool);
        impl Drop for Guard {
            fn drop(&mut self) {
                if !self.2 {
                    self.0.0.borrow_mut().push((self.1, None));
                }
            }
        }
        let mut g = Guard(log.clone(), n, false);
        Box::new(move |r| {
            g.2 = true;
            g.0.0.borrow_mut().push((g.1, Some(r)));
        })
    }

    fn answers(log: &Rc<Answers>) -> Vec<(usize, Option<Answer>)> {
        let mut v = log.0.borrow().clone();
        v.sort_by_key(|a| a.0);
        v
    }

    /// The OS objects a session keeps; counts drops.
    struct Kept(Rc<Cell<u32>>);
    impl Drop for Kept {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    /// A session over `items` with a binding nothing can upgrade (the start closure stands in for the binding check).
    fn session(items: Vec<FileEntry>, freed: &Rc<Cell<u32>>) -> DragOutSession {
        let snapshot = Snapshot {
            binding: Binding {
                fc: WeakEntity::new_invalid(),
                epoch: 1,
                label: "ops@db1".into(),
            },
            dir: "/srv".into(),
            items,
            rejected: 0,
        };
        DragOutSession::new(7, snapshot, Box::new(Kept(freed.clone())))
    }

    /// Every OS callback is answered exactly once: done, failed, cancelled, connection lost, session dropped with
    /// requests pending; and the OS objects outlive the drag session until then (M5).
    #[test]
    fn each_os_callback_is_answered_exactly_once() {
        let tmp = std::env::temp_dir();
        let log = Rc::new(Answers::default());
        let freed = Rc::new(Cell::new(0));
        let mut s = session(
            (0..5).map(|i| entry(&format!("f{i}"), i == 4)).collect(),
            &freed,
        );
        let mut next = 100;
        let mut started = Vec::new();
        for i in 0..5 {
            s.write(i, &tmp, done(&log, i), |e, remote, dir| {
                assert_eq!(remote, format!("/srv/{}", e.name));
                assert_eq!(dir, tmp.as_path());
                next += 1;
                started.push(next);
                Ok(next)
            });
        }
        assert_eq!(s.waiting(), 5);
        // The drag session ends before any promise is written: the OS objects stay.
        s.os_ended(true);
        assert!(!s.finished() && s.holds_os_objects() && freed.get() == 0);
        assert!(s.transfer_ended(started[0], Answer::Done));
        assert!(s.transfer_ended(started[1], Answer::Failed("disk full".into())));
        assert!(s.transfer_ended(started[2], Answer::Cancelled));
        // An unknown or repeated id answers nothing.
        assert!(!s.transfer_ended(started[0], Answer::Done));
        assert!(!s.transfer_ended(9999, Answer::Done));
        s.fail_all(&lost_text("ops@db1"));
        assert_eq!(s.waiting(), 0);
        assert!(s.finished());
        drop(s);
        assert_eq!(freed.get(), 1);
        let a = answers(&log);
        assert_eq!(a.len(), 5, "{a:?}");
        assert_eq!(a[0], (0, Some(Answer::Done)));
        assert_eq!(a[1], (1, Some(Answer::Failed("disk full".into()))));
        assert_eq!(a[2], (2, Some(Answer::Cancelled)));
        for (i, r) in &a[3..] {
            assert!(
                matches!(r, Some(Answer::Failed(m)) if m.contains("ops@db1") && m.contains("lost")),
                "{i}: {r:?}"
            );
        }

        // Dropped with requests pending (panel closed, app quit): each is answered as cancelled, then the OS
        // objects go.
        let log = Rc::new(Answers::default());
        let freed = Rc::new(Cell::new(0));
        let mut s = session(vec![entry("a", false), entry("b", false)], &freed);
        s.write(0, &tmp, done(&log, 0), |_, _, _| Ok(1));
        s.write(1, &tmp, done(&log, 1), |_, _, _| Ok(2));
        drop(s);
        assert_eq!(freed.get(), 1);
        assert_eq!(
            answers(&log),
            [(0, Some(Answer::Cancelled)), (1, Some(Answer::Cancelled))]
        );
    }

    /// Refusals answer at once: a stale binding, an index the drag didn't have, a destination that isn't a folder.
    #[test]
    fn refused_writes_answer_at_once_with_the_reason() {
        let tmp = std::env::temp_dir();
        let log = Rc::new(Answers::default());
        let freed = Rc::new(Cell::new(0));
        let mut s = session(vec![entry("a", false)], &freed);
        // The binding check failed (a reconnect since the drag started): nothing starts.
        s.write(0, &tmp, done(&log, 0), |_, _, _| {
            Err(changed_text("ops@db1"))
        });
        s.write(5, &tmp, done(&log, 1), |_, _, _| panic!("never started"));
        let file = tmp.join(format!("myxterm-drag-out-not-a-dir-{}", std::process::id()));
        std::fs::write(&file, b"x").expect("write");
        s.write(0, &file, done(&log, 2), |_, _, _| panic!("never started"));
        let _ = std::fs::remove_file(&file);
        let a = answers(&log);
        assert_eq!(a.len(), 3);
        assert!(
            matches!(&a[0].1, Some(Answer::Failed(m)) if m.contains("changed after the drag started"))
        );
        assert!(matches!(&a[1].1, Some(Answer::Failed(m)) if m.contains("wasn't dragged")));
        assert!(matches!(&a[2].1, Some(Answer::Failed(m)) if m.contains("isn't a folder")));
        assert_eq!(s.waiting(), 0);
    }

    /// A session ends when the OS drag ended and nothing is waiting: at once when nothing was dropped, after all
    /// items were asked for, or after the grace period when the OS asked for fewer.
    #[test]
    fn a_session_finishes_only_when_nothing_more_can_come() {
        let tmp = std::env::temp_dir();
        let log = Rc::new(Answers::default());
        let freed = Rc::new(Cell::new(0));
        let mut s = session(vec![entry("a", false), entry("b", false)], &freed);
        assert!(!s.finished());
        s.os_ended(false);
        assert!(s.finished(), "Esc / refused: nothing will be asked for");

        let mut s = session(vec![entry("a", false), entry("b", false)], &freed);
        s.write(0, &tmp, done(&log, 0), |_, _, _| Ok(1));
        s.os_ended(true);
        assert!(s.ended());
        assert!(s.transfer_ended(1, Answer::Done));
        assert!(!s.finished(), "item b may still be asked for");
        let quiet = s.grace_timer().expect("a timer once nothing waits");
        assert_eq!(s.grace_timer(), None, "one timer per quiet spell");
        s.grace_over(quiet);
        assert!(s.finished(), "a whole grace period after the last answer");

        let mut s = session(vec![entry("a", false)], &freed);
        s.os_ended(true);
        s.write(0, &tmp, done(&log, 1), |_, _, _| Ok(2));
        assert!(!s.finished());
        s.transfer_ended(2, Answer::Done);
        assert!(s.finished());
    }

    fn six(freed: &Rc<Cell<u32>>) -> DragOutSession {
        session(
            (0..6).map(|i| entry(&format!("f{i}"), false)).collect(),
            freed,
        )
    }

    /// Review C1: six items, four written at once (AppKit's queue); the grace timer fires while they wait and all
    /// four end in one turn. The session stays (OS objects held) for items 5 and 6 and ends only after them.
    #[test]
    fn a_grace_timer_during_writes_does_not_end_the_session() {
        let tmp = std::env::temp_dir();
        let log = Rc::new(Answers::default());
        let freed = Rc::new(Cell::new(0));
        let mut s = six(&freed);
        s.os_ended(true);
        let at_drop = s.grace_timer().expect("timer after the drop");
        for i in 0..4 {
            s.write(i, &tmp, done(&log, i), |_, _, _| Ok(100 + i as u64));
        }
        assert_eq!(s.grace_timer(), None, "no timer while requests wait");
        s.grace_over(at_drop);
        for i in 0..4 {
            assert!(s.transfer_ended(100 + i, Answer::Done));
        }
        assert!(!s.finished());
        assert!(s.holds_os_objects());
        let quiet = s.grace_timer().expect("a new quiet spell");
        s.write(4, &tmp, done(&log, 4), |_, _, _| Ok(104));
        s.write(5, &tmp, done(&log, 5), |_, _, _| Ok(105));
        s.grace_over(quiet);
        assert!(s.transfer_ended(104, Answer::Done));
        assert!(!s.finished(), "item 6 still waits");
        assert!(s.transfer_ended(105, Answer::Done));
        assert!(s.finished(), "every item was asked for and answered");
        let a = answers(&log);
        assert_eq!(a.len(), 6);
        assert!(
            a.iter()
                .enumerate()
                .all(|(i, r)| *r == (i, Some(Answer::Done))),
            "{a:?}"
        );
        drop(s);
        assert_eq!(freed.get(), 1);
    }

    /// Review C1: the connection is lost with four writes waiting. The session stays; the two requests the OS still
    /// had queued are answered Failed with the binding text, not Cancelled.
    #[test]
    fn requests_queued_after_a_connection_loss_get_the_binding_text() {
        let tmp = std::env::temp_dir();
        let log = Rc::new(Answers::default());
        let freed = Rc::new(Cell::new(0));
        let mut s = six(&freed);
        s.os_ended(true);
        let at_drop = s.grace_timer().expect("timer");
        for i in 0..4 {
            s.write(i, &tmp, done(&log, i), |_, _, _| Ok(100 + i as u64));
        }
        s.grace_over(at_drop);
        s.fail_all(&lost_text("ops@db1"));
        assert!(!s.finished(), "queued requests may still come");
        assert!(s.holds_os_objects());
        let changed = changed_text("ops@db1");
        for i in 4..6 {
            s.write(i, &tmp, done(&log, i), |_, _, _| Err(changed.clone()));
        }
        assert!(s.finished());
        let a = answers(&log);
        assert_eq!(a.len(), 6);
        for (i, r) in &a[..4] {
            assert!(
                matches!(r, Some(Answer::Failed(m)) if m.contains("lost")),
                "{i}: {r:?}"
            );
        }
        for (i, r) in &a[4..] {
            assert!(
                matches!(r, Some(Answer::Failed(m)) if m.contains("changed after the drag started")),
                "{i}: {r:?}"
            );
        }
    }

    /// The idle case stays: the OS asked for fewer items than were dragged; the session ends one whole grace period
    /// after the last answer, and a timer from before that answer counts for nothing.
    #[test]
    fn a_drop_asking_for_fewer_items_ends_a_grace_period_after_the_last_answer() {
        let tmp = std::env::temp_dir();
        let log = Rc::new(Answers::default());
        let freed = Rc::new(Cell::new(0));
        let mut s = session(
            vec![entry("a", false), entry("b", false), entry("c", false)],
            &freed,
        );
        s.os_ended(true);
        let at_drop = s.grace_timer().expect("timer");
        s.write(0, &tmp, done(&log, 0), |_, _, _| Ok(1));
        assert!(s.transfer_ended(1, Answer::Done));
        s.grace_over(at_drop);
        assert!(!s.finished(), "the timer started before the last answer");
        let quiet = s.grace_timer().expect("timer after the last answer");
        s.grace_over(quiet);
        assert!(s.finished());
    }
}
