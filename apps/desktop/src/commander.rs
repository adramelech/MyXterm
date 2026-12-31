//! The two-panel Commander (FTP_COMMANDER_R1 slice 1, SFTP-005): this computer on the left, the SSH tab's host on the
//! right, over that tab's existing connection (no second sign-in). Opened from an SSH tab ("Open in Commander") and
//! bound to that tab's explicit host and identity for its lifetime: when the tab closes, the remote panel shows the
//! disconnect and never reconnects to anything else.
//!
//! Safety rules: the sides are fixed (local left, remote right); F5/F6 always act from the active panel to the other
//! one and always open a card naming both identities and paths; F8 opens a card naming the side; on PROD (target of a
//! copy/move, or source of a move/delete) the card has no Enter default and its button needs a second press; a move
//! deletes each source only after that file's verified commit (engine); local delete goes to the OS trash where one
//! is reachable, and is labelled permanent where it isn't. Drag between panels is the same card as F5.
//!
//! Keyboard (list focused): Tab switches panel · Enter opens · Backspace up · Space/Insert mark · Shift+arrows extend ·
//! Cmd/Ctrl+A all · F5 copy · F6 move (UI_SPEC §6 amendment: Shift+F6 still cycles regions) · F7 new folder · F8
//! delete · F2 rename · Shift+Tab the queue (`commander_queue.rs`) · Cmd/Ctrl+R refresh · Cmd/Ctrl+L path · a letter jumps to a name. Every F-key has a non-F chord
//! and a button in the function bar (MacBooks need Fn for F-keys).
//!
//! Performance: both lists are virtualized; local listings run off the UI thread; nothing polls (refresh on demand
//! and after own operations, ENGINEERING_RULES §4).

use crate::assets::icon;
use crate::drag_host::{DragStart, DragsOut, Outgoing};
use crate::editor_view::Place as FilePlace;
use crate::file_conn::{
    ConflictCard, Conn, ConnEvent, FileConn, HISTORY_SHOWN, Outcome, TransferModel,
};
use crate::file_list::{
    Columns, DraggedFiles, FileList, ListHost, MONO_CHAR_PX, Side, crumbs, display_name,
    fit_crumbs, human_size, local_crumbs, middle_ellipsis, now_secs,
};
use crate::files_panel::{
    CONFLICT_ACTIONS, CardAction, Field, FieldKey, NavKey, PressOutcome, combo, conflict_choice,
    conflict_lines, conflict_target_line, field_key, keys, move_selection, nav_key, press_outcome,
    queue_links, retry_link, strip_link, tip,
};
use crate::terminal_view::TerminalView;
use crate::text_input::InputEvent;
use crate::theme::{self, c, color, size};
use crate::transfers_pane::{self, Pane, Place};
use crate::workspace::{env_plate, keycap, plate};
#[path = "ssh_carrier.rs"]
mod carrier;
#[path = "commander_guest.rs"]
mod guest;
#[path = "ftp_card.rs"]
mod login_card;
#[path = "commander_queue.rs"]
mod queue;
use gpui::{
    App, Context, DragMoveEvent, Entity, FocusHandle, Focusable, FontWeight, KeyDownEvent,
    Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Subscription, WeakEntity, Window, canvas,
    div, prelude::*, px, relative,
};
use myxterm_file_login::{Act, Refusal, Target, Transport, s3_refuses};
use myxterm_files::compare::compare;
use myxterm_files::drives::{self, Drives};
use myxterm_files::{
    DeleteItem, ExistingFolder, FileEntry, Mode, Op, join_remote, local, parent_remote,
};
use myxterm_l10n::{tr, trn};
use queue::QueueRow;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Below this content width one panel is shown at a time, with a switcher naming both sides (Q4 "narrow").
pub(crate) const NARROW_W: f32 = 720.0;
/// Ended transfers the queue shows by itself ([`CommanderView::history_rows`]).
const HISTORY_ROWS: usize = 5;
const HEADER_H: f32 = 36.0;
const BAR_H: f32 = 28.0;

/// Commander-only aliases for the F-key actions (macOS ⌘⇧, Windows/Linux Alt: never a terminal chord, never Ctrl+Alt,
/// never Alt+Shift, which switches the keyboard layout there, BUG-048; a file list types no text, so Alt+letter is
/// free). New folder and delete reuse the Files dock's chords.
pub(crate) mod aliases {
    const MAC: bool = cfg!(target_os = "macos");
    pub const COPY: &str = if MAC { "cmd-shift-c" } else { "alt-c" };
    pub const MOVE: &str = if MAC { "cmd-shift-x" } else { "alt-x" };
    pub const NEW_FOLDER: &str = if MAC { "cmd-shift-n" } else { "alt-n" };
    pub const COPY_CAPS: &[&str] = if MAC {
        &["⇧", "⌘", "C"]
    } else {
        &["Alt", "C"] // l10n: not-ui key caps
    };
    pub const MOVE_CAPS: &[&str] = if MAC {
        &["⇧", "⌘", "X"]
    } else {
        &["Alt", "X"] // l10n: not-ui key caps
    };
    pub const NEW_FOLDER_CAPS: &[&str] = if MAC {
        &["⇧", "⌘", "N"]
    } else {
        &["Alt", "N"] // l10n: not-ui key caps
    };
    pub const DELETE_CAPS: &[&str] = if MAC { &["⌘", "⌫"] } else { &["Del"] }; // l10n: not-ui key caps
}

/// What a key does in a focused Commander list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cmd {
    SwitchPanel,
    /// The queue, while something can be done there; else the other panel.
    Queue,
    Open,
    Up,
    Mark,
    MarkAll,
    Extend(isize),
    Cursor(isize),
    Home,
    End,
    Copy,
    Move,
    MakeDir,
    Delete,
    Rename,
    Refresh,
    EditPath,
    ToggleHidden,
    /// Marks what the other panel lacks or has older.
    Compare,
    /// Shows the file in a tab.
    View,
    Edit,
    /// The selected file and the one of the other half, side by side.
    CompareFiles,
    /// Another server in the left half.
    Server,
    Escape,
}

/// What a Commander asks the workspace for (SFTP-111): the file, on its own side.
pub(crate) enum CommanderEvent {
    Look(FilePlace, String),
    Edit(FilePlace, String),
    /// Both files side by side (EDIT-002).
    Compare([(FilePlace, String); 2]),
    /// Which server the left half shows, or this computer (SFTP-112).
    PickServer,
}

impl gpui::EventEmitter<CommanderEvent> for CommanderView {}

/// The Commander key map (FTP_COMMANDER_R1 Q4). `combo` is [`combo`]'s form. Shift+F6 and Cmd/Ctrl+F6 are not
/// taken: they stay region cycling (UI_SPEC §6 amendment).
pub(crate) fn command_for(k: &str) -> Option<Cmd> {
    Some(match k {
        "tab" => Cmd::SwitchPanel,
        "shift-tab" => Cmd::Queue,
        "enter" => Cmd::Open,
        k if k == keys::OPEN => Cmd::Open,
        "backspace" => Cmd::Up,
        k if k == keys::PARENT => Cmd::Up,
        "space" | "insert" => Cmd::Mark,
        k if k == keys::SELECT_ALL => Cmd::MarkAll,
        "shift-up" => Cmd::Extend(-1),
        "shift-down" => Cmd::Extend(1),
        "up" => Cmd::Cursor(-1),
        "down" => Cmd::Cursor(1),
        "pageup" => Cmd::Cursor(-10),
        "pagedown" => Cmd::Cursor(10),
        "home" => Cmd::Home,
        "end" => Cmd::End,
        "f3" => Cmd::View,
        "f4" => Cmd::Edit,
        "shift-f3" => Cmd::CompareFiles,
        "f5" => Cmd::Copy,
        k if k == aliases::COPY => Cmd::Copy,
        "f6" => Cmd::Move,
        k if k == aliases::MOVE => Cmd::Move,
        "f7" => Cmd::MakeDir,
        k if k == aliases::NEW_FOLDER || k == keys::NEW_FOLDER => Cmd::MakeDir,
        "f8" => Cmd::Delete,
        k if k == keys::DELETE => Cmd::Delete,
        "f2" => Cmd::Rename,
        "shift-f2" => Cmd::Compare,
        "shift-f1" => Cmd::Server,
        k if k == keys::REFRESH => Cmd::Refresh,
        k if k == keys::EDIT_PATH => Cmd::EditPath,
        k if k == keys::TOGGLE_HIDDEN => Cmd::ToggleHidden,
        "escape" => Cmd::Escape,
        _ => return None,
    })
}

/// The name of the local panel and of the local end of an operation (a shown name, never compared).
pub(crate) fn this_computer() -> &'static str {
    tr!(ctx = "commander", "This computer")
}

/// The one line for everything the list of drives can't do.
fn drives_refusal() -> &'static str {
    tr!("This is the list of drives, not a folder. Open a drive first.")
}

fn kind_text(kind: drives::Kind) -> &'static str {
    match kind {
        drives::Kind::Disk => tr!(ctx = "drive kind", "Local disk"),
        drives::Kind::Removable => tr!(ctx = "drive kind", "Removable drive"),
        drives::Kind::Network => tr!(ctx = "drive kind", "Network drive"),
        drives::Kind::Cd => tr!(ctx = "drive kind", "CD or DVD drive"),
        drives::Kind::Ram => tr!(ctx = "drive kind", "RAM disk"),
        drives::Kind::Other => tr!(ctx = "drive kind", "Drive"),
    }
}

/// One side of an operation, as the card names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Endpoint {
    pub side: Side,
    /// A folder of this computer.
    pub here: bool,
    /// "This computer", or the session's `user@host:port`.
    pub identity: String,
    pub env: Option<String>,
    pub path: String,
    /// The remote end of an FTP or S3 session, and how it is reached.
    pub own: Option<Transport>,
}

impl Endpoint {
    fn is_server(&self) -> bool {
        !self.here
    }

    pub(crate) fn prod(&self) -> bool {
        self.env
            .as_deref()
            .is_some_and(myxterm_sessions::is_prod_env)
    }

    fn describe(&self) -> String {
        format!("{}: {}", self.identity, display_name(&self.path))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpKind {
    Copy,
    Move,
    /// Remote delete, or a local delete where no trash is reachable: permanent.
    Delete,
    /// Local delete to the OS trash.
    Trash,
}

/// The card F5 / F6 / F8 (and a drop between panels) opens.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OpCard {
    pub kind: OpKind,
    pub items: Vec<FileEntry>,
    pub from: Endpoint,
    /// Copy and move only.
    pub to: Option<Endpoint>,
    /// Remote delete with folders: (generation of the count, result once known).
    pub count: Option<(u64, Option<(u64, bool)>)>,
}

impl OpCard {
    /// PROD is involved: the target of a copy or move, or the source of a move or delete.
    pub(crate) fn prod_rule(&self) -> bool {
        match self.kind {
            OpKind::Copy => self.to.as_ref().is_some_and(Endpoint::prod),
            OpKind::Move => self.from.prod() || self.to.as_ref().is_some_and(Endpoint::prod),
            OpKind::Delete | OpKind::Trash => self.from.prod(),
        }
    }

    pub(crate) fn action(&self) -> CardAction {
        match self.kind {
            OpKind::Copy => CardAction::Copy,
            OpKind::Move => CardAction::Move,
            OpKind::Delete => CardAction::Delete,
            OpKind::Trash => CardAction::Trash,
        }
    }

    /// The button that has the keyboard when the card opens: none on PROD (no Enter default, B3); off PROD the
    /// action for copy, move and trash (Enter runs it, Q4), Cancel for a permanent delete.
    pub(crate) fn default_button(&self) -> Option<usize> {
        if self.prod_rule() {
            None
        } else if self.kind == OpKind::Delete {
            Some(0)
        } else {
            Some(1)
        }
    }

    /// A folder delete can't be pressed until its count is known and under the cap.
    pub(crate) fn ready(&self) -> bool {
        match &self.count {
            None => true,
            Some((_, Some((_, truncated)))) => !truncated,
            Some((_, None)) => false,
        }
    }
}

/// The card's text: what happens, from where to where, with both identities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OpText {
    pub headline: String,
    pub from: String,
    pub to: Option<String>,
    pub note: String,
    pub button: String,
}

/// The footer of a folder whose listing couldn't be shown whole (FTP, S3): never silently less than the server has.
fn not_shown_note(n: myxterm_files::NotShown, shown: usize, s3: bool) -> Option<String> {
    if n.more {
        return Some(tr!("Only the first {max} items are shown.", max = shown));
    }
    if n.entries > 0 && s3 {
        return Some(trn!(
            n = n.entries,
            one = "{n} object is not shown: its name doesn't fit a folder view.",
            other = "{n} objects are not shown: their names don't fit a folder view."
        ));
    }
    (n.entries > 0).then(|| {
        trn!(
            n = n.entries,
            one = "{n} entry is not shown: MyXterm can't read its name or line.",
            other = "{n} entries are not shown: MyXterm can't read their names or lines."
        )
    })
}

fn what(items: &[FileEntry]) -> String {
    let files: u64 = items.iter().filter(|e| !e.is_dir).map(|e| e.size).sum();
    let dirs = items.iter().any(|e| e.is_dir);
    let size = if dirs {
        if files > 0 {
            tr!("{size} + folders", size = human_size(files))
        } else {
            tr!(ctx = "commander card", "folders").to_string()
        }
    } else {
        human_size(files)
    };
    match items {
        [one] => tr!(
            "“{name}” ({size})",
            name = display_name(&one.name),
            size = size
        ),
        many => trn!(
            n = many.len(),
            one = "{n} item ({size})",
            other = "{n} items ({size})",
            size = size
        ),
    }
}

pub(crate) fn op_text(card: &OpCard) -> OpText {
    let what = what(&card.items);
    let from = card.from.describe();
    let to = card.to.as_ref().map(Endpoint::describe);
    let own = |e: &Endpoint, s3: bool| e.own.is_some_and(|t| t.s3 == s3);
    let to_own = |s3: bool| card.to.as_ref().is_some_and(|e| own(e, s3));
    let dirs = card.items.iter().any(|e| e.is_dir);
    let from_ftp = own(&card.from, false);
    let (to_ftp, to_s3) = (to_own(false), to_own(true));
    let s3 = to_s3 || own(&card.from, true);
    let between = card.from.is_server() && card.to.as_ref().is_some_and(Endpoint::is_server);
    let (headline, note, button) = match card.kind {
        OpKind::Copy => (
            tr!(safety, "Copy {what}", what = what),
            if between {
                tr!(
                    safety,
                    "The files pass through this computer's memory, never its disk. Each is written to a temporary name, compared with both servers, then moved into place; existing files are asked about."
                )
            } else if to_s3 {
                tr!(
                    safety,
                    "Each file appears in the bucket only when all of it has arrived; existing files are asked about."
                )
            } else if to_ftp {
                tr!(
                    safety,
                    "Each file is written to a temporary name, checked by name, then renamed; how safe the rename is depends on the server. Existing files are asked about."
                )
            } else {
                tr!(
                    safety,
                    "Each file is written to a temporary name, verified, then moved into place; existing files are asked about."
                )
            }
            .to_string(),
            tr!(button, ctx = "commander card", "Copy").to_string(),
        ),
        OpKind::Move => (
            tr!(safety, "Move {what}", what = what),
            if s3 {
                tr!(
                    safety,
                    "Each source file is deleted only after its copy is checked. Anything that fails, or that the server never confirmed, stays where it is."
                )
            } else if from_ftp && dirs {
                tr!(
                    safety,
                    "Each source file is deleted after a check of its copy: only the size, unless the server offers a checksum. Anything that fails stays where it is. This server may not tell links from folders: files behind a link to a folder are moved too."
                )
            } else if from_ftp || to_ftp {
                tr!(
                    safety,
                    "Each source file is deleted after a check of its copy: only the size, unless the server offers a checksum. Anything that fails stays where it is."
                )
            } else {
                tr!(
                    safety,
                    "Each source file is deleted only after its copy is verified in place; anything that fails stays where it is."
                )
            }
            .to_string(),
            tr!(button, ctx = "commander card", "Move").to_string(),
        ),
        OpKind::Trash => (
            tr!(safety, "Move {what} to the Trash", what = what),
            tr!(safety, "You can restore them from the Trash.").to_string(),
            tr!(button, "Move to Trash").to_string(),
        ),
        OpKind::Delete => {
            let headline = match &card.count {
                Some((_, Some((n, false)))) => trn!(
                    safety,
                    n = *n,
                    one = "Delete {what}, {n} items in all",
                    other = "Delete {what}, {n} items in all",
                    what = what
                ),
                Some((_, Some((n, true)))) => trn!(
                    safety,
                    n = *n,
                    one = "Delete {what}, more than {n} items: too many to delete here",
                    other = "Delete {what}, more than {n} items: too many to delete here",
                    what = what
                ),
                Some((_, None)) => tr!(safety, "Delete {what}, counting…", what = what),
                None => tr!(safety, "Delete {what}", what = what),
            };
            let place = if card.from.here {
                tr!(
                    safety,
                    "There is no Trash for this folder: this is permanent."
                )
            } else if s3 && dirs {
                tr!(
                    safety,
                    "This can't be undone. Objects whose names don't fit a folder view are not deleted: they stay in the bucket."
                )
            } else if from_ftp && dirs {
                // FTP_APP_R1 S3: there is no lstat to stop at a link.
                tr!(
                    safety,
                    "This can't be undone. This server may not tell links from folders: a link to a folder is emptied too."
                )
            } else {
                tr!(safety, "This can't be undone.")
            };
            (
                headline,
                place.to_string(),
                tr!(button, ctx = "files card", "Delete").to_string(),
            )
        }
    };
    OpText {
        headline,
        from: tr!(ctx = "commander card", "From {from}", from = from),
        to: to.map(|t| tr!(ctx = "commander card", "To {to}", to = t)),
        note,
        button,
    }
}

/// Keyboard state of a card: which button is selected, and which destructive one is armed (PROD).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct CardKeys {
    pub selected: Option<usize>,
    pub armed: Option<CardAction>,
}

/// A key or click on a card with `actions` (Tab order, the first is the safe one). Returns the action to run, if any:
/// Enter with nothing selected does nothing; on PROD a destructive button arms first and runs on the second press.
pub(crate) fn card_input(
    state: &mut CardKeys,
    key: NavKey,
    actions: &[CardAction],
    prod: bool,
) -> Option<CardAction> {
    match key {
        NavKey::Ignored | NavKey::ToggleAll => None,
        NavKey::Move(d) => {
            state.selected = move_selection(state.selected, d, actions.len());
            state.armed = None;
            None
        }
        NavKey::Cancel => Some(actions[0]),
        NavKey::Press => {
            let action = *state.selected.and_then(|i| actions.get(i))?;
            card_press(state, action, actions, prod)
        }
    }
}

/// A press of `action` (click, or Enter on the selected button).
pub(crate) fn card_press(
    state: &mut CardKeys,
    action: CardAction,
    actions: &[CardAction],
    prod: bool,
) -> Option<CardAction> {
    if press_outcome(action, prod, state.armed) == PressOutcome::Arm {
        state.armed = Some(action);
        state.selected = actions.iter().position(|&a| a == action);
        return None;
    }
    state.armed = None;
    Some(action)
}

/// One side's list and its loading state.
struct Panel {
    list: FileList,
    focus: FocusHandle,
    generation: u64,
    loading: bool,
    requested: String,
    reselect: Option<String>,
    /// A failed listing: (path, message). The previous listing stays.
    error: Option<(String, String)>,
    /// A listing note (cut at the cap, names left out).
    note: Option<String>,
}

impl Panel {
    fn new(cx: &mut App) -> Panel {
        let mut list = FileList::new();
        list.cursor_on_open = true;
        Panel {
            list,
            focus: cx.focus_handle(),
            generation: 0,
            loading: false,
            requested: String::new(),
            reselect: None,
            error: None,
            note: None,
        }
    }
}

/// An inline field: new folder, rename, or path, in one panel.
enum Edit {
    MakeDir(Side, Field),
    Rename(Side, String, Field),
    Path(Side, Field),
}

impl Edit {
    fn side(&self) -> Side {
        match self {
            Edit::MakeDir(s, _) | Edit::Rename(s, _, _) | Edit::Path(s, _) => *s,
        }
    }

    fn field(&self) -> &Field {
        match self {
            Edit::MakeDir(_, f) | Edit::Rename(_, _, f) | Edit::Path(_, f) => f,
        }
    }
}

pub(crate) struct CommanderView {
    fc: Entity<FileConn>,
    /// The SSH pane whose connection this uses; gone = "the tab closed" (never reconnects elsewhere). `None`: an FTP
    /// or S3 session with a connection of its own.
    source: Option<WeakEntity<TerminalView>>,
    source_title: String,
    /// The cards of an FTP or S3 session (with `source` `None`).
    login: Option<login_card::LoginCards>,
    /// The SSH connection of a files-only tab (with `source` `None`), SFTP-110.
    carrier: Option<carrier::Carrier>,
    /// The "write it in place?" question shown (its transfer) and its keyboard state (R1 B6).
    place_keys: (Option<u64>, CardKeys),
    local: Panel,
    remote: Panel,
    /// The server in the left half, in place of this computer.
    guest: Option<guest::Guest>,
    /// The half whose server's queue is shown, and the one whose question is.
    queue_of: Side,
    ask_of: Side,
    /// Drive letters (Windows): the local panel can show the list of them.
    drives: Option<Drives>,
    /// The drive opened from that list (a mapped drive is shown as its share, which names no letter).
    entered: Option<char>,
    /// The active panel: F5/F6 act from it to the other one. Only a user action changes it.
    active: Side,
    conn: Conn,
    label: String,
    environment: Option<String>,
    home: String,
    card: Option<OpCard>,
    keys: CardKeys,
    card_focus: FocusHandle,
    /// The conflict card shown (its id) and its keyboard state.
    conflict_keys: (Option<u64>, CardKeys),
    came_up: crate::held_key::CameUp,
    edit: Option<Edit>,
    /// An S3 rename in `edit`: the file's size, and on PROD the new name that Enter was pressed for once.
    rename_size: u64,
    rename_armed: Option<String>,
    queue_keys: queue::QueueKeys,
    /// The queue: its height.
    pane: Pane,
    notice: Option<String>,
    /// Files of a server on their way out of the window (SFTP-108).
    out: Outgoing,
    /// Requests for local delete counts (their answers arrive from a background thread).
    local_count: u64,
    width: Rc<Cell<f32>>,
    /// What the last frame was drawn as.
    #[cfg(test)]
    drawn_narrow: Cell<bool>,
    /// The Mac App Store edition, where this Mac's folders are closed until the user chooses one (tests set it).
    store: bool,
    _subs: Vec<Subscription>,
}

impl DragsOut for CommanderView {
    fn outgoing(&mut self) -> &mut Outgoing {
        &mut self.out
    }
}

impl CommanderView {
    /// A mouse button went up: a drag out of the window that nobody took leaves a notice.
    fn drag_released(&mut self, e: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(n) = self.drag_ends(e, window, cx) else {
            return;
        };
        let f5 = tr!(
            ctx = "drag out notice",
            "F5 copies to the folder in the other half."
        );
        self.notice = Some(match n.snapshot {
            Some(_) => format!("{} {f5}", n.text),
            None => n.text,
        });
        cx.notify();
    }
}

impl ListHost for CommanderView {
    fn file_list(&self, side: Side) -> &FileList {
        &self.panel(side).list
    }

    fn file_list_mut(&mut self, side: Side) -> &mut FileList {
        &mut self.panel_mut(side).list
    }

    fn row_pressed(
        &mut self,
        side: Side,
        vi: usize,
        click_count: usize,
        modifiers: Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_active(side, window, cx);
        // A new press: an earlier drag is over.
        self.out.over(cx);
        let list = &mut self.panel_mut(side).list;
        if (modifiers.platform || modifiers.control)
            && list.captions.is_none()
            && let Some(name) = list.entry_at(vi).map(|e| e.name.clone())
            && !list.marked.remove(&name)
        {
            list.marked.insert(name);
        }
        list.selected = Some(vi);
        if click_count >= 2 {
            self.open(side, cx);
        }
        cx.notify();
    }

    fn internal_drop(
        &mut self,
        side: Side,
        dir_name: String,
        files: &DraggedFiles,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.drop_files(side, Some(dir_name), files, window, cx);
    }

    /// Files of a server may leave the window; this computer's go to the other half only.
    fn dragged(&mut self, drag: &DraggedFiles, window: &mut Window, cx: &mut Context<Self>) {
        self.out.over(cx);
        let Some(server) = self.server(drag.side) else {
            return;
        };
        let list = &self.panel(drag.side).list;
        if drag.dir != list.path {
            return;
        }
        let start = DragStart {
            fc: server.fc.clone(),
            label: server.label.to_string(),
            prod: self.prod_of(drag.side),
            dir: drag.dir.clone(),
            entries: crate::drag_out::entries_named(&list.entries, &drag.names),
            leaves: false,
        };
        self.drag_starts(start, window, cx);
    }

    fn files_to_hand_over(&mut self, cx: &mut Context<Self>) -> Option<Vec<(PathBuf, bool)>> {
        self.staged_files(cx)
    }

    fn draggable(&self, side: Side) -> bool {
        self.conn == Conn::Ready
            && self.guest.as_ref().is_none_or(|g| g.conn == Conn::Ready)
            && self.card.is_none()
            && !(side == Side::Local && self.on_drives())
    }
}

impl Focusable for CommanderView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        // An open question has the keyboard again when its tab comes back.
        if self.card.is_some() || self.conflict_keys.0.is_some() || self.place_keys.0.is_some() {
            return self.card_focus.clone();
        }
        self.side_focus(self.active, cx)
    }
}

impl CommanderView {
    pub(crate) fn new(
        fc: Entity<FileConn>,
        source: WeakEntity<TerminalView>,
        source_title: String,
        cx: &mut Context<Self>,
    ) -> CommanderView {
        Self::build(fc, Some(source), source_title, None, cx)
    }

    /// A Commander over the own connection of an FTP or S3 session (PROTO-006, PROTO-007). `name`: the saved
    /// session's.
    pub(crate) fn new_own(
        fc: Entity<FileConn>,
        name: String,
        cx: &mut Context<Self>,
    ) -> CommanderView {
        let s3 = (fc.read(cx).login()).is_some_and(|l| l.target().is_s3());
        let cards = login_card::LoginCards::new(name, s3, cx);
        Self::build(fc, None, String::new(), Some(cards), cx)
    }

    fn build(
        fc: Entity<FileConn>,
        source: Option<WeakEntity<TerminalView>>,
        source_title: String,
        login: Option<login_card::LoginCards>,
        cx: &mut Context<Self>,
    ) -> CommanderView {
        let subs = vec![
            cx.subscribe(&fc, |v: &mut CommanderView, _, ev: &ConnEvent, cx| {
                v.on_conn(Side::Remote, ev, cx)
            }),
            cx.observe(&fc, |_, _, cx| cx.notify()),
            cx.on_release(|v: &mut CommanderView, cx| v.out.stop(cx)),
        ];
        let label = fc.read(cx).label.clone();
        let mut v = CommanderView {
            fc,
            source,
            source_title,
            login,
            carrier: None,
            place_keys: (None, CardKeys::default()),
            local: Panel::new(cx),
            remote: Panel::new(cx),
            guest: None,
            queue_of: Side::Remote,
            ask_of: Side::Remote,
            drives: None,
            entered: None,
            active: Side::Local,
            conn: Conn::Starting,
            label,
            environment: None,
            home: String::new(),
            card: None,
            keys: CardKeys::default(),
            card_focus: cx.focus_handle(),
            conflict_keys: (None, CardKeys::default()),
            came_up: Default::default(),
            edit: None,
            rename_size: 0,
            rename_armed: None,
            queue_keys: queue::QueueKeys::new(cx),
            pane: Pane::new(Place::Commander),
            notice: None,
            out: Outgoing::new(),
            local_count: 0,
            width: Rc::new(Cell::new(1000.0)),
            #[cfg(test)]
            drawn_narrow: Cell::new(false),
            store: crate::edition::STORE,
            _subs: subs,
        };
        v.set_drives(Drives::system());
        if crate::edition::STORE {
            v.start_in_last_folder(crate::grants::last_folder, cx);
        } else {
            let start = local::home().unwrap_or_else(|| PathBuf::from("/"));
            v.list_local(start.display().to_string(), None, cx);
        }
        v.sync_state(cx);
        v
    }

    fn set_drives(&mut self, drives: Option<Drives>) {
        self.local.list.roots_lead_up = drives.is_some();
        self.drives = drives;
    }

    /// The App Store edition starts in the folder the user chose last, else with the offer to choose one. No other folder
    /// is opened unasked, not even Downloads: macOS asks the user first, and until that is answered the read hangs
    /// (BUG-302).
    fn start_in_last_folder(
        &mut self,
        last: impl FnOnce() -> Option<PathBuf> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        self.local.generation += 1;
        let generation = self.local.generation;
        cx.spawn(async move |this, cx| {
            let Some(dir) = cx.background_spawn(async move { last() }).await else {
                return;
            };
            let _ = this.update(cx, |v, cx| {
                if v.guest.is_none() && v.local.generation == generation {
                    v.list_local(dir.display().to_string(), None, cx);
                }
            });
        })
        .detach();
    }

    /// The App Store edition: the user gives the app a folder of this Mac, and the panel opens it.
    fn choose_local_folder(&mut self, cx: &mut Context<Self>) {
        let rx = crate::grants::pick(
            gpui::PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some(tr!(ctx = "file dialog", "Use this folder").into()),
            },
            cx,
        );
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(dir) = paths.into_iter().next()
            {
                let _ = this.update(cx, |v, cx| {
                    v.list_local(dir.display().to_string(), None, cx);
                });
            }
        })
        .detach();
    }

    /// The local panel shows the drives: a place, not a folder. Nothing is read from it or written into it.
    fn on_drives(&self) -> bool {
        self.guest.is_none() && self.local.list.path == drives::PLACE
    }

    /// Why nothing can be done in the local panel: it shows the drives, or (App Store edition) no folder yet.
    fn no_local_folder(&self) -> Option<&'static str> {
        if self.on_drives() {
            Some(drives_refusal())
        } else if self.store && self.guest.is_none() && self.local.list.path.is_empty() {
            Some(tr!("Choose a folder on this Mac first."))
        } else {
            None
        }
    }

    /// Says why, if the local panel shows no folder.
    fn refused_on_drives(&mut self, side: Side) -> bool {
        let why = self.no_local_folder().filter(|_| side == Side::Local);
        if let Some(why) = why {
            self.notice = Some(why.into());
        }
        why.is_some()
    }

    /// Marks in both panels what the other one lacks or has older, and says what wasn't compared (SFTP-103).
    /// Only visible items are marked, as everywhere; nothing is copied.
    fn compare(&mut self, cx: &App) {
        if self.refused_on_drives(Side::Local) {
            return;
        }
        let sides = [&self.local, &self.remote];
        if sides.iter().any(|p| p.loading || p.error.is_some()) {
            self.notice = Some(tr!("Both folders have to be open to compare them.").into());
            return;
        }
        // A name missing from a cut list says nothing about the folder.
        if sides.iter().any(|p| p.note.is_some()) {
            self.notice = Some(
                tr!("Not everything in these folders is shown, so they can't be compared.").into(),
            );
            return;
        }
        // FTP and S3 tell the time of the upload, or a time without its zone.
        let dates = self.transport(cx).is_none();
        let found = compare(&self.local.list.entries, &self.remote.list.entries, dates);
        for (p, names) in [
            (&mut self.local, found.left),
            (&mut self.remote, found.right),
        ] {
            let list = &mut p.list;
            list.marked = (list.view.iter())
                .map(|&i| &list.entries[i].name)
                .filter(|n| names.contains(*n))
                .cloned()
                .collect();
        }
        let marks = [&self.local, &self.remote].map(|p| p.list.marked.len());
        let mut said = vec![if marks == [0, 0] {
            tr!("No differences in the items shown.").to_string()
        } else if let Some(g) = &self.guest {
            tr!(
                "Marked what is missing or older on the other side: {left} on {one}, {right} on {two}.",
                left = marks[0],
                one = g.label,
                right = marks[1],
                two = self.label
            )
        } else if dates {
            tr!(
                "Marked what is missing or older on the other side: {here} here, {there} on the server.",
                here = marks[0],
                there = marks[1]
            )
        } else {
            tr!(
                "Marked what is missing or has another size on the other side: {here} here, {there} on the server.",
                here = marks[0],
                there = marks[1]
            )
        }];
        if dates && found.unknown > 0 {
            said.push(trn!(
                n = found.unknown,
                one = "{n} file differs in size only and is marked on both sides.",
                other = "{n} files differ in size only and are marked on both sides."
            ));
        }
        if found.not_looked_into > 0 {
            said.push(trn!(
                n = found.not_looked_into,
                one = "{n} folder or link on both sides wasn't looked into.",
                other = "{n} folders or links on both sides weren't looked into."
            ));
        }
        if found.clash > 0 {
            said.push(trn!(
                n = found.clash,
                one = "{n} name is a file on one side and a folder on the other.",
                other = "{n} names are a file on one side and a folder on the other."
            ));
        }
        self.notice = Some(said.join(" "));
    }

    /// The connection this Commander shows (one Commander per connection).
    pub(crate) fn connection(&self) -> &Entity<FileConn> {
        &self.fc
    }

    /// The title of the tab: "Commander · user@host"; a files-only session's name.
    pub(crate) fn title(&self) -> String {
        match (&self.login, self.carrier_name()) {
            (Some(f), _) => f.name.clone(),
            (None, Some(name)) => name.to_owned(),
            (None, None) => match &self.guest {
                Some(g) => format!("Commander · {} ↔ {}", g.label, self.label),
                None => format!("Commander · {}", self.label),
            },
        }
    }

    /// The kind of a files-only session's own tab; `None` for a Commander beside an SSH tab.
    pub(crate) fn own_kind(&self, cx: &App) -> Option<myxterm_sessions::Kind> {
        Some(if self.transport(cx)?.s3 {
            myxterm_sessions::Kind::S3
        } else {
            myxterm_sessions::Kind::Ftp
        })
    }

    /// Its connection ends with this tab: FTP, S3, or SSH for files only.
    pub(crate) fn owns_connection(&self) -> bool {
        self.login.is_some() || self.carrier.is_some()
    }

    /// Transfers and file operations that closing this tab would stop, for a Commander with its own connection (one
    /// over an SSH tab's connection leaves them running in that tab).
    pub(crate) fn work_lost_on_close(&self, cx: &App) -> usize {
        if !self.owns_connection() {
            return 0;
        }
        let c = self.fc.read(cx);
        // An upload that waits for "replace it in place?" is not among the active ones.
        c.transfers.active.len() + c.in_place.len() + c.ops_in_flight()
    }

    /// Files whose unfinished upload left something on the server, a few by name, and how many. Nothing but this tab knows
    /// of them.
    pub(crate) fn leftover_names(&self, cx: &App) -> (Vec<String>, usize) {
        let fc = self.fc.read(cx);
        (fc.login()).map_or_else(Default::default, |l| l.leftovers().names(5))
    }

    /// Closing this tab is asked about: it stops work, leaves parts of uploads behind, or cuts a PROD connection
    /// (UI_SPEC §5).
    pub(crate) fn asks_on_close(&self, cx: &App) -> bool {
        self.work_lost_on_close(cx) > 0
            || self.leftover_names(cx).1 > 0
            || self.prod_of(Side::Remote)
                && (self.login.is_some() && self.conn == Conn::Ready || self.carrier_up(cx))
    }

    /// The saved session was edited: its environment applies at once (a session that became PROD is PROD here before
    /// anything else happens); where it connects, from the next connection on, and so does its name when it leads
    /// elsewhere now (BUG-314). From then on, too, a PROD tab is no longer PROD, if the session isn't (BUG-315).
    pub(crate) fn rebind_own(&mut self, e: &myxterm_sessions::Entry, cx: &mut Context<Self>) {
        let Some(f) = self.login.as_mut() else { return };
        f.moved = Some(Box::new(e.clone()));
        let target = Target::of(e);
        self.fc.update(cx, |c, cx| {
            c.follow_environment(e, cx);
            // An edit that left no valid host keeps the old target; opening it again says why.
            if let Ok(t) = target {
                c.set_login_target(t, cx);
            }
        });
        self.follow_name(cx);
        cx.notify();
    }

    /// Takes the name and the environment of the edited session, once this tab is where the session leads.
    fn follow_name(&mut self, cx: &mut Context<Self>) {
        let fc = self.fc.read(cx);
        if let Some(f) = self.login.as_mut()
            && let Some(e) = f.moved.take_if(|e| fc.login_is_at(e))
        {
            f.name = e.name;
            self.fc.update(cx, |c, cx| c.take_environment(cx));
        }
    }

    /// Whether this tab of an FTP or S3 session is where session `e` leads.
    pub(crate) fn login_is_at(&self, e: &myxterm_sessions::Entry, cx: &App) -> bool {
        self.fc.read(cx).login_is_at(e)
    }

    pub(crate) fn label(&self) -> &str {
        &self.label
    }

    /// What has the keyboard when `side` is the active one: its list, or the card in its place.
    fn side_focus(&self, side: Side, cx: &App) -> FocusHandle {
        (side == Side::Remote)
            .then(|| self.login_focus(cx).or_else(|| self.carrier_focus(cx)))
            .flatten()
            .unwrap_or_else(|| self.panel(side).focus.clone())
    }

    /// The more severe one of its servers.
    pub(crate) fn environment(&self) -> Option<String> {
        let guest = self.guest.as_ref().and_then(|g| g.environment.clone());
        crate::workspace::most_severe_env([guest, self.environment.clone()].into_iter())
    }

    fn panel(&self, side: Side) -> &Panel {
        match side {
            Side::Local => &self.local,
            Side::Remote => &self.remote,
        }
    }

    fn panel_mut(&mut self, side: Side) -> &mut Panel {
        match side {
            Side::Local => &mut self.local,
            Side::Remote => &mut self.remote,
        }
    }

    pub(crate) fn is_prod(&self) -> bool {
        self.prod_of(Side::Local) || self.prod_of(Side::Remote)
    }

    fn source_alive(&self) -> bool {
        self.source.as_ref().is_none_or(|s| s.upgrade().is_some())
    }

    fn set_active(&mut self, side: Side, window: &mut Window, cx: &mut Context<Self>) {
        self.active = side;
        let h = self.side_focus(side, cx);
        window.focus(&h, cx);
    }

    fn endpoint(&self, side: Side, path: String, cx: &App) -> Endpoint {
        match self.server(side) {
            None => Endpoint {
                side,
                here: true,
                identity: this_computer().into(),
                env: None,
                path,
                own: None,
            },
            Some(server) => Endpoint {
                side,
                here: false,
                identity: server.label.into(),
                env: server.env.map(str::to_owned),
                path,
                own: self.transport(cx).filter(|_| side == Side::Remote),
            },
        }
    }

    // ---- Connection ----

    fn sync_state(&mut self, cx: &mut Context<Self>) {
        self.follow_name(cx);
        let (conn, home, env, label) = {
            let f = self.fc.read(cx);
            (
                f.conn.clone(),
                f.home.clone(),
                f.environment.clone(),
                f.label.clone(),
            )
        };
        self.label = label; // an FTP session's login name is known only after the sign-in
        let was_ready = self.conn == Conn::Ready;
        self.conn = conn;
        self.home = home.clone();
        self.environment = env;
        self.carrier_state(cx);
        if self.conn == Conn::Ready && !was_ready && self.login.is_some() {
            // What the sign-in had to say stays on screen.
            let notice = self.notice.take();
            self.list_start(home, cx);
            self.notice = notice;
        } else if self.conn == Conn::Ready && !was_ready {
            let start = if self.remote.list.path.is_empty() {
                home
            } else {
                self.remote.list.path.clone()
            };
            self.list_remote(start, None, cx);
        } else if self.conn != Conn::Ready {
            self.remote.loading = false;
            if self.card.as_ref().is_some_and(|c| {
                c.from.side == Side::Remote || c.to.as_ref().is_some_and(|t| t.side == Side::Remote)
            }) {
                self.card = None; // nothing can run on a connection that is gone
            }
        }
    }

    fn on_conn(&mut self, side: Side, e: &ConnEvent, cx: &mut Context<Self>) {
        // Background events never move focus or change the active panel (FTP_COMMANDER_R1 acceptance 7).
        match e.clone() {
            ConnEvent::State if side == Side::Local => self.sync_guest(cx),
            ConnEvent::State => self.sync_state(cx),
            ConnEvent::RemoteHost(_) | ConnEvent::TermFolder(_) | ConnEvent::TempFolder(_) => {}
            // Edits run from the Files dock; its notice line says these.
            // For the tab that asked (preview_view.rs).
            ConnEvent::Preview { .. } | ConnEvent::Insides { .. } | ConnEvent::TabEdit { .. } => {}
            ConnEvent::EditNotice(_) => {}
            ConnEvent::Notice(text) => self.notice = Some(text),
            // The workspace's (it owns the saved sessions).
            ConnEvent::AssignCredential { .. } => {}
            ConnEvent::Error {
                generation,
                message,
            } if side == Side::Remote && self.awaits_start(generation) => {
                self.start_failed(message, cx)
            }
            ConnEvent::NotADirectory { generation, .. }
                if side == Side::Remote && self.awaits_start(generation) =>
            {
                self.start_failed(tr!("not a folder").into(), cx)
            }
            ConnEvent::Listing {
                generation,
                path,
                entries,
                not_shown,
            } if generation == self.panel(side).generation => {
                if let Some(f) = self.login.as_mut().filter(|_| side == Side::Remote) {
                    f.start = None;
                }
                let s3 = self.transport(cx).is_some_and(|t| t.s3);
                let p = self.panel_mut(side);
                p.loading = false;
                p.error = None;
                p.note = not_shown_note(not_shown, entries.len(), s3);
                let select = p.reselect.take();
                p.list.set_listing(path, entries, select);
            }
            ConnEvent::Error {
                generation,
                message,
            } if generation == self.panel(side).generation => {
                let p = self.panel_mut(side);
                p.loading = false;
                p.reselect = None;
                p.error = Some((p.requested.clone(), message));
            }
            ConnEvent::NotADirectory {
                generation, path, ..
            } if generation == self.panel(side).generation => {
                self.panel_mut(side).loading = false;
                self.notice = Some(self.is_a_file(side, &path));
            }
            ConnEvent::OperationFailed {
                generation,
                message,
            } if generation == self.panel(side).generation => self.notice = Some(message),
            ConnEvent::Counted {
                generation,
                items,
                truncated,
            } => {
                if let Some(card) = self.card.as_mut()
                    && card.from.side == side
                    && let Some((g, count)) = card.count.as_mut()
                    && *g == generation
                {
                    *count = Some((items, truncated));
                }
            }
            ConnEvent::TransferEnded(ended) => {
                // Show the result where it landed (and, for moves, where it left).
                if ended.last_into_dir {
                    for side in [Side::Remote, Side::Local] {
                        if !self.panel(side).loading && self.is_open(side) {
                            self.refresh(side, cx);
                        }
                    }
                }
            }
            ConnEvent::Listing { .. }
            | ConnEvent::Error { .. }
            | ConnEvent::NotADirectory { .. }
            | ConnEvent::OperationFailed { .. } => {}
        }
        cx.notify();
    }

    // ---- Listings ----

    fn list_remote(&mut self, path: String, reselect: Option<String>, cx: &mut Context<Self>) {
        self.list_server(Side::Remote, path, reselect, cx);
    }

    /// Lists a folder of the server in half `side`.
    fn list_server(
        &mut self,
        side: Side,
        path: String,
        reselect: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let server = self.server(side).filter(|s| *s.conn == Conn::Ready);
        let Some(fc) = server.map(|s| s.fc.clone()).filter(|_| !path.is_empty()) else {
            return;
        };
        let generation = fc.update(cx, |c, _| {
            let g = c.generation();
            c.list(path.clone(), g).then_some(g)
        });
        let Some(generation) = generation else { return };
        let p = self.panel_mut(side);
        p.generation = generation;
        p.loading = true;
        p.requested = path;
        p.reselect = reselect;
        self.notice = None;
    }

    /// Lists a local folder off the UI thread; a stale answer (the user moved on) is dropped.
    fn list_local(&mut self, path: String, reselect: Option<String>, cx: &mut Context<Self>) {
        // What was asked for before another server took this half.
        if path.is_empty() || self.guest.is_some() {
            return;
        }
        if path == drives::PLACE {
            return self.show_drives(reselect, cx);
        }
        let drives = self.drives.clone();
        let p = &mut self.local;
        p.generation += 1;
        let generation = p.generation;
        p.loading = true;
        p.requested = path.clone();
        p.reselect = reselect;
        cx.spawn(async move |this, cx| {
            let target = PathBuf::from(&path);
            let result = cx
                .background_spawn(async move {
                    match drives {
                        Some(d) => d.list_folder(&target),
                        None => local::list(&target),
                    }
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                let here = v.guest.is_none();
                let p = &mut v.local;
                if !here || p.generation != generation {
                    return;
                }
                p.loading = false;
                match result {
                    Ok(listing) => {
                        p.error = None;
                        p.note = match (listing.truncated, listing.unnamed) {
                            (true, _) => Some(tr!(
                                "Only the first {max} items are shown.",
                                max = local::MAX_LOCAL_ENTRIES
                            )),
                            (false, 0) => None,
                            (false, n) => Some(trn!(
                                n = n,
                                one = "{n} item with names that aren't valid UTF-8 is not shown.",
                                other =
                                    "{n} items with names that aren't valid UTF-8 are not shown."
                            )),
                        };
                        let select = p.reselect.take();
                        p.list.captions = None;
                        p.list.set_listing(
                            listing.path.display().to_string(),
                            listing.entries,
                            select,
                        );
                    }
                    Err(local::LocalError::NotADirectory(_)) => {
                        v.notice = Some(tr!("That's a file, not a folder.").into());
                    }
                    Err(e) => {
                        p.reselect = None;
                        let failed = p.requested.clone();
                        if v.drives.as_ref().is_some_and(|d| d.leads_back(&failed)) {
                            v.notice = Some(e.to_string());
                            let drive = drives::letter_of(&failed).map(|l| format!("{l}:"));
                            v.show_drives(drive, cx);
                        } else {
                            p.error = Some((failed, e.to_string()));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The local panel shows the drives, at once; their labels follow as each drive answers.
    fn show_drives(&mut self, select: Option<String>, cx: &mut Context<Self>) {
        let Some(source) = self.drives.clone() else {
            return;
        };
        let found = source.list();
        let p = &mut self.local;
        p.generation += 1;
        let generation = p.generation;
        p.loading = false;
        p.requested = drives::PLACE.into();
        p.reselect = None;
        p.error = None;
        p.note = None;
        p.list.captions = Some(
            found
                .iter()
                .map(|d| (d.name(), kind_text(d.kind).to_string()))
                .collect(),
        );
        let entries = found
            .iter()
            .map(|d| FileEntry {
                name: d.name(),
                is_dir: true,
                is_symlink: false,
                size: 0,
                mtime: None,
                permissions: None,
            })
            .collect();
        p.list.set_listing(drives::PLACE.into(), entries, select);
        for drive in found {
            let source = source.clone();
            cx.spawn(async move |this, cx| {
                let label = cx
                    .background_spawn(async move { source.label(drive.letter) })
                    .await;
                let Some(label) = label else { return };
                let _ = this.update(cx, |v, cx| {
                    if v.guest.is_some() || v.local.generation != generation {
                        return;
                    }
                    if let Some(captions) = v.local.list.captions.as_mut() {
                        captions
                            .insert(drive.name(), format!("{label} · {}", kind_text(drive.kind)));
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn refresh(&mut self, side: Side, cx: &mut Context<Self>) {
        let path = self.panel(side).list.path.clone();
        self.navigate(side, path, cx);
    }

    fn navigate(&mut self, side: Side, path: String, cx: &mut Context<Self>) {
        match self.is_here(side) {
            true => self.list_local(path, None, cx),
            false => self.list_server(side, path, None, cx),
        }
    }

    fn go_up(&mut self, side: Side, cx: &mut Context<Self>) {
        let path = self.panel(side).list.path.clone();
        let here = self.is_here(side);
        match side {
            Side::Local if self.on_drives() => {
                // Nothing is above the drives; after an error this is the way back to them.
                if self.local.error.is_some() {
                    self.list_local(path, None, cx);
                }
            }
            Side::Local if here && self.drives.is_some() && drives::is_root(&path) => {
                let from = drives::letter_of(&path).or(self.entered);
                let from = from.map(|l| format!("{l}:"));
                self.list_local(drives::PLACE.into(), from, cx);
            }
            Side::Local if here => {
                let p = Path::new(&path);
                if let Some(parent) = local::parent(p) {
                    let came_from = p.file_name().map(|n| n.to_string_lossy().into_owned());
                    self.list_local(parent.display().to_string(), came_from, cx);
                }
            }
            _ => {
                if path.is_empty() || path == "/" {
                    return;
                }
                let came_from = path.rsplit('/').next().map(str::to_string);
                self.list_server(side, parent_remote(&path), came_from, cx);
            }
        }
    }

    /// Enter: opens the folder (or the link to a folder) under the cursor.
    fn open(&mut self, side: Side, cx: &mut Context<Self>) {
        if self.panel(side).list.parent_selected() {
            // `..`: the same as Backspace.
            self.go_up(side, cx);
            return;
        }
        let Some(e) = self.panel(side).list.selected_entry().cloned() else {
            return;
        };
        let dir = self.panel(side).list.path.clone();
        let here = self.is_here(side);
        match side {
            Side::Local if self.on_drives() => {
                if let Some(letter) = drives::letter_of(&e.name) {
                    self.entered = Some(letter);
                    self.list_local(format!("{letter}:\\"), None, cx);
                }
            }
            Side::Local if here => {
                let Some(full) = local::join_name(Path::new(&dir), &e.name) else {
                    return;
                };
                if e.is_dir {
                    self.list_local(full.display().to_string(), None, cx);
                } else if e.is_symlink {
                    // Opening a link is the request to follow it; only a link to a folder is entered.
                    match local::link_target_dir(&full) {
                        Some(real) => self.list_local(real.display().to_string(), None, cx),
                        None => {
                            self.notice = Some(tr!("That link doesn't lead to a folder.").into())
                        }
                    }
                } else {
                    self.notice = Some(self.is_a_file(side, &e.name));
                }
            }
            _ => {
                let Some(full) = join_remote(&dir, &e.name) else {
                    return;
                };
                if e.is_dir || e.is_symlink {
                    self.list_server(side, full, None, cx);
                } else {
                    self.notice = Some(self.is_a_file(side, &e.name));
                }
            }
        }
    }

    // ---- Look at and edit (SFTP-111) ----

    /// The path of `name` in the folder that `side` shows.
    fn path_in(&self, side: Side, name: &str) -> Option<String> {
        let dir = &self.panel(side).list.path;
        match self.is_here(side) {
            true => local::join_name(Path::new(dir), name).map(|p| p.display().to_string()),
            false => join_remote(dir, name),
        }
    }

    /// The selected file of `side`, or why it can't be looked at or edited.
    fn one_file(&self, side: Side, edit: bool, cx: &App) -> Result<(String, String, u64), String> {
        if side == Side::Local && self.on_drives() {
            return Err(drives_refusal().into());
        }
        let list = &self.panel(side).list;
        if let Some(server) = self.server(side) {
            let own = server.fc.read(cx).login().is_some();
            let blocked = crate::file_conn::edit_blocked(server.conn);
            match edit {
                true if own => {
                    return Err(tr!(
                        "Editing needs SFTP: over FTP and S3 a file can't be replaced safely. Copy it to this computer instead."
                    )
                    .into());
                }
                false if matches!(server.conn, Conn::Scp(_)) => {}
                _ => blocked.map_or(Ok(()), Err)?,
            }
        }
        if list.marked.len() > 1 {
            return Err(match edit {
                true => tr!("Several items are selected: select just one file to edit"),
                false => tr!("Several items are selected: select just one file to preview"),
            }
            .into());
        }
        let e = match list.single_target() {
            Some(e) if !e.is_dir => e,
            Some(_) if edit => {
                return Err(tr!("Folders can't be edited: select a file").into());
            }
            Some(_) => return Err(tr!("This is a folder: Enter opens it").into()),
            None if edit => return Err(tr!("Select a file to edit").into()),
            None => return Err(tr!("Select a file to preview").into()),
        };
        let path = self.path_in(side, &e.name);
        // A link's own size says nothing.
        let size = if e.is_symlink { 0 } else { e.size };
        path.map(|p| (p, e.name.clone(), size))
            .ok_or_else(|| tr!("Select a file to preview").into())
    }

    /// F3 and F4: the file of the side that has the keyboard, from there.
    fn show_file(&mut self, side: Side, edit: bool, cx: &mut Context<Self>) {
        self.notice = None;
        let (path, name, size) = match self.one_file(side, edit, cx) {
            Ok(f) => f,
            Err(why) => {
                self.notice = Some(why);
                return cx.notify();
            }
        };
        if edit
            && crate::edit_copy::own_editor()
            && self.in_own_editor(side, &path, &name, size, cx)
        {
            return cx.notify();
        }
        let place = match self.server(side) {
            None => FilePlace::Local,
            Some(server) => FilePlace::Remote(server.fc.clone()),
        };
        cx.emit(match edit {
            true => CommanderEvent::Edit(place, path),
            false => CommanderEvent::Look(place, path),
        });
        cx.notify();
    }

    /// Shift+F3: the selected file of `side` beside the one with the same name in the other half; without one, beside
    /// the file that is selected there. The tab names both (EDIT-002).
    fn compare_files(&mut self, side: Side, cx: &mut Context<Self>) {
        cx.notify();
        self.notice = None;
        let two = (self.one_file(side, false, cx)).and_then(|(path, name, _)| {
            let other = side.other();
            let list = &self.panel(other).list;
            let twin = (list.position_of(&name))
                .and_then(|row| list.entry_at(row))
                .filter(|e| !e.is_dir)
                .and_then(|_| self.path_in(other, &name));
            let there = match twin {
                Some(there) => there,
                None => self.one_file(other, false, cx).map(|(p, ..)| p).map_err(|_| {
                    tr!(
                        "Select the file to compare with in the other half: there is none called \u{201c}{name}\u{201d}.",
                        name = display_name(&name)
                    )
                })?,
            };
            Ok([(side, path), (other, there)])
        });
        let two = match two {
            Ok(two) => two,
            Err(why) => {
                self.notice = Some(why);
                return;
            }
        };
        if [Side::Local, Side::Remote].into_iter().any(|s| {
            self.server(s)
                .is_some_and(|server| server.conn != &Conn::Ready)
        }) {
            self.notice = Some(
                tr!("Files can only be compared when both halves are connected, and not over SCP.")
                    .into(),
            );
            return;
        }
        // The left half stays on the left.
        let mut two = two;
        two.sort_by_key(|(s, _)| *s == Side::Remote);
        let files = two.map(|(s, path)| {
            let place = match self.server(s) {
                None => FilePlace::Local,
                Some(server) => FilePlace::Remote(server.fc.clone()),
            };
            (place, path)
        });
        cx.emit(CommanderEvent::Compare(files));
    }

    /// Opens the file in the user's own editor: one of this computer itself, one of the server as a copy that Files of
    /// the SSH tab offers to upload. `false`: there is no SSH tab that could.
    fn in_own_editor(
        &mut self,
        side: Side,
        path: &str,
        name: &str,
        size: u64,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(server) = self.server(side) else {
            let file = PathBuf::from(path);
            let setting = crate::edit_copy::editor_for(name);
            let task = cx
                .background_spawn(async move { crate::platform::open_in_editor(&setting, &file) });
            cx.spawn(async move |v, cx| {
                if let Err(e) = task.await {
                    let _ = v.update(cx, |v, cx| {
                        v.notice = Some(tr!("The editor didn't start: {e}", e = e));
                        cx.notify();
                    });
                }
            })
            .detach();
            return true;
        };
        let Some(tab) = server.tab.filter(|_| server.alive).map(str::to_owned) else {
            return false;
        };
        let opened = server.fc.clone().update(cx, |c, cx| {
            c.edit_open(path.to_owned(), name.to_owned(), size, cx)
        });
        self.notice = Some(match opened {
            Err(why) => why,
            Ok(()) => tr!(
                "A copy of \u{201c}{name}\u{201d} opens in your editor. When you save it, Files of the tab \u{201c}{tab}\u{201d} offers to upload it.",
                name = display_name(name),
                tab = tab
            ),
        });
        true
    }

    // ---- Operations ----

    /// Why `act` in `dir` of the server can't be done, for a server that has no such thing (S3): said instead of asked
    /// for and refused.
    fn refusal(&self, act: Act, dir: &str, cx: &App) -> Option<&'static str> {
        let why = s3_refuses(act, dir).filter(|_| self.transport(cx).is_some_and(|t| t.s3))?;
        Some(match why {
            Refusal::Buckets => {
                tr!(
                    "Buckets are created, renamed and deleted in the storage service's own console."
                )
            }
            Refusal::OutsideBucket => tr!("Open a bucket first: files can only be inside one."),
            Refusal::FolderRename => {
                tr!(
                    "S3 can't rename a folder. Make a new one and move the files through this computer."
                )
            }
        })
    }

    /// Why a button of the function bar does nothing in the folders that are open now.
    fn bar_refusal(&self, cmd: Cmd, cx: &App) -> Option<&'static str> {
        let on_it = self.active == Side::Local;
        if let Some(why) = self.no_local_folder()
            && match cmd {
                Cmd::Copy | Cmd::Move | Cmd::Compare => true,
                Cmd::MakeDir | Cmd::Delete | Cmd::Mark => on_it,
                _ => false,
            }
        {
            return Some(why);
        }
        if cmd == Cmd::Move && self.guest.is_some() {
            return Some(guest::no_move());
        }
        let act = match (cmd, self.active) {
            (Cmd::MakeDir, Side::Remote) => Act::MakeDir,
            (Cmd::Delete | Cmd::Move, Side::Remote) => Act::TakeAway,
            (Cmd::Copy | Cmd::Move, Side::Local) => Act::Put,
            _ => return None,
        };
        self.refusal(act, &self.remote.list.path, cx)
    }

    fn begin_make_dir(&mut self, side: Side, window: &mut Window, cx: &mut Context<Self>) {
        if self.refused_on_drives(side) {
            return;
        }
        if side == Side::Remote
            && let Some(why) = self.refusal(Act::MakeDir, &self.remote.list.path, cx)
        {
            self.notice = Some(why.into());
            return;
        }
        let f = Field::new("", "", cx);
        self.begin_edit(Edit::MakeDir(side, f), window, cx);
    }

    /// Shows the remote file `target` in its folder, if it is there.
    fn look_at(&mut self, target: &str, cx: &mut Context<Self>) {
        let (dir, name) = target.rsplit_once('/').unwrap_or(("", target));
        let dir = if dir.is_empty() { "/" } else { dir };
        self.list_remote(dir.to_string(), Some(name.to_string()), cx);
        cx.notify();
    }

    /// F5 / F6: the card for copying or moving the active panel's targets to the other panel (or into `into`, a
    /// folder row of the other panel the files were dropped on).
    fn begin_transfer(
        &mut self,
        kind: OpKind,
        from: Side,
        items: Vec<FileEntry>,
        into: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.conn != Conn::Ready {
            self.notice = Some(tr!("The connection isn't ready.").into());
            return;
        }
        if let Some(why) = self.no_copy_between(kind, cx) {
            self.notice = Some(why);
            return;
        }
        // Source or target, the drives are one of the two panels.
        if self.refused_on_drives(Side::Local) {
            return;
        }
        if items.is_empty() {
            return;
        }
        let to_side = from.other();
        let from_path = self.panel(from).list.path.clone();
        let mut to_path = self.panel(to_side).list.path.clone();
        if to_path.is_empty() || from_path.is_empty() {
            return;
        }
        if let Some(sub) = into {
            to_path = match self.is_here(to_side) {
                false => join_remote(&to_path, &sub).unwrap_or(to_path),
                true => local::join_name(Path::new(&to_path), &sub)
                    .map(|p| p.display().to_string())
                    .unwrap_or(to_path),
            };
        }
        let refused = match (from, kind) {
            (Side::Local, _) => self.refusal(Act::Put, &to_path, cx),
            (Side::Remote, OpKind::Move) => self.refusal(Act::TakeAway, &from_path, cx),
            (Side::Remote, _) => None,
        };
        if let Some(why) = refused {
            self.notice = Some(why.into());
            return;
        }
        let card = OpCard {
            kind,
            items,
            from: self.endpoint(from, from_path, cx),
            to: Some(self.endpoint(to_side, to_path, cx)),
            count: None,
        };
        self.show_card(card, window, cx);
    }

    /// F8: delete the active panel's targets (local: to the Trash where one is reachable).
    fn begin_delete(&mut self, side: Side, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_here(side) && !self.is_open(side) {
            self.notice = Some(tr!("The connection isn't ready.").into());
            return;
        }
        if self.refused_on_drives(side) {
            return;
        }
        let items = self.panel(side).list.targets();
        if items.is_empty() {
            return;
        }
        // Q6: over FTP and S3 a folder is emptied file by file with nothing to undo it, so on PROD one folder at a time.
        if side == Side::Remote
            && self.login.is_some()
            && self.is_prod()
            && items.len() > 1
            && items.iter().any(|e| e.is_dir)
        {
            let text = if self.transport(cx).is_some_and(|t| t.s3) {
                tr!(
                    safety,
                    "PROD over S3: delete one folder at a time, without other items marked."
                )
            } else {
                tr!(
                    safety,
                    "PROD over FTP: delete one folder at a time, without other items marked."
                )
            };
            self.notice = Some(text.into());
            return;
        }
        let path = self.panel(side).list.path.clone();
        if side == Side::Remote
            && let Some(why) = self.refusal(Act::TakeAway, &path, cx)
        {
            self.notice = Some(why.into());
            return;
        }
        let kind = if self.is_here(side) && local::has_trash() {
            OpKind::Trash
        } else {
            OpKind::Delete
        };
        let names: Vec<String> = items.iter().map(|e| e.name.clone()).collect();
        let any_dir = items.iter().any(|e| e.is_dir);
        let count = match (self.server(side).map(|s| s.fc.clone()), kind, any_dir) {
            (Some(fc), _, true) => {
                let dir = path.clone();
                let g = fc.update(cx, |c, _| {
                    let g = c.generation();
                    c.count(dir, names.clone(), g);
                    g
                });
                Some((g, None))
            }
            (None, OpKind::Delete, true) => {
                // Counted off the UI thread (a slow or network volume must not freeze the window).
                self.local_count += 1;
                let g = self.local_count;
                let dir = PathBuf::from(&path);
                let names = names.clone();
                cx.spawn(async move |this, cx| {
                    let n = cx
                        .background_spawn(async move { local::count(&dir, &names) })
                        .await;
                    let _ = this.update(cx, |v, cx| {
                        if let Some(card) = v.card.as_mut()
                            && card.from.here
                            && let Some((cg, count)) = card.count.as_mut()
                            && *cg == g
                        {
                            *count = Some(n);
                            cx.notify();
                        }
                    });
                })
                .detach();
                Some((g, None))
            }
            _ => None,
        };
        let card = OpCard {
            kind,
            items,
            from: self.endpoint(side, path, cx),
            to: None,
            count,
        };
        self.show_card(card, window, cx);
    }

    fn show_card(&mut self, card: OpCard, window: &mut Window, cx: &mut Context<Self>) {
        self.keys = CardKeys {
            selected: card.default_button(),
            armed: None,
        };
        self.card = Some(card);
        self.edit = None;
        // A user action opened it: the card takes the keyboard.
        window.focus(&self.card_focus, cx);
        cx.notify();
    }

    fn close_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.card = None;
        self.keys = CardKeys::default();
        if self.card_focus.is_focused(window) {
            let h = self.side_focus(self.active, cx);
            window.focus(&h, cx);
        }
        cx.notify();
    }

    fn card_actions(&self) -> [CardAction; 2] {
        let action = self
            .card
            .as_ref()
            .map_or(CardAction::Cancel, OpCard::action);
        [CardAction::Cancel, action]
    }

    fn card_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = &self.card else { return };
        let prod = card.prod_rule();
        let actions = self.card_actions();
        let k = &ev.keystroke;
        let key = nav_key(k.key.as_str(), k.modifiers.shift);
        if key == NavKey::Ignored {
            return;
        }
        if let Some(action) = card_input(&mut self.keys, key, &actions, prod) {
            self.run_card(action, window, cx);
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn card_clicked(&mut self, action: CardAction, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = &self.card else { return };
        let prod = card.prod_rule();
        let actions = self.card_actions();
        self.keys.selected = actions.iter().position(|&a| a == action);
        if let Some(a) = card_press(&mut self.keys, action, &actions, prod) {
            self.run_card(a, window, cx);
        }
        cx.notify();
    }

    fn run_card(&mut self, action: CardAction, window: &mut Window, cx: &mut Context<Self>) {
        if action == CardAction::Cancel {
            self.close_card(window, cx);
            return;
        }
        let Some(card) = self.card.clone() else {
            return;
        };
        if !card.ready() {
            return; // still counting, or too big: nothing happens
        }
        self.close_card(window, cx);
        let names: Vec<String> = card.items.iter().map(|e| e.name.clone()).collect();
        let side = card.from.side;
        let server = self.server(side).map(|s| s.fc.clone());
        // The half shows what it showed when the card came up.
        if server.is_none() != card.from.here {
            return;
        }
        match (card.kind, server) {
            (OpKind::Copy, Some(from)) if self.guest.is_some() => {
                self.copy_between(side, from, &card, cx);
            }
            (OpKind::Copy | OpKind::Move, _) => {
                let from = side;
                let Some(to) = card.to else { return };
                let mode = if card.kind == OpKind::Move {
                    Mode::Move
                } else {
                    Mode::Copy
                };
                match from {
                    Side::Local => {
                        let dir = PathBuf::from(&card.from.path);
                        let paths: Vec<PathBuf> = names
                            .iter()
                            .filter_map(|n| local::join_name(&dir, n))
                            .collect();
                        self.fc
                            .update(cx, |c, cx| c.upload(paths, to.path.clone(), mode, cx));
                    }
                    Side::Remote => {
                        let items: Vec<(String, String, u64)> = card
                            .items
                            .iter()
                            .filter_map(|e| {
                                join_remote(&card.from.path, &e.name)
                                    .map(|r| (r, e.name.clone(), if e.is_dir { 0 } else { e.size }))
                            })
                            .collect();
                        let dir = PathBuf::from(&to.path);
                        self.fc.update(cx, |c, cx| {
                            c.download(items, dir, mode, ExistingFolder::Merge, cx)
                        });
                    }
                }
                self.panel_mut(from).list.marked.clear();
            }
            (OpKind::Delete, Some(fc)) => {
                let recursive = card.items.iter().any(|e| e.is_dir);
                let dir = card.from.path.clone();
                // Bound to the kinds the card showed (FABLE_FILES_MULTI M1): a name that changed kind is refused.
                let items: Vec<DeleteItem> = card
                    .items
                    .iter()
                    .map(|e| DeleteItem::new(e.name.clone(), e.is_dir))
                    .collect();
                let g = fc.update(cx, |c, _| {
                    let g = c.generation();
                    c.operate(dir, Op::Delete { items, recursive }, g);
                    g
                });
                // The fresh listing after the delete belongs to this panel.
                let p = self.panel_mut(side);
                p.generation = g;
                p.loading = true;
                p.requested = card.from.path;
                p.list.marked.clear();
            }
            (OpKind::Trash | OpKind::Delete, None) => {
                let trash = card.kind == OpKind::Trash;
                let dir = PathBuf::from(&card.from.path);
                let items = card.items.clone();
                let from = card.from.clone();
                self.local.list.marked.clear();
                cx.spawn_in(window, async move |this, cx| {
                    let d = dir.clone();
                    // Err((Some(count), why)): no trash here after all; Err((None, message)): it failed.
                    let result = cx
                        .background_spawn(async move {
                            if trash {
                                local::trash(&d, &names).map_err(|e| match e {
                                    local::TrashError::Unavailable(m) => {
                                        (Some(local::count(&d, &names)), m)
                                    }
                                    local::TrashError::Failed(m) => (None, m),
                                })
                            } else {
                                local::delete_permanently(&d, &names)
                                    .map(|_| ())
                                    .map_err(|m| (None, m))
                            }
                        })
                        .await;
                    let _ = this.update_in(cx, |v, window, cx| {
                        if v.guest.is_some() {
                            if let Err((_, why)) = result {
                                v.notice = Some(why);
                                cx.notify();
                            }
                            return;
                        }
                        match result {
                            Ok(_) => {}
                            // No trash after all (a volume without one): ask again, as a permanent delete.
                            Err((Some(count), why)) => {
                                v.notice = Some(tr!("No Trash here ({why}).", why = why));
                                let card = OpCard {
                                    kind: OpKind::Delete,
                                    items,
                                    from,
                                    to: None,
                                    count: Some((0, Some(count))),
                                };
                                v.show_card(card, window, cx);
                            }
                            Err((None, m)) => v.notice = Some(m),
                        }
                        let p = v.local.list.path.clone();
                        v.list_local(p, None, cx);
                    });
                })
                .detach();
            }
            (OpKind::Trash, Some(_)) => {}
        }
        cx.notify();
    }

    /// Files dropped from the other panel: the F5 card, targeting the drop folder when dropped on a folder row.
    fn drop_files(
        &mut self,
        on: Side,
        into: Option<String>,
        files: &DraggedFiles,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if files.side == on || files.dir != self.panel(files.side).list.path {
            return; // same panel, or the source folder changed since the drag started
        }
        let items: Vec<FileEntry> = self
            .panel(files.side)
            .list
            .entries
            .iter()
            .filter(|e| files.names.contains(&e.name))
            .cloned()
            .collect();
        self.active = files.side;
        self.begin_transfer(OpKind::Copy, files.side, items, into, window, cx);
    }

    // ---- Inline fields ----

    fn begin_edit(&mut self, edit: Edit, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&edit.field().focus, cx);
        // Another name wasn't pressed for.
        cx.subscribe(&edit.field().input, |v, _, _: &InputEvent, cx| {
            v.rename_armed = None;
            cx.notify();
        })
        .detach();
        self.edit = Some(edit);
        cx.notify();
    }

    fn edit_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(side) = self.edit.as_ref().map(Edit::side) else {
            return;
        };
        match field_key(ev) {
            FieldKey::Ignored => return,
            // PROD: the first Enter says what will be copied and deleted, and where; the second does it.
            FieldKey::Submit if self.rename_needs_press(cx) => {
                if !ev.is_held
                    && let Some(Edit::Rename(_, _, f)) = &self.edit
                {
                    self.rename_armed = Some(f.typed(cx));
                }
            }
            FieldKey::Submit if ev.is_held && self.rename_armed.is_some() => {}
            FieldKey::Cancel => {
                self.edit = None;
                let h = self.side_focus(side, cx);
                window.focus(&h, cx);
            }
            FieldKey::Submit => {
                if let Some(edit) = self.edit.take() {
                    let side = edit.side();
                    let h = self.side_focus(side, cx);
                    window.focus(&h, cx);
                    self.submit_edit(edit, cx);
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// A rename on a PROD S3 server that hasn't been pressed for with this very name. It deletes the old one.
    fn rename_needs_press(&self, cx: &App) -> bool {
        let Some(Edit::Rename(Side::Remote, from, f)) = &self.edit else {
            return false;
        };
        let to = f.typed(cx);
        self.is_prod()
            && self.is_s3(cx)
            && !to.is_empty()
            && to != *from
            && self.rename_armed.as_ref() != Some(&to)
    }

    fn submit_edit(&mut self, edit: Edit, cx: &mut Context<Self>) {
        match edit {
            Edit::Path(side, f) => {
                let typed = f.typed(cx);
                if typed.is_empty() {
                    return;
                }
                if self.is_here(side) && self.drives.is_some() {
                    self.entered = drives::letter_of(&typed);
                    if let Some(root) = drives::typed_root(&typed) {
                        return self.navigate(side, root, cx);
                    }
                    // Among the drives there is no folder to start a relative path from.
                    if self.on_drives()
                        && self.entered.is_none()
                        && !Path::new(&typed).is_absolute()
                        && !typed.starts_with(r"\\")
                    {
                        self.notice = Some(drives_refusal().into());
                        return;
                    }
                }
                if self.is_here(side)
                    && !Path::new(&typed).is_absolute()
                    && self.refused_on_drives(side)
                {
                    return;
                }
                let target = match self.server(side) {
                    Some(_) if typed.starts_with('/') => typed,
                    Some(s) if typed == "~" => s.home.to_owned(),
                    Some(s) => match typed.strip_prefix("~/") {
                        Some(rest) => format!("{}/{rest}", s.home.trim_end_matches('/')),
                        None => {
                            let dir = &self.panel(side).list.path;
                            format!("{}/{typed}", dir.trim_end_matches('/'))
                        }
                    },
                    None => {
                        let p = PathBuf::from(&typed);
                        if p.is_absolute() {
                            typed
                        } else {
                            PathBuf::from(&self.local.list.path)
                                .join(p)
                                .display()
                                .to_string()
                        }
                    }
                };
                self.navigate(side, target, cx);
            }
            Edit::MakeDir(side, f) => {
                let name = f.typed(cx);
                if name.is_empty() || self.refused_on_drives(side) {
                    return;
                }
                let dir = self.panel(side).list.path.clone();
                match self.server(side).map(|s| s.fc.clone()) {
                    Some(fc) => {
                        if join_remote(&dir, &name).is_none() {
                            self.notice =
                                Some(tr!("“{name}” isn't a valid folder name", name = name));
                            return;
                        }
                        let g = fc.update(cx, |c, _| {
                            let g = c.generation();
                            c.mkdir(dir.clone(), name.clone(), g);
                            g
                        });
                        let p = self.panel_mut(side);
                        p.generation = g;
                        p.loading = true;
                        p.requested = dir;
                        p.reselect = Some(name);
                    }
                    None => self.local_op(
                        move |d| local::make_dir(d, &name).map(|_| Some(name.clone())),
                        dir,
                        cx,
                    ),
                }
            }
            Edit::Rename(side, from, f) => {
                let to = f.typed(cx);
                if to.is_empty() || to == from || self.refused_on_drives(side) {
                    return;
                }
                let dir = self.panel(side).list.path.clone();
                match self.server(side).map(|s| s.fc.clone()) {
                    Some(fc) => {
                        let g = fc.update(cx, |c, _| {
                            let g = c.generation();
                            c.operate(
                                dir.clone(),
                                Op::Rename {
                                    from,
                                    to: to.clone(),
                                },
                                g,
                            );
                            g
                        });
                        let p = self.panel_mut(side);
                        p.generation = g;
                        p.loading = true;
                        p.requested = dir;
                        p.reselect = Some(to);
                    }
                    None => self.local_op(
                        move |d| local::rename(d, &from, &to).map(|()| Some(to.clone())),
                        dir,
                        cx,
                    ),
                }
            }
        }
    }

    /// Runs a local file operation off the UI thread, then lists the folder again (selecting what it returns).
    fn local_op(
        &mut self,
        op: impl FnOnce(&Path) -> Result<Option<String>, String> + Send + 'static,
        dir: String,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let d = PathBuf::from(&dir);
            let result = cx.background_spawn(async move { op(&d) }).await;
            let _ = this.update(cx, |v, cx| {
                let select = match result {
                    Ok(s) => s,
                    Err(m) => {
                        v.notice = Some(m);
                        None
                    }
                };
                v.list_local(dir, select, cx);
            });
        })
        .detach();
    }

    // ---- Keys ----

    fn list_key(
        &mut self,
        side: Side,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let k = combo(&ev.keystroke);
        let Some(cmd) = command_for(&k) else {
            // A letter jumps to the next name starting with it.
            if let Some(ch) = ev.keystroke.key_char.as_deref()
                && !ev.keystroke.modifiers.platform
                && !ev.keystroke.modifiers.control
                && ch.chars().count() == 1
                && ch.chars().all(|c| !c.is_control() && c != ' ')
            {
                self.panel_mut(side).list.jump_to_prefix(ch);
                cx.stop_propagation();
                cx.notify();
            }
            return;
        };
        self.active = side;
        // Nothing to mark among the drives.
        if matches!(cmd, Cmd::Mark | Cmd::MarkAll | Cmd::Extend(_)) && self.refused_on_drives(side)
        {
            cx.stop_propagation();
            cx.notify();
            return;
        }
        match cmd {
            Cmd::Queue if self.enter_queue(window, cx) => {}
            Cmd::SwitchPanel | Cmd::Queue => {
                let other = side.other();
                self.set_active(other, window, cx);
            }
            Cmd::Open => self.open(side, cx),
            Cmd::Up => self.go_up(side, cx),
            Cmd::Mark => self.panel_mut(side).list.toggle_mark_and_advance(),
            Cmd::MarkAll => self.panel_mut(side).list.mark_all(),
            Cmd::Extend(d) => self.panel_mut(side).list.extend_mark(d),
            Cmd::Cursor(d) => self.panel_mut(side).list.move_cursor(d),
            Cmd::Home => self.panel_mut(side).list.select(0),
            Cmd::End => self.panel_mut(side).list.select(usize::MAX),
            Cmd::Copy | Cmd::Move => {
                let kind = if cmd == Cmd::Copy {
                    OpKind::Copy
                } else {
                    OpKind::Move
                };
                let items = self.panel(side).list.targets();
                self.begin_transfer(kind, side, items, None, window, cx);
            }
            Cmd::MakeDir => self.begin_make_dir(side, window, cx),
            Cmd::Delete => self.begin_delete(side, window, cx),
            Cmd::Rename if self.refused_on_drives(side) => {}
            Cmd::Rename => {
                let selected = self.panel(side).list.selected_entry();
                let folder = selected.is_some_and(|e| e.is_dir);
                let refused = (side == Side::Remote && selected.is_some())
                    .then(|| self.refusal(Act::Rename { folder }, &self.remote.list.path, cx))
                    .flatten();
                if let Some(why) = refused {
                    self.notice = Some(why.into());
                } else if let Some((name, size)) = selected.map(|e| (e.name.clone(), e.size)) {
                    self.rename_size = size;
                    self.rename_armed = None;
                    let f = Field::rename(&name, cx);
                    self.begin_edit(Edit::Rename(side, name, f), window, cx);
                }
            }
            Cmd::View | Cmd::Edit => self.show_file(side, cmd == Cmd::Edit, cx),
            Cmd::Refresh => self.refresh(side, cx),
            Cmd::EditPath => {
                let f = Field::new(&self.path_for_field(side), "", cx);
                self.begin_edit(Edit::Path(side, f), window, cx);
            }
            Cmd::ToggleHidden => self.panel_mut(side).list.toggle_hidden(),
            Cmd::Compare => self.compare(cx),
            Cmd::CompareFiles => self.compare_files(side, cx),
            Cmd::Server => self.pick_server(cx),
            Cmd::Escape => {
                // A conflict question on screen is answered first, with Skip (S8.05: Esc is the safe choice even
                // while the keyboard is on a list, not on the card).
                if let Some((asks, id)) = self.question(cx)
                    && self.card.is_none()
                {
                    self.ask_of = asks;
                    self.answer_conflict(id, CardAction::Skip, window, cx);
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                let list = &mut self.panel_mut(side).list;
                if !list.marked.is_empty() {
                    list.marked.clear();
                } else {
                    self.notice = None;
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    // ---- Conflict questions (shared with the Files dock) ----

    fn conflict_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.conflict_keys.0 else {
            return;
        };
        let k = &ev.keystroke;
        let key = nav_key(k.key.as_str(), k.modifiers.shift);
        if key == NavKey::Ignored {
            return;
        } else if (self.came_up).takes_no_key(cx.background_executor().now()) {
            // Typed for the list.
        } else if key == NavKey::ToggleAll {
            self.asking().update(cx, |c, cx| c.toggle_apply_all(cx));
        } else if let Some(a) = {
            let prod = self.prod_of(self.ask_of);
            card_input(&mut self.conflict_keys.1, key, CONFLICT_ACTIONS, prod)
        } && !(a == CardAction::NewerOnly && self.inexact_times(cx))
        {
            self.answer_conflict(id, a, window, cx);
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// The server's times are a listing's approximation, so "newer" can't be told (R1 M7).
    fn inexact_times(&self, cx: &App) -> bool {
        self.fc
            .read(cx)
            .login_caps()
            .is_some_and(|c| !c.exact_mtime)
    }

    fn answer_conflict(
        &mut self,
        id: u64,
        a: CardAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let refocus = self.card_focus.is_focused(window);
        self.asking()
            .update(cx, |c, cx| c.resolve(id, conflict_choice(a), cx));
        self.conflict_keys = (None, CardKeys::default());
        (self.came_up).answered(cx.background_executor().now());
        if refocus {
            let h = self.side_focus(self.active, cx);
            window.focus(&h, cx);
        }
    }

    /// Keeps the conflict card's keyboard state in step with the shared queue's oldest question. Like the Files dock,
    /// a new question takes the keyboard only if the Commander already has it (never from the terminal or another
    /// tab), with the safe default (Skip; nothing on PROD), and the active panel never changes.
    fn sync_conflict(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let question = self.question(cx);
        let was = self.ask_of;
        self.ask_of = question.map_or(self.queue_of, |(side, _)| side);
        let top = question.map(|(_, id)| id);
        // The two servers count their transfers apart.
        if self.conflict_keys.0 != top || top.is_some() && self.ask_of != was {
            let had_card = self.card_focus.is_focused(window);
            self.conflict_keys = (
                top,
                CardKeys {
                    selected: crate::files_panel::default_selection(self.prod_of(self.ask_of)),
                    armed: None,
                },
            );
            let ours = self.local.focus.is_focused(window) || self.remote.focus.is_focused(window);
            let took = top.is_some() && self.card.is_none() && (ours || had_card);
            (self.came_up).shown(took, cx.background_executor().now());
            if top.is_some() && self.card.is_none() && ours {
                window.focus(&self.card_focus, cx);
            } else if top.is_none() && had_card && self.card.is_none() {
                let h = self.side_focus(self.active, cx);
                window.focus(&h, cx);
            }
        }
    }

    /// The first listing of a connection of its own: where the user was, if it is still the same server and login; else the
    /// session's start folder, else the login folder.
    fn list_start(&mut self, home: String, cx: &mut Context<Self>) {
        let Some(target) = self.fc.read(cx).login().map(|l| l.target().clone()) else {
            return;
        };
        let folder = target.start_folder().map(str::to_string);
        let Some(f) = self.login.as_mut() else { return };
        let same = f.listed.as_ref().is_some_and(|l| l.same_files(&target));
        f.listed = Some(target);
        f.start = None;
        if same && !self.remote.list.path.is_empty() {
            let path = self.remote.list.path.clone();
            return self.list_remote(path, None, cx);
        }
        // Another server's files are never on screen under this one's name.
        let mut list = FileList::new();
        list.cursor_on_open = true;
        self.remote.list = list;
        self.remote.error = None;
        match folder {
            Some(dir) => {
                self.list_remote(dir.clone(), None, cx);
                let g = self.remote.generation;
                if let Some(f) = self.login.as_mut() {
                    f.start = Some((g, dir));
                }
            }
            None => self.list_remote(home, None, cx),
        }
    }

    fn awaits_start(&self, generation: u64) -> bool {
        self.login
            .as_ref()
            .and_then(|f| f.start.as_ref())
            .is_some_and(|(g, _)| *g == generation)
    }

    /// The session's start folder can't be shown: the login folder instead, and why.
    fn start_failed(&mut self, why: String, cx: &mut Context<Self>) {
        let Some((_, dir)) = self.login.as_mut().and_then(|f| f.start.take()) else {
            return;
        };
        let home = self.home.clone();
        self.list_remote(home, None, cx);
        self.notice = Some(tr!(
            "Couldn't open the start folder {folder}: {why}. This is the folder the server opened.",
            folder = display_name(&dir),
            why = why
        ));
    }

    // ---- "Write it in place?" (R1 B6: a server that takes no temporary file) ----

    /// Like [`Self::sync_conflict`], for the shown in-place question. Nothing is ever selected.
    fn sync_place(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let top = {
            let c = self.fc.read(cx);
            (self.login.is_some() && c.transfers.conflicts.is_empty())
                .then(|| c.in_place.shown().map(|a| a.id))
                .flatten()
        };
        if self.place_keys.0 == top {
            return;
        }
        let had_card = self.card_focus.is_focused(window);
        self.place_keys = (top, CardKeys::default());
        if self.card.is_some() || self.conflict_keys.0.is_some() {
            return;
        }
        let ours = self.local.focus.is_focused(window) || self.remote.focus.is_focused(window);
        let took = top.is_some() && (ours || had_card);
        (self.came_up).shown(took, cx.background_executor().now());
        if top.is_some() && ours {
            window.focus(&self.card_focus, cx);
        } else if top.is_none() && had_card {
            let h = self.side_focus(self.active, cx);
            window.focus(&h, cx);
        }
    }

    fn place_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.place_keys.0 else { return };
        let k = &ev.keystroke;
        let key = nav_key(k.key.as_str(), k.modifiers.shift);
        if key == NavKey::Ignored {
            return;
        }
        let prod = self.is_prod();
        if (self.came_up).takes_no_key(cx.background_executor().now()) {
            // Typed for the list.
        } else if let Some(a) = card_input(&mut self.place_keys.1, key, &PLACE_ACTIONS, prod) {
            self.answer_place(id, a, window, cx);
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn answer_place(
        &mut self,
        id: u64,
        a: CardAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let refocus = self.card_focus.is_focused(window);
        self.fc.update(cx, |c, cx| {
            if a == CardAction::Overwrite {
                c.replace_in_place(id, cx)
            } else {
                c.keep_in_place(id, cx)
            }
        });
        self.place_keys = (None, CardKeys::default());
        (self.came_up).answered(cx.background_executor().now());
        if refocus {
            let h = self.side_focus(self.active, cx);
            window.focus(&h, cx);
        }
    }
}

#[cfg(test)]
impl CommanderView {
    pub(crate) fn local_names(&self) -> Vec<String> {
        let l = &self.local.list;
        l.entries.iter().map(|e| e.name.clone()).collect()
    }

    pub(crate) fn remote_names(&self) -> Vec<String> {
        self.remote
            .list
            .entries
            .iter()
            .map(|e| e.name.clone())
            .collect()
    }

    pub(crate) fn notice_text(&self) -> Option<String> {
        self.notice.clone()
    }

    pub(crate) fn drawn_narrow_for_test(&self) -> bool {
        self.drawn_narrow.get()
    }

    #[cfg(test)]
    pub(crate) fn card_focus_for_test(&self) -> FocusHandle {
        self.card_focus.clone()
    }

    /// How many buttons the operation card has, while it is there.
    pub(crate) fn card_actions_for_test(&self) -> Option<usize> {
        self.card.as_ref().map(|_| self.card_actions().len())
    }

    /// The operation card is there and its second button does something.
    pub(crate) fn card_ready_for_test(&self) -> bool {
        self.card.as_ref().is_some_and(OpCard::ready)
    }

    pub(crate) fn mark_for_test(&mut self, names: &[&str]) {
        self.active = Side::Remote;
        self.remote.list.marked = names.iter().map(|n| n.to_string()).collect();
    }

    pub(crate) fn mark_local_for_test(&mut self, names: &[&str]) {
        self.active = Side::Local;
        self.local.list.marked = names.iter().map(|n| n.to_string()).collect();
    }

    pub(crate) fn cursor_for_test(&mut self, name: &str) {
        self.active = Side::Remote;
        let l = &mut self.remote.list;
        l.marked.clear();
        let row = l.position_of(name).expect("listed");
        l.select(row);
    }

    pub(crate) fn go_remote_for_test(&mut self, dir: &str, cx: &mut Context<Self>) {
        self.list_remote(dir.to_string(), None, cx);
    }

    #[cfg(test)]
    pub(crate) fn clear_notice_for_test(&mut self) {
        self.notice = None;
    }

    #[cfg(test)]
    pub(crate) fn own_line_for_test(&self, cx: &App) -> String {
        self.own_connection_whole(cx)
    }

    #[cfg(test)]
    pub(crate) fn selected_for_test(&self) -> Option<String> {
        Some(self.remote.list.selected_entry()?.name.clone())
    }

    #[cfg(test)]
    pub(crate) fn set_drives_for_test(&mut self, drives: Drives) {
        self.set_drives(Some(drives));
    }

    /// A computer without drive letters, whose folder stays on screen.
    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn no_drives_for_picture(&mut self) {
        self.set_drives(None);
    }

    pub(crate) fn go_local_for_test(&mut self, dir: &Path, cx: &mut Context<Self>) {
        self.list_local(dir.display().to_string(), None, cx);
    }

    pub(crate) fn delete_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.begin_delete(Side::Remote, window, cx);
        cx.notify();
    }

    pub(crate) fn newer_only_for_test(&self) -> usize {
        CONFLICT_ACTIONS
            .iter()
            .position(|a| *a == CardAction::NewerOnly)
            .expect("a button")
    }

    pub(crate) fn conflict_selected_for_test(&self) -> Option<usize> {
        self.conflict_keys.1.selected
    }

    pub(crate) fn local_focus_for_test(&self) -> FocusHandle {
        self.local.focus.clone()
    }
}

/// The in-place card's buttons, the safe one first.
const PLACE_ACTIONS: [CardAction; 2] = [CardAction::Skip, CardAction::Overwrite];

// ---------- Rendering ----------

fn segment(id: (&'static str, usize), on: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(24.0))
        .px(px(10.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .rounded(px(size::R_MD))
        .cursor_pointer()
        .text_size(px(size::UI_SECONDARY))
        .when(on, |d| {
            d.bg(c(color::RAISED))
                .border_1()
                .border_color(c(color::BORDER))
                .text_color(c(color::TEXT))
        })
        .when(!on, |d| {
            d.text_color(c(color::TEXT_SECONDARY))
                .hover(|s| s.text_color(c(color::TEXT)))
        })
}

fn card_button(
    id: (&'static str, usize),
    label: String,
    danger: bool,
    selected: bool,
    armed: bool,
    enabled: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(28.0))
        .px(px(12.0))
        .flex_none()
        .flex()
        .items_center()
        .rounded(px(size::R_MD))
        .text_size(px(size::UI_TEXT))
        .font_weight(FontWeight::MEDIUM)
        .bg(c(color::RAISED))
        .border_1()
        .border_color(c(color::BORDER))
        .text_color(c(if danger {
            color::PROD_TEXT
        } else {
            color::TEXT
        }))
        .when(armed, |d| {
            d.bg(c(color::PROD))
                .text_color(c(color::ON_FILL))
                .font_weight(FontWeight::SEMIBOLD)
        })
        .when(selected, |d| d.shadow(theme::focus_ring()))
        .when(!enabled, |d| d.opacity(0.45))
        .when(enabled, |d| {
            d.cursor_pointer().hover(|s| s.bg(c(color::HOVER)))
        })
        .child(label)
}

impl CommanderView {
    /// The panel's identity header. Remote: the non-hideable strip (user@host, environment plate, SFTP, the tab it
    /// rides on); local: "This computer" in the neutral local colour. The active panel has an accent top line.
    fn panel_header(
        &self,
        side: Side,
        width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let active = self.active == side;
        let hc = !theme::tints();
        let alive = self.source_alive();
        let transport = self.transport(cx);
        let (kind, lost) = match self.carrier {
            Some(_) => self.carrier_plates(cx),
            None => ("SFTP", self.conn != Conn::Ready),
        };
        let mut row = div()
            .id(("cmd-header", side as usize))
            .relative()
            .h(px(HEADER_H))
            .flex_none()
            .flex()
            .items_center()
            .bg(c(color::SURFACE))
            .border_b_1()
            .border_color(c(color::SEPARATOR))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, _: &MouseDownEvent, window, cx| {
                    v.set_active(side, window, cx);
                    cx.notify();
                }),
            )
            .when(active, |d| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(2.0))
                        .bg(c(if hc { color::TEXT } else { color::ACCENT })),
                )
            });
        if let Some(b) = (self.server(side)).and_then(|s| crate::workspace::band(s.env, true)) {
            row = row.child(b);
        }
        let text_col = if active {
            color::TEXT
        } else {
            color::TEXT_SECONDARY
        };
        let inner = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .px(px(10.0))
            .flex()
            .items_center()
            .gap(px(8.0));
        let inner = match side {
            Side::Local if self.guest.is_some() => inner.children(self.guest_identity(active, cx)),
            Side::Local => inner
                .child(icon("desktop", 16.0, color::TEXT_SECONDARY))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(px(size::UI_TEXT))
                        .text_color(c(text_col))
                        .when(active, |d| d.font_weight(FontWeight::SEMIBOLD))
                        .child(this_computer()),
                )
                .child(plate("LOCAL".into(), color::LOCAL, false))
                .children(self.server_link(cx)),
            Side::Remote if transport.is_some() => {
                inner.child(self.own_identity(width, active, cx))
            }
            Side::Remote => inner
                .child(icon("server", 16.0, color::TEXT_SECONDARY))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(size::UI_TEXT))
                        .text_color(c(text_col))
                        .when(active, |d| d.font_weight(FontWeight::SEMIBOLD))
                        .child(self.label.clone()),
                )
                .when_some(self.environment.as_deref(), |d, env| {
                    d.child(env_plate(env, true))
                })
                .child(plate(kind.into(), color::TEXT_TERTIARY, false))
                .when(lost, |d| {
                    d.child(plate("DISCONNECTED".into(), color::WARN, false))
                })
                .child(div().flex_1().min_w_0())
                .child(
                    div()
                        .flex_none()
                        .max_w(px(260.0))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(px(size::CAPTION))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(if self.carrier.is_some() {
                            String::new()
                        } else if alive {
                            tr!("via tab {title}", title = self.source_title)
                        } else {
                            tr!("its tab was closed").to_string()
                        }),
                ),
        };
        row.child(inner)
    }

    /// The identity of a files-only session's own connection: who, where and whether production in the first line, the
    /// region and a certificate the user trusted at the start of the second. Neither is what gives way when it is narrow
    /// (S3 stage 2b review, S5).
    fn own_identity(&self, width: f32, active: bool, cx: &Context<Self>) -> gpui::AnyElement {
        let Some(t) = self.transport(cx) else {
            return div().into_any_element();
        };
        let (word, warn) = login_card::transport_plate(t);
        let env = self.environment.as_deref();
        let label = self.strip_label(width, cx);
        let (facts, rest) = self.own_connection_line(cx);
        let whole = self.own_connection_whole(cx);
        div()
            .id("cmd-identity")
            .debug_selector(|| "cmd-identity".into())
            .aria_label(whole.clone())
            .tooltip(tip(whole, &[]))
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(icon(
                (self.own_kind(cx)).map_or("server", crate::workspace::kind_icon),
                16.0,
                color::TEXT_SECONDARY,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .h(px(18.0))
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .font_family(theme::MONO_FONT)
                                    .text_size(px(size::UI_SECONDARY))
                                    .text_color(c(if active {
                                        color::TEXT
                                    } else {
                                        color::TEXT_SECONDARY
                                    }))
                                    .when(active, |d| d.font_weight(FontWeight::SEMIBOLD))
                                    .child(label),
                            )
                            .when_some(env, |d, env| d.child(env_plate(env, true)))
                            // Never hidden and never colour alone: the word says it (UI_SPEC §3, R1 Q3).
                            .child(plate(
                                word.into(),
                                if warn {
                                    color::WARN
                                } else {
                                    color::TEXT_TERTIARY
                                },
                                false,
                            ))
                            .when(self.conn != Conn::Ready, |d| {
                                d.child(plate("DISCONNECTED".into(), color::WARN, false))
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(5.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(size::TAG))
                            .line_height(px(14.0))
                            .text_color(c(color::TEXT_TERTIARY))
                            .children((!facts.is_empty()).then(|| {
                                div()
                                    .debug_selector(|| "cmd-identity-facts".into())
                                    .flex_none()
                                    .text_color(c(color::TEXT_SECONDARY))
                                    .child(format!("{facts} \u{b7}"))
                            }))
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(rest),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// The label as far as a panel of `width` has room for it beside the plates.
    fn strip_label(&self, width: f32, cx: &App) -> String {
        let plate = |s: &str| s.chars().count() as f32 * 7.5 + 18.0;
        let mut taken = 20.0 + 16.0 + 8.0;
        taken +=
            (self.environment.as_deref()).map_or(0.0, |e| plate(&crate::workspace::env_label(e)));
        taken += (self.transport(cx)).map_or(0.0, |t| plate(login_card::transport_plate(t).0));
        if self.conn != Conn::Ready {
            taken += plate("DISCONNECTED");
        }
        let room = ((width - taken) / crate::file_list::MONO_CHAR_PX).max(0.0);
        myxterm_file_login::fit_label(&self.label, room as usize)
    }

    fn path_row(
        &self,
        side: Side,
        width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let p = self.panel(side);
        let row = div()
            .id(("cmd-path", side as usize))
            .relative()
            .h(px(BAR_H))
            .flex_none()
            .px(px(8.0))
            .flex()
            .items_center()
            .gap(px(2.0))
            .border_b_1()
            .border_color(c(color::SEPARATOR))
            .font_family(theme::MONO_FONT)
            .text_size(px(size::UI_SECONDARY));
        if let Some(Edit::Path(s, f)) = &self.edit
            && *s == side
        {
            let focused = f.focus.is_focused(window);
            return row
                .child(Self::field_box(
                    ("cmd-path-field", side as usize),
                    f,
                    focused,
                    cx,
                ))
                .child(
                    div()
                        .flex_none()
                        .pl(px(4.0))
                        .flex()
                        .gap(px(2.0))
                        .child(keycap("↵"))
                        .child(keycap("esc")),
                )
                .into_any_element();
        }
        if p.list.path.is_empty() {
            return row
                .child(div().text_color(c(color::TEXT_TERTIARY)).child("—"))
                .into_any_element();
        }
        let all = match self.is_here(side) {
            false => crumbs(&p.list.path),
            true => self.local_path_crumbs(),
        };
        let inner = (width - 16.0).max(80.0);
        let (start, collapsed) = fit_crumbs(&all, inner - 24.0);
        let last = all.len() - 1;
        let mut row = row
            .cursor_text()
            .tooltip(tip(
                tr!(ctx = "commander", "Edit path"),
                keys::EDIT_PATH_CAPS,
            ))
            .on_click(cx.listener(move |v, _, window, cx| {
                let f = Field::new(&v.path_for_field(side), "", cx);
                v.set_active(side, window, cx);
                v.begin_edit(Edit::Path(side, f), window, cx);
            }));
        let mut shown: Vec<usize> = vec![0];
        shown.extend(start..all.len());
        if all.len() == 1 {
            shown = vec![0];
        }
        for (n, &i) in shown.iter().enumerate() {
            if n == 1 && collapsed {
                row = row.child(
                    div()
                        .px(px(4.0))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child("…"),
                );
            }
            if n > 0 {
                row = row.child(icon("chevron-right", 12.0, color::TEXT_TERTIARY));
            }
            let (label, target) = all[i].clone();
            let is_last = i == last;
            let label = if is_last {
                let room = ((inner - 60.0) / MONO_CHAR_PX).max(6.0) as usize;
                middle_ellipsis(&label, room).unwrap_or(label)
            } else {
                label
            };
            row = row.child(
                div()
                    .id(("cmd-crumb", i * 2 + side as usize))
                    .flex_none()
                    .px(px(4.0))
                    .rounded(px(size::R_SM))
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .hover(|s| s.bg(c(color::HOVER)))
                    .text_color(c(if is_last {
                        color::TEXT
                    } else {
                        color::TEXT_SECONDARY
                    }))
                    .when(is_last, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .on_click(cx.listener(move |v, _, window, cx| {
                        cx.stop_propagation();
                        v.set_active(side, window, cx);
                        v.navigate(side, target.clone(), cx);
                        cx.notify();
                    }))
                    .child(label),
            );
        }
        row.when(p.loading, |d| {
            d.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(px(-1.0))
                    .h(px(2.0))
                    .bg(c(color::ACCENT).opacity(0.7)),
            )
        })
        .into_any_element()
    }

    /// The local breadcrumbs; with drive letters "This PC" comes first and leads to the drives from everywhere.
    fn local_path_crumbs(&self) -> Vec<(String, String)> {
        let path = &self.local.list.path;
        let mut all = Vec::new();
        if self.drives.is_some() {
            let this_pc = tr!(ctx = "commander", "This PC");
            all.push((this_pc.to_string(), drives::PLACE.to_string()));
        }
        if !self.on_drives() {
            all.extend(local_crumbs(Path::new(path)));
        }
        all
    }

    /// What the path field starts with: the list of drives has no path to edit.
    fn path_for_field(&self, side: Side) -> String {
        let path = &self.panel(side).list.path;
        if side == Side::Local && self.on_drives() {
            String::new()
        } else {
            path.clone()
        }
    }

    fn field_box(
        id: (&'static str, usize),
        f: &Field,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .on_key_down(cx.listener(Self::edit_key))
            .flex_1()
            .min_w_0()
            .h(px(22.0))
            .px(px(6.0))
            .flex()
            .items_center()
            .rounded(px(size::R_SM))
            .bg(c(color::APP))
            .border_1()
            .border_color(c(if focused {
                color::ACCENT
            } else {
                color::CONTROL_BORDER
            }))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_color(c(color::TEXT))
            .child(f.input.clone())
    }

    fn edit_row(
        &self,
        side: Side,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let (label, f) = match &self.edit {
            Some(Edit::MakeDir(s, f)) if *s == side => {
                (tr!(ctx = "commander path bar", "New folder"), f)
            }
            Some(Edit::Rename(s, _, f)) if *s == side => {
                (tr!(ctx = "commander path bar", "Rename to"), f)
            }
            _ => return None,
        };
        let focused = f.focus.is_focused(window);
        let about = match &self.edit {
            Some(Edit::Rename(Side::Remote, from, _)) if self.is_s3(cx) => {
                Some(match &self.rename_armed {
                    Some(to) => (
                        tr!(
                            safety,
                            "PROD {address}: press Enter again. In {folder}, \u{201c}{from}\u{201d} is copied to \u{201c}{to}\u{201d}, then \u{201c}{from}\u{201d} is deleted.",
                            address = self.label,
                            folder = display_name(&self.remote.list.path),
                            from = display_name(from),
                            to = display_name(to)
                        ),
                        color::PROD_TEXT,
                    ),
                    None => (
                        tr!(
                            "S3 can't rename: the file ({size}) is copied on the server, then the old name is deleted.",
                            size = human_size(self.rename_size)
                        ),
                        color::TEXT_SECONDARY,
                    ),
                })
            }
            _ => None,
        };
        let about = about.map(|(text, col)| {
            div()
                .debug_selector(|| "cmd-rename-about".into())
                .flex_none()
                .px(px(8.0))
                .py(px(4.0))
                .border_b_1()
                .border_color(c(color::SEPARATOR))
                .text_size(px(size::CAPTION))
                .text_color(c(col))
                .child(text)
        });
        let row = Some(
            div()
                .h(px(BAR_H))
                .flex_none()
                .px(px(8.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .border_b_1()
                .border_color(c(color::SEPARATOR))
                .text_size(px(size::UI_SECONDARY))
                .child(
                    div()
                        .flex_none()
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(label),
                )
                .child(Self::field_box(("cmd-edit", side as usize), f, focused, cx))
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .gap(px(2.0))
                        .child(keycap("↵"))
                        .child(keycap("esc")),
                ),
        );
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .children(row)
                .children(about)
                .into_any_element(),
        )
    }

    fn panel_body(
        &self,
        side: Side,
        width: f32,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let p = self.panel(side);
        let message = |icon_name: &'static str, title: String, lines: Vec<String>| {
            let mut d = div()
                .px(px(20.0))
                .pt(px(28.0))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.0))
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT_SECONDARY))
                .child(icon(icon_name, 24.0, color::TEXT_TERTIARY))
                .child(
                    div()
                        .text_size(px(size::UI_TEXT))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c(color::TEXT))
                        .child(title),
                );
            for l in lines {
                d = d.child(div().max_w_full().text_center().child(l));
            }
            d.into_any_element()
        };
        if let Some(m) = (side == Side::Local)
            .then(|| self.guest_message())
            .flatten()
        {
            return message(m.0, m.1, m.2);
        }
        if side == Side::Remote {
            match &self.conn {
                Conn::Ready => {}
                Conn::Starting | Conn::Waiting if self.carrier.is_some() => {
                    return message("server", tr!("Opening the files…").into(), Vec::new());
                }
                Conn::Starting | Conn::Waiting => {
                    return message(
                        "server",
                        tr!("Waiting for the terminal to sign in").into(),
                        vec![
                            tr!("The Commander uses the same connection, so you won't be asked again.")
                                .into(),
                        ],
                    );
                }
                Conn::Scp(_) => {
                    return message(
                        "info",
                        tr!("SCP mode: no browsing").into(),
                        vec![
                            tr!("This device has no SFTP, so the Commander can't list its folders.")
                                .into(),
                            tr!("Upload or download single files by path in the Files panel. The terminal is not affected.")
                                .into(),
                        ],
                    );
                }
                // Its card is drawn in place of the list (`login_body`).
                Conn::Asking(_) => return div().into_any_element(),
                Conn::Unavailable(reason) | Conn::NoSftp(reason) | Conn::Unsupported(reason) => {
                    let alive = self.source_alive() && self.fc.read(cx).can_reconnect();
                    let m = message(
                        "disconnected",
                        tr!(ctx = "commander", "Disconnected").into(),
                        vec![
                            reason.clone(),
                            if alive {
                                tr!("Transfers that were running stopped; each row says whether Retry goes on from there.")
                                    .into()
                            } else {
                                tr!("Its tab was closed. The Commander never connects anywhere else on its own.").into()
                            },
                        ],
                    );
                    return if alive {
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .child(m)
                            .child(
                                div().pt(px(8.0)).child(
                                    crate::workspace::Workspace::button_kind(
                                        "cmd-reconnect",
                                        "refresh",
                                        tr!(ctx = "commander", "Reconnect"),
                                        crate::workspace::ButtonKind::Secondary,
                                    )
                                    .tooltip(tip(
                                        if self.carrier.is_some() {
                                            tr!(
                                                "Uses the sign-in of this tab; it doesn't ask again"
                                            )
                                        } else {
                                            tr!(
                                                "Reuses the terminal's sign-in; it never asks again"
                                            )
                                        },
                                        &[],
                                    ))
                                    .on_click(cx.listener(
                                        |v, _, _, cx| {
                                            v.fc.update(cx, |c, cx| c.connect(cx));
                                        },
                                    )),
                                ),
                            )
                            .into_any_element()
                    } else {
                        m
                    };
                }
            }
        }
        // The App Store edition: a folder macOS doesn't open, or none chosen yet, also while macOS is asking the user.
        if self.store && self.is_here(side) && (p.error.is_some() || p.list.path.is_empty()) {
            let none = p.error.is_none();
            let (title, lines) = match &p.error {
                Some((path, _)) => (
                    tr!("This folder isn't open to MyXterm"),
                    vec![
                        display_name(path).into_owned(),
                        crate::edition::closed_folder().into(),
                    ],
                ),
                None => (
                    tr!("No folder of this Mac is open yet"),
                    vec![if p.loading {
                        tr!("macOS may be asking whether MyXterm may open this folder. Answer there, or choose a folder here.").into()
                    } else {
                        crate::edition::no_folder_yet().into()
                    }],
                ),
            };
            return div()
                .w_full()
                .flex()
                .flex_col()
                .items_center()
                .gap_3()
                .child(message("folder", title.into(), lines))
                .child(
                    super::Workspace::button(
                        "cmd-choose-local",
                        "folder",
                        tr!(button, "Choose a folder…"),
                        true,
                    )
                    .debug_selector(|| "cmd-choose-local".into())
                    .on_click(cx.listener(|v, _, _, cx| v.choose_local_folder(cx))),
                )
                .when(none && !p.loading, |d| {
                    d.child(
                        super::Workspace::button(
                            "cmd-open-downloads",
                            "folder",
                            tr!(button, "Open Downloads"),
                            false,
                        )
                        .debug_selector(|| "cmd-open-downloads".into())
                        .on_click(cx.listener(|v, _, _, cx| {
                            let dir = crate::platform::downloads_dir();
                            v.list_local(dir.display().to_string(), None, cx);
                            cx.notify();
                        })),
                    )
                })
                .into_any_element();
        }
        if let Some((path, msg)) = &p.error {
            let denied = msg.to_lowercase().contains("permission");
            return message(
                if denied { "lock" } else { "status-error" },
                if denied {
                    tr!(ctx = "commander", "Permission denied").into()
                } else {
                    tr!("Couldn't open this folder").into()
                },
                vec![display_name(path).into_owned(), msg.clone()],
            );
        }
        let id = if side == Side::Local {
            "cmd-list-local"
        } else {
            "cmd-list-remote"
        };
        if p.list.view.is_empty() && !p.list.path.is_empty() && !p.loading {
            let mut lines = Vec::new();
            if p.list.hidden_count > 0 && !p.list.show_hidden {
                lines.push(trn!(
                    ctx = "commander",
                    n = p.list.hidden_count,
                    one = "{n} hidden item",
                    other = "{n} hidden items"
                ));
            }
            let m = message("folder", tr!("This folder is empty").into(), lines);
            return p
                .list
                .empty_with_parent_row(id, side, focused, width, m, cx);
        }
        p.list.list_element(id, side, focused, width, cx)
    }

    /// Transfers and browsing share one login on this server, and one runs now.
    fn browsing_waits(&self, cx: &App) -> bool {
        let c = self.fc.read(cx);
        c.login_caps().is_some_and(|caps| !caps.concurrent_ops)
            && !c.transfers.active.is_empty()
            && !c.transfers.paused
    }

    fn panel_footer(&self, side: Side, cx: &App) -> impl IntoElement + use<> {
        let p = self.panel(side);
        let n = p.list.view.len();
        let marked = p.list.targets();
        let left = if !p.list.marked.is_empty() {
            let bytes: u64 = marked.iter().filter(|e| !e.is_dir).map(|e| e.size).sum();
            trn!(
                n = p.list.marked.len(),
                one = "{n} of {total} marked · {size}",
                other = "{n} of {total} marked · {size}",
                total = n,
                size = human_size(bytes)
            )
        } else if p.list.hidden_count > 0 && !p.list.show_hidden {
            trn!(
                n = n,
                one = "{n} item · {hidden} hidden",
                other = "{n} items · {hidden} hidden",
                hidden = p.list.hidden_count
            )
        } else {
            trn!(
                ctx = "commander",
                n = n,
                one = "{n} item",
                other = "{n} items"
            )
        };
        let right = if side == Side::Remote && self.browsing_waits(cx) {
            // One login (R1 M11): said, not left to look stuck.
            tr!("Browsing waits while a transfer runs").to_string()
        } else if p.loading {
            tr!(ctx = "commander", "Loading…").to_string()
        } else {
            p.note.clone().unwrap_or_default()
        };
        div()
            .h(px(24.0))
            .flex_none()
            .px(px(10.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .border_t_1()
            .border_color(c(color::SEPARATOR))
            .text_size(px(size::CAPTION))
            .text_color(c(color::TEXT_TERTIARY))
            .child(div().flex_none().child(left))
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(right),
            )
    }

    fn panel_view(
        &self,
        side: Side,
        width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let p = self.panel(side);
        let focused = p.focus.is_focused(window);
        let show_columns = (self.is_here(side) || self.is_open(side))
            && p.error.is_none()
            && p.list.captions.is_none();
        let path = p.list.path.clone();
        let card = (side == Side::Remote)
            .then(|| self.login_body(cx).or_else(|| self.carrier_body(cx)))
            .flatten();
        if let Some(card) = card {
            // Not inside the list area: its keys (F5, letters, Tab) are not the card's.
            return div()
                .id(("cmd-panel", side as usize))
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .bg(c(color::SURFACE))
                .child(self.panel_header(side, width, cx))
                .child(card);
        }
        div()
            .id(("cmd-panel", side as usize))
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(c(color::SURFACE))
            .child(self.panel_header(side, width, cx))
            .child(self.path_row(side, width, window, cx))
            .children(self.edit_row(side, window, cx))
            .when(show_columns, |d| {
                d.child(p.list.column_headers(side, Columns::for_width(width), cx))
            })
            .child(
                div()
                    .id(("cmd-list-area", side as usize))
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .pt(px(2.0))
                    .track_focus(&p.focus)
                    // Tab is a key of the list here (switch panel), not "next control" (main.rs bindings).
                    .key_context("FilesList")
                    .on_key_down(cx.listener(move |v, ev: &KeyDownEvent, window, cx| {
                        v.list_key(side, ev, window, cx)
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |v, _: &MouseDownEvent, window, cx| {
                            v.set_active(side, window, cx);
                            cx.notify();
                        }),
                    )
                    // A drop anywhere on the other panel copies into its current folder (the same card as F5).
                    .drag_over::<DraggedFiles>(move |s, d: &DraggedFiles, _, _| {
                        if d.side != side {
                            s.border_1().border_dashed().border_color(c(color::ACCENT))
                        } else {
                            s
                        }
                    })
                    .on_drop(cx.listener(move |v, d: &DraggedFiles, window, cx| {
                        if d.side != side && !path.is_empty() {
                            v.drop_files(side, None, d, window, cx);
                        }
                    }))
                    .when(p.loading, |d| d.opacity(0.6))
                    .child(self.panel_body(side, width, focused, cx)),
            )
            .child(self.panel_footer(side, cx))
    }

    fn op_card(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let card = self.card.as_ref()?;
        let text = op_text(card);
        let prod = card.prod_rule();
        let actions = self.card_actions();
        let action = actions[1];
        let ready = card.ready();
        let armed = self.keys.armed == Some(action);
        let danger = matches!(card.kind, OpKind::Delete | OpKind::Move) || prod;
        let side_line = |line: String, ep: &Endpoint| {
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .min_w_0()
                .child(icon(
                    if ep.side == Side::Local {
                        "desktop"
                    } else {
                        "server"
                    },
                    14.0,
                    color::TEXT_SECONDARY,
                ))
                .when_some(ep.env.as_deref(), |d, env| d.child(env_plate(env, true)))
                .when_some(ep.own.filter(|t| t.plain), |d, t| {
                    let text = login_card::transport_plate(t).0;
                    d.child(plate(text.into(), color::WARN, false))
                })
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT))
                        .child(line),
                )
        };
        let label = if armed {
            tr!(button, "Press again: {label} on PROD", label = text.button)
        } else {
            text.button.clone()
        };
        let mut d = div()
            .id("cmd-op-card")
            .track_focus(&self.card_focus)
            .key_context(crate::keybinds::CARD_KEYS)
            .on_key_down(cx.listener(Self::card_key))
            .mx(px(8.0))
            .my(px(6.0))
            .px(px(14.0))
            .py(px(12.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .rounded(px(size::R_LG))
            .bg(c(color::RAISED))
            .border_1()
            .border_color(c(if prod { color::PROD } else { color::BORDER }))
            .shadow(theme::elevation(2))
            .text_size(px(size::UI_TEXT))
            .text_color(c(color::TEXT))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .when(prod, |d| d.child(plate("PROD".into(), color::PROD, true)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(text.headline.clone()),
                    ),
            )
            .child(side_line(text.from.clone(), &card.from));
        if let (Some(to), Some(ep)) = (text.to.clone(), card.to.as_ref()) {
            d = d
                .child(div().pl(px(2.0)).child(icon(
                    if card.from.side == Side::Local {
                        "arrow-right"
                    } else {
                        "arrow-down"
                    },
                    14.0,
                    color::ACCENT,
                )))
                .child(side_line(to, ep));
        }
        d = d.child(
            div()
                .text_size(px(size::CAPTION))
                .text_color(c(color::TEXT_SECONDARY))
                .child(text.note.clone()),
        );
        let buttons = div()
            .pt(px(4.0))
            .flex()
            .flex_wrap()
            .gap(px(8.0))
            .child(
                card_button(
                    ("cmd-card-btn", 0),
                    tr!(button, ctx = "files card", "Cancel").into(),
                    false,
                    self.keys.selected == Some(0),
                    false,
                    true,
                )
                .on_click(
                    cx.listener(|v, _, window, cx| v.card_clicked(CardAction::Cancel, window, cx)),
                ),
            )
            .child(
                card_button(
                    ("cmd-card-btn", 1),
                    label,
                    danger,
                    self.keys.selected == Some(1),
                    armed,
                    ready,
                )
                .when(ready, |b| {
                    b.on_click(
                        cx.listener(move |v, _, window, cx| v.card_clicked(action, window, cx)),
                    )
                }),
            );
        d = d.child(buttons).child(
            div()
                .text_size(px(size::CAPTION))
                .text_color(c(color::TEXT_TERTIARY))
                .child(if prod {
                    tr!(
                        safety,
                        "PROD: nothing is selected, so Enter does nothing. Tab to the button and press it twice. Esc cancels."
                    )
                } else {
                    tr!("Enter runs the selected button · Tab or arrows choose · Esc cancels.")
                }),
        );
        Some(d.into_any_element())
    }

    fn conflict_card(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let tm = &self.asking().read(cx).transfers.clone();
        let card: &ConflictCard = tm.conflicts.first()?;
        let id = card.id;
        let lines = conflict_lines(card, self.label_of(self.ask_of), now_secs());
        let prod = self.prod_of(self.ask_of);
        let rest = tm.batch_rest(card);
        let inexact = self.inexact_times(cx);
        let s3 = self.transport(cx).is_some_and(|t| t.s3);
        let mut buttons = div().flex().flex_wrap().gap(px(8.0));
        for (i, (a, label)) in [
            (CardAction::Skip, tr!(button, ctx = "conflict card", "Skip")),
            (
                CardAction::Rename,
                tr!(button, ctx = "conflict card", "Keep both"),
            ),
            (
                CardAction::NewerOnly,
                tr!(button, ctx = "conflict card", "Newer only"),
            ),
            (
                CardAction::Overwrite,
                tr!(button, ctx = "conflict card", "Overwrite"),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let armed = self.conflict_keys.1.armed == Some(a);
            let label = if armed {
                tr!(button, "Press again: {label} on PROD", label = label)
            } else {
                label.to_string()
            };
            let enabled = !(inexact && a == CardAction::NewerOnly);
            buttons = buttons.child(
                card_button(
                    ("cmd-conflict-btn", i),
                    label,
                    a == CardAction::Overwrite,
                    self.conflict_keys.1.selected == Some(i),
                    armed,
                    enabled,
                )
                .when(enabled, |b| {
                    b.on_click(cx.listener(move |v, _, window, cx| {
                        let prod = v.prod_of(v.ask_of);
                        v.conflict_keys.1.selected = Some(i);
                        if let Some(a) =
                            card_press(&mut v.conflict_keys.1, a, CONFLICT_ACTIONS, prod)
                        {
                            v.answer_conflict(id, a, window, cx);
                        }
                        cx.notify();
                    }))
                }),
            );
        }
        let on = tm.apply_all;
        Some(
            div()
                .id("cmd-conflict-card")
                .track_focus(&self.card_focus)
                .key_context(crate::keybinds::CARD_KEYS)
                .on_key_down(cx.listener(Self::conflict_key))
                .mx(px(8.0))
                .my(px(6.0))
                .px(px(14.0))
                .py(px(10.0))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .rounded(px(size::R_LG))
                .bg(c(color::RAISED))
                .border_1()
                .border_color(c(color::WARN).opacity(0.6))
                .text_size(px(size::UI_SECONDARY))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(icon("status-error", 14.0, color::WARN))
                        .when(prod, |d| d.child(plate("PROD".into(), color::PROD, true)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c(color::TEXT))
                                .child(lines.headline),
                        ),
                )
                .child(
                    // Where it goes: the file name always whole, the folder part shortened in the middle if
                    // needed, the full path in the tooltip (S8.05).
                    div()
                        .id("cmd-conflict-target")
                        .font_family(theme::MONO_FONT)
                        .text_color(c(color::TEXT_TERTIARY))
                        .tooltip(tip(display_name(&card.target).into_owned(), &[]))
                        .child(conflict_target_line(
                            card,
                            ((self.width.get() - 48.0) / MONO_CHAR_PX).max(16.0) as usize,
                        )),
                )
                .child(
                    div()
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(lines.existing),
                )
                .child(
                    div()
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(lines.incoming),
                )
                .children(
                    lines
                        .risk
                        .map(|t| div().text_color(c(color::TEXT)).child(t)),
                )
                .when(card.upload && s3, |d| {
                    d.child(
                        div()
                            .text_color(c(color::WARN))
                            .child(login_card::replacement_loses()),
                    )
                })
                .when(inexact, |d| {
                    d.child(div().text_color(c(color::TEXT_TERTIARY)).child(tr!(
                        "This server's file times are not exact, so \"Newer only\" is off."
                    )))
                })
                .child(buttons)
                .when(rest > 0, |d| {
                    d.child(
                        div()
                            .id("cmd-apply-all")
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .text_color(c(color::TEXT_SECONDARY))
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.asking().update(cx, |c, cx| c.toggle_apply_all(cx))
                            }))
                            .child(icon(
                                if on { "check" } else { "minus" },
                                12.0,
                                if on {
                                    color::ACCENT
                                } else {
                                    color::TEXT_TERTIARY
                                },
                            ))
                            .child(if prod {
                                tr!(
                                    safety,
                                    "Apply to the rest (A); on PROD each overwrite is still asked"
                                )
                                .to_string()
                            } else if card.folder.is_some() {
                                tr!("Apply to the rest of this folder and batch (A)").to_string()
                            } else {
                                tr!("Apply to the other {rest} in this batch (A)", rest = rest)
                            }),
                    )
                })
                .into_any_element(),
        )
    }

    /// "Write it in place?": the server takes no temporary file, so an interrupted upload leaves a damaged file under
    /// the real name. Names the host and the path, has no default, and is asked for every file (R1 B6).
    fn place_card(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let id = self.place_keys.0?;
        let conn = self.fc.read(cx);
        let ask = conn.in_place.shown().filter(|a| a.id == id)?.clone();
        let waiting = conn.in_place.len();
        let prod = self.is_prod();
        let armed = self.place_keys.1.armed == Some(CardAction::Overwrite);
        let write = tr!(button, "Write in place");
        let write = if armed {
            tr!(button, "Press again: {label} on PROD", label = write)
        } else {
            write.to_string()
        };
        let mut buttons = div().pt(px(4.0)).flex().flex_wrap().gap(px(8.0));
        for (i, (a, label)) in PLACE_ACTIONS
            .into_iter()
            .zip([tr!(button, "Don't upload").to_string(), write])
            .enumerate()
        {
            buttons = buttons.child(
                card_button(
                    ("cmd-place-btn", i),
                    label,
                    a == CardAction::Overwrite,
                    self.place_keys.1.selected == Some(i),
                    armed && a == CardAction::Overwrite,
                    true,
                )
                .on_click(cx.listener(move |v, _, window, cx| {
                    let prod = v.is_prod();
                    if let Some(a) = card_press(&mut v.place_keys.1, a, &PLACE_ACTIONS, prod) {
                        v.answer_place(id, a, window, cx);
                    }
                    cx.notify();
                })),
            );
        }
        Some(
            div()
                .id("cmd-place-card")
                .debug_selector(|| "cmd-place-card".into())
                .track_focus(&self.card_focus)
                .key_context(crate::keybinds::CARD_KEYS)
                .on_key_down(cx.listener(Self::place_key))
                .mx(px(8.0))
                .my(px(6.0))
                .px(px(14.0))
                .py(px(10.0))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .rounded(px(size::R_LG))
                .bg(c(color::RAISED))
                .border_1()
                .border_color(c(if prod { color::PROD } else { color::WARN }))
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT_SECONDARY))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(icon("warning", 14.0, color::WARN))
                        .when(prod, |d| d.child(plate("PROD".into(), color::PROD, true)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c(color::TEXT))
                                .child(tr!(
                                    safety,
                                    "Write “{name}” in place on {host}?",
                                    name = display_name(&ask.name),
                                    host = self.label
                                )),
                        ),
                )
                .child(
                    div()
                        .font_family(theme::MONO_FONT)
                        .child(display_name(&ask.target).into_owned()),
                )
                .child(tr!(
                    safety,
                    "This server takes no temporary file. If the upload is interrupted, this file is left incomplete and what was there before is lost."
                ))
                .when(waiting > 1, |d| {
                    d.child(trn!(
                        n = waiting - 1,
                        one = "{n} more upload waits for an answer.",
                        other = "{n} more uploads wait for an answer."
                    ))
                })
                .child(buttons)
                .into_any_element(),
        )
    }

    /// S3: what happens or is left on the server itself, above the queue: renames that copy there, and the parts of
    /// uploads that never became a file.
    /// A row of the queue is where the keyboard is.
    fn queue_mark<E: Styled>(&self, d: E, row: &QueueRow) -> E {
        if self.queue_keys.at.as_ref() == Some(row) {
            d.bg(c(color::HOVER)).shadow(theme::focus_ring_inside())
        } else {
            d
        }
    }

    fn server_rows(&self, cx: &mut Context<Self>) -> Vec<(Option<QueueRow>, gpui::AnyElement)> {
        let row = |id: gpui::ElementId, (icon_name, col), name: &str, text: String, whole| {
            div()
                .id(id)
                .tooltip(tip(whole, &[]))
                .min_h(px(22.0))
                .px(px(10.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .text_size(px(size::CAPTION))
                .child(icon(icon_name, 14.0, col))
                .child(
                    div()
                        .w(px(180.0))
                        .flex_none()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(c(color::TEXT))
                        .child(display_name(name).into_owned()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(text),
                )
        };
        let fc = self.fc.read(cx);
        let ready = fc.takes_transfers();
        let server = fc.server();
        let renames = fc.renames().to_vec();
        let left = fc.login().map(|l| l.leftovers());
        let more = left.map_or(0, |l| l.dropped());
        let left = left.map(|l| l.all().to_vec());
        let mut rows = Vec::new();
        for r in renames {
            let g = r.generation;
            let text = if r.stopping {
                tr!("stopping the rename\u{2026}")
            } else {
                tr!(
                    "renaming: S3 copies the file on the server and deletes the old one; browsing waits until it is done"
                )
            };
            let look = ("info", color::TEXT_SECONDARY);
            let key = QueueRow::Rename(g);
            let whole = format!(
                "{} \u{2192} {}: {text}",
                display_name(&r.name),
                display_name(&r.to)
            );
            let d = row(
                ("cmd-rename", g as usize).into(),
                look,
                &r.name,
                text.into(),
                whole,
            )
            .when(!r.stopping, |d| {
                let key = key.clone();
                d.child(
                    strip_link(
                        ("cmd-rename-stop", g as usize),
                        tr!(ctx = "rename on the server", "Stop").into(),
                    )
                    .debug_selector(|| "cmd-rename-stop".into())
                    .on_click(cx.listener(move |v, _, _, cx| v.queue_do(&key, cx))),
                )
            });
            let d = self.queue_mark(d, &key).into_any_element();
            rows.push((Some(key), d));
        }
        for (i, l) in left.into_iter().flatten().enumerate() {
            let here = ready && l.server == server;
            let key = QueueRow::Leftover(l.upload.upload_id.clone());
            let armed = self.queue_keys.armed.as_ref() == Some(&l.upload.upload_id);
            let text = queue::leftover_text(&l, here, armed);
            // The file's name on the row; where it was to be, and all of the text, on hover.
            let whole = format!("{}: {text}", display_name(&l.upload.path));
            let d = row(
                ("cmd-leftover", i).into(),
                ("warning", color::WARN),
                l.name(),
                text,
                whole,
            )
            .when(here && !l.removing, |d| {
                let key = key.clone();
                d.child(
                    strip_link(
                        ("cmd-leftover-remove", i),
                        tr!(ctx = "unfinished upload", "Remove").into(),
                    )
                    .debug_selector(move || format!("cmd-leftover-remove-{i}"))
                    .on_click(cx.listener(
                        move |v, ev: &gpui::ClickEvent, _, cx| {
                            // The second half of a double-click is not the second press.
                            if ev.click_count() < 2 {
                                v.queue_do(&key, cx)
                            }
                        },
                    )),
                )
            });
            let d = self.queue_mark(d, &key).into_any_element();
            rows.push((Some(key), d));
        }
        if more > 0 {
            let text = trn!(
                n = more,
                one = "{n} more file left parts on the server and isn't listed here",
                other = "{n} more files left parts on the server and aren't listed here"
            );
            let look = ("warning", color::WARN);
            let whole = text.clone();
            let d = row("cmd-leftover-more".into(), look, "\u{2026}", text, whole);
            rows.push((None, d.into_any_element()));
        }
        rows
    }

    /// The shared queue of this connection (the same rows the Files dock shows).
    fn queue(&self, tm: &TransferModel, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let server_rows = self.server_rows(cx);
        if tm.is_empty() && server_rows.is_empty() {
            return None;
        }
        let fc = self.queue_fc().clone();
        let ready = fc.read(cx).takes_transfers();
        // What the rows need, as far as they stay in a low window.
        let ended = server_rows.len() + tm.history.len();
        let need = tm.active.len() as f32 * transfers_pane::ROW
            + ended as f32 * transfers_pane::DONE_ROW
            + 4.0;
        let least = match transfers_pane::kept(Place::Commander, cx).height {
            None => need.min(transfers_pane::LEAST),
            Some(_) => transfers_pane::LEAST,
        };
        let mut rows = server_rows;
        let mut links = self.queue_names(cx);
        links.extend(queue_links(&fc, tm, ready));
        for t in &tm.active {
            let id = t.id;
            let frac = if t.total > 0 {
                (t.done as f32 / t.total as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let what = match t.folder {
                _ if t.retry.is_some() => t.waits().unwrap_or_default(),
                Some((done, seen)) => tr!("{done} / {seen}+ files", done = done, seen = seen),
                None if t.total == 0 && t.done == 0 => {
                    tr!(ctx = "commander transfers", "queued").to_string()
                }
                None => format!("{} / {}", human_size(t.done), human_size(t.total)),
            };
            let key = QueueRow::Active(id);
            let row = div()
                .px(px(10.0))
                .py(px(3.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .text_size(px(size::UI_SECONDARY))
                .child(icon(
                    if t.upload { "arrow-up" } else { "arrow-down" },
                    14.0,
                    color::TEXT_SECONDARY,
                ))
                .child(
                    div()
                        .w(px(180.0))
                        .flex_none()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(c(color::TEXT))
                        .child(display_name(&t.name).into_owned()),
                )
                .child(
                    div()
                        .flex_1()
                        .h(px(2.0))
                        .rounded(px(1.0))
                        .bg(c(color::SEPARATOR))
                        .child(
                            div()
                                .h_full()
                                .w(relative(frac))
                                .rounded(px(1.0))
                                .bg(c(color::ACCENT)),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(size::TAG))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(t.row_text(what)),
                )
                .children(transfers_pane::turns(&fc, tm, id))
                .child(
                    div()
                        .id(("cmd-cancel", id as usize))
                        .size(px(20.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(size::R_SM))
                        .cursor_pointer()
                        .hover(|s| s.bg(c(color::HOVER)))
                        .tooltip(tip(
                            tr!(ctx = "commander transfers", "Cancel transfer"),
                            &[],
                        ))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.queue_fc().clone().update(cx, |c, _| c.cancel(id))
                        }))
                        .child(icon("close", 12.0, color::TEXT_SECONDARY)),
                );
            let row = self.queue_mark(row, &key).into_any_element();
            rows.push((Some(key), row));
        }
        for f in tm.history.iter().take(self.history_rows(cx)) {
            let (icon_name, col, detail) = match &f.outcome {
                Outcome::Done(at, check) => {
                    let (icon, col) = f.arrived_mark(true);
                    (icon, col, format!("{check} · {at}"))
                }
                Outcome::Folder(at, line, complete) => {
                    let (icon, col) = f.arrived_mark(*complete);
                    (icon, col, format!("{line} · {at}"))
                }
                Outcome::Failed(m) => ("status-error", color::ERROR, fc.read(cx).failed_text(f, m)),
                Outcome::Skipped(w) => (
                    "info",
                    color::TEXT_TERTIARY,
                    tr!(ctx = "commander transfers", "skipped: {why}", why = w),
                ),
                Outcome::Unknown { why, .. } => (
                    "warning",
                    color::WARN,
                    crate::files_panel::unknown_text(why),
                ),
                Outcome::Rename(r, why) => (
                    "warning",
                    color::WARN,
                    crate::files_panel::rename_text(r, why),
                ),
                Outcome::Cancelled => (
                    "close",
                    color::TEXT_TERTIARY,
                    tr!(ctx = "commander transfers", "cancelled").into(),
                ),
            };
            let detail = f.row_text(detail);
            // Cut on screen, whole on hover: a failure can name an upload that stayed on the server.
            let whole = detail.clone();
            // The one thing to do about an unknown outcome. What it left on the server is a row of its own.
            let look = ready && matches!(f.outcome, Outcome::Unknown { .. } | Outcome::Rename(..));
            let id = f.id;
            let key = QueueRow::Done(id);
            let row = div()
                .id(("cmd-done", f.id as usize))
                .debug_selector(move || format!("cmd-done-{id}"))
                .tooltip(tip(whole, &[]))
                .h(px(22.0))
                .px(px(10.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .text_size(px(size::CAPTION))
                .child(icon(icon_name, 14.0, col))
                .child(
                    div()
                        .w(px(180.0))
                        .flex_none()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(display_name(&f.name).into_owned()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(detail),
                )
                .when(ready && f.can_retry(), |d| d.child(retry_link(&fc, f.id)))
                .when(look, |d| {
                    let key = key.clone();
                    d.child(
                        strip_link(
                            ("cmd-look", id as usize),
                            tr!(ctx = "transfers", "Show").into(),
                        )
                        .debug_selector(move || format!("cmd-look-{id}"))
                        .tooltip(tip(tr!("Open its folder on the server"), &[]))
                        .on_click(cx.listener(move |v, _, _, cx| v.queue_do(&key, cx))),
                    )
                });
            let row = self.queue_mark(row, &key).into_any_element();
            rows.push((Some(key), row));
        }
        let older = tm.history.len().saturating_sub(HISTORY_SHOWN);
        if older > 0 && self.pane.sized(cx) {
            let row = div()
                .debug_selector(|| "cmd-older".into())
                .px(px(10.0))
                .text_size(px(size::CAPTION))
                .text_color(c(color::TEXT_TERTIARY))
                .child(tr!("{n} older ones not shown", n = older));
            rows.push((None, row.into_any_element()));
        }
        let now = (self.queue_keys.at.as_ref())
            .and_then(|at| self.queue_rows(cx).iter().position(|r| r == at));
        if self.queue_keys.scrolls(now)
            && let Some(at) = &self.queue_keys.at
            && let Some(i) = rows.iter().position(|(k, _)| k.as_ref() == Some(at))
        {
            self.pane.scroll.scroll_to_item(i);
        }
        // Its questions have a card of their own, which is always on screen.
        let folded = self.pane.folded(cx);
        let unseen = match folded {
            true => transfers_pane::unseen(0, tm, self.unfinished(cx), cx),
            false => Vec::new(),
        };
        // Renames that the server does by copying (S3) run as well.
        let running = self.fc.read(cx).renames().len();
        let title = transfers_pane::title(&self.pane, tm, running, cx)
            .children(unseen)
            .child(
                div()
                    .ml_auto()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .children(links),
            );
        let list = div()
            .id("cmd-queue")
            .debug_selector(|| "cmd-queue".into())
            .track_focus(&self.queue_keys.focus)
            .track_scroll(&self.pane.scroll)
            .on_key_down(cx.listener(Self::queue_key))
            .overflow_y_scroll()
            .pr(px(crate::page_scroll::ROOM))
            .pb(px(2.0))
            .children(rows.into_iter().map(|(_, row)| row));
        Some(
            transfers_pane::block(self, least, cx)
                .child(title)
                .when(!folded, |d| {
                    d.child(transfers_pane::list(&self.pane, list, cx))
                })
                .child(transfers_pane::arrow(self, cx))
                .into_any_element(),
        )
    }

    /// Uploads that left parts on the server, which may cost money there.
    fn unfinished(&self, cx: &App) -> usize {
        let left = self.fc.read(cx).login().map(|l| l.leftovers());
        left.map_or(0, |l| l.all().len() + l.dropped())
    }

    /// Whether the queue is drawn.
    pub(crate) fn has_transfers(&self, cx: &App) -> bool {
        let fc = self.fc.read(cx);
        let left = fc.login().is_some_and(|l| !l.leftovers().all().is_empty());
        let shown = !self.queue_fc().read(cx).transfers.is_empty();
        left || shown || !fc.renames().is_empty()
    }

    /// The function bar: every F-key action as a button with its keycaps (the mouse and discoverability route).
    fn function_bar(&self, narrow: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let free = self.card.is_none();
        let item = |i: usize,
                    key: &'static str,
                    label: &'static str,
                    alias: &'static [&'static str],
                    cmd: Cmd,
                    cx: &mut Context<Self>| {
            let refused = self.bar_refusal(cmd, cx);
            let enabled = free && refused.is_none();
            div()
                .id(("cmd-fn", i))
                .h(px(28.0))
                .px(px(8.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .rounded(px(size::R_MD))
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT_SECONDARY))
                .when(enabled, |d| {
                    d.cursor_pointer()
                        .hover(|s| s.bg(c(color::HOVER)).text_color(c(color::TEXT)))
                })
                .when(!enabled, |d| d.opacity(0.45))
                .map(|d| match refused {
                    Some(why) => d.tooltip(tip(why, &[])),
                    None => d.tooltip(tip(label, alias)),
                })
                .child(keycap(key))
                .child(label)
                .when(enabled, |d| {
                    d.on_click(cx.listener(move |v, _, window, cx| {
                        let side = v.active;
                        match cmd {
                            Cmd::Copy | Cmd::Move => {
                                let kind = if cmd == Cmd::Copy {
                                    OpKind::Copy
                                } else {
                                    OpKind::Move
                                };
                                let items = v.panel(side).list.targets();
                                v.begin_transfer(kind, side, items, None, window, cx);
                            }
                            Cmd::MakeDir => v.begin_make_dir(side, window, cx),
                            Cmd::Delete => v.begin_delete(side, window, cx),
                            Cmd::Refresh => v.refresh(side, cx),
                            Cmd::View | Cmd::Edit => v.show_file(side, cmd == Cmd::Edit, cx),
                            Cmd::SwitchPanel => v.set_active(side.other(), window, cx),
                            Cmd::Queue => {
                                v.enter_queue(window, cx);
                            }
                            Cmd::Mark => v.panel_mut(side).list.toggle_mark_and_advance(),
                            Cmd::Compare => v.compare(cx),
                            Cmd::CompareFiles => v.compare_files(side, cx),
                            Cmd::Server => v.pick_server(cx),
                            _ => {}
                        }
                        cx.notify();
                    }))
                })
        };
        div()
            .h(px(36.0))
            .flex_none()
            .px(px(8.0))
            .flex()
            .items_center()
            .gap(px(4.0))
            .overflow_hidden()
            .border_t_1()
            .border_color(c(color::SEPARATOR))
            .bg(c(color::APP))
            .child(item(
                8,
                "F3",
                tr!(ctx = "commander bar", "View"),
                &[],
                Cmd::View,
                cx,
            ))
            .child(item(
                9,
                "F4",
                tr!(ctx = "commander bar", "Edit"),
                &[],
                Cmd::Edit,
                cx,
            ))
            .child(item(
                0,
                "F5",
                tr!(ctx = "commander bar", "Copy"),
                aliases::COPY_CAPS,
                Cmd::Copy,
                cx,
            ))
            .child(item(
                1,
                "F6",
                tr!(ctx = "commander bar", "Move"),
                aliases::MOVE_CAPS,
                Cmd::Move,
                cx,
            ))
            .child(item(
                2,
                "F7",
                tr!(ctx = "commander bar", "New folder"),
                aliases::NEW_FOLDER_CAPS,
                Cmd::MakeDir,
                cx,
            ))
            .child(item(
                3,
                "F8",
                tr!(ctx = "commander bar", "Delete"),
                aliases::DELETE_CAPS,
                Cmd::Delete,
                cx,
            ))
            .when(!narrow, |d| {
                d.child(div().flex_1())
                    .when(!self.queue_rows(cx).is_empty(), |d| {
                        let label = tr!(ctx = "commander bar", "Queue");
                        d.child(item(6, "⇧⇥", label, &[], Cmd::Queue, cx))
                    })
                    .child(item(
                        7,
                        "⇧F2",
                        tr!(ctx = "commander bar", "Compare"),
                        &[],
                        Cmd::Compare,
                        cx,
                    ))
                    .child(item(
                        10,
                        "⇧F3",
                        tr!(ctx = "commander bar", "Compare files"),
                        &[],
                        Cmd::CompareFiles,
                        cx,
                    ))
                    .child(item(4, "⇥", tr!("Switch panel"), &[], Cmd::SwitchPanel, cx))
                    .child(item(
                        5,
                        "␣",
                        tr!(ctx = "commander bar", "Mark"),
                        &["Ins"], // l10n: not-ui key cap
                        Cmd::Mark,
                        cx,
                    ))
            })
    }

    /// Narrow windows: which panel is shown, with both identities named.
    fn switcher(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut track = div()
            .m(px(6.0))
            .p(px(2.0))
            .flex()
            .gap(px(2.0))
            .rounded(px(size::R_LG))
            .bg(c(color::APP));
        let plain = self.transport(cx).filter(|t| t.plain);
        for side in [Side::Local, Side::Remote] {
            let name = self.label_of(side).to_owned();
            track = track.child(
                segment(("cmd-seg", side as usize), self.active == side)
                    .flex_1()
                    .min_w_0()
                    .child(icon(
                        if self.is_here(side) {
                            "desktop"
                        } else {
                            "server"
                        },
                        14.0,
                        color::TEXT_SECONDARY,
                    ))
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(name),
                    )
                    .when_some(plain.filter(|_| side == Side::Remote), |d, t| {
                        let text = login_card::transport_plate(t).0;
                        d.child(plate(text.into(), color::WARN, false))
                    })
                    .when_some(self.env_of(side), |d, env| d.child(env_plate(env, true)))
                    .on_click(cx.listener(move |v, _, window, cx| {
                        v.set_active(side, window, cx);
                        cx.notify();
                    })),
            );
        }
        track
    }
}

#[cfg(test)]
impl CommanderView {
    pub(crate) fn enter_queue_for_test(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.enter_queue(window, cx)
    }

    /// Whether the keyboard is in the queue, or in the active list.
    pub(crate) fn keyboard_for_test(&self, window: &Window, cx: &App) -> (bool, bool) {
        let list = self.side_focus(self.active, cx).is_focused(window);
        (self.queue_keys.focus.is_focused(window), list)
    }
}

impl transfers_pane::Host for CommanderView {
    fn pane(&self) -> &Pane {
        &self.pane
    }

    fn pane_mut(&mut self) -> &mut Pane {
        &mut self.pane
    }

    fn keyboard_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.side_focus(self.active, cx), cx);
    }
}

impl Render for CommanderView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.choose_queue(window, cx);
        let tm = self.queue_fc().read(cx).transfers.clone();
        self.sync_conflict(window, cx);
        self.sync_place(window, cx);
        self.sync_login(window, cx);
        self.sync_carrier(window, cx);
        self.sync_queue(window, cx);
        transfers_pane::sync(self, false, window, cx);
        let width = self.width.get();
        let narrow = width < NARROW_W;
        #[cfg(test)]
        self.drawn_narrow.set(narrow);
        let measure = self.width.clone();
        let entity = cx.entity().downgrade();
        let panel_w = if narrow { width } else { (width - 1.0) / 2.0 };
        let card = self.op_card(cx);
        let conflict = if card.is_none() {
            self.conflict_card(cx)
        } else {
            None
        };
        let place = if card.is_none() && conflict.is_none() {
            self.place_card(cx)
        } else {
            None
        };
        let mut panels = div()
            .relative()
            .flex_1()
            .when(self.has_transfers(cx) && !self.pane.folded(cx), |d| {
                d.flex_basis(px(Place::Commander.files()))
            })
            .min_h_0()
            .flex()
            .child(self.pane.measure_files());
        if narrow {
            panels = panels.child(self.panel_view(self.active, panel_w, window, cx));
        } else {
            panels = panels
                .child(self.panel_view(Side::Local, panel_w, window, cx))
                .child(
                    div()
                        .w(px(1.0))
                        .h_full()
                        .flex_none()
                        .bg(c(color::SEPARATOR)),
                )
                .child(self.panel_view(Side::Remote, panel_w, window, cx));
        }
        div()
            .size_full()
            .on_drag_move(
                cx.listener(|v, e: &DragMoveEvent<DraggedFiles>, window, cx| {
                    v.drag_moved(e.event.position, window, cx)
                }),
            )
            .capture_any_mouse_up(cx.listener(Self::drag_released))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::drag_released))
            .relative()
            .flex()
            .flex_col()
            .bg(c(color::TERMINAL))
            .font_family(theme::UI_FONT)
            .text_size(px(size::UI_TEXT))
            .text_color(c(color::TEXT))
            .child(
                div().absolute().top_0().left_0().size_full().child(
                    canvas(
                        move |bounds, _, cx| {
                            let w = f32::from(bounds.size.width);
                            if (w - measure.get()).abs() > 0.5 {
                                measure.set(w);
                                // Asked for in the middle of a frame, another frame would only come with the next event.
                                let entity = entity.clone();
                                cx.defer(move |cx| {
                                    let _ = entity.update(cx, |_, cx| cx.notify());
                                });
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .size_full(),
                ),
            )
            .when(narrow, |d| d.child(self.switcher(cx)))
            .when_some(self.notice.clone(), |d, n| {
                d.child(
                    div()
                        .flex_none()
                        .px(px(12.0))
                        .py(px(6.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .bg(c(color::RAISED))
                        .border_b_1()
                        .border_color(c(color::SEPARATOR))
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(icon("info", 14.0, color::WARN))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(crate::select_text::select_text("notice", 0, n)),
                        )
                        .child(
                            div()
                                .id("cmd-notice-close")
                                .size(px(20.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(size::R_SM))
                                .cursor_pointer()
                                .hover(|s| s.bg(c(color::HOVER)))
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.notice = None;
                                    cx.notify();
                                }))
                                .child(icon("close", 12.0, color::TEXT_TERTIARY)),
                        ),
                )
            })
            .child(panels)
            .children(card)
            .children(conflict)
            .children(place)
            .children(self.queue(&tm, cx))
            .child(self.function_bar(narrow, cx))
    }
}

#[cfg(test)]
#[path = "commander_drives_tests.rs"]
mod drives_tests;

#[cfg(test)]
#[path = "commander_files_tests.rs"]
mod files_tests;
#[cfg(test)]
#[path = "commander_guest_tests.rs"]
mod guest_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, is_dir: bool, size: u64) -> FileEntry {
        FileEntry {
            name: name.into(),
            is_dir,
            is_symlink: false,
            size,
            mtime: None,
            permissions: None,
        }
    }

    fn local_ep(path: &str) -> Endpoint {
        Endpoint {
            side: Side::Local,
            here: true,
            identity: "This computer".into(),
            env: None,
            path: path.into(),
            own: None,
        }
    }

    fn remote_ep(path: &str, env: Option<&str>) -> Endpoint {
        Endpoint {
            side: Side::Remote,
            here: false,
            identity: "deploy@web01:22".into(),
            env: env.map(str::to_string),
            path: path.into(),
            own: None,
        }
    }

    fn card(kind: OpKind, from: Endpoint, to: Option<Endpoint>) -> OpCard {
        OpCard {
            kind,
            items: vec![entry("app.tar.gz", false, 4096), entry("conf", true, 0)],
            from,
            to,
            count: None,
        }
    }

    #[test]
    fn the_key_map_is_total_commander_with_safe_aliases() {
        assert_eq!(command_for("tab"), Some(Cmd::SwitchPanel));
        assert_eq!(command_for("shift-tab"), Some(Cmd::Queue));
        assert_eq!(command_for("enter"), Some(Cmd::Open));
        assert_eq!(command_for("backspace"), Some(Cmd::Up));
        assert_eq!(command_for("space"), Some(Cmd::Mark));
        assert_eq!(command_for("insert"), Some(Cmd::Mark));
        assert_eq!(command_for("f5"), Some(Cmd::Copy));
        assert_eq!(
            command_for("f6"),
            Some(Cmd::Move),
            "UI_SPEC §6 amendment: F6 is Move in a Commander list"
        );
        assert_eq!(
            command_for("shift-f6"),
            None,
            "Shift+F6 stays region cycling"
        );
        assert_eq!(command_for("cmd-f6"), None);
        assert_eq!(command_for("ctrl-f6"), None);
        assert_eq!(command_for("f7"), Some(Cmd::MakeDir));
        assert_eq!(command_for("f8"), Some(Cmd::Delete));
        assert_eq!(command_for("f2"), Some(Cmd::Rename));
        assert_eq!(command_for(keys::REFRESH), Some(Cmd::Refresh));
        assert_eq!(command_for(keys::SELECT_ALL), Some(Cmd::MarkAll));
        assert_eq!(command_for("shift-down"), Some(Cmd::Extend(1)));
        // Every F-key action has a non-F chord (MacBooks need Fn for F-keys), none of them a terminal or AltGr chord.
        for (alias, cmd) in [
            (aliases::COPY, Cmd::Copy),
            (aliases::MOVE, Cmd::Move),
            (aliases::NEW_FOLDER, Cmd::MakeDir),
            (keys::DELETE, Cmd::Delete),
        ] {
            assert_eq!(command_for(alias), Some(cmd), "{alias}");
            assert!(!alias.starts_with("ctrl-alt"), "{alias}");
            // BUG-048: Alt+Shift switches the layout on Windows and many Linux desktops.
            assert!(
                !(alias.contains("alt-") && alias.contains("shift-")),
                "{alias}"
            );
        }
        assert_eq!(command_for("x"), None, "a letter is a jump, not a command");
    }

    #[test]
    fn the_card_names_both_identities_and_paths() {
        let c = card(
            OpKind::Copy,
            local_ep("/Users/me/build"),
            Some(remote_ep("/srv/app", Some("prod"))),
        );
        let t = op_text(&c);
        assert_eq!(t.headline, "Copy 2 items (4.0 KB + folders)");
        assert_eq!(t.from, "From This computer: /Users/me/build");
        assert_eq!(t.to.as_deref(), Some("To deploy@web01:22: /srv/app"));
        let m = card(
            OpKind::Move,
            remote_ep("/var/log", None),
            Some(local_ep("/tmp")),
        );
        let t = op_text(&m);
        assert!(t.headline.starts_with("Move"));
        assert!(
            t.from.contains("deploy@web01:22")
                && t.to.as_deref().is_some_and(|x| x.contains("This computer"))
        );
        assert!(t.note.contains("only after"), "{}", t.note);
        // Hostile names are shown escaped on the card too.
        let evil = OpCard {
            items: vec![entry("x\u{202E}gpj.exe", false, 1)],
            ..c
        };
        assert!(op_text(&evil).headline.contains("\\u{202E}"));
    }

    #[test]
    fn prod_is_where_a_keystroke_writes_or_deletes() {
        let to_prod = card(
            OpKind::Copy,
            local_ep("/a"),
            Some(remote_ep("/b", Some("prod"))),
        );
        let from_prod = card(
            OpKind::Copy,
            remote_ep("/b", Some("production")),
            Some(local_ep("/a")),
        );
        let move_from_prod = card(
            OpKind::Move,
            remote_ep("/b", Some("PROD")),
            Some(local_ep("/a")),
        );
        let delete_on_prod = card(OpKind::Delete, remote_ep("/b", Some("prod")), None);
        let staging = card(
            OpKind::Copy,
            local_ep("/a"),
            Some(remote_ep("/b", Some("staging"))),
        );
        assert!(to_prod.prod_rule());
        assert!(!from_prod.prod_rule(), "copying from PROD writes only here");
        assert!(move_from_prod.prod_rule(), "a move deletes on PROD");
        assert!(delete_on_prod.prod_rule());
        assert!(!staging.prod_rule());
        assert_eq!(to_prod.default_button(), None, "no Enter default on PROD");
        assert_eq!(
            staging.default_button(),
            Some(1),
            "off PROD Enter runs the copy"
        );
        let permanent = card(OpKind::Delete, local_ep("/a"), None);
        assert_eq!(
            permanent.default_button(),
            Some(0),
            "a permanent delete defaults to Cancel"
        );
        let trash = card(OpKind::Trash, local_ep("/a"), None);
        assert_eq!(trash.default_button(), Some(1));
    }

    #[test]
    fn prod_needs_the_second_press_and_enter_replay_does_nothing() {
        let c = card(
            OpKind::Copy,
            local_ep("/a"),
            Some(remote_ep("/b", Some("prod"))),
        );
        let actions = [CardAction::Cancel, c.action()];
        let mut k = CardKeys {
            selected: c.default_button(),
            armed: None,
        };
        // Enter pressed (or replayed) right after the card opens: nothing is selected, nothing runs.
        for _ in 0..3 {
            assert_eq!(card_input(&mut k, NavKey::Press, &actions, true), None);
        }
        // Tab to the button: the first press arms, the second runs.
        card_input(&mut k, NavKey::Move(1), &actions, true);
        assert_eq!(k.selected, Some(0));
        card_input(&mut k, NavKey::Move(1), &actions, true);
        assert_eq!(k.selected, Some(1));
        assert_eq!(card_input(&mut k, NavKey::Press, &actions, true), None);
        assert_eq!(k.armed, Some(CardAction::Copy));
        // Moving away disarms.
        card_input(&mut k, NavKey::Move(1), &actions, true);
        card_input(&mut k, NavKey::Move(1), &actions, true);
        assert_eq!(
            card_input(&mut k, NavKey::Press, &actions, true),
            None,
            "armed again, not run"
        );
        assert_eq!(
            card_input(&mut k, NavKey::Press, &actions, true),
            Some(CardAction::Copy)
        );
        // Escape always takes the safe way out.
        assert_eq!(
            card_input(&mut k, NavKey::Cancel, &actions, true),
            Some(CardAction::Cancel)
        );
        // Off PROD, Enter on the default runs it at once.
        let mut k = CardKeys {
            selected: Some(1),
            armed: None,
        };
        assert_eq!(
            card_input(&mut k, NavKey::Press, &actions, false),
            Some(CardAction::Copy)
        );
        // A click on PROD arms too.
        let mut k = CardKeys::default();
        assert_eq!(card_press(&mut k, CardAction::Copy, &actions, true), None);
        assert_eq!(
            card_press(&mut k, CardAction::Copy, &actions, true),
            Some(CardAction::Copy)
        );
    }

    /// PROTO-007: a card names S3's own rules: complete or not there, what a folder delete leaves, and nothing about
    /// links, which S3 hasn't.
    #[test]
    fn s3_cards_say_what_is_true_of_s3() {
        let mut s3 = remote_ep("/bucket", None);
        s3.own = Some(Transport {
            s3: true,
            plain: false,
        });
        let note = |c: &OpCard| op_text(c).note.to_string();
        let up = card(OpKind::Copy, local_ep("/tmp"), Some(s3.clone()));
        assert!(note(&up).contains("only when all of it has arrived"));
        for (from, to) in [
            (s3.clone(), local_ep("/tmp")),
            (local_ep("/tmp"), s3.clone()),
        ] {
            let m = note(&card(OpKind::Move, from, Some(to)));
            assert!(m.contains("never confirmed, stays"), "{m}");
        }
        let mut c = card(OpKind::Delete, s3, None);
        assert!(note(&c).contains("they stay in the bucket"));
        c.items = vec![entry("a.txt", false, 1)];
        assert_eq!(note(&c), "This can't be undone.");
        let skipped = myxterm_files::NotShown {
            entries: 2,
            more: false,
            dots: false,
        };
        let footer = not_shown_note(skipped, 5, true).unwrap();
        assert!(footer.starts_with("2 objects are not shown"), "{footer}");
    }

    /// Security review FTP_APP_R1 S3 and S2: over FTP a folder's card says that links may be followed, and a listing
    /// that isn't whole says so in the footer.
    #[test]
    fn ftp_cards_and_footers_say_what_the_server_cant_tell() {
        let mut from = remote_ep("/srv", None);
        from.own = Some(Transport {
            s3: false,
            plain: false,
        });
        let mut c = card(OpKind::Delete, from.clone(), None);
        assert!(op_text(&c).note.contains("may not tell links from folders"));
        let m = card(OpKind::Move, from, Some(local_ep("/tmp")));
        assert!(op_text(&m).note.contains("may not tell links from folders"));
        c.items = vec![entry("a.txt", false, 1)];
        assert_eq!(op_text(&c).note, "This can't be undone.");
        let sftp = card(OpKind::Delete, remote_ep("/srv", None), None);
        assert_eq!(op_text(&sftp).note, "This can't be undone.");

        let note = |entries, more, shown| {
            not_shown_note(
                myxterm_files::NotShown {
                    entries,
                    more,
                    dots: false,
                },
                shown,
                false,
            )
        };
        assert_eq!(note(0, false, 5), None);
        assert!(note(2, false, 5).is_some_and(|t| t.starts_with("2 entries are not shown")));
        assert!(note(0, true, 5).is_some_and(|t| t.contains("first 5 items")));
    }

    #[test]
    fn a_folder_delete_waits_for_its_count() {
        let mut c = card(OpKind::Delete, remote_ep("/srv", None), None);
        c.count = Some((7, None));
        assert!(!c.ready());
        assert!(op_text(&c).headline.contains("counting"));
        c.count = Some((7, Some((12, false))));
        assert!(c.ready());
        assert!(op_text(&c).headline.contains("12 items in all"));
        c.count = Some((7, Some((10_000, true))));
        assert!(!c.ready(), "too big: nothing can be pressed");
        let local = card(OpKind::Delete, local_ep("/tmp/x"), None);
        assert!(op_text(&local).note.contains("permanent"));
    }
}
