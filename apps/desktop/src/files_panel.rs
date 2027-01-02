//! Files panel (SFTP) for one SSH tab, bound to that tab's host and identity (UI_SPEC §3.5, §5): the binding header
//! always names the host it is bound to, it never follows a nested `ssh` silently, and it shares the terminal's sign-in
//! (no second prompt). Visual language: DES-004 §3.3 (binding header, breadcrumbs, toolbar, columns, 24 px rows).
//!
//! The connection, its transfer queue and its conflict questions live in [`FileConn`] (shared with a Commander tab
//! on the same SSH tab, FTP_COMMANDER_R1 M2); the list is the shared [`FileList`] (M3).
//!
//! Performance: the list is virtualized (`uniform_list`); sorting and filtering run only when a listing, the sort or the
//! hidden-files toggle changes; nothing animates or polls, so an idle panel costs nothing. All SFTP work runs on the
//! engine's own thread (`myxterm-files`); the UI thread only receives events. Focus moves only on a user action.

use crate::assets::icon;
use crate::connect::SshTarget;
use crate::drag_host::{DragNotice, DragStart, DragsOut, Outgoing};
use crate::drag_out::{DragOutChip, DraggedRemote};
use crate::edit_copy::{EditState, TrackedView};
use crate::file_conn::{
    ConflictCard, Conn, ConnEvent, FileConn, HISTORY_SHOWN, Outcome, TransferModel,
};
use crate::file_list::{
    Columns, FileList, ListHost, MONO_CHAR_PX, Side, crumbs, display_name, fit_crumbs, human_size,
    middle_ellipsis, modified_label, now_secs, path_ellipsis, perms_label,
};
use crate::files_menu::{Compare, Facts, FileAct, FileRow, MenuFor};
use crate::text_input::{InputEvent, TextInput};
use crate::theme::{self, c, color, size};
use crate::transfers_pane::{self, Pane, Place};
use crate::workspace::{keycap, plate};
use gpui::{
    AnyView, App, ClipboardItem, Context, DragMoveEvent, Entity, ExternalPaths, FocusHandle,
    Focusable, FontWeight, KeyDownEvent, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent,
    PathPromptOptions, SharedString, Subscription, Task, Window, canvas, div, prelude::*, px,
    relative, uniform_list,
};
use myxterm_files::{
    ConflictChoice, DeleteItem, EditAnswer, EditQuestionKind, ExistingFolder, FileEntry,
    MAX_EDIT_BYTES, MAX_QUEUED_TRANSFERS, Mode, Op, join_remote, parent_remote,
};
use myxterm_l10n::{tr, trn};
use myxterm_terminal::{WorkingDir, same_host};
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

#[path = "root_panel.rs"]
pub(crate) mod as_root;

const HEADER_H: f32 = 36.0;
const BAR_H: f32 = 28.0;
pub(crate) const FOOTER_H: f32 = 24.0;
/// What stays of a question in a low panel; the rest is scrolled to.
const QUESTION_MIN: f32 = 72.0;
/// The dock's default width until the first layout measures it.
const DEFAULT_W: f32 = 340.0;

/// Files-list shortcuts per platform (macOS ⌘; Windows/Linux Ctrl, and Alt+arrows for folder moves like Explorer).
/// Matched against [`combo`]; the lead switches these to `platform::key` at merge.
pub(crate) mod keys {
    const MAC: bool = cfg!(target_os = "macos");
    pub const PARENT: &str = if MAC { "cmd-up" } else { "alt-up" };
    pub const OPEN: &str = if MAC { "cmd-down" } else { "alt-down" };
    pub const REFRESH: &str = if MAC { "cmd-r" } else { "ctrl-r" };
    pub const EDIT_PATH: &str = if MAC { "cmd-l" } else { "ctrl-l" };
    pub const NEW_FOLDER: &str = if MAC { "cmd-shift-n" } else { "ctrl-shift-n" };
    pub const TOGGLE_HIDDEN: &str = if MAC { "cmd-shift-." } else { "ctrl-shift-." };
    pub const PERMISSIONS: &str = if MAC { "cmd-i" } else { "ctrl-i" };
    pub const DELETE: &str = if MAC { "cmd-backspace" } else { "delete" };
    pub const SELECT_ALL: &str = if MAC { "cmd-a" } else { "ctrl-a" };
    // The same keys as one text, for the right-click menu.
    pub const REFRESH_TEXT: &str = if MAC { "⌘R" } else { "Ctrl+R" }; // l10n: not-ui key caps
    pub const NEW_FOLDER_TEXT: &str = if MAC { "⇧⌘N" } else { "Ctrl+Shift+N" }; // l10n: not-ui key caps
    pub const PERMISSIONS_TEXT: &str = if MAC { "⌘I" } else { "Ctrl+I" }; // l10n: not-ui key caps
    pub const COPY_TEXT: &str = if MAC { "⌘C" } else { "Ctrl+C" }; // l10n: not-ui key caps
    pub const DELETE_TEXT: &str = if MAC { "⌘⌫" } else { "Delete" }; // l10n: not-ui key caps
    pub const DOWNLOAD_TO_TEXT: &str = if MAC { "⇧↩" } else { "Shift+Enter" }; // l10n: not-ui key caps
    pub const REFRESH_CAPS: &[&str] = if MAC { &["⌘", "R"] } else { &["Ctrl", "R"] }; // l10n: not-ui key caps
    pub const PARENT_CAPS: &[&str] = if MAC {
        &["⌘", "↑"]
    } else {
        &["Alt", "↑"] // l10n: not-ui key caps
    };
    pub const EDIT_PATH_CAPS: &[&str] = if MAC { &["⌘", "L"] } else { &["Ctrl", "L"] }; // l10n: not-ui key caps
    pub const NEW_FOLDER_CAPS: &[&str] = if MAC {
        &["⇧", "⌘", "N"]
    } else {
        &["Ctrl", "Shift", "N"] // l10n: not-ui key caps
    };
    pub const DELETE_CAPS: &[&str] = if MAC { &["⌘", "⌫"] } else { &["Delete"] }; // l10n: not-ui key caps
    pub const TOGGLE_HIDDEN_CAPS: &[&str] = if MAC {
        &["⇧", "⌘", "."]
    } else {
        &["Ctrl", "Shift", "."] // l10n: not-ui key caps
    };
}

/// A keystroke as `ctrl-alt-shift-cmd-key` (only the modifiers that are down), for matching [`keys`].
pub(crate) fn combo(k: &gpui::Keystroke) -> String {
    let m = &k.modifiers;
    // ⇧. arrives as ">" on some layouts: fold it back so one binding string matches.
    let (key, shift) = match k.key.as_str() {
        ">" => (".", true),
        other => (other, m.shift),
    };
    let mut s = String::with_capacity(24);
    for (on, name) in [
        (m.control, "ctrl-"),
        (m.alt, "alt-"),
        (m.platform, "cmd-"),
        (shift, "shift-"),
    ] {
        if on {
            s.push_str(name);
        }
    }
    // Canonical order used by the constants: cmd/ctrl/alt first, then shift.
    s.push_str(key);
    s
}

/// What the in-flight listing request was for, so its answer is handled right.
#[derive(Debug, Clone, PartialEq)]
enum Pending {
    Browse,
    /// Same folder again: keep the selection.
    Refresh,
    /// A symlink was opened: a folder is entered, a file is downloaded.
    OpenLink,
    /// The same by a double-click that shows files (issue #517).
    ShowLink,
}

/// A name or path being typed (path bar, new folder, rename, the device's path, permissions, and the Commander's): the
/// app's text field without a box of its own, so text comes in every way the system offers (BUG-243). Its editing keys
/// stay in it, the list or panel around it never acts on them (BUG-057); Enter and Escape are the owner's
/// ([`field_key`]).
pub(crate) struct Field {
    pub(crate) input: Entity<TextInput>,
    pub(crate) focus: FocusHandle,
}

#[derive(Debug, PartialEq)]
pub(crate) enum FieldKey {
    Submit,
    Cancel,
    Ignored,
}

/// What a key that the text field left means to the owner of a [`Field`]. The owner stops the event unless this is
/// [`FieldKey::Ignored`]: a stopped key types nothing.
pub(crate) fn field_key(ev: &KeyDownEvent) -> FieldKey {
    match ev.keystroke.key.as_str() {
        "enter" => FieldKey::Submit,
        "escape" => FieldKey::Cancel,
        _ => FieldKey::Ignored,
    }
}

impl Field {
    /// The longest path Windows knows, in the worst case of UTF-8.
    const MAX: usize = 3 * 32 * 1024;

    pub(crate) fn new(text: &str, placeholder: &str, cx: &mut App) -> Field {
        let input = cx.new(|cx| {
            TextInput::new(placeholder, text, cx)
                .bare()
                .names()
                .max_len(Self::MAX)
                .text_px(size::UI_SECONDARY)
        });
        let focus = input.read(cx).focus_handle(cx);
        Field { input, focus }
    }

    /// The name `name` to change: the caret goes before the extension.
    pub(crate) fn rename(name: &str, cx: &mut App) -> Field {
        let field = Field::new(name, "", cx);
        if let Some((stem, _)) = name.rsplit_once('.')
            && !stem.is_empty()
        {
            field.input.update(cx, |i, cx| i.set_caret(stem.len(), cx));
        }
        field
    }

    /// What is typed, without spaces around it.
    pub(crate) fn typed(&self, cx: &App) -> String {
        self.input.read(cx).text().trim().to_string()
    }

    pub(crate) fn set_text(&self, text: &str, cx: &mut App) {
        self.input.update(cx, |i, cx| i.set_text(text, cx));
    }
}

/// What a folder-picker download does with the chosen folder (issue #337).
type AfterPick = Box<dyn FnOnce(&mut FilesPanel, PathBuf, &mut Context<FilesPanel>)>;

pub struct FilesPanel {
    /// The connection this panel shows (shared with a Commander on the same tab).
    fc: Entity<FileConn>,
    /// Mirrors of the connection's state, refreshed on [`ConnEvent::State`].
    conn: Conn,
    ever_ready: bool,
    home: String,
    label: String,
    environment: Option<String>,
    list: FileList,
    generation: u64,
    loading: bool,
    pending: Pending,
    requested: String,
    /// A failed listing: (path, message). The previous listing stays in the list.
    error: Option<(String, String)>,
    /// A non-blocking message (a failed new folder, "this is a file"), dismissable.
    notice: Option<String>,
    reselect: Option<String>,
    list_focus: FocusHandle,
    path_field: Option<Field>,
    new_folder: Option<Field>,
    /// A files-only tab shows this panel's SCP mode in place of its list, without the frame of the dock (SFTP-110).
    in_commander: bool,
    /// SCP mode (SFTP-002): the typed path on the device (a file to download, or the folder to upload into).
    scp_field: Option<Field>,
    /// Names of the bound host: the session's host and what `hostname` prints there (OSC 7 matching, SFTP-003).
    bound_hosts: Vec<String>,
    /// The host as the session names it (alias, name or IP).
    target_host: String,
    /// The container the pane is in (PROTO-104). The panel shows its host's files, so nothing the terminal says about
    /// folders counts here.
    container: Option<String>,
    /// Follow the terminal's folder (OSC 7) while the terminal is on the bound host. Off by default.
    follow: bool,
    /// The pane's last OSC 7 report, or what the server's `/proc` said (see [`Self::probe_soon`]).
    term_cwd: Option<WorkingDir>,
    /// The shell sends OSC 7: its reports are used and the server is never asked.
    osc7_seen: bool,
    /// The server answered "can't tell" (not Linux, no `/proc`, `sudo -i` …): shown while following.
    probe_unknown: bool,
    /// "Go to terminal folder" was pressed before the server answered: go there when it does.
    goto_pending: bool,
    /// The debounced probe after Enter (dropping it cancels it).
    probe_task: Option<Task<()>>,
    /// Inline rename (F2): the entry being renamed and the field.
    rename: Option<(String, Field)>,
    /// Delete confirmation for the selected entries.
    confirm_delete: Option<DeleteConfirm>,
    /// A row took the last mouse press (a press on empty list space clears the selection).
    row_hit: bool,
    /// Permissions dialog for the selected entry.
    chmod: Option<Chmod>,
    /// chmod waiting for confirmation (old → new mode).
    confirm_chmod: Option<ChmodConfirm>,
    /// Request generation of the pending delete count (separate from listing generations: minor 13).
    count_gen: u64,
    /// Keyboard state of the card that owns the keyboard (conflict, delete, chmod).
    nav: CardNav,
    /// The Files list had the keyboard at the last render (taking it looks at the edited copies).
    had_list_focus: bool,
    /// "Discard" on the notice about edited copies left from last time was pressed once.
    leftovers_armed: bool,
    width: Rc<Cell<f32>>,
    /// The transfers under the list: their height.
    pane: Pane,
    /// Dragging entries out of the window (SFTP-108): the platform side, the current gesture (from its start until
    /// the next one), the notice after a release outside, and the OS drags still answering the OS.
    out: Outgoing,
    drag_notice: Option<DragNotice>,
    /// A plain press on a row of a several-entry selection selects that row at once (as before); if the press turns
    /// into a drag out, the drag carries the selection from before the press and the marks come back (Finder,
    /// Explorer). The pressed name and that selection, in list order.
    press_selection: Option<(String, Vec<String>)>,
    /// Files as root (SFTP-101): the panel shown instead of this one while it is on, and after that while changed copies
    /// wait.
    root: Option<as_root::Shown>,
    /// `Some`: this is that panel; the connection of the one it stands in for.
    for_root: Option<Entity<FileConn>>,
    /// "Files as root on …?" is up.
    root_card: bool,
    /// Where the keyboard could be in a panel of Files as root that just went.
    root_focus: Option<[FocusHandle; 2]>,
    /// Renders so far (tests: nothing redraws per synthetic move during an OS drag, M4).
    #[cfg(test)]
    renders: u64,
    _subs: Vec<Subscription>,
}

#[cfg(test)]
impl FilesPanel {
    pub(crate) fn list_scroll_for_test(&self) -> gpui::ScrollHandle {
        self.list.scroll.0.borrow().base_handle.clone()
    }

    /// Whether the keyboard is in the list, or in the card of a question.
    pub(crate) fn keyboard_for_test(&self, window: &Window) -> (bool, bool) {
        let list = self.list_focus.is_focused(window);
        (list, self.nav.focus.is_focused(window))
    }

    pub(crate) fn renders_for_test(&self) -> u64 {
        self.renders
    }
}

/// "Delete … ?" for the selection as it was when the card opened (FABLE_FILES_MULTI M1, M2, M6): the folder, and
/// every entry with its kind. Confirming deletes exactly these, in that folder, and the engine refuses a name whose
/// kind changed since. Folders are deleted only after the count is known and the button names it.
#[derive(Debug, Clone, PartialEq)]
struct DeleteConfirm {
    /// The folder the card was opened in (the delete runs there, whatever the list shows by then).
    dir: String,
    /// What the card lists, in view order (never empty).
    items: Vec<FileEntry>,
    generation: u64,
    /// `None` while counting; `(items in all, truncated)` once known (files count one each, folders everything in
    /// them and themselves).
    count: Option<(u64, bool)>,
}

impl DeleteConfirm {
    fn folders(&self) -> usize {
        self.items.iter().filter(|e| e.is_dir).count()
    }

    /// The listing of the card's folder still has every entry with the kind the card shows.
    fn still_matches(&self, entries: &[FileEntry]) -> bool {
        self.items.iter().all(|i| {
            entries
                .iter()
                .any(|e| e.name == i.name && e.is_dir == i.is_dir && e.is_symlink == i.is_symlink)
        })
    }
}

/// "Change permissions of … from 644 to 755?" (design review R1 B3: chmod is confirmed like delete).
#[derive(Debug, Clone, PartialEq)]
struct ChmodConfirm {
    name: String,
    old: u32,
    new: u32,
}

/// A button on a confirmation or conflict card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CardAction {
    Skip,
    Rename,
    NewerOnly,
    Overwrite,
    Delete,
    ChmodApply,
    Cancel,
    /// Commander: copy / move to the other panel (FTP_COMMANDER_R1 Q4).
    Copy,
    Move,
    /// Commander, local panel: move to the OS trash; `Delete` there is permanent (no trash on that volume).
    Trash,
    /// Edit in a local editor (SFTP-006): the save card.
    NotNow,
    Upload,
    StopTracking,
    /// The engine's questions about an edit upload: keep (safe) or go on.
    KeepMine,
    OverwriteTheirs,
    CreateAgain,
    UploadAnyway,
    /// "Discard your changes to …?"
    Discard,
    /// "Files as root on …?" (SFTP-101)
    RootStart,
}

impl CardAction {
    /// Replaces or removes something: on PROD it needs a second, deliberate press. Copy is listed too, because a
    /// copy onto PROD writes there (the Commander decides per card whether PROD is involved).
    pub(crate) fn destructive(self) -> bool {
        matches!(
            self,
            CardAction::Overwrite
                | CardAction::Delete
                | CardAction::ChmodApply
                | CardAction::Copy
                | CardAction::Move
                | CardAction::Trash
                | CardAction::Upload
                | CardAction::OverwriteTheirs
                | CardAction::CreateAgain
                | CardAction::UploadAnyway
                | CardAction::Discard
                | CardAction::RootStart
        )
    }
}

/// Which engine question an edit card shows (its buttons differ).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AskKind {
    Changed,
    Missing,
    /// The same as root, which never makes a file.
    Gone,
    Retargeted,
    Owner,
    /// Files as root: something of the file can't be kept.
    Lost,
}

impl AskKind {
    fn of(kind: &EditQuestionKind, as_root: bool) -> AskKind {
        match kind {
            EditQuestionKind::Changed { .. } => AskKind::Changed,
            EditQuestionKind::Missing if as_root => AskKind::Gone,
            EditQuestionKind::AttributesLost { .. } => AskKind::Lost,
            EditQuestionKind::Missing => AskKind::Missing,
            EditQuestionKind::Retargeted { .. } => AskKind::Retargeted,
            EditQuestionKind::OwnerChange { .. }
            // Only an editor tab is asked these.
            | EditQuestionKind::TwoSteps
            | EditQuestionKind::OnlyInPlace => AskKind::Owner,
        }
    }
}

/// Which card currently owns the keyboard (one at a time: a pending delete or chmod first, then the oldest conflict).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CardId {
    Conflict(u64),
    Delete(u64),
    Chmod,
    /// A tracked copy (its key) was saved in the editor: upload? Found in the background, so it never takes the
    /// keyboard (R1 M5).
    EditSave(u64),
    /// The engine asks about an edit upload of the copy `key`.
    EditAsk(u64, AskKind),
    /// "Discard your changes?" for the copy `key`.
    EditDiscard(u64),
    /// "Files as root on …?"
    RootStart,
}

/// The card's buttons in Tab order; the first is the safe one (Escape presses it too).
fn card_actions(id: CardId) -> &'static [CardAction] {
    match id {
        CardId::Conflict(_) => CONFLICT_ACTIONS,
        CardId::Delete(_) => &[CardAction::Cancel, CardAction::Delete],
        CardId::Chmod => &[CardAction::Cancel, CardAction::ChmodApply],
        // R1 M5: Not now first (Esc, and the Enter default off PROD); Upload is destructive (armed on PROD).
        CardId::EditSave(_) => &[
            CardAction::NotNow,
            CardAction::Upload,
            CardAction::StopTracking,
        ],
        CardId::EditAsk(_, AskKind::Changed) => {
            &[CardAction::KeepMine, CardAction::OverwriteTheirs]
        }
        CardId::EditAsk(_, AskKind::Missing) => &[CardAction::KeepMine, CardAction::CreateAgain],
        CardId::EditAsk(_, AskKind::Retargeted | AskKind::Gone) => &[CardAction::KeepMine],
        CardId::RootStart => &[CardAction::Cancel, CardAction::RootStart],
        CardId::EditAsk(_, AskKind::Owner | AskKind::Lost) => {
            &[CardAction::KeepMine, CardAction::UploadAnyway]
        }
        CardId::EditDiscard(_) => &[CardAction::Cancel, CardAction::Discard],
    }
}

/// Esc pressed in the Files list: the card on screen (if any) gets its safe first button: Skip, Cancel (S8.05).
fn list_escape(top: Option<CardId>) -> Option<CardAction> {
    top.map(|id| card_actions(id)[0])
}

/// A conflict card's buttons in Tab order (the dock and the Commander show the same card).
pub(crate) const CONFLICT_ACTIONS: &[CardAction] = &[
    CardAction::Skip,
    CardAction::Rename,
    CardAction::NewerOnly,
    CardAction::Overwrite,
];

/// The answer a conflict card button gives.
pub(crate) fn conflict_choice(a: CardAction) -> ConflictChoice {
    match a {
        CardAction::Rename => ConflictChoice::Rename,
        CardAction::NewerOnly => ConflictChoice::NewerOnly,
        CardAction::Overwrite => ConflictChoice::Overwrite,
        _ => ConflictChoice::Skip,
    }
}

/// The safe default is selected so Enter never destroys anything; on PROD nothing is selected (no Enter default).
pub(crate) fn default_selection(prod: bool) -> Option<usize> {
    (!prod).then_some(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NavKey {
    Move(isize),
    Press,
    Cancel,
    ToggleAll,
    Ignored,
}

/// Keys on a focused card: Tab / Shift-Tab / arrows move between buttons, Enter or Space press the selected one,
/// Escape takes the safe way out, A toggles "apply to all".
pub(crate) fn nav_key(key: &str, shift: bool) -> NavKey {
    match key {
        "tab" if shift => NavKey::Move(-1),
        "tab" | "right" | "down" => NavKey::Move(1),
        "left" | "up" => NavKey::Move(-1),
        "enter" | "space" => NavKey::Press,
        "escape" => NavKey::Cancel,
        "a" => NavKey::ToggleAll,
        _ => NavKey::Ignored,
    }
}

/// The key hint under a card. The keys work only while the keyboard is on the card or the Files list (a card never
/// takes it from the terminal), so otherwise the hint says how to get them (S8.05).
pub(crate) fn card_hint_text(prod: bool, keys_here: bool) -> &'static str {
    match (keys_here, prod) {
        (false, _) => {
            tr!(
                safety,
                "Click the card (or the file list) to answer from the keyboard; Esc is the safe choice."
            )
        }
        (true, true) => {
            tr!(
                safety,
                "Tab to choose, Enter or Space to press; destructive buttons need a second press on PROD. Esc is the safe choice."
            )
        }
        (true, false) => {
            tr!(
                safety,
                "Tab or arrows to choose, Enter or Space to press, Esc is the safe choice."
            )
        }
    }
}

/// Moves a selection over `n` buttons, wrapping; from "nothing selected" forward lands on the first, back on the last.
pub(crate) fn move_selection(selected: Option<usize>, delta: isize, n: usize) -> Option<usize> {
    if n == 0 {
        return None;
    }
    let n = n as isize;
    let next = match selected {
        Some(i) => (i as isize + delta).rem_euclid(n),
        None if delta > 0 => 0,
        None => n - 1,
    };
    Some(next as usize)
}

/// What pressing `action` does: on PROD a destructive button arms first and acts on the second press (B3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PressOutcome {
    Arm,
    Execute,
}

pub(crate) fn press_outcome(
    action: CardAction,
    prod: bool,
    armed: Option<CardAction>,
) -> PressOutcome {
    if action.destructive() && prod && armed != Some(action) {
        PressOutcome::Arm
    } else {
        PressOutcome::Execute
    }
}

/// Keyboard state of the card that owns the keyboard.
struct CardNav {
    id: Option<CardId>,
    selected: Option<usize>,
    armed: Option<CardAction>,
    focus: FocusHandle,
    /// Move focus into the card at the next render, but only if the panel already has it (never steal focus).
    want_focus: bool,
    came_up: crate::held_key::CameUp,
    /// At the last render the keyboard was on the card or the Files list, so Esc / Enter reach the card (its key
    /// hint says so only then; otherwise it says to click the card).
    keys_here: bool,
}

/// The permissions dialog: the bits as checkboxes plus an octal field, kept in sync.
struct Chmod {
    name: String,
    /// The mode when the dialog opened (shown as "old → new" in the confirmation).
    old: u32,
    mode: u32,
    field: Field,
}

/// What the Files panel asks the workspace to do.
pub enum FilesEvent {
    /// Open a new pane on the bound host in this folder (SFTP-105). The path is data: it is quoted, never interpreted.
    OpenTerminalHere(String),
    /// [`FilesPanel::sftp`] changed (the dock follows it: files_auto).
    SftpChanged,
    /// "Open in Commander" was pressed in the dock header.
    OpenCommander,
    /// Show this remote file in a tab (F3).
    Preview(String),
    /// Open this remote file in a tab to edit it (EDIT-001).
    EditTab(String),
    /// Both files side by side (EDIT-002).
    Compare([(crate::editor_view::Place, String); 2]),
    /// Files as root (SFTP-101) went on or off: the tab says so.
    RootChanged,
    /// To the normal panel, from the one of Files as root: nothing is left of it.
    RootOver,
    /// Open the right-click menu here; `keyboard`: Shift+F10, so its first row has the cursor.
    Menu {
        at: gpui::Point<gpui::Pixels>,
        keyboard: bool,
    },
}

impl gpui::EventEmitter<FilesEvent> for FilesPanel {}

/// The file that waits for the one to compare it with (EDIT-002), in whichever tab that is.
struct ToCompare(Option<(gpui::WeakEntity<FileConn>, String)>);

impl gpui::Global for ToCompare {}

/// The chosen file, while its connection is there.
fn chosen(cx: &App) -> Option<(Entity<FileConn>, String)> {
    let (fc, path) = cx.try_global::<ToCompare>()?.0.as_ref()?;
    let fc = fc.upgrade()?;
    (fc.read(cx).conn == Conn::Ready).then(|| (fc, path.clone()))
}

/// Whether the terminal's reported folder can be used by this panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TermFolder<'a> {
    Unknown,
    /// On the bound host.
    Here(&'a str),
    /// The shell says it's on another host (nested ssh, su to a container …): never followed.
    Elsewhere(&'a str),
}

/// How long after Enter the server is asked where the terminal is (the command, `cd` included, runs first; a burst of
/// Enter presses makes one question).
const PROBE_DELAY: std::time::Duration = std::time::Duration::from_millis(400);

/// What OSC 7 reports are matched against once the server said its own name: that name, plus the address the user
/// connected to if it is an IP literal (a typed alias is dropped: it may be a short name a nested host also has).
pub(crate) fn bound_after_hostname(target_host: &str, hostname: String) -> Vec<String> {
    let mut v = vec![hostname];
    if target_host.parse::<std::net::IpAddr>().is_ok() && !v.contains(&target_host.to_string()) {
        v.push(target_host.to_string());
    }
    v
}

pub(crate) fn term_folder<'a>(cwd: Option<&'a WorkingDir>, bound: &[String]) -> TermFolder<'a> {
    let Some(wd) = cwd else {
        return TermFolder::Unknown;
    };
    let bound: Vec<&str> = bound.iter().map(String::as_str).collect();
    if same_host(&wd.host, &bound) {
        TermFolder::Here(&wd.path)
    } else {
        TermFolder::Elsewhere(&wd.host)
    }
}

/// `0o755` → `"755"`; a typed octal string → mode bits (at most 4 digits, `0o7777`).
fn parse_octal(s: &str) -> Option<u32> {
    let s = s.trim();
    if s.is_empty() || s.len() > 4 {
        return None;
    }
    u32::from_str_radix(s, 8).ok().filter(|m| *m <= 0o7777)
}

impl DragsOut for FilesPanel {
    fn outgoing(&mut self) -> &mut Outgoing {
        &mut self.out
    }
}

impl ListHost for FilesPanel {
    fn file_list(&self, _: Side) -> &FileList {
        &self.list
    }

    fn file_list_mut(&mut self, _: Side) -> &mut FileList {
        &mut self.list
    }

    /// Explorer/Finder clicks: a plain click selects the row alone, Cmd (macOS) / Ctrl (Windows, Linux) adds or
    /// removes it, Shift selects the range from the last clicked row (with Cmd/Ctrl: adds the range). A
    /// double-click opens the clicked row only.
    fn row_pressed(
        &mut self,
        _: Side,
        vi: usize,
        click_count: usize,
        m: Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.list_focus, cx);
        self.path_field = None;
        self.row_hit = true;
        // A new press: any earlier drag gesture is over (an OS drag keeps the mouse-up to itself).
        self.out.over(cx);
        self.press_selection = None;
        let toggle = toggle_modifier(&m);
        if m.shift {
            self.list.select_range(vi, toggle);
        } else if toggle {
            self.list.toggle_row(vi);
        } else if click_count < 2 || self.list.selected != Some(vi) {
            let pressed = self.list.entry_at(vi).map(|e| e.name.clone());
            if click_count < 2
                && self.list.marked.len() > 1
                && let Some(name) = pressed.filter(|n| self.list.marked.contains(n))
            {
                let before = self.list.targets().into_iter().map(|e| e.name).collect();
                self.press_selection = Some((name, before));
            }
            self.list.click_row(vi);
        }
        self.selection_changed();
        if click_count >= 2 && !m.shift && !toggle {
            self.double_clicked(vi, cx);
        }
        cx.notify();
    }

    /// Explorer/Finder: a right click inside the selection keeps it, anywhere else it selects that row alone.
    fn row_menu(
        &mut self,
        _: Side,
        vi: usize,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let inside = (self.list.entry_at(vi)).is_some_and(|e| self.list.marked.contains(&e.name));
        if !inside {
            self.list.marked.clear();
            self.list.selected = None;
            if !self.list.is_parent_row(vi) {
                self.list.click_row(vi);
            }
            self.selection_changed();
        }
        self.ask_menu(at, false, window, cx);
    }

    fn external_drop(
        &mut self,
        _: Side,
        dir_name: String,
        paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        if let Some(dir) = join_remote(&self.list.path, &dir_name) {
            self.upload_paths(paths, dir, cx);
            cx.notify();
        }
    }

    fn accepts_external(&self, _: Side) -> bool {
        self.conn == Conn::Ready && !self.is_root()
    }

    fn files_to_hand_over(&mut self, cx: &mut Context<Self>) -> Option<Vec<(PathBuf, bool)>> {
        self.staged_files(cx)
    }

    fn drags_out(&self, _: Side) -> bool {
        self.conn == Conn::Ready && !self.is_root()
    }

    fn drag_out_started(
        &mut self,
        drag: &DraggedRemote,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DragOutChip {
        self.start_drag_out(drag, window, cx)
    }
}

impl FilesPanel {
    /// A panel showing `fc`, the connection of the SSH pane `target` (created by the workspace and shared with any
    /// Commander on the same tab).
    pub fn new(fc: Entity<FileConn>, target: &SshTarget, cx: &mut Context<Self>) -> FilesPanel {
        let subs = vec![
            cx.subscribe(&fc, |p: &mut FilesPanel, _, ev: &ConnEvent, cx| {
                p.on_conn(ev, cx)
            }),
            cx.observe(&fc, |p, _, cx| {
                p.root_look(cx);
                // The user's upload is over: a question that comes later is about something else.
                p.pane.uploaded &= !p.fc.read(cx).transfers.active.is_empty();
                cx.notify()
            }),
            // Closing the dock stops what its OS drags still download (the OS was answered "cancelled", so nothing
            // may land there afterwards); the connection may live on in a Commander.
            cx.on_release(|p: &mut FilesPanel, cx| p.out.stop(cx)),
        ];
        let (label, remote_host) = {
            let f = fc.read(cx);
            (f.label.clone(), f.remote_host.clone())
        };
        let mut panel = FilesPanel {
            fc,
            conn: Conn::Starting,
            ever_ready: false,
            home: String::new(),
            label,
            environment: None,
            list: FileList {
                explorer: true,
                ..FileList::new()
            },
            generation: 0,
            loading: false,
            pending: Pending::Browse,
            requested: String::new(),
            error: None,
            notice: None,
            reselect: None,
            list_focus: cx.focus_handle(),
            path_field: None,
            new_folder: None,
            in_commander: false,
            scp_field: None,
            bound_hosts: vec![target.host.clone()],
            target_host: target.host.clone(),
            container: target.container.as_ref().map(|p| p.name.clone()),
            follow: false,
            term_cwd: None,
            osc7_seen: false,
            probe_unknown: false,
            goto_pending: false,
            probe_task: None,
            rename: None,
            confirm_delete: None,
            row_hit: false,
            chmod: None,
            confirm_chmod: None,
            count_gen: 0,
            nav: CardNav {
                id: None,
                selected: None,
                armed: None,
                focus: cx.focus_handle(),
                want_focus: false,
                came_up: Default::default(),
                keys_here: false,
            },
            had_list_focus: false,
            leftovers_armed: false,
            root: None,
            for_root: None,
            root_card: false,
            root_focus: None,
            width: Rc::new(Cell::new(DEFAULT_W)),
            pane: Pane::new(Place::Dock),
            out: Outgoing::new(),
            drag_notice: None,
            press_selection: None,
            #[cfg(test)]
            renders: 0,
            _subs: subs,
        };
        if let Some(name) = remote_host {
            panel.bound_hosts = bound_after_hostname(&panel.target_host, name);
        }
        panel.sync_state(cx);
        panel
    }

    /// The SCP mode of a files-only tab: the Commander around it has the header, the questions and the transfers.
    pub(crate) fn for_commander(
        fc: Entity<FileConn>,
        target: &SshTarget,
        cx: &mut Context<Self>,
    ) -> FilesPanel {
        FilesPanel {
            in_commander: true,
            ..FilesPanel::new(fc, target, cx)
        }
    }

    /// The path field of SCP mode.
    pub(crate) fn scp_focus(&self) -> Option<FocusHandle> {
        self.scp_field.as_ref().map(|f| f.focus.clone())
    }

    /// Re-reads the connection's state; a connection that just became ready lists its start folder.
    fn sync_state(&mut self, cx: &mut Context<Self>) {
        let before = self.sftp();
        let (conn, home, ever_ready, environment) = {
            let f = self.fc.read(cx);
            (
                f.conn.clone(),
                f.home.clone(),
                f.ever_ready,
                f.environment.clone(),
            )
        };
        let was_ready = self.conn == Conn::Ready;
        self.conn = conn;
        self.home = home.clone();
        self.ever_ready = ever_ready;
        self.environment = environment;
        match &self.conn {
            Conn::Ready if !was_ready => {
                self.loading = false;
                let start = match term_folder(self.term_cwd.as_ref(), &self.bound_hosts) {
                    TermFolder::Here(p) if self.follow => p.to_string(),
                    _ if self.list.path.is_empty() => home,
                    _ => self.list.path.clone(), // reconnected: stay where the user was
                };
                self.navigate(start, Pending::Browse, cx);
            }
            Conn::Ready => {}
            Conn::Starting | Conn::Waiting => self.loading = false,
            _ => {
                self.loading = false;
                self.path_field = None;
                self.new_folder = None;
                self.rename = None;
                self.confirm_delete = None;
                self.chmod = None;
            }
        }
        if matches!(self.conn, Conn::Scp(_)) && self.scp_field.is_none() {
            self.scp_field = Some(Field::new(
                "",
                tr!("/path/on/device or flash:/image.bin"),
                cx,
            ));
        }
        if self.sftp() != before {
            cx.emit(FilesEvent::SftpChanged);
        }
        if self.is_root() {
            cx.emit(FilesEvent::RootChanged);
            self.root_look(cx);
        }
    }

    /// Restarts the connection after a disconnect (shared: a Commander on the same tab reconnects too).
    fn reconnect(&mut self, cx: &mut Context<Self>) {
        self.fc.update(cx, |c, cx| c.connect(cx));
    }

    /// This panel's SFTP for the dock rule (files_auto). Once SFTP was up, any later state counts as `Lost`, so a
    /// disconnect or a Reconnect never makes the dock vanish under the user.
    pub fn sftp(&self) -> crate::files_auto::Sftp {
        use crate::files_auto::Sftp;
        match &self.conn {
            Conn::Ready => Sftp::Up,
            _ if self.ever_ready => Sftp::Lost,
            Conn::Starting | Conn::Waiting => Sftp::Pending,
            // SCP mode is for when the user opens Files on a network device: the dock never opens by itself for it.
            Conn::NoSftp(_) | Conn::Scp(_) => Sftp::Missing,
            Conn::Unavailable(_) | Conn::Unsupported(_) | Conn::Asking(_) => Sftp::Failed,
        }
    }

    fn on_conn(&mut self, e: &ConnEvent, cx: &mut Context<Self>) {
        match e.clone() {
            ConnEvent::State => {
                self.sync_state(cx);
            }
            ConnEvent::RemoteHost(name) => {
                self.bound_hosts = bound_after_hostname(&self.target_host, name);
                // A report that didn't match the session's host name may match the server's own name.
                if self.follow {
                    self.go_to_terminal_folder(cx);
                }
            }
            ConnEvent::TermFolder(t) => self.on_term_folder(t, cx),
            ConnEvent::Counted {
                generation,
                items,
                truncated,
            } => {
                if let Some(c) = self.confirm_delete.as_mut()
                    && c.generation == generation
                {
                    // The engine counted the folders; each selected file is one more.
                    let files = (c.items.len() - c.folders()) as u64;
                    c.count = Some((items + files, truncated));
                }
            }
            ConnEvent::Listing {
                generation,
                path,
                entries,
                not_shown: _,
            } if generation == self.generation || self.others_listing_is_ours(&path) => {
                let changed_dir = path != self.list.path;
                if changed_dir {
                    self.rename = None;
                    self.confirm_delete = None;
                    self.chmod = None;
                }
                // M2: a fresh listing of the folder an open delete card is about must still show every entry it
                // lists, with the same kind; otherwise the card goes (disarmed) and says why. Nothing is deleted.
                if let Some(d) = &self.confirm_delete
                    && d.dir == path
                    && !d.still_matches(&entries)
                {
                    self.confirm_delete = None;
                    self.notice = Some(
                        tr!(
                            safety,
                            "The selection changed on the server, so nothing was deleted. Check the list and select again."
                        )
                        .into(),
                    );
                }
                self.loading = false;
                self.error = None;
                let select = self.reselect.take();
                self.list.set_listing(path, entries, select);
            }
            ConnEvent::Error {
                generation,
                message,
            } if generation == self.generation => {
                self.loading = false;
                self.reselect = None;
                self.error = Some((self.requested.clone(), message));
            }
            ConnEvent::NotADirectory {
                generation,
                path,
                size,
            } if generation == self.generation => {
                self.loading = false;
                if self.pending == Pending::ShowLink && !self.is_root() {
                    cx.emit(FilesEvent::Preview(path));
                } else if matches!(self.pending, Pending::OpenLink | Pending::ShowLink) {
                    let name = path.rsplit('/').next().unwrap_or_default().to_string();
                    if self.is_root() {
                        self.edit_path(path, name, size, cx);
                    } else {
                        self.start_download(path, name, size, cx);
                    }
                } else {
                    self.notice = Some(tr!("{path} is a file, not a folder", path = path));
                }
            }
            ConnEvent::OperationFailed {
                generation,
                message,
            } if generation == self.generation => self.notice = Some(message),
            // For the tab that asked (preview_view.rs).
            ConnEvent::Preview { .. }
            | ConnEvent::Insides { .. }
            | ConnEvent::TabEdit { .. }
            | ConnEvent::TempFolder(_) => {}
            ConnEvent::EditNotice(message) | ConnEvent::Notice(message) => {
                self.notice = Some(message)
            }
            // An FTP session's own; this panel is beside an SSH tab.
            ConnEvent::AssignCredential { .. } => {}
            // Stale responses after fast navigation, and answers to the other view, are ignored (REG-004).
            ConnEvent::Listing { .. }
            | ConnEvent::Error { .. }
            | ConnEvent::NotADirectory { .. }
            | ConnEvent::OperationFailed { .. } => {}
            ConnEvent::TransferEnded(ended) => {
                let refresh =
                    ended.upload && ended.ok && ended.last_into_dir && ended.dir == self.list.path;
                if refresh && self.conn == Conn::Ready && !self.loading {
                    self.navigate(self.list.path.clone(), Pending::Refresh, cx);
                }
            }
        }
        cx.notify();
    }

    /// A listing another view of this connection asked for (a Commander after a rename or a delete) that is news about
    /// the folder shown here. One engine answers in order, so with nothing of our own on its way it is the newest.
    fn others_listing_is_ours(&self, path: &str) -> bool {
        self.conn == Conn::Ready
            && !self.loading
            && self.error.is_none()
            && !path.is_empty()
            && path == self.list.path
    }

    fn navigate(&mut self, path: String, pending: Pending, cx: &mut Context<Self>) {
        if self.conn != Conn::Ready {
            return;
        }
        let generation = self.fc.update(cx, |c, _| {
            let g = c.generation();
            c.list(path.clone(), g).then_some(g)
        });
        let Some(generation) = generation else { return };
        self.generation = generation;
        self.loading = true;
        self.notice = None;
        self.pending = pending;
        self.requested = path;
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let path = if self.list.path.is_empty() {
            self.home.clone()
        } else {
            self.list.path.clone()
        };
        self.navigate(path, Pending::Refresh, cx);
    }

    fn go_up(&mut self, cx: &mut Context<Self>) {
        if self.list.path.is_empty() || self.list.path == "/" {
            return;
        }
        // Select the folder we came from, like every file manager.
        self.reselect = self.list.path.rsplit('/').next().map(str::to_string);
        self.navigate(parent_remote(&self.list.path), Pending::Browse, cx);
    }

    fn open(&mut self, i: usize, cx: &mut Context<Self>) {
        if self.list.is_parent_row(i) {
            // `..`: the same as the Up button and Backspace.
            self.go_up(cx);
            return;
        }
        let Some(e) = self.list.entry_at(i).cloned() else {
            return;
        };
        let Some(full) = join_remote(&self.list.path, &e.name) else {
            return;
        };
        if e.is_dir {
            self.navigate(full, Pending::Browse, cx);
        } else if e.is_symlink {
            self.navigate(full, Pending::OpenLink, cx);
        } else if self.is_root() {
            self.edit_path(full, e.name, e.size, cx);
        } else {
            self.start_download(full, e.name, e.size, cx);
        }
    }

    /// Settings > Files > Double-click on a file (issue #517). Where a preview isn't possible it opens as with Enter.
    fn double_clicked(&mut self, i: usize, cx: &mut Context<Self>) {
        let entry = self.list.entry_at(i).filter(|e| !e.is_dir);
        let link = entry.is_some_and(|e| e.is_symlink);
        let full = entry.and_then(|e| join_remote(&self.list.path, &e.name));
        match full.filter(|_| crate::downloads::click_shows() && self.preview_blocked(cx).is_none())
        {
            Some(full) if link => self.navigate(full, Pending::ShowLink, cx),
            Some(full) => cx.emit(FilesEvent::Preview(full)),
            None => self.open(i, cx),
        }
    }

    /// Download (toolbar, Enter on a selection): every selected file and folder, as one batch, into this tab's
    /// download folder. A single selected link keeps the Open behaviour (a link to a folder is entered, one to a
    /// file is downloaded).
    fn download_selected(&mut self, cx: &mut Context<Self>) {
        if self.only_edits(cx) {
            return;
        }
        let targets = self.list.targets();
        if let [e] = targets.as_slice()
            && e.is_symlink
        {
            if let Some(full) = join_remote(&self.list.path, &e.name) {
                self.navigate(full, Pending::OpenLink, cx);
            }
            return;
        }
        let from = self.list.path.clone();
        if self.asks_each_time(cx) {
            // Issue #337: "Ask where to save each download": the picker, then this selection.
            self.pick_download_dir(
                Some(Box::new(
                    move |p: &mut Self, dir, cx: &mut Context<Self>| {
                        if p.conn == Conn::Ready && !targets.is_empty() {
                            p.download_items(&from, &targets, dir, cx);
                        }
                    },
                )),
                false,
                cx,
            );
            return;
        }
        let Some(dest) = self.download_dest(cx) else {
            return;
        };
        self.download_items(&from, &targets, dest, cx);
    }

    /// Issue #337: Settings › Files › "Ask where to save each download" is on and this tab has no folder of its own
    /// ("Download to…" chose one: that one is used without asking).
    fn asks_each_time(&self, cx: &App) -> bool {
        crate::downloads::ask() && self.fc.read(cx).download_dir.is_none()
    }

    /// "Download to…" (Shift+Enter): asks for a folder with the system's folder picker, remembers it for this tab,
    /// then downloads what was selected when it was asked (FABLE Q2). The selection is taken now; if the connection
    /// is no longer ready when the picker returns, nothing is downloaded. (The footer's folder button only chooses
    /// the folder.)
    fn download_to(&mut self, cx: &mut Context<Self>) {
        if self.only_edits(cx) {
            return;
        }
        if self.conn != Conn::Ready {
            return;
        }
        let from = self.list.path.clone();
        let targets = self.list.targets();
        self.pick_download_dir(
            Some(Box::new(
                move |p: &mut Self, dir, cx: &mut Context<Self>| {
                    // The same connection, still ready (the panel is bound to it for its whole life).
                    if p.conn == Conn::Ready && !targets.is_empty() {
                        p.download_items(&from, &targets, dir, cx);
                    }
                },
            )),
            true,
            cx,
        );
    }

    /// The system folder picker. `remember`: the chosen folder becomes this tab's download folder (not when Settings
    /// asks for every download). With `then`, it runs with the chosen folder (the download that asked).
    fn pick_download_dir(
        &mut self,
        then: Option<AfterPick>,
        remember: bool,
        cx: &mut Context<Self>,
    ) {
        let rx = crate::grants::pick(
            PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some(tr!(ctx = "file dialog", "Download here").into()),
            },
            cx,
        );
        let fc = self.fc.clone();
        cx.spawn(async move |this, cx| {
            let picked = rx.await;
            let _ = this.update(cx, |p, cx| {
                let dir = match picked {
                    Ok(Ok(Some(mut paths))) if !paths.is_empty() => paths.swap_remove(0),
                    Ok(Ok(_)) => return, // cancelled
                    _ => {
                        p.notice = Some(
                            tr!("This system has no folder picker; downloads keep going to the folder shown below.")
                                .into(),
                        );
                        cx.notify();
                        return;
                    }
                };
                if !dir.is_dir() {
                    p.notice = Some(tr!(
                        "{dir} isn't a folder here; nothing was downloaded",
                        dir = dir.display()
                    ));
                    cx.notify();
                    return;
                }
                if remember {
                    fc.update(cx, |c, cx| {
                        c.download_dir = Some(dir.clone());
                        cx.notify();
                    });
                }
                if let Some(then) = then {
                    then(p, dir, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Where this tab's downloads go now: the folder chosen with "Download to…", else the folder from Settings, else
    /// Downloads. A chosen folder that is gone (deleted, an unmounted volume) is forgotten and nothing is downloaded
    /// (FABLE S5).
    fn download_dest(&mut self, cx: &mut Context<Self>) -> Option<PathBuf> {
        let chosen = self.fc.read(cx).download_dir.clone();
        match chosen {
            // Settings › Files › Download folder, or the user's download folder (the XDG one on Linux, issue #337),
            // created when missing; a folder that is missing or can't be created is named in the panel's notice and
            // nothing starts.
            None => match crate::downloads::default_dest() {
                Ok(dir) => Some(dir),
                Err(e) => {
                    self.notice = Some(e);
                    cx.notify();
                    None
                }
            },
            Some(d) if d.is_dir() => Some(d),
            Some(d) => {
                self.fc.update(cx, |c, cx| {
                    c.download_dir = None;
                    cx.notify();
                });
                self.notice = Some(tr!(
                    "The download folder {dir} is gone; nothing was downloaded. Downloads go to your Downloads folder again.",
                    dir = d.display()
                ));
                None
            }
        }
    }

    /// Back to the Downloads folder (the × on the footer's folder button).
    fn reset_download_dir(&mut self, cx: &mut Context<Self>) {
        self.fc.update(cx, |c, cx| {
            c.download_dir = None;
            cx.notify();
        });
    }

    /// Downloads `items` of remote folder `dir` into `dest` as one batch (one "apply to all" scope). Folders are
    /// copied with everything in them, beside any local folder of their name, never into it (M3). Refused as a whole
    /// when it would overflow the transfer queue (M5).
    fn download_items(
        &mut self,
        dir: &str,
        items: &[FileEntry],
        dest: PathBuf,
        cx: &mut Context<Self>,
    ) {
        if items.is_empty() || self.conn != Conn::Ready {
            return;
        }
        let busy = self.fc.read(cx).transfers.active.len();
        if let Err(why) = batch_fits(items.len(), busy) {
            self.notice = Some(why);
            return;
        }
        let batch: Vec<(String, String, u64)> = items
            .iter()
            .filter_map(|e| {
                join_remote(dir, &e.name)
                    .map(|r| (r, e.name.clone(), if e.is_dir { 0 } else { e.size }))
            })
            .collect();
        self.fc.update(cx, |c, cx| {
            c.download(batch, dest, Mode::Copy, ExistingFolder::KeepBoth, cx)
        });
    }

    fn start_download(&mut self, remote: String, name: String, size: u64, cx: &mut Context<Self>) {
        if self.only_edits(cx) {
            return;
        }
        if self.asks_each_time(cx) {
            self.pick_download_dir(
                Some(Box::new(
                    move |p: &mut Self, dir, cx: &mut Context<Self>| {
                        if matches!(p.conn, Conn::Ready | Conn::Scp(_)) {
                            p.fc.update(cx, |c, cx| {
                                c.download(
                                    vec![(remote, name, size)],
                                    dir,
                                    Mode::Copy,
                                    ExistingFolder::KeepBoth,
                                    cx,
                                )
                            });
                        }
                    },
                )),
                false,
                cx,
            );
            return;
        }
        let Some(dest) = self.download_dest(cx) else {
            return;
        };
        self.fc.update(cx, |c, cx| {
            c.download(
                vec![(remote, name, size)],
                dest,
                Mode::Copy,
                ExistingFolder::KeepBoth,
                cx,
            )
        });
    }

    // ---- Drag out of the window (SFTP-108, docs/design/FILES_DRAG_OUT.md) ----

    /// A row drag started: takes the snapshot (folder, planned entries, connection) everything later acts on, arms
    /// the OS backend while the starting mouse event is being dispatched (M3), and returns the chip.
    fn start_drag_out(
        &mut self,
        drag: &DraggedRemote,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> DragOutChip {
        let mut names = drag.names.clone();
        if let Some((pressed, before)) = self.press_selection.take()
            && drag.dir == self.list.path
            && names == [pressed]
        {
            // The press selected one row of a selection; the drag takes the selection, which shows again.
            self.list.marked = before.iter().cloned().collect();
            self.selection_changed();
            cx.notify();
            names = before;
        }
        let entries = if drag.dir == self.list.path {
            crate::drag_out::entries_named(&self.list.entries, &names)
        } else {
            Vec::new()
        };
        let start = DragStart {
            fc: self.fc.clone(),
            label: self.label.clone(),
            prod: self.is_prod(),
            dir: drag.dir.clone(),
            entries,
            // Nothing else can be done with this drag.
            leaves: true,
        };
        self.drag_starts(start, window, cx)
    }

    /// A mouse button went up: a drag out that nobody took leaves a notice (it never takes the keyboard).
    fn drag_released(&mut self, e: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        if e.button == MouseButton::Left {
            self.press_selection = None;
        }
        if let Some(notice) = self.drag_ends(e, window, cx) {
            self.drag_notice = Some(notice);
            cx.notify();
        }
    }

    /// The notice's "Download to…": the folder picker, then exactly the drag-start snapshot, if its connection is
    /// still the one the drag started on (M1).
    fn drag_notice_download(&mut self, cx: &mut Context<Self>) {
        let Some(snapshot) = self.drag_notice.take().and_then(|n| n.snapshot) else {
            return;
        };
        if let Err(why) = snapshot.binding.check(cx) {
            self.notice = Some(why);
            cx.notify();
            return;
        }
        let (from, items, binding) = (snapshot.dir, snapshot.items, snapshot.binding);
        self.pick_download_dir(
            Some(Box::new(
                move |p: &mut Self, dir, cx: &mut Context<Self>| {
                    // The same connection, still ready, and the same engine as when the drag started (SFTP-108 §4.1).
                    match binding.check(cx) {
                        Err(why) => p.notice = Some(why),
                        Ok(_) if p.conn == Conn::Ready && !items.is_empty() => {
                            p.download_items(&from, &items, dir, cx);
                        }
                        Ok(_) => {}
                    }
                },
            )),
            true,
            cx,
        );
        cx.notify();
    }

    fn upload_paths(&mut self, paths: Vec<PathBuf>, remote_dir: String, cx: &mut Context<Self>) {
        let paths = crate::drag_out::from_elsewhere(paths);
        if self.only_edits(cx) {
            return;
        }
        if !matches!(self.conn, Conn::Ready | Conn::Scp(_))
            || remote_dir.is_empty()
            || paths.is_empty()
        {
            return;
        }
        // The user's own act: a question about these files is shown, also when the transfers are folded.
        self.pane.uploaded = true;
        // One drop or one dialog = one batch: "apply to all" covers exactly these files.
        self.fc
            .update(cx, |c, cx| c.upload(paths, remote_dir, Mode::Copy, cx));
    }

    /// Answers the conflict card for `id` (the question disappears from every view of this connection).
    fn resolve_conflict(&mut self, id: u64, choice: ConflictChoice, cx: &mut Context<Self>) {
        self.fc.update(cx, |c, cx| c.resolve(id, choice, cx));
    }

    fn is_prod(&self) -> bool {
        self.environment
            .as_deref()
            .is_some_and(myxterm_sessions::is_prod_env)
    }

    /// The card that owns the keyboard: a pending delete or chmod first, then the oldest conflict.
    fn top_card(&self, cx: &App) -> Option<CardId> {
        if let Some(d) = &self.confirm_delete {
            return Some(CardId::Delete(d.generation));
        }
        if self.confirm_chmod.is_some() {
            return Some(CardId::Chmod);
        }
        if self.root_card {
            return Some(CardId::RootStart);
        }
        let fc = self.fc.read(cx);
        let edits = &fc.edits.items;
        if let Some(t) = edits.iter().find(|t| t.discard_ask) {
            return Some(CardId::EditDiscard(t.key));
        }
        if let Some((t, q)) = edits
            .iter()
            .find_map(|t| t.question.as_ref().map(|q| (t, q)))
        {
            return Some(CardId::EditAsk(t.key, AskKind::of(&q.kind, self.is_root())));
        }
        // Folded away it is a word of the title row, and takes no key that nobody sees arrive.
        let seen = !self.pane.folded(cx);
        if let Some(c) = fc.transfers.conflicts.first().filter(|_| seen) {
            return Some(CardId::Conflict(c.id));
        }
        edits
            .iter()
            .find(|t| t.save.is_some())
            .map(|t| CardId::EditSave(t.key))
    }

    /// A destructive button of this card needs a second press: on PROD, and for a save that empties the file
    /// (R1 M10).
    fn card_arms(&self, id: Option<CardId>, cx: &App) -> bool {
        self.is_prod()
            || matches!(id, Some(CardId::EditSave(k)) if self
                .fc
                .read(cx)
                .edits
                .get(k)
                .and_then(|t| t.save.as_ref())
                .is_some_and(|s| s.new == 0))
    }

    fn panel_has_focus(&self, window: &Window) -> bool {
        self.list_focus.is_focused(window)
            || (self.chmod.as_ref()).is_some_and(|c| c.field.focus.is_focused(window))
            || self.nav.focus.is_focused(window)
    }

    /// Called at render: a new card gets the safe default (none on PROD) and, if the panel has focus, the focus.
    fn sync_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The keyboard came to the Files list: a look at the edited copies (R1 Q3; no polling).
        let list_now = self.list_focus.is_focused(window);
        if list_now && !self.had_list_focus {
            self.fc.update(cx, |c, cx| c.check_edits(cx));
        }
        self.had_list_focus = list_now;
        let top = self.top_card(cx);
        if self.nav.id != top {
            let had_card_focus = self.nav.focus.is_focused(window);
            // A save found in the background never takes the keyboard (R1 M5, UI_SPEC §6).
            let quiet = matches!(top, Some(CardId::EditSave(_)));
            self.nav.id = top;
            self.nav.selected = default_selection(self.card_arms(top, cx));
            self.nav.armed = None;
            self.nav.want_focus = top.is_some() && !quiet;
            // Not one the user asked for (Delete, Permissions).
            let by_itself = matches!(top, Some(CardId::Conflict(_) | CardId::EditAsk(..)))
                && (had_card_focus || self.panel_has_focus(window));
            self.nav
                .came_up
                .shown(by_itself, cx.background_executor().now());
            if (top.is_none() || quiet) && had_card_focus {
                window.focus(&self.list_focus, cx);
            }
        }
        if self.nav.want_focus {
            self.nav.want_focus = false;
            // Never steal focus from the terminal: only move it when the panel already has it.
            if self.panel_has_focus(window) {
                window.focus(&self.nav.focus, cx);
            }
        }
        self.nav.keys_here = self.nav.id.is_some()
            && (self.nav.focus.is_focused(window) || self.list_focus.is_focused(window));
    }

    fn card_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.nav.id else { return };
        let actions = card_actions(id);
        let k = &ev.keystroke;
        match nav_key(k.key.as_str(), k.modifiers.shift) {
            NavKey::Ignored => return,
            _ if (self.nav.came_up).takes_no_key(cx.background_executor().now()) => {}
            NavKey::Move(d) => {
                self.card_step(d);
                // In a low panel the question scrolls.
                crate::reveal::ask(window);
            }
            NavKey::Press => {
                if let Some(&action) = self.nav.selected.and_then(|i| actions.get(i)) {
                    self.press(action, window, cx);
                }
            }
            NavKey::Cancel => self.press(actions[0], window, cx),
            NavKey::ToggleAll => {
                if matches!(id, CardId::Conflict(_)) {
                    self.fc.update(cx, |c, cx| c.toggle_apply_all(cx));
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn card_step(&mut self, by: isize) {
        let Some(id) = self.nav.id else { return };
        self.nav.selected = move_selection(self.nav.selected, by, card_actions(id).len());
        self.nav.armed = None;
    }

    /// Presses a card button (click or keyboard). Destructive ones on PROD arm first (B3).
    fn press(&mut self, action: CardAction, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.nav.id else { return };
        // A folder delete can't be pressed until its count is known (and isn't over the cap).
        if action == CardAction::Delete
            && !self
                .confirm_delete
                .as_ref()
                .is_some_and(|d| matches!(d.count, Some((_, false))))
        {
            return;
        }
        if press_outcome(action, self.card_arms(Some(id), cx), self.nav.armed) == PressOutcome::Arm
        {
            self.nav.armed = Some(action);
            self.nav.selected = card_actions(id).iter().position(|&a| a == action);
            // Its text is longer now, and may be on another line.
            crate::reveal::ask(window);
            return;
        }
        let refocus = self.nav.focus.is_focused(window);
        if matches!(id, CardId::Conflict(_) | CardId::EditAsk(..)) {
            (self.nav.came_up).answered(cx.background_executor().now());
        }
        match (id, action) {
            (CardId::Conflict(cid), a) => self.resolve_conflict(cid, conflict_choice(a), cx),
            (CardId::Delete(_), CardAction::Delete) => self.delete_confirmed(cx),
            (CardId::Delete(_), _) => self.confirm_delete = None,
            (CardId::Chmod, CardAction::ChmodApply) => {
                if let Some(c) = self.confirm_chmod.take() {
                    self.reselect = Some(c.name.clone());
                    self.operate(
                        Op::Chmod {
                            name: c.name,
                            mode: c.new,
                        },
                        cx,
                    );
                }
            }
            (CardId::Chmod, _) => self.confirm_chmod = None,
            (CardId::RootStart, CardAction::RootStart) => return self.root_start(window, cx),
            (CardId::RootStart, _) => self.root_card = false,
            (CardId::EditSave(k), CardAction::Upload) => {
                self.fc.update(cx, |c, cx| c.edit_upload(k, cx))
            }
            (CardId::EditSave(k), CardAction::StopTracking) => {
                self.fc.update(cx, |c, cx| c.edit_stop(k, cx))
            }
            (CardId::EditSave(k), _) => self.fc.update(cx, |c, cx| c.edit_not_now(k, cx)),
            (
                CardId::EditAsk(k, _),
                CardAction::OverwriteTheirs | CardAction::CreateAgain | CardAction::UploadAnyway,
            ) => self
                .fc
                .update(cx, |c, cx| c.edit_answer(k, EditAnswer::Proceed, cx)),
            (CardId::EditAsk(k, _), _) => self
                .fc
                .update(cx, |c, cx| c.edit_answer(k, EditAnswer::Keep, cx)),
            (CardId::EditDiscard(k), CardAction::Discard) => {
                self.fc.update(cx, |c, cx| c.edit_discard(k, cx))
            }
            (CardId::EditDiscard(k), _) => self.fc.update(cx, |c, cx| c.edit_keep(k, cx)),
        }
        self.nav.armed = None;
        if refocus {
            window.focus(&self.list_focus, cx);
        }
    }

    // ---- Follow the terminal folder (SFTP-003) ----

    /// The pane's shell reported a folder (OSC 7). Followed only when "Follow terminal folder" is on and the report
    /// names the bound host; otherwise it is only remembered (and a different host is shown, never followed).
    pub fn set_terminal_cwd(&mut self, wd: WorkingDir, cx: &mut Context<Self>) {
        if self.container.is_some() {
            return;
        }
        // From now on the shell's own reports are the source: no more asking the server.
        self.osc7_seen = true;
        self.probe_unknown = false;
        self.probe_task = None;
        if self.term_cwd.as_ref() == Some(&wd) {
            return;
        }
        self.term_cwd = Some(wd);
        if self.follow {
            self.go_to_terminal_folder(cx);
        }
        cx.notify();
    }

    fn go_to_terminal_folder(&mut self, cx: &mut Context<Self>) {
        if let TermFolder::Here(p) = term_folder(self.term_cwd.as_ref(), &self.bound_hosts)
            && p != self.list.path
            && self.conn == Conn::Ready
        {
            let p = p.to_string();
            self.navigate(p, Pending::Browse, cx);
        }
    }

    fn toggle_follow(&mut self, cx: &mut Context<Self>) {
        if self.only_edits(cx) {
            return;
        }
        if self.container.is_some() {
            return;
        }
        self.follow = !self.follow;
        if self.follow {
            self.go_to_terminal_folder(cx);
            self.probe_now(cx);
        } else {
            self.probe_task = None;
            self.probe_unknown = false;
        }
    }

    /// The user pressed Enter in this pane. A shell without OSC 7 (most servers, network appliances) never says where
    /// it is, so while following, the server is asked once the command had a moment to run.
    pub fn terminal_submitted(&mut self, cx: &mut Context<Self>) {
        if self.follow && !self.osc7_seen {
            self.probe_soon(cx);
        }
    }

    /// Asks the server after [`PROBE_DELAY`]; a newer Enter restarts the wait (one question per burst of commands).
    fn probe_soon(&mut self, cx: &mut Context<Self>) {
        self.probe_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PROBE_DELAY).await;
            let _ = this.update(cx, |p, cx| p.probe_now(cx));
        }));
    }

    /// Asks the server where the terminal is (its `/proc`, through the terminal's own connection; nothing is typed
    /// into the terminal). Only when the shell sends no OSC 7.
    fn probe_now(&mut self, cx: &mut Context<Self>) {
        self.probe_task = None;
        if self.osc7_seen || self.container.is_some() || self.conn != Conn::Ready {
            return;
        }
        self.fc.update(cx, |c, _| c.probe_terminal_folder());
    }

    fn on_term_folder(&mut self, t: myxterm_files::TermFolder, cx: &mut Context<Self>) {
        if self.osc7_seen {
            return;
        }
        let goto = std::mem::take(&mut self.goto_pending);
        match t {
            myxterm_files::TermFolder::Here(path) => {
                self.probe_unknown = false;
                // The answer comes from the bound host's own /proc over the bound connection: it is on this host.
                let host = self.bound_hosts.first().cloned().unwrap_or_default();
                self.term_cwd = Some(WorkingDir { host, path });
                if self.follow || goto {
                    self.go_to_terminal_folder(cx);
                }
            }
            myxterm_files::TermFolder::Elsewhere(program) => {
                self.probe_unknown = false;
                self.term_cwd = Some(WorkingDir {
                    host: format!("via {program}"),
                    path: "/".into(),
                });
            }
            myxterm_files::TermFolder::Unknown => self.probe_unknown = true,
        }
        cx.notify();
    }

    /// "Go to terminal folder": the last known folder, or (no OSC 7) ask the server first and go when it answers.
    fn go_to_terminal_click(&mut self, cx: &mut Context<Self>) {
        if self.only_edits(cx) {
            return;
        }
        if self.osc7_seen {
            self.go_to_terminal_folder(cx);
        } else {
            self.goto_pending = true;
            self.probe_now(cx);
        }
    }

    // ---- File operations (SFTP-004) ----

    fn operate(&mut self, op: Op, cx: &mut Context<Self>) {
        let path = self.list.path.clone();
        self.operate_in(path, op, cx);
    }

    /// Runs `op` in folder `dir` (named by the card that asked, not read from the list again); the fresh listing of
    /// that folder follows.
    fn operate_in(&mut self, dir: String, op: Op, cx: &mut Context<Self>) {
        if self.only_edits(cx) {
            return;
        }
        if self.conn != Conn::Ready {
            return;
        }
        let path = dir.clone();
        let generation = self.fc.update(cx, |c, _| {
            let g = c.generation();
            c.operate(path, op, g);
            g
        });
        self.generation = generation;
        self.loading = true;
        self.notice = None;
        self.pending = Pending::Refresh;
        self.requested = dir;
    }

    /// The selection changed (a click, a key): a delete card about the old selection goes, unconfirmed (M2).
    fn selection_changed(&mut self) {
        self.confirm_delete = None;
    }

    fn begin_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.only_edits(cx) {
            return;
        }
        if self.conn != Conn::Ready || self.loading {
            return;
        }
        if self.several_selected(tr!("Rename works on one item: select just that one.")) {
            cx.notify();
            return;
        }
        let Some(name) = self.list.single_target().map(|e| e.name.clone()) else {
            return;
        };
        let field = Field::rename(&name, cx);
        window.focus(&field.focus, cx);
        self.rename = Some((name, field));
        cx.notify();
    }

    fn rename_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some((from, field)) = self.rename.as_ref() else {
            return;
        };
        match field_key(ev) {
            FieldKey::Ignored => return,
            FieldKey::Cancel => {
                self.rename = None;
                window.focus(&self.list_focus, cx);
            }
            FieldKey::Submit => {
                let to = field.typed(cx);
                let from = from.clone();
                if to.is_empty() || to == from {
                    self.rename = None;
                    window.focus(&self.list_focus, cx);
                } else if join_remote(&self.list.path, &to).is_none() {
                    self.notice = Some(tr!(
                        "“{to}” isn't a valid name (no “/”, “.” or “..”)",
                        to = to
                    ));
                } else {
                    self.reselect = Some(to.clone());
                    self.operate(Op::Rename { from, to }, cx);
                    self.rename = None;
                    window.focus(&self.list_focus, cx);
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Several entries are selected: a single-entry action says `why` instead of guessing which one (M4).
    fn several_selected(&mut self, why: &str) -> bool {
        let several = self.list.marked.len() > 1;
        if several {
            self.notice = Some(why.to_string());
        }
        several
    }

    /// Delete (key, toolbar): one card for the whole selection, listing every entry (M6).
    fn begin_delete(&mut self, cx: &mut Context<Self>) {
        self.begin_delete_of(self.list.targets(), cx);
    }

    fn begin_delete_of(&mut self, items: Vec<FileEntry>, cx: &mut Context<Self>) {
        if self.only_edits(cx) {
            return;
        }
        if items.is_empty() || self.conn != Conn::Ready {
            return;
        }
        let path = self.list.path.clone();
        let folders: Vec<String> = items
            .iter()
            .filter(|e| e.is_dir)
            .map(|e| e.name.clone())
            .collect();
        let generation = self.fc.update(cx, |c, _| {
            let g = c.generation();
            // Folders: count first, so the button can say exactly what goes (files count one each: S2).
            if !folders.is_empty() {
                c.count(path.clone(), folders.clone(), g);
            }
            g
        });
        self.count_gen = generation;
        self.confirm_delete = Some(DeleteConfirm {
            dir: path,
            generation,
            count: folders.is_empty().then_some((items.len() as u64, false)),
            items,
        });
    }

    fn delete_confirmed(&mut self, cx: &mut Context<Self>) {
        let Some(c) = self.confirm_delete.take() else {
            return;
        };
        match c.count {
            Some((_, false)) => {
                let recursive = c.folders() > 0;
                let items = c
                    .items
                    .iter()
                    .map(|e| DeleteItem::new(e.name.clone(), e.is_dir))
                    .collect();
                self.list.marked.clear();
                self.operate_in(c.dir, Op::Delete { items, recursive }, cx);
            }
            _ => self.confirm_delete = Some(c), // still counting, or too big: nothing happens
        }
    }

    fn begin_chmod(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.only_edits(cx) {
            return;
        }
        if self.several_selected(tr!("Permissions work on one item: select just that one.")) {
            cx.notify();
            return;
        }
        let Some(e) = self.list.single_target().cloned() else {
            return;
        };
        if self.conn != Conn::Ready {
            return;
        }
        let mode = e.permissions.unwrap_or(0o644) & 0o7777;
        let field = Field::new(&format!("{mode:o}"), "", cx);
        cx.subscribe(&field.input, |p, input, _: &InputEvent, cx| {
            if let Some(c) = p.chmod.as_mut().filter(|c| c.field.input == input)
                && let Some(m) = parse_octal(&input.read(cx).text())
            {
                c.mode = m;
                cx.notify();
            }
        })
        .detach();
        window.focus(&field.focus, cx);
        self.chmod = Some(Chmod {
            name: e.name,
            old: mode,
            mode,
            field,
        });
        cx.notify();
    }

    fn toggle_bit(&mut self, bit: u32, cx: &mut Context<Self>) {
        if let Some(c) = self.chmod.as_mut() {
            c.mode ^= bit;
            c.field.set_text(&format!("{:o}", c.mode), cx);
        }
    }

    fn chmod_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match field_key(ev) {
            FieldKey::Ignored => return,
            FieldKey::Cancel => {
                self.chmod = None;
                window.focus(&self.list_focus, cx);
            }
            FieldKey::Submit => self.apply_chmod(window, cx),
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn apply_chmod(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = self.chmod.as_ref() else { return };
        match parse_octal(&c.field.typed(cx)) {
            Some(mode) if mode == c.old => {
                self.chmod = None;
                window.focus(&self.list_focus, cx);
            }
            // B3: nothing changes until the old → new confirmation is pressed.
            Some(mode) => {
                self.confirm_chmod = Some(ChmodConfirm {
                    name: c.name.clone(),
                    old: c.old,
                    new: mode,
                });
                self.chmod = None;
                window.focus(&self.nav.focus, cx);
            }
            None => {
                self.notice =
                    Some(tr!("Permissions are 3 or 4 octal digits, like 644 or 0755").into())
            }
        }
    }

    /// The folder to open a terminal in: the selected folder, else the current one.
    fn terminal_target(&self) -> Option<String> {
        match self.list.single_target() {
            Some(e) if e.is_dir => join_remote(&self.list.path, &e.name),
            _ => (!self.list.path.is_empty()).then(|| self.list.path.clone()),
        }
    }

    fn open_terminal_here(&mut self, cx: &mut Context<Self>) {
        if self.only_edits(cx) {
            return;
        }
        if self.conn != Conn::Ready {
            return;
        }
        if let Some(dir) = self.terminal_target() {
            cx.emit(FilesEvent::OpenTerminalHere(dir));
        }
    }

    /// Copy: the full paths of the selection, one per line; with nothing selected, the folder's path.
    fn copy_path(&self, cx: &mut Context<Self>) {
        let targets = self.list.targets();
        let text = if targets.is_empty() {
            (!self.list.path.is_empty()).then(|| self.list.path.clone())
        } else {
            let paths: Vec<String> = targets
                .iter()
                .filter_map(|e| join_remote(&self.list.path, &e.name))
                .collect();
            (!paths.is_empty()).then(|| paths.join("\n"))
        };
        if let Some(text) = text {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn toggle_checksum(&mut self, cx: &mut Context<Self>) {
        self.fc.update(cx, |c, cx| c.toggle_checksum(cx));
    }

    fn upload_dialog(&mut self, cx: &mut Context<Self>) {
        if self.only_edits(cx) {
            return;
        }
        if self.conn != Conn::Ready {
            return;
        }
        let rx = crate::system_dialog::open_paths(
            PathPromptOptions {
                files: true,
                directories: false,
                multiple: true,
                prompt: Some(tr!(ctx = "file dialog", "Upload").into()),
            },
            cx,
        );
        let remote_dir = self.list.path.clone();
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let _ = this.update(cx, |p, cx| {
                p.upload_paths(paths, remote_dir, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn cancel_transfer(&mut self, id: u64, cx: &mut Context<Self>) {
        self.fc.update(cx, |c, _| c.cancel(id));
    }

    fn begin_path_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.conn != Conn::Ready {
            return;
        }
        let field = Field::new(&self.list.path, "", cx);
        window.focus(&field.focus, cx);
        self.path_field = Some(field);
        cx.notify();
    }

    fn begin_new_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.only_edits(cx) {
            return;
        }
        if self.conn != Conn::Ready || self.loading {
            return;
        }
        let field = Field::new("", tr!("Folder name"), cx);
        window.focus(&field.focus, cx);
        self.new_folder = Some(field);
        cx.notify();
    }

    fn path_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(field) = self.path_field.as_ref() else {
            return;
        };
        match field_key(ev) {
            FieldKey::Ignored => return,
            FieldKey::Cancel => {
                self.path_field = None;
                window.focus(&self.list_focus, cx);
            }
            FieldKey::Submit => {
                let typed = field.typed(cx);
                self.path_field = None;
                window.focus(&self.list_focus, cx);
                if let Some(target) = resolve_typed_path(&typed, &self.list.path, &self.home) {
                    self.navigate(target, Pending::Browse, cx);
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn folder_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(field) = self.new_folder.as_ref() else {
            return;
        };
        match field_key(ev) {
            FieldKey::Ignored => return,
            FieldKey::Cancel => {
                self.new_folder = None;
                window.focus(&self.list_focus, cx);
            }
            FieldKey::Submit => {
                let name = field.typed(cx);
                if name.is_empty() {
                    self.new_folder = None;
                    window.focus(&self.list_focus, cx);
                } else if join_remote(&self.list.path, &name).is_none() {
                    self.notice = Some(tr!(
                        "“{name}” isn't a valid folder name (no “/”, “.” or “..”)",
                        name = name
                    ));
                } else if self.conn == Conn::Ready {
                    let dir = self.list.path.clone();
                    let new = name.clone();
                    self.generation = self.fc.update(cx, |c, _| {
                        let g = c.generation();
                        c.mkdir(dir, new, g);
                        g
                    });
                    self.loading = true;
                    self.notice = None;
                    self.pending = Pending::Refresh;
                    self.requested = self.list.path.clone();
                    self.reselect = Some(name);
                    self.new_folder = None;
                    window.focus(&self.list_focus, cx);
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    // ---- Edit in a local editor (SFTP-006) ----

    /// Why the selected entry can't be shown, or `None`.
    /// A listing of plain files with these names selected (workspace tests).
    #[cfg(test)]
    pub(crate) fn test_listing(&mut self, dir: &str, names: &[&str], selected: &[&str]) {
        let entries = (names.iter())
            .map(|n| FileEntry {
                name: (*n).into(),
                is_dir: false,
                is_symlink: false,
                size: 1,
                mtime: None,
                permissions: Some(0o100644),
            })
            .collect();
        self.list.set_listing(dir.into(), entries, None);
        self.list.marked = selected.iter().map(|n| (*n).to_string()).collect();
    }

    /// The names the open delete card asks about (workspace tests).
    #[cfg(test)]
    pub(crate) fn test_delete_card(&self) -> Option<Vec<String>> {
        let card = self.confirm_delete.as_ref()?;
        Some(card.items.iter().map(|e| e.name.clone()).collect())
    }

    /// Asks the workspace to open the list's menu (it owns every menu); none while there is no listing to act on.
    fn ask_menu(
        &mut self,
        at: gpui::Point<gpui::Pixels>,
        keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.list_focus, cx);
        self.path_field = None;
        self.out.over(cx);
        self.press_selection = None;
        if self.conn == Conn::Ready && !self.loading && self.error.is_none() {
            cx.emit(FilesEvent::Menu { at, keyboard });
        }
        cx.notify();
    }

    /// What a menu opened now is about.
    pub(crate) fn menu_for(&self) -> MenuFor {
        MenuFor {
            dir: self.list.path.clone(),
            names: self.list.targets().into_iter().map(|e| e.name).collect(),
        }
    }

    pub(crate) fn menu_rows(&self, cx: &App) -> Vec<FileRow> {
        crate::files_menu::rows(&Facts {
            selected: self.list.targets().len(),
            folder: self.list.single_target().is_some_and(|e| e.is_dir),
            preview_blocked: self.preview_blocked(cx),
            edit_blocked: self.edit_blocked(cx),
            edit_tab_blocked: self.edit_tab_blocked(),
            compare: self.compares(cx).map(|(what, _)| what),
            own_editor: self.own_editor(),
            only_edits: self.is_root(),
        })
    }

    /// Runs a row of the menu that was opened on `on`. If the folder or the selection is another one by now, nothing
    /// happens and the panel says so.
    pub(crate) fn run_menu(
        &mut self,
        on: &MenuFor,
        act: FileAct,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if *on != self.menu_for() || self.conn != Conn::Ready || self.loading {
            self.notice =
                Some(tr!("The list changed while the menu was open: nothing was done.").into());
            cx.notify();
            return;
        }
        match act {
            FileAct::Open => {
                if let Some(i) = self.list.selected {
                    self.open(i, cx);
                }
            }
            FileAct::Preview => self.preview_selected(cx),
            FileAct::EditTab => self.edit_in_tab(cx),
            FileAct::Edit => self.edit_selected(cx),
            FileAct::Compare => self.compare_selected(cx),
            FileAct::Download => self.download_selected(cx),
            FileAct::DownloadTo => self.download_to(cx),
            FileAct::Rename => self.begin_rename(window, cx),
            FileAct::Permissions => self.begin_chmod(window, cx),
            FileAct::CopyPath => self.copy_path(cx),
            FileAct::TerminalHere => self.open_terminal_here(cx),
            FileAct::NewFolder => self.begin_new_folder(window, cx),
            FileAct::Upload => self.upload_dialog(cx),
            FileAct::Refresh => self.refresh(cx),
            FileAct::Delete => self.begin_delete(cx),
        }
        cx.notify();
    }

    fn preview_blocked(&self, cx: &App) -> Option<String> {
        if self.is_root() {
            return Some(tr!("Files as root opens a file in your editor: press F4").into());
        }
        if !matches!(self.conn, Conn::Ready) || self.fc.read(cx).files().is_none() && !cfg!(test) {
            return Some(tr!("A preview needs SFTP").into());
        }
        if self.list.marked.len() > 1 {
            return Some(tr!("Several items are selected: select just one file to preview").into());
        }
        match self.list.single_target() {
            None => Some(tr!("Select a file to preview").into()),
            Some(e) if e.is_dir => Some(tr!("This is a folder: Enter opens it").into()),
            Some(_) => None,
        }
    }

    /// F3 and the eye: the selected file in a tab, read into memory, no copy on this computer.
    pub(crate) fn preview_selected(&mut self, cx: &mut Context<Self>) {
        self.notice = self.preview_blocked(cx);
        if self.notice.is_none()
            && let Some(e) = self.list.single_target()
            && let Some(full) = join_remote(&self.list.path, &e.name)
        {
            cx.emit(FilesEvent::Preview(full));
        }
        cx.notify();
    }

    /// Why the selected entry can't be edited in a tab, or `None`. One that is too big opens read-only.
    fn edit_tab_blocked(&self) -> Option<String> {
        // Its connection belongs to the panel alone (SFTP-101).
        if self.is_root() {
            return Some(tr!("Files as root opens a file in your editor: press F4").into());
        }
        if let Some(why) = crate::file_conn::edit_blocked(&self.conn) {
            return Some(why);
        }
        if self.list.marked.len() > 1 {
            return Some(tr!("Several items are selected: select just one file to edit").into());
        }
        match self.list.single_target() {
            None => Some(tr!("Select a file to edit").into()),
            Some(e) if e.is_dir => Some(tr!("Folders can't be edited: select a file").into()),
            Some(_) => None,
        }
    }

    /// F4 opens the user's own editor. Files as root has no other.
    fn own_editor(&self) -> bool {
        self.is_root() || crate::edit_copy::own_editor()
    }

    /// F4 and the Edit button: where Settings says.
    fn edit_file(&mut self, cx: &mut Context<Self>) {
        match self.own_editor() {
            true => self.edit_selected(cx),
            false => self.edit_in_tab(cx),
        }
    }

    /// "Edit in a tab" (EDIT-001): the selected file in the built-in editor.
    pub(crate) fn edit_in_tab(&mut self, cx: &mut Context<Self>) {
        self.notice = self.edit_tab_blocked();
        if self.notice.is_none()
            && let Some(e) = self.list.single_target()
            && let Some(full) = join_remote(&self.list.path, &e.name)
        {
            cx.emit(FilesEvent::EditTab(full));
        }
        cx.notify();
    }

    /// What "Compare" does with the selection, and with which paths; or why it does nothing.
    fn compares(&self, cx: &App) -> Result<(Compare, Vec<String>), String> {
        if self.is_root() {
            return Err(tr!("Files as root can't compare files.").into());
        }
        if self.conn != Conn::Ready {
            return Err(tr!("Files aren't connected.").into());
        }
        let picked = self.list.targets();
        let paths: Vec<String> = (picked.iter())
            .filter(|e| !e.is_dir)
            .filter_map(|e| join_remote(&self.list.path, &e.name))
            .collect();
        if paths.len() != picked.len() || !(1..=2).contains(&paths.len()) {
            return Err(tr!("Select one or two files to compare").into());
        }
        let what = match chosen(cx) {
            _ if paths.len() == 2 => Compare::Both,
            Some((fc, path)) if fc == self.fc && path == paths[0] => Compare::WithLocal,
            Some((_, path)) => {
                Compare::With(display_name(crate::editor_view::name_of(&path, false)).into_owned())
            }
            None => Compare::Choose,
        };
        Ok((what, paths))
    }

    /// The menu's "Compare" row (EDIT-002).
    fn compare_selected(&mut self, cx: &mut Context<Self>) {
        use crate::editor_view::Place;
        let (what, mut paths) = match self.compares(cx) {
            Ok(c) => c,
            Err(why) => {
                self.notice = Some(why);
                return;
            }
        };
        self.notice = None;
        let here = Place::Remote(self.fc.clone());
        let Some(path) = paths.pop() else { return };
        match what {
            Compare::Both => {
                let Some(first) = paths.pop() else { return };
                cx.emit(FilesEvent::Compare([(here.clone(), first), (here, path)]));
            }
            Compare::Choose => {
                self.notice = Some(tr!(
                    "Chosen: \u{201c}{name}\u{201d}. Now pick Compare in the menu of the other file, in any tab, or here once more for a file of this computer.",
                    name = display_name(crate::editor_view::name_of(&path, false))
                ));
                cx.set_global(ToCompare(Some((self.fc.downgrade(), path))));
            }
            Compare::With(_) => {
                if let Some((fc, first)) = chosen(cx) {
                    cx.set_global(ToCompare(None));
                    let first = (Place::Remote(fc), first);
                    cx.emit(FilesEvent::Compare([first, (here, path)]));
                }
            }
            Compare::WithLocal => {
                let rx = crate::system_dialog::open_paths(
                    PathPromptOptions {
                        files: true,
                        directories: false,
                        multiple: false,
                        prompt: Some(tr!(ctx = "file dialog", "Compare").into()),
                    },
                    cx,
                );
                cx.spawn(async move |this, cx| {
                    let Ok(Ok(Some(mut picked))) = rx.await else {
                        return;
                    };
                    let Some(file) = picked.pop() else { return };
                    let _ = this.update(cx, |_, cx| {
                        cx.set_global(ToCompare(None));
                        let local = (Place::Local, file.display().to_string());
                        cx.emit(FilesEvent::Compare([local, (here, path)]));
                    });
                })
                .detach();
            }
        }
    }

    /// Why the selected entry can't be edited now (the Edit button's tooltip, F4's notice), or `None`.
    fn edit_blocked(&self, cx: &App) -> Option<String> {
        if let Some(why) = crate::file_conn::edit_blocked(&self.conn) {
            return Some(why);
        }
        if self.list.marked.len() > 1 {
            return Some(tr!("Several items are selected: select just one file to edit").into());
        }
        let Some(e) = self.list.single_target() else {
            return Some(tr!("Select a file to edit").into());
        };
        if e.is_dir {
            return Some(tr!("Folders can't be edited: select a file").into());
        }
        // A link is resolved by the copy, as Download does (a link to a folder is refused then).
        if !e.is_symlink && e.size > MAX_EDIT_BYTES {
            return Some(crate::file_conn::too_large_to_edit());
        }
        let fc = self.fc.read(cx);
        let path = join_remote(&self.list.path, &e.name)?;
        if fc.edits.by_remote(&path, None).is_some() {
            return None; // opens the same copy again
        }
        crate::edit_copy::too_many(fc.edits.items.len())
    }

    /// "Edit in local editor", and F4 when Settings says so: copies the selected file into a private folder and opens it
    /// in a text editor; saving it there offers the upload. Nothing opens for a folder.
    pub(crate) fn edit_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(why) = self.edit_blocked(cx) {
            self.notice = Some(why);
            cx.notify();
            return;
        }
        let Some(e) = self.list.single_target().cloned() else {
            return;
        };
        let Some(full) = join_remote(&self.list.path, &e.name) else {
            return;
        };
        let size = if e.is_symlink { 0 } else { e.size };
        self.edit_path(full, e.name, size, cx);
    }

    fn edit_path(&mut self, full: String, name: String, size: u64, cx: &mut Context<Self>) {
        let r = self
            .fc
            .update(cx, |c, cx| c.edit_open(full, name.clone(), size, cx));
        self.notice = match r {
            Err(why) => Some(why),
            Ok(()) if self.is_root() => Some(tr!(
                "A copy of \u{201c}{name}\u{201d} is on this computer until Files as root ends.",
                name = display_name(&name)
            )),
            // S4: before it opens, one line about the copy that stays on this computer.
            Ok(()) if crate::edit_copy::looks_secret(&name) => Some(tr!(
                "An unencrypted copy of \u{201c}{name}\u{201d} stays on this computer until you stop tracking it.",
                name = display_name(&name)
            )),
            Ok(()) => None,
        };
        cx.notify();
    }

    fn list_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let page = 10;
        let cur = self.list.selected;
        // Only while a delete card is open (then the selection it was opened for must not change under it, M2).
        let before = self
            .confirm_delete
            .is_some()
            .then(|| (self.list.selected, self.list.marked.clone()));
        match combo(&ev.keystroke).as_str() {
            k if k == keys::PARENT => self.go_up(cx),
            // Enter on a selection of several downloads them, but only while the cursor is on one of them; otherwise
            // it opens the cursor's row as always (M4).
            k if (k == keys::OPEN || k == "enter")
                && self.list.marked.len() > 1
                && self.list.cursor_marked() =>
            {
                self.download_selected(cx)
            }
            k if k == keys::OPEN || k == "enter" => {
                if let Some(i) = cur {
                    self.open(i, cx);
                }
            }
            "shift-enter" => self.download_to(cx),
            k if k == keys::SELECT_ALL => self.list.select_all_entries(),
            // Space (and Ctrl+Space, as in Explorer) adds the cursor's entry to the selection or takes it out.
            "space" | "ctrl-space" => match cur {
                Some(i) => self.list.toggle_row(i),
                None => self.list.select(0),
            },
            "shift-down" => self.list.extend_range(1),
            "shift-up" => self.list.extend_range(-1),
            k if k == keys::REFRESH || k == "f5" => self.refresh(cx),
            k if k == keys::EDIT_PATH => self.begin_path_edit(window, cx),
            k if k == keys::NEW_FOLDER => self.begin_new_folder(window, cx),
            k if k == keys::TOGGLE_HIDDEN => self.list.toggle_hidden(),
            k if k == keys::PERMISSIONS => self.begin_chmod(window, cx),
            k if k == keys::DELETE => self.begin_delete(cx),
            "f2" => self.begin_rename(window, cx),
            "f3" => self.preview_selected(cx),
            "f4" => self.edit_file(cx),
            "down" => self.list.select(cur.map_or(0, |i| i + 1)),
            "up" => self.list.select(cur.map_or(0, |i| i.saturating_sub(1))),
            "pagedown" => self.list.select(cur.map_or(0, |i| i + page)),
            "pageup" => self.list.select(cur.map_or(0, |i| i.saturating_sub(page))),
            "home" => self.list.select(0),
            "end" => self.list.select(usize::MAX),
            "backspace" => self.go_up(cx),
            // The card's hint says "Tab to choose" while the list has the keyboard, too.
            // The first one only goes there, to the button that is marked or to the safe one.
            "tab" | "shift-tab" if self.nav.id.is_some() => {
                window.focus(&self.nav.focus, cx);
                self.nav.selected.get_or_insert(0);
            }
            // A pending card (delete, chmod, conflict) is answered first with its safe button, even though the
            // keyboard is on the list and not on the card (S8.05); Enter never confirms it. Otherwise Esc clears the
            // selection.
            "escape" => match list_escape(self.nav.id) {
                Some(safe) => self.press(safe, window, cx),
                None if self.confirm_delete.is_some() => self.confirm_delete = None,
                None => self.list.clear_selection(),
            },
            _ => return,
        }
        // A key that moved the cursor or changed the selection drops a delete card about the old one (M2).
        if let Some(before) = before
            && (self.list.selected, &self.list.marked) != (before.0, &before.1)
        {
            self.selection_changed();
        }
        cx.stop_propagation();
        cx.notify();
    }
}

/// The delete button while a folder holds more than the delete cap (one call site: one meaning).
fn too_many_button() -> String {
    tr!(button, "Too many").into()
}

/// Rows the delete card shows before its list scrolls, and their height.
const DELETE_LIST_ROWS: usize = 6;
const DELETE_ROW_H: f32 = 18.0;

/// "3 of 120 selected · 12 MB" (the size of the selected files; folders aren't counted until downloaded).
fn selection_status(picked: usize, total: usize, size: u64) -> String {
    let s = trn!(
        n = picked,
        one = "{n} of {total} selected",
        other = "{n} of {total} selected",
        total = total
    );
    if size > 0 {
        format!("{s} · {}", human_size(size))
    } else {
        s
    }
}

/// The modifier that adds a row to the selection or takes it out: ⌘ on macOS (Ctrl+click is a right click there),
/// Ctrl on Windows and Linux.
fn toggle_modifier(m: &Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        m.platform
    } else {
        m.control
    }
}

/// Whether `n` more top-level transfers fit the engine's queue beside the `busy` ones (M5): a batch is started whole
/// or not at all, never half-queued with the rest failing.
pub(crate) fn batch_fits(n: usize, busy: usize) -> Result<(), String> {
    if n.saturating_add(busy) <= MAX_QUEUED_TRANSFERS {
        return Ok(());
    }
    Err(trn!(
        n = n,
        one = "{n} item is too many to download at once next to the {busy} transfers already queued (at most {max}); nothing was started.",
        other = "{n} items are too many to download at once next to the {busy} transfers already queued (at most {max}); nothing was started. Select their folder instead: a folder is one transfer.",
        busy = busy,
        max = MAX_QUEUED_TRANSFERS
    ))
}

/// A path typed in the path bar: absolute, `~`-relative (the remote home) or relative to the current folder.
fn resolve_typed_path(typed: &str, current: &str, home: &str) -> Option<String> {
    if typed.is_empty() || typed.contains('\0') {
        return None;
    }
    Some(if typed.starts_with('/') {
        typed.to_string()
    } else if typed == "~" {
        home.to_string()
    } else if let Some(rest) = typed.strip_prefix("~/") {
        format!("{}/{rest}", home.trim_end_matches('/'))
    } else {
        format!("{}/{typed}", current.trim_end_matches('/'))
    })
}

/// Text of a conflict card: what is where, so the user sees exactly what would be replaced.
pub(crate) struct ConflictLines {
    pub(crate) headline: String,
    pub(crate) existing: String,
    pub(crate) incoming: String,
    /// What overwriting risks here.
    pub(crate) risk: Option<&'static str>,
}

pub(crate) fn conflict_lines(card: &ConflictCard, host: &str, now: u64) -> ConflictLines {
    let risk = card.two_steps.then(|| {
        tr!(
            safety,
            "Overwrite takes two steps on this server: the old file is renamed, then the new one takes its place. If the connection ends between them, there is no file at this path."
        )
    });
    let side = |label: &str, (size, mtime): (u64, Option<u32>)| {
        let when = if mtime.is_some() {
            modified_label(mtime, now)
        } else {
            tr!("date unknown").into()
        };
        tr!(
            "{label}: {size} · {when}",
            label = label,
            size = human_size(size),
            when = when
        )
    };
    // Remote names are data: control and bidi characters are shown, never interpreted (display_name).
    let name = display_name(&card.name);
    if let Some(from) = &card.from {
        // Between two servers both are named (SFTP-112).
        ConflictLines {
            headline: tr!(
                safety,
                "“{name}” from {from} already exists on {host}",
                name = name,
                from = from,
                host = host
            ),
            existing: side(
                &tr!(ctx = "conflict card", "On {host}", host = host),
                card.remote,
            ),
            incoming: side(&tr!("Copying from {host}", host = from), card.local),
            risk,
        }
    } else if card.upload {
        ConflictLines {
            headline: tr!(
                safety,
                "“{name}” already exists on {host}",
                name = name,
                host = host
            ),
            existing: side(
                &tr!(ctx = "conflict card", "On {host}", host = host),
                card.remote,
            ),
            incoming: side(tr!("Uploading from this computer"), card.local),
            risk,
        }
    } else {
        // S8.05: a download names the host it comes from, not only "your computer".
        ConflictLines {
            headline: tr!(
                safety,
                "“{name}” from {host} already exists on your computer",
                name = name,
                host = host
            ),
            existing: side(tr!("On this computer"), card.local),
            incoming: side(&tr!("Downloading from {host}", host = host), card.remote),
            risk,
        }
    }
}

/// The conflict card's destination line: the full path when it fits in `cols`, otherwise its folder part shortened
/// in the middle so the file name stays whole (S8.05: the user must see where the file goes). The full path is in
/// the line's tooltip.
pub(crate) fn conflict_target_line(card: &ConflictCard, cols: usize) -> String {
    path_ellipsis(&display_name(&card.target), cols)
}

/// Columns of 11 px mono text on the dock's conflict card at dock width `w` (card margins and padding: 28 px).
fn card_path_cols(w: f32) -> usize {
    ((w - 28.0) / (MONO_CHAR_PX * 11.0 / 12.0)).max(16.0) as usize
}

// ---------- Shared chrome (mirrors workspace.rs: plate, band, env colour; one definition each per DES-004) ----------

/// Environment colour and whether the band is solid (PROD, production-like labels), dashed (staging) or dotted
/// (lab, custom labels, other): the workspace's one rule, so the Files header and the strip always agree.
fn env_style(env: &str) -> (u32, f32, f32) {
    use crate::workspace::Pattern;
    match crate::workspace::env_style(Some(env)) {
        Some((col, Pattern::Solid)) => (col, 0.0, 0.0),
        Some((col, Pattern::Hatched)) => (col, 6.0, 3.0),
        Some((col, Pattern::Dotted)) => (col, 3.0, 3.0),
        None => (color::TEXT_TERTIARY, 3.0, 3.0),
    }
}

fn env_label(env: &str) -> String {
    crate::workspace::env_label(env)
}

/// Why Files doesn't follow a terminal that is in a container.
fn files_are_the_hosts() -> &'static str {
    tr!("The terminal is in a container; these are the files of its host.")
}

/// The 3 px vertical environment band on the binding header's left edge (DES-004 §4.2).
fn band(env: &str) -> gpui::Div {
    let (col, on, off) = env_style(env);
    let base = div()
        .w(px(size::BAND))
        .h_full()
        .flex_none()
        .overflow_hidden();
    if on == 0.0 {
        return base.bg(c(col));
    }
    let mut d = base.flex().flex_col().gap(px(off));
    for _ in 0..8 {
        d = d.child(div().w_full().h(px(on)).flex_none().bg(c(col)));
    }
    d
}

/// A longer text gets lines of [`TIP_WIDE`], or it would run out of the window (seen on rc.10).
const TIP_ONE_LINE: usize = 90;
const TIP_WIDE: f32 = 420.0;

/// Tooltip: one line of text (a long one wraps) plus optional keycaps, on the raised plane.
pub(crate) struct Tip {
    text: SharedString,
    keys: &'static [&'static str],
}

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.0))
            .py(px(4.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .rounded(px(size::R_SM))
            .bg(c(color::RAISED))
            .border_1()
            .border_color(c(color::BORDER))
            .font_family(theme::UI_FONT)
            .text_size(px(size::UI_SECONDARY))
            .text_color(c(color::TEXT))
            .child(
                div()
                    // A tooltip is laid out as narrow as it can be, so a maximum alone would not wrap it.
                    .when(self.text.chars().count() > TIP_ONE_LINE, |d| {
                        d.w(px(TIP_WIDE)).whitespace_normal()
                    })
                    .debug_selector(|| "tip-text".into())
                    .child(self.text.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap(px(2.0))
                    .children(self.keys.iter().map(|k| keycap(k))),
            )
    }
}

pub(crate) fn tip(
    text: impl Into<SharedString>,
    keys: &'static [&'static str],
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    move |_, cx| {
        let text = text.clone();
        cx.new(|_| Tip { text, keys }).into()
    }
}

fn tool_button(
    id: &'static str,
    icon_name: &'static str,
    enabled: bool,
    on: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .size(px(24.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(size::R_SM))
        .when(on, |d| d.bg(c(color::HOVER)))
        .when(enabled, |d| {
            d.cursor_pointer().hover(|s| s.bg(c(color::HOVER)))
        })
        .when(!enabled, |d| d.opacity(0.4))
        .child(icon(
            icon_name,
            16.0,
            if on {
                color::TEXT
            } else {
                color::TEXT_SECONDARY
            },
        ))
}

fn text_button(id: &'static str, label: &'static str, primary: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(24.0))
        .px(px(10.0))
        .flex_none()
        .flex()
        .items_center()
        .rounded(px(size::R_SM))
        .cursor_pointer()
        .text_size(px(size::UI_SECONDARY))
        .when(primary, |d| {
            d.bg(c(color::ACCENT))
                .text_color(c(color::ON_FILL))
                .font_weight(FontWeight::SEMIBOLD)
        })
        .when(!primary, |d| {
            d.border_1()
                .border_color(c(color::BORDER))
                .text_color(c(color::TEXT))
                .hover(|s| s.bg(c(color::HOVER)))
        })
        .child(label)
}

// ---------- Rendering ----------

impl FilesPanel {
    fn binding_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let ready = self.conn == Conn::Ready;
        div()
            .id("files-binding")
            .h(px(HEADER_H))
            .flex_none()
            .flex()
            .items_center()
            .bg(c(color::SURFACE))
            .border_b_1()
            .border_color(c(color::SEPARATOR))
            .tooltip(tip(
                tr!("Bound to this tab's SSH connection. It follows only folder reports that name this host exactly; a nested host with the same name can't be told apart"),
                &[],
            ))
            .when_some(self.environment.as_deref(), |d, env| d.child(band(env)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(icon("server", 16.0, color::TEXT_SECONDARY))
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .font_family(theme::MONO_FONT)
                            .text_size(px(size::UI_TEXT))
                            .text_color(c(color::TEXT))
                            .child(self.label.clone()),
                    )
                    .when(self.container.is_some(), |d| {
                        d.child(
                            div()
                                .debug_selector(|| "files-not-container".into())
                                .flex_none()
                                .text_size(px(size::CAPTION))
                                .text_color(c(color::TEXT_SECONDARY))
                                .child(tr!(
                                    ctx = "Files panel of a tab that is in a container, after the host's name",
                                    "the host, not the container"
                                )),
                        )
                    })
                    .when_some(self.environment.as_deref(), |d, env| {
                        d.child(plate(env_label(env), env_style(env).0, true))
                    })
                    .child(div().flex_1())
                    .child(plate("SFTP".into(), color::TEXT_TERTIARY, false))
                    .child(
                        // FTP_COMMANDER_R1 Q4: the Commander opens from the dock of the tab it is bound to.
                        tool_button("files-commander", "columns", ready, false)
                            .tooltip(tip(
                                tr!("Open in Commander: this computer and this host side by side, on this connection"),
                                &[],
                            ))
                            .when(ready, |d| {
                                d.on_click(cx.listener(|_, _, _, cx| {
                                    cx.emit(FilesEvent::OpenCommander)
                                }))
                            }),
                    ),
            )
    }

    /// Where a download goes now, for tooltips: the chosen folder's full path, or "your Downloads folder".
    fn dest_label(&self, cx: &App) -> String {
        match &self.fc.read(cx).download_dir {
            Some(d) => d.display().to_string(),
            None if crate::downloads::ask() => tr!("the folder you choose each time").into(),
            None if !crate::downloads::folder().is_empty() => crate::downloads::folder(),
            None => tr!("your Downloads folder").into(),
        }
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let ready = self.conn == Conn::Ready;
        let checksum = self.fc.read(cx).checksum;
        let can_up = ready && !self.list.path.is_empty() && self.list.path != "/";
        let selected = self.list.targets().len();
        let can_download = ready && selected > 0;
        let can_delete = ready && selected > 0 && !self.loading;
        let dest = self.dest_label(cx);
        div()
            // A narrow dock puts what doesn't fit on a second row; it never cuts a button off (BUG-232).
            .min_h(px(BAR_H))
            .py(px(1.0))
            // In a dock too short for two rows this gives way before the list does, down to its first row. Transfers and
            // files do so before it.
            .flex_shrink(if self.has_transfers(cx) { 1.0 } else { 1000.0 })
            .px(px(6.0))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(2.0))
            // Rows that don't fit such a dock are a turn of the wheel away.
            .id("files-toolbar")
            .debug_selector(|| "files-toolbar".into())
            .overflow_y_scroll()
            .border_b_1()
            .border_color(c(color::SEPARATOR))
            .child(
                tool_button("files-up", "arrow-up", can_up, false)
                    .tooltip(tip(tr!("Up one folder"), keys::PARENT_CAPS))
                    .when(can_up, |d| {
                        d.on_click(cx.listener(|p, _, _, cx| {
                            p.go_up(cx);
                            cx.notify();
                        }))
                    }),
            )
            .child(
                tool_button("files-refresh", "refresh", ready, false)
                    .tooltip(tip(tr!(ctx = "files toolbar", "Refresh"), keys::REFRESH_CAPS))
                    .when(ready, |d| {
                        d.on_click(cx.listener(|p, _, _, cx| {
                            p.refresh(cx);
                            cx.notify();
                        }))
                    }),
            )
            .child(
                div()
                    .w(px(1.0))
                    .h(px(14.0))
                    .mx(px(4.0))
                    .bg(c(color::SEPARATOR)),
            )
            .child(
                tool_button("files-mkdir", "folder-plus", ready, false)
                    .tooltip(tip(tr!(ctx = "files toolbar", "New folder"), keys::NEW_FOLDER_CAPS))
                    .when(ready, |d| {
                        d.on_click(cx.listener(|p, _, window, cx| p.begin_new_folder(window, cx)))
                    }),
            )
            .child(
                tool_button("files-upload", "upload", ready, false)
                    .tooltip(tip(tr!("Upload files… (or drop them on the list)"), &[]))
                    .when(ready, |d| {
                        d.on_click(cx.listener(|p, _, window, cx| {
                            // A transfer started here may ask a question: the keyboard comes to this panel, like a
                            // row click, so the question can take it (S8.05).
                            window.focus(&p.list_focus, cx);
                            p.upload_dialog(cx)
                        }))
                    }),
            )
            .child(
                tool_button("files-download", "download", can_download, false)
                    .tooltip(tip(
                        tr!(
                            "Download the selection (folders with everything in them) to {dest}",
                            dest = dest
                        ),
                        &["↵"],
                    ))
                    .when(can_download, |d| {
                        d.on_click(cx.listener(|p, _, window, cx| {
                            window.focus(&p.list_focus, cx);
                            p.download_selected(cx);
                            cx.notify();
                        }))
                    }),
            )
            .child(
                tool_button("files-delete", "trash", can_delete, false)
                    .tooltip(tip(
                        tr!(ctx = "files toolbar", "Delete the selection…"),
                        keys::DELETE_CAPS,
                    ))
                    .when(can_delete, |d| {
                        d.on_click(cx.listener(|p, _, window, cx| {
                            window.focus(&p.list_focus, cx);
                            p.begin_delete(cx);
                            cx.notify();
                        }))
                    }),
            )
            .child({
                let blocked = self.preview_blocked(cx);
                let ok = blocked.is_none();
                tool_button("files-preview", "eye", ok, false)
                    .tooltip(tip(
                        blocked.unwrap_or_else(|| {
                            tr!("Preview: opens the file in a tab, nothing is saved on this computer").into()
                        }),
                        &["F3"],
                    ))
                    .when(ok, |d| {
                        d.on_click(cx.listener(|p, _, window, cx| {
                            window.focus(&p.list_focus, cx);
                            p.preview_selected(cx);
                        }))
                    })
            })
            .child({
                let own = self.own_editor();
                let blocked = if own { self.edit_blocked(cx) } else { self.edit_tab_blocked() };
                let edit_ok = blocked.is_none();
                let icon = if own { "file" } else { "pencil" };
                tool_button("files-edit", icon, edit_ok, false)
                    .tooltip(tip(
                        match blocked {
                            Some(why) if own => tr!("Edit in local editor: {why}", why = why),
                            Some(why) => tr!("Edit in a tab: {why}", why = why),
                            None if own => tr!("Edit in local editor: saving there offers to upload it back").into(),
                            None => tr!("Edit in a tab").into(),
                        },
                        &["F4"],
                    ))
                    .when(edit_ok, |d| {
                        d.on_click(cx.listener(|p, _, window, cx| {
                            window.focus(&p.list_focus, cx);
                            p.edit_file(cx);
                        }))
                    })
            })
            .child(
                div()
                    .w(px(1.0))
                    .h(px(14.0))
                    .mx(px(4.0))
                    .bg(c(color::SEPARATOR)),
            )
            .child(
                tool_button("files-term-here", "split-right", ready, false)
                    .tooltip(tip(
                        tr!("Open a terminal here (new pane on this host, in the selected or current folder)"),
                        &[],
                    ))
                    .when(ready, |d| {
                        d.on_click(cx.listener(|p, _, _, cx| p.open_terminal_here(cx)))
                    }),
            )
            .child(
                tool_button("files-follow", "link", self.container.is_none(), self.follow)
                    .tooltip(tip(
                        if self.container.is_some() {
                            files_are_the_hosts()
                        } else if self.follow && self.probe_unknown {
                            tr!("Following the terminal folder, but this server doesn't say which folder the terminal is in. Click to stop")
                        } else if self.follow {
                            tr!("Following the terminal folder (click to stop)")
                        } else {
                            tr!("Follow terminal folder (only on this host)")
                        },
                        &[],
                    ))
                    .on_click(cx.listener(|p, _, _, cx| {
                        p.toggle_follow(cx);
                        cx.notify();
                    })),
            )
            .child({
                // Without OSC 7 the button asks the server, so it works before any folder is known.
                let here = ready
                    && self.container.is_none()
                    && match term_folder(self.term_cwd.as_ref(), &self.bound_hosts) {
                        TermFolder::Here(_) => true,
                        TermFolder::Unknown => !self.osc7_seen,
                        TermFolder::Elsewhere(_) => false,
                    };
                tool_button("files-goto-term", "terminal", here, false)
                    .tooltip(tip(
                        match term_folder(self.term_cwd.as_ref(), &self.bound_hosts) {
                            _ if self.container.is_some() => files_are_the_hosts().to_string(),
                            TermFolder::Here(p) => tr!("Go to terminal folder: {p}", p = p),
                            TermFolder::Elsewhere(_) => {
                                tr!("The terminal is on a different host").to_string()
                            }
                            TermFolder::Unknown if self.probe_unknown => {
                                tr!("Go to terminal folder (this server doesn't say which folder the terminal is in)")
                                    .to_string()
                            }
                            TermFolder::Unknown => tr!("Go to terminal folder").to_string(),
                        },
                        &[],
                    ))
                    .when(here, |d| {
                        d.on_click(cx.listener(|p, _, _, cx| {
                            p.go_to_terminal_click(cx);
                            cx.notify();
                        }))
                    })
            })
            .child({
                let blocked = self.root_blocked(cx);
                tool_button("files-root", "lock", blocked.is_none(), self.root_card)
                    .debug_selector(|| "files-root".into())
                    .tooltip(tip(
                        blocked.clone().unwrap_or_else(|| {
                            tr!("Files as root (sudo)\u{2026}: open and save files your account may not change").into()
                        }),
                        &[],
                    ))
                    .when(blocked.is_none(), |d| {
                        d.on_click(cx.listener(|p, _, window, cx| {
                            window.focus(&p.list_focus, cx);
                            p.ask_root(cx);
                        }))
                    })
            })
            .child(div().flex_1())
            .child(
                tool_button("files-checksum", "check", true, checksum)
                    .tooltip(tip(
                        if checksum {
                            tr!("Transfers are verified with SHA-256 (click for size + date only)")
                        } else {
                            tr!("Also verify transfers with SHA-256 (needs a shell on the server)")
                        },
                        &[],
                    ))
                    .on_click(cx.listener(|p, _, _, cx| {
                        p.toggle_checksum(cx);
                        cx.notify();
                    })),
            )
            .child(
                tool_button(
                    "files-hidden",
                    if self.list.show_hidden { "eye" } else { "eye-off" },
                    true,
                    self.list.show_hidden,
                )
                .debug_selector(|| "files-hidden".into())
                .tooltip(tip(
                    if self.list.show_hidden {
                        tr!(ctx = "toolbar", "Hide hidden files")
                    } else {
                        tr!(ctx = "toolbar", "Show hidden files")
                    },
                    keys::TOGGLE_HIDDEN_CAPS,
                ))
                .on_click(cx.listener(|p, _, _, cx| {
                    p.list.toggle_hidden();
                    cx.notify();
                })),
            )
    }

    fn path_row(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let inner = (self.width.get() - 16.0).max(80.0);
        let row = div()
            .id("files-path")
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
        let row = if let Some(field) = &self.path_field {
            let focused = field.focus.is_focused(window);
            row.child(
                div()
                    .id("files-path-field")
                    .on_key_down(cx.listener(Self::path_key))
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
                        color::SEPARATOR_STRONG
                    }))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_color(c(color::TEXT))
                    .child(field.input.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .pl(px(4.0))
                    .flex()
                    .gap(px(2.0))
                    .child(keycap("↵"))
                    .child(keycap("esc")),
            )
        } else if self.list.path.is_empty() {
            row.child(div().text_color(c(color::TEXT_TERTIARY)).child("—"))
        } else {
            let all = crumbs(&self.list.path);
            let (start, collapsed) = fit_crumbs(&all, inner - 24.0);
            let last = all.len() - 1;
            let mut row = row
                .cursor_text()
                .tooltip(tip(tr!("Edit path"), keys::EDIT_PATH_CAPS))
                .on_click(cx.listener(|p, _, window, cx| p.begin_path_edit(window, cx)));
            let mut shown: Vec<usize> = vec![0];
            shown.extend(start..all.len());
            for (n, &i) in shown.iter().enumerate() {
                if n == 1 && collapsed {
                    row = row.child(
                        div()
                            .id("crumb-more")
                            .px(px(4.0))
                            .rounded(px(size::R_SM))
                            .cursor_pointer()
                            .text_color(c(color::TEXT_TERTIARY))
                            .hover(|s| s.bg(c(color::HOVER)))
                            .on_click(cx.listener(|p, _, window, cx| {
                                cx.stop_propagation();
                                p.begin_path_edit(window, cx);
                            }))
                            .child("…"),
                    );
                }
                if i > 0 {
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
                        .id(("crumb", i))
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
                        .on_click(cx.listener(move |p, _, _, cx| {
                            cx.stop_propagation();
                            p.navigate(target.clone(), Pending::Browse, cx);
                            cx.notify();
                        }))
                        .child(label),
                );
            }
            row
        };
        // Loading: a thin static line along the bottom edge (no animation, so nothing redraws while waiting).
        row.when(
            self.loading || matches!(self.conn, Conn::Starting | Conn::Waiting),
            |d| {
                d.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom(px(-1.0))
                        .h(px(2.0))
                        .bg(c(color::ACCENT).opacity(0.7)),
                )
            },
        )
    }

    fn notice_row(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let text = self.notice.clone()?;
        Some(
            div()
                .flex_none()
                .px(px(8.0))
                .py(px(5.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .bg(c(color::RAISED))
                .border_b_1()
                .border_color(c(color::SEPARATOR))
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT_SECONDARY))
                .child(icon("status-error", 14.0, color::WARN))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(crate::select_text::select_text("notice", 0, text)),
                )
                .child(
                    div()
                        .id("notice-close")
                        .size(px(20.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(size::R_SM))
                        .cursor_pointer()
                        .hover(|s| s.bg(c(color::HOVER)))
                        .on_click(cx.listener(|p, _, _, cx| {
                            p.notice = None;
                            cx.notify();
                        }))
                        .child(icon("close", 12.0, color::TEXT_TERTIARY)),
                ),
        )
    }

    /// After a drag was released outside the window and nothing was saved: why, and "Download to…" for exactly the
    /// dragged entries (M1). Dismissable; never takes the keyboard.
    fn drag_notice_row(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let n = self.drag_notice.as_ref()?;
        Some(
            div()
                .id("files-drag-notice")
                .debug_selector(|| "files-drag-notice".into())
                .flex_none()
                .px(px(8.0))
                .py(px(5.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .bg(c(color::RAISED))
                .border_b_1()
                .border_color(c(color::SEPARATOR))
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT_SECONDARY))
                .child(icon("download", 14.0, color::TEXT_SECONDARY))
                .child(div().flex_1().min_w_0().child(n.text.clone()))
                .when(n.snapshot.is_some(), |d| {
                    d.child(
                        text_button(
                            "files-drag-download",
                            tr!(ctx = "drag out notice", "Download to…"),
                            true,
                        )
                        .debug_selector(|| "files-drag-download".into())
                        .on_click(cx.listener(|p, _, _, cx| p.drag_notice_download(cx))),
                    )
                })
                .child(
                    div()
                        .id("drag-notice-close")
                        .size(px(20.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(size::R_SM))
                        .cursor_pointer()
                        .hover(|s| s.bg(c(color::HOVER)))
                        .on_click(cx.listener(|p, _, _, cx| {
                            p.drag_notice = None;
                            cx.notify();
                        }))
                        .child(icon("close", 12.0, color::TEXT_TERTIARY)),
                ),
        )
    }

    /// Shown while the terminal's shell reports another host (nested ssh …): the panel stays bound and never follows.
    fn hop_row(&self) -> Option<impl IntoElement> {
        let TermFolder::Elsewhere(host) = term_folder(self.term_cwd.as_ref(), &self.bound_hosts)
        else {
            return None;
        };
        let host = if host.is_empty() {
            tr!("an unnamed host").to_string()
        } else {
            host.to_string()
        };
        Some(
            div()
                .flex_none()
                .px(px(8.0))
                .py(px(4.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .bg(c(color::RAISED))
                .border_b_1()
                .border_color(c(color::SEPARATOR))
                .text_size(px(11.0))
                .text_color(c(color::TEXT_SECONDARY))
                .child(icon("info", 14.0, color::WARN))
                .child(div().flex_1().min_w_0().child(tr!(
                    "The terminal is on a different host ({host}); Files stays on {bound}",
                    host = host,
                    bound = self.label
                ))),
        )
    }

    /// A one-line field row (rename, permissions) in the style of the new-folder row.
    fn field_row(id: &'static str, field: &Field, focused: bool) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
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
                color::SEPARATOR_STRONG
            }))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_size(px(size::UI_SECONDARY))
            .text_color(c(color::TEXT))
            .child(field.input.clone())
    }

    fn rename_row(&self, window: &Window, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (_, field) = self.rename.as_ref()?;
        let focused = field.focus.is_focused(window);
        Some(
            div()
                .h(px(BAR_H))
                .flex_none()
                .mx_1()
                .px(px(8.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .border_b_1()
                .border_color(c(color::SEPARATOR))
                .child(icon("file", 16.0, color::TEXT_SECONDARY))
                .child(
                    Self::field_row("files-rename", field, focused)
                        .on_key_down(cx.listener(Self::rename_key)),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .gap(px(2.0))
                        .child(keycap("↵"))
                        .child(keycap("esc")),
                ),
        )
    }

    /// One card button: the selected one has a focus ring; a destructive one armed on PROD says what the second press
    /// will do (B3, M7: everything here works from the keyboard too).
    fn card_button(
        &self,
        index: usize,
        action: CardAction,
        label: String,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let selected = self.nav.selected == Some(index);
        let armed = self.nav.armed == Some(action);
        let danger = action.destructive();
        let label = match (armed, self.is_prod()) {
            (true, true) => tr!(button, "Press again: {label} on PROD", label = label),
            (true, false) => tr!(button, "Press again: {label}", label = label),
            (false, _) => label,
        };
        div()
            .id(("card-button", index))
            .debug_selector(move || format!("card-button-{index}"))
            .h(px(24.0))
            .px(px(10.0))
            .flex_none()
            .flex()
            .items_center()
            .rounded(px(size::R_SM))
            .text_size(px(size::UI_SECONDARY))
            .border_1()
            .border_color(c(if danger {
                color::ERROR
            } else {
                color::SEPARATOR_STRONG
            }))
            .text_color(c(if danger { color::ERROR } else { color::TEXT }))
            .when(armed, |d| {
                d.bg(c(color::ERROR))
                    .text_color(c(color::ON_FILL))
                    .font_weight(FontWeight::SEMIBOLD)
            })
            .when(selected, |d| {
                // The card has the keyboard for its buttons: the chosen one says where it is.
                let card = self.nav.focus.clone();
                let place = canvas(
                    move |b, window, _| crate::reveal::field(&card, b, window),
                    |_, _, _, _| {},
                );
                d.border_2()
                    .border_color(c(color::ACCENT))
                    .relative()
                    .child(place.absolute().inset_0())
            })
            .when(!enabled, |d| d.opacity(0.4))
            .when(enabled, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(c(color::HOVER)))
                    .on_click(cx.listener(move |p, _, window, cx| {
                        p.nav.selected = Some(index);
                        p.press(action, window, cx);
                        cx.notify();
                    }))
            })
            .child(label)
    }

    /// The frame shared by confirmation cards: focusable, keyboard-driven, PROD plate when bound to PROD.
    fn card_frame(
        &self,
        id: &'static str,
        border: u32,
        owns: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .when(owns, |d| {
                d.track_focus(&self.nav.focus)
                    .key_context(crate::keybinds::CARD_KEYS)
                    .on_key_down(cx.listener(Self::card_key))
            })
            .flex_none()
            .mx_1()
            .px(px(8.0))
            .py(px(6.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .bg(c(color::RAISED))
            .border_1()
            .border_color(c(border).opacity(0.6))
            .rounded(px(size::R_SM))
            .text_size(px(size::UI_SECONDARY))
            .text_color(c(color::TEXT))
    }

    fn card_header(&self, icon_name: &'static str, col: u32, text: String) -> gpui::Div {
        div()
            .flex()
            .gap(px(6.0))
            .items_center()
            .child(icon(icon_name, 14.0, col))
            .when(self.is_prod(), |d| {
                d.child(plate("PROD".into(), color::PROD, true))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(crate::select_text::select_text("card", 0, text)),
            )
    }

    fn card_hint(&self) -> gpui::Div {
        div()
            .text_size(px(11.0))
            .text_color(c(color::TEXT_TERTIARY))
            .child(card_hint_text(self.is_prod(), self.nav.keys_here))
    }

    fn delete_row(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let d = self.confirm_delete.as_ref()?;
        if d.items.len() > 1 {
            return Some(self.delete_many_row(d, cx).into_any_element());
        }
        let only = d.items.first()?;
        let full = join_remote(&d.dir, &only.name).unwrap_or_else(|| only.name.clone());
        let (question, button, ready): (String, String, bool) = match (only.is_dir, d.count) {
            (false, _) => (
                tr!(
                    safety,
                    "Delete the file {full} on {host}? This can't be undone.",
                    full = full,
                    host = self.label
                ),
                tr!(button, ctx = "files card", "Delete").into(),
                true,
            ),
            (true, None) => (
                tr!("Counting what's in {full}…", full = full),
                tr!(button, ctx = "files card", "Delete").into(),
                false,
            ),
            (true, Some((_, true))) => (
                tr!(
                    safety,
                    "{full} holds more than {max} items; delete it from the terminal instead.",
                    full = full,
                    max = myxterm_files::MAX_DELETE_ENTRIES
                ),
                too_many_button(),
                false,
            ),
            (true, Some((n, false))) => (
                trn!(
                    safety,
                    n = n,
                    one = "Delete the folder {full} on {host} and everything inside it ({n} item in all, recursively)? This can't be undone.",
                    other = "Delete the folder {full} on {host} and everything inside it ({n} items in all, recursively)? This can't be undone.",
                    full = full,
                    host = self.label
                ),
                trn!(
                    n = n,
                    one = "Delete, including {n} item",
                    other = "Delete, including {n} items"
                ),
                true,
            ),
        };
        Some(
            self.card_frame(
                "files-delete-card",
                color::ERROR,
                matches!(self.nav.id, Some(CardId::Delete(_))),
                cx,
            )
            .child(self.card_header("status-error", color::ERROR, question))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(self.card_button(
                        0,
                        CardAction::Cancel,
                        tr!(button, ctx = "files card", "Cancel").into(),
                        true,
                        cx,
                    ))
                    .child(self.card_button(1, CardAction::Delete, button, ready, cx)),
            )
            .child(self.card_hint())
            .into_any_element(),
        )
    }

    /// The card for several entries (M6): host and folder, every entry in a scrolling list of fixed height (the
    /// entries a user forgot about are exactly the ones that would be off screen in a summary), what the folders
    /// hold once counted, and on PROD one more line naming the host.
    fn delete_many_row(
        &self,
        d: &DeleteConfirm,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let n = d.items.len();
        let folders = d.folders();
        let question = trn!(
            safety,
            n = n,
            one = "Delete {n} selected item from {dir} on {host}? This can't be undone.",
            other = "Delete these {n} selected items from {dir} on {host}? This can't be undone.",
            dir = d.dir,
            host = self.label
        );
        let (status, button, ready): (Option<String>, String, bool) = match (folders, d.count) {
            (0, _) => (
                None,
                trn!(n = n, one = "Delete {n} item", other = "Delete {n} items"),
                true,
            ),
            (_, None) => (
                Some(tr!("Counting what the folders hold…").into()),
                tr!(button, ctx = "files card", "Delete").into(),
                false,
            ),
            (_, Some((_, true))) => (
                Some(tr!(
                    safety,
                    "The folders hold more than {max} items; delete them from the terminal instead.",
                    max = myxterm_files::MAX_DELETE_ENTRIES
                )),
                too_many_button(),
                false,
            ),
            (_, Some((total, false))) => {
                let inside = total.saturating_sub(n as u64);
                (
                    Some(trn!(
                        safety,
                        n = inside,
                        one =
                            "The folders and everything in them go too: {n} more item inside them.",
                        other = "The folders and everything in them go too: {n} more items inside them."
                    )),
                    trn!(
                        n = total,
                        one = "Delete {n} item in all",
                        other = "Delete {n} items in all"
                    ),
                    true,
                )
            }
        };
        let rows = n.min(DELETE_LIST_ROWS);
        let names: Vec<(String, bool, bool)> = d
            .items
            .iter()
            .map(|e| (display_name(&e.name).into_owned(), e.is_dir, e.is_symlink))
            .collect();
        let list = crate::page_scroll::rows(
            "files-delete-names-bar",
            div().w_full().flex_none().flex().flex_col(),
            uniform_list(
                "files-delete-names",
                names.len(),
                move |range: std::ops::Range<usize>, _, _| {
                    range
                        .map(|i| {
                            let (name, dir, link) = &names[i];
                            div()
                                .h(px(DELETE_ROW_H))
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(icon(
                                    if *dir {
                                        "folder"
                                    } else if *link {
                                        "link"
                                    } else {
                                        "file"
                                    },
                                    12.0,
                                    color::TEXT_SECONDARY,
                                ))
                                .child(
                                    div()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .font_family(theme::MONO_FONT)
                                        .text_size(px(11.0))
                                        .child(name.clone()),
                                )
                                .into_any_element()
                        })
                        .collect()
                },
            )
            .h(px(rows as f32 * DELETE_ROW_H))
            .w_full(),
        );
        self.card_frame(
            "files-delete-card",
            color::ERROR,
            matches!(self.nav.id, Some(CardId::Delete(_))),
            cx,
        )
        .child(self.card_header("status-error", color::ERROR, question))
        .child(
            div()
                .px(px(6.0))
                .py(px(2.0))
                .rounded(px(size::R_SM))
                .bg(c(color::SURFACE))
                .border_1()
                .border_color(c(color::SEPARATOR))
                .child(list),
        )
        .when_some(status, |d, s| {
            d.child(div().text_color(c(color::TEXT_SECONDARY)).child(s))
        })
        .when(self.is_prod(), |d| {
            d.child(
                div()
                    .text_color(c(color::ERROR))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr!(
                        safety,
                        "PROD: every item listed above is deleted on {host}.",
                        host = self.label
                    )),
            )
        })
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(6.0))
                .child(self.card_button(
                    0,
                    CardAction::Cancel,
                    tr!(button, ctx = "files card", "Cancel").into(),
                    true,
                    cx,
                ))
                .child(self.card_button(1, CardAction::Delete, button, ready, cx)),
        )
        .child(self.card_hint())
    }

    fn chmod_confirm_row(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let ch = self.confirm_chmod.as_ref()?;
        let full = join_remote(&self.list.path, &ch.name).unwrap_or_else(|| ch.name.clone());
        let special = ch.new & 0o7000 != 0 && ch.new & 0o7000 != ch.old & 0o7000;
        let mut question = tr!(
            safety,
            "Change permissions of {full} on {host} from {old} ({old_perms}) to {new} ({new_perms})?",
            full = full,
            host = self.label,
            old = format!("{:o}", ch.old),
            old_perms = perms_label(Some(ch.old)),
            new = format!("{:o}", ch.new),
            new_perms = perms_label(Some(ch.new))
        );
        if special {
            question.push(' ');
            question.push_str(tr!(safety, "This sets setuid/setgid/sticky bits."));
        }
        Some(
            self.card_frame(
                "files-chmod-card",
                color::WARN,
                self.nav.id == Some(CardId::Chmod),
                cx,
            )
            .child(self.card_header("lock", color::WARN, question))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(self.card_button(
                        0,
                        CardAction::Cancel,
                        tr!(button, ctx = "files card", "Cancel").into(),
                        true,
                        cx,
                    ))
                    .child(self.card_button(
                        1,
                        CardAction::ChmodApply,
                        tr!(button, "Change to {mode}", mode = format!("{:o}", ch.new)),
                        true,
                        cx,
                    )),
            )
            .child(self.card_hint()),
        )
    }

    fn chmod_row(&self, window: &Window, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let ch = self.chmod.as_ref()?;
        let focused = ch.field.focus.is_focused(window);
        let mut grid = div().flex().flex_col().gap(px(2.0));
        for (row, who) in [
            tr!(ctx = "permissions", "Owner"),
            tr!(ctx = "permissions", "Group"),
            tr!(ctx = "permissions", "Others"),
        ]
        .iter()
        .enumerate()
        {
            let mut line = div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(div().w(px(48.0)).child(*who));
            for (col, what) in [
                tr!(ctx = "permission bit", "read"),
                tr!(ctx = "permission bit", "write"),
                tr!(ctx = "permission bit", "run"),
            ]
            .iter()
            .enumerate()
            {
                let bit = 1u32 << (8 - (row * 3 + col));
                let on = ch.mode & bit != 0;
                line = line.child(
                    div()
                        .id(("chmod-bit", row * 3 + col))
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .cursor_pointer()
                        .on_click(cx.listener(move |p, _, _, cx| {
                            p.toggle_bit(bit, cx);
                            cx.notify();
                        }))
                        .child(
                            div()
                                .size(px(12.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(2.0))
                                .border_1()
                                .border_color(c(if on {
                                    color::ACCENT
                                } else {
                                    color::SEPARATOR_STRONG
                                }))
                                .when(on, |d| {
                                    d.bg(c(color::ACCENT)).child(icon(
                                        "check",
                                        10.0,
                                        color::ON_FILL,
                                    ))
                                }),
                        )
                        .child(*what),
                );
            }
            grid = grid.child(line);
        }
        Some(
            div()
                .flex_none()
                .mx_1()
                .px(px(8.0))
                .py(px(6.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .border_b_1()
                .border_color(c(color::SEPARATOR))
                .text_size(px(11.0))
                .text_color(c(color::TEXT_SECONDARY))
                .child(tr!(
                    "Permissions of {name} ({perms})",
                    name = ch.name,
                    perms = perms_label(Some(ch.mode))
                ))
                .child(grid)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(tr!("Octal"))
                        .child(
                            Self::field_row("files-chmod", &ch.field, focused)
                                .max_w(px(80.0))
                                .font_family(theme::MONO_FONT)
                                .on_key_down(cx.listener(Self::chmod_key)),
                        )
                        .child(
                            text_button("files-chmod-apply", tr!(button, "Apply"), true).on_click(
                                cx.listener(|p, _, window, cx| {
                                    p.apply_chmod(window, cx);
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(
                            text_button(
                                "files-chmod-cancel",
                                tr!(button, ctx = "files card", "Cancel"),
                                false,
                            )
                            .on_click(cx.listener(
                                |p, _, window, cx| {
                                    p.chmod = None;
                                    window.focus(&p.list_focus, cx);
                                    cx.notify();
                                },
                            )),
                        ),
                ),
        )
    }

    fn new_folder_row(&self, window: &Window, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let field = self.new_folder.as_ref()?;
        let focused = field.focus.is_focused(window);
        Some(
            div()
                .h(px(BAR_H))
                .flex_none()
                .mx_1()
                .px(px(8.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .border_b_1()
                .border_color(c(color::SEPARATOR))
                .child(icon("folder-plus", 16.0, color::TEXT_SECONDARY))
                .child(
                    div()
                        .id("files-new-folder")
                        .on_key_down(cx.listener(Self::folder_key))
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
                            color::SEPARATOR_STRONG
                        }))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT))
                        .child(field.input.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .gap(px(2.0))
                        .child(keycap("↵"))
                        .child(keycap("esc")),
                ),
        )
    }

    /// A centred message for the empty / error / disconnected / waiting states.
    fn state_message(
        icon_name: &'static str,
        icon_col: u32,
        title: String,
        lines: Vec<(String, bool)>,
    ) -> gpui::Div {
        let mut d = div()
            .px(px(20.0))
            .pt(px(28.0))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.0))
            .text_size(px(size::UI_SECONDARY))
            .child(icon(icon_name, 24.0, icon_col))
            .child(
                div()
                    .pt(px(2.0))
                    .text_size(px(size::UI_TEXT))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(color::TEXT))
                    .child(title),
            );
        for (line, mono) in lines {
            d = d.child(
                div()
                    .max_w_full()
                    .text_center()
                    .text_color(c(if mono {
                        color::TEXT_TERTIARY
                    } else {
                        color::TEXT_SECONDARY
                    }))
                    .when(mono, |d| {
                        d.font_family(theme::MONO_FONT).text_size(px(11.0))
                    })
                    .child(line),
            );
        }
        d
    }

    /// SCP mode: the typed path, Download / Upload, and the oldest "replace in place?" question.
    fn scp_body(
        &self,
        reason: &str,
        field_focused: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let ask = (self.fc.read(cx).in_place.shown())
            .filter(|_| !self.in_commander)
            .cloned();
        let waiting = self.fc.read(cx).in_place.len();
        let mut d = Self::state_message(
            "info",
            color::TEXT_TERTIARY,
            tr!("SCP mode: no browsing").into(),
            vec![
                (
                    tr!("This device has no SFTP, so its folders can't be listed. Files are copied one at a time over SCP.")
                        .into(),
                    false,
                ),
                (
                    tr!("Type a path on the device. Download copies that file into your Downloads folder; Upload sends the files you pick into that folder.")
                        .into(),
                    false,
                ),
                (
                    match self.in_commander {
                        true => String::new(),
                        false => tr!("The terminal is not affected.").into(),
                    },
                    false,
                ),
                (reason.to_string(), true),
            ]
            .into_iter()
            .filter(|(line, _)| !line.is_empty())
            .collect(),
        );
        if let Some(field) = &self.scp_field {
            d = d.child(
                div().pt(px(8.0)).w_full().max_w(px(420.0)).child(
                    div()
                        .id("files-scp-path")
                        .on_key_down(cx.listener(Self::scp_key))
                        .on_click(cx.listener(|p, _, window, cx| {
                            if let Some(f) = &p.scp_field {
                                window.focus(&f.focus, cx);
                            }
                            cx.stop_propagation();
                        }))
                        .h(px(24.0))
                        .px(px(6.0))
                        .flex()
                        .items_center()
                        .rounded(px(size::R_SM))
                        .bg(c(color::APP))
                        .border_1()
                        .border_color(c(if field_focused {
                            color::ACCENT
                        } else {
                            color::SEPARATOR_STRONG
                        }))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(size::UI_SECONDARY))
                        .cursor_text()
                        .text_color(c(color::TEXT))
                        .child(field.input.clone()),
                ),
            );
        }
        d = d.child(
            div()
                .pt(px(6.0))
                .flex()
                .gap(px(6.0))
                .child(
                    text_button("files-scp-download", tr!("Download"), true)
                        .tooltip(tip(
                            tr!("Copies the typed file into your Downloads folder"),
                            &["↵"],
                        ))
                        .on_click(cx.listener(|p, _, _, cx| p.scp_download(cx))),
                )
                .child(
                    text_button("files-scp-upload", tr!("Upload files…"), false)
                        .tooltip(tip(
                            tr!("Sends the files you pick into the typed folder"),
                            &[],
                        ))
                        .on_click(cx.listener(|p, _, _, cx| p.scp_upload(cx))),
                ),
        );
        if let Some(ask) = ask {
            let ask_id = ask.id;
            // No default button (UI_SPEC §5): replacing in place destroys the old file if the upload is interrupted.
            let mut lines = vec![(ask.target.clone(), true), (ask.reason.clone(), false)];
            if waiting > 1 {
                lines.push((
                    trn!(
                        n = waiting - 1,
                        one = "{n} more upload waits for an answer.",
                        other = "{n} more uploads wait for an answer."
                    ),
                    false,
                ));
            }
            d = d.child(
                div()
                    .mt(px(12.0))
                    .p(px(10.0))
                    .w_full()
                    .max_w(px(420.0))
                    .rounded(px(size::R_SM))
                    .border_1()
                    .border_color(c(color::WARN))
                    .bg(c(color::RAISED))
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(
                        Self::state_message(
                            "warning",
                            color::WARN,
                            tr!(
                                safety,
                                "Replace {name} on {host}?",
                                name = ask.name,
                                host = self.label
                            ),
                            lines,
                        )
                        .pt(px(0.0)),
                    )
                    .child(
                        div()
                            .pt(px(8.0))
                            .flex()
                            .gap(px(6.0))
                            .child(
                                text_button(
                                    "files-scp-replace",
                                    tr!(button, "Replace in place"),
                                    false,
                                )
                                .on_click(cx.listener(
                                    move |p, _, _, cx| {
                                        p.fc.update(cx, |c, cx| c.replace_in_place(ask_id, cx));
                                    },
                                )),
                            )
                            .child(
                                text_button(
                                    "files-scp-keep",
                                    tr!(button, "Keep the existing file"),
                                    false,
                                )
                                .on_click(cx.listener(
                                    move |p, _, _, cx| {
                                        p.fc.update(cx, |c, cx| c.keep_in_place(ask_id, cx));
                                    },
                                )),
                            ),
                    ),
            );
        }
        d.into_any_element()
    }

    fn scp_typed(&self, cx: &App) -> String {
        self.scp_field
            .as_ref()
            .map(|f| f.typed(cx))
            .unwrap_or_default()
    }

    /// SCP mode: downloads the typed remote file into Downloads.
    fn scp_download(&mut self, cx: &mut Context<Self>) {
        let remote = self.scp_typed(cx);
        if remote.is_empty() || remote.ends_with('/') || remote.ends_with(':') {
            self.notice = Some(tr!("Type the path of a file on the device to download it.").into());
            cx.notify();
            return;
        }
        let name = remote
            .rsplit(['/', ':'])
            .next()
            .unwrap_or(&remote)
            .to_string();
        self.notice = None;
        self.start_download(remote, name, 0, cx);
        cx.notify();
    }

    /// SCP mode: picks local files and uploads them into the typed remote folder.
    fn scp_upload(&mut self, cx: &mut Context<Self>) {
        let remote_dir = self.scp_typed(cx);
        if remote_dir.is_empty() {
            self.notice = Some(
                tr!("Type the folder on the device to upload into (for example /tmp or flash:).")
                    .into(),
            );
            cx.notify();
            return;
        }
        self.notice = None;
        let rx = crate::system_dialog::open_paths(
            PathPromptOptions {
                files: true,
                directories: false,
                multiple: true,
                prompt: Some(tr!(ctx = "file dialog", "Upload").into()),
            },
            cx,
        );
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let _ = this.update(cx, |p, cx| {
                p.upload_paths(paths, remote_dir, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn scp_key(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(field) = self.scp_field.as_ref() else {
            return;
        };
        match field_key(ev) {
            FieldKey::Ignored => return,
            FieldKey::Cancel => field.set_text("", cx),
            FieldKey::Submit => self.scp_download(cx),
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn body(&self, focused: bool, scp_focused: bool, cx: &mut Context<Self>) -> gpui::AnyElement {
        if self.is_root()
            && let Some(body) = self.root_body(cx)
        {
            return body;
        }
        match &self.conn {
            Conn::Scp(reason) => self.scp_body(reason, scp_focused, cx),
            Conn::Starting | Conn::Waiting => Self::state_message(
                "server",
                color::TEXT_TERTIARY,
                tr!("Waiting for the terminal to sign in").into(),
                vec![(
                    tr!("Files uses the same connection, so you won't be asked again.").into(),
                    false,
                )],
            )
            .into_any_element(),
            Conn::Unavailable(reason) => {
                let can_retry = self.fc.read(cx).can_reconnect();
                Self::state_message(
                    "disconnected",
                    color::TEXT_TERTIARY,
                    tr!("Files disconnected").into(),
                    vec![
                        (reason.clone(), false),
                        (tr!("The terminal is not affected.").into(), false),
                    ],
                )
                .when(can_retry, |d| {
                    d.child(
                        div().pt(px(8.0)).child(
                            text_button("files-reconnect", tr!("Reconnect"), true)
                                .tooltip(tip(
                                    tr!("Reuses the terminal's sign-in; it never asks again"),
                                    &[],
                                ))
                                .on_click(cx.listener(|p, _, _, cx| {
                                    p.reconnect(cx);
                                    cx.notify();
                                })),
                        ),
                    )
                })
                .into_any_element()
            }
            Conn::NoSftp(_) => Self::state_message(
                "info",
                color::TEXT_TERTIARY,
                tr!("This device has no SFTP").into(),
                vec![
                    (
                        tr!("It doesn't offer file transfer, as usual for switches, routers and firewalls.").into(),
                        false,
                    ),
                    (tr!("The terminal works as usual.").into(), false),
                ],
            )
            .child(
                div().pt(px(8.0)).child(
                    text_button("files-retry", tr!("Try again"), false)
                        .tooltip(tip(tr!("Asks the server for SFTP again on the same connection"), &[]))
                        .on_click(cx.listener(|p, _, _, cx| {
                            p.reconnect(cx);
                            cx.notify();
                        })),
                ),
            )
            .into_any_element(),
            Conn::Unsupported(reason) => Self::state_message(
                "info",
                color::TEXT_TERTIARY,
                tr!("Files aren't available for this tab yet").into(),
                vec![(reason.clone(), false)],
            )
            .into_any_element(),
            // Only an FTP session's connection asks, and it has no Files panel.
            Conn::Asking(_) => div().into_any_element(),
            Conn::Ready => {
                if let Some((path, message)) = &self.error {
                    let denied = message.to_lowercase().contains("permission");
                    let has_listing = !self.list.path.is_empty();
                    let retry = path.clone();
                    let parent = parent_remote(path);
                    Self::state_message(
                        if denied { "lock" } else { "status-error" },
                        if denied { color::WARN } else { color::ERROR },
                        if denied {
                            tr!("Permission denied").into()
                        } else {
                            tr!("Couldn't open this folder").into()
                        },
                        vec![(path.clone(), true), (message.clone(), false)],
                    )
                    .child(
                        div()
                            .pt(px(8.0))
                            .flex()
                            .gap(px(8.0))
                            .child(
                                text_button("files-retry", tr!("Retry"), true).on_click(cx.listener(
                                    move |p, _, _, cx| {
                                        p.navigate(retry.clone(), Pending::Browse, cx);
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(if has_listing {
                                text_button("files-back", tr!(ctx = "files error", "Back"), false).on_click(cx.listener(
                                    |p, _, _, cx| {
                                        p.error = None;
                                        cx.notify();
                                    },
                                ))
                            } else {
                                text_button("files-parent", tr!("Open parent"), false).on_click(
                                    cx.listener(move |p, _, _, cx| {
                                        p.navigate(parent.clone(), Pending::Browse, cx);
                                        cx.notify();
                                    }),
                                )
                            }),
                    )
                    .into_any_element()
                } else if self.list.view.is_empty() && !self.list.path.is_empty() && !self.loading {
                    let mut lines = vec![(tr!("Drop files here to upload them.").to_string(), false)];
                    if self.is_root() {
                        lines.clear();
                    }
                    if self.list.hidden_count > 0 && !self.list.show_hidden {
                        lines.insert(
                            0,
                            (
                                trn!(
                                    n = self.list.hidden_count,
                                    one = "{n} hidden item",
                                    other = "{n} hidden items"
                                ),
                                false,
                            ),
                        );
                    }
                    let show = self.list.hidden_count > 0 && !self.list.show_hidden;
                    let message = Self::state_message(
                        "folder",
                        color::TEXT_TERTIARY,
                        tr!("This folder is empty").into(),
                        lines,
                    )
                    .when(show, |d| {
                        d.child(div().pt(px(8.0)).child(
                            text_button("files-show-hidden", tr!(ctx = "empty folder", "Show hidden files"), false).on_click(
                                cx.listener(|p, _, _, cx| {
                                    p.list.toggle_hidden();
                                    cx.notify();
                                }),
                            ),
                        ))
                    })
                    .into_any_element();
                    // Its own scroll area in the space between the list chrome and the footer: at a large interface
                    // size in a short dock it scrolls instead of running under the item count (BUG-161).
                    let message = crate::page_scroll::block("files-empty-bar", div().size_full(), div()
                        .id("files-empty")
                        .debug_selector(|| "files-empty".into())
                        .size_full()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(message)).into_any_element();
                    self.list.empty_with_parent_row(
                        "files-list",
                        Side::Remote,
                        focused,
                        self.width.get(),
                        message,
                        cx,
                    )
                } else {
                    self.list.list_element(
                        "files-list",
                        Side::Remote,
                        focused,
                        self.width.get(),
                        cx,
                    )
                }
            }
        }
    }

    /// The status line: how many items (and how many are selected, with their size), and where downloads go (the
    /// folder button: always visible, so a download never lands somewhere chosen an hour ago unseen; FABLE Q2).
    fn footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let ready = self.conn == Conn::Ready && !self.list.path.is_empty();
        let n = self.list.view.len();
        let picked = self.list.marked.len();
        let left = if !ready {
            String::new()
        } else if self.loading {
            tr!("Loading…").to_string()
        } else if picked > 0 {
            let size: u64 = self
                .list
                .targets()
                .iter()
                .filter(|e| !e.is_dir)
                .map(|e| e.size)
                .sum();
            selection_status(picked, n, size)
        } else if self.list.hidden_count > 0 && !self.list.show_hidden {
            tr!(
                "{items} · {hidden} hidden",
                items = trn!(n = n, one = "{n} item", other = "{n} items"),
                hidden = self.list.hidden_count
            )
        } else {
            let size = self
                .list
                .selected_entry()
                .filter(|e| !e.is_dir)
                .map(|e| format!(" · {}", human_size(e.size)))
                .unwrap_or_default();
            format!(
                "{}{size}",
                trn!(n = n, one = "{n} item", other = "{n} items")
            )
        };
        let chosen = self.fc.read(cx).download_dir.clone();
        let from_settings = crate::downloads::folder();
        let folder = match &chosen {
            Some(d) => crate::downloads::short_name(d),
            None if crate::downloads::ask() => tr!(ctx = "download folder", "Ask").into(),
            None if !from_settings.is_empty() => {
                crate::downloads::short_name(std::path::Path::new(&from_settings))
            }
            None => tr!(ctx = "download folder", "Downloads").into(),
        };
        let dest_tip = match &chosen {
            Some(d) => tr!(
                "Downloads from this tab go to {dir}. Click to choose another folder (Shift+Enter: choose, then download the selection)",
                dir = d.display()
            ),
            None if crate::downloads::ask() => tr!(
                "Each download from this tab asks where to save it (Settings \u{203a} Files). Click to choose one folder for this tab instead"
            )
            .into(),
            None => tr!(
                "Downloads from this tab go to {dir}. Click to choose another folder (Shift+Enter: choose, then download the selection)",
                dir = self.dest_label(cx)
            ),
        };
        div()
            .debug_selector(|| "files-footer".into())
            .h(px(FOOTER_H))
            .flex_none()
            .px(px(10.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .border_t_1()
            .border_color(c(color::SEPARATOR))
            .text_size(px(11.0))
            .text_color(c(color::TEXT_TERTIARY))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(left),
            )
            .when(ready && !self.is_root(), |d| {
                d.child(
                    div()
                        .id("files-dest")
                        .flex_none()
                        .max_w(px(160.0))
                        .h(px(18.0))
                        .px(px(4.0))
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .rounded(px(size::R_SM))
                        .cursor_pointer()
                        .hover(|s| s.bg(c(color::HOVER)))
                        .when(chosen.is_some(), |d| {
                            d.border_1().border_color(c(color::ACCENT).opacity(0.6))
                        })
                        .tooltip(tip(dest_tip, &[]))
                        .on_click(cx.listener(|p, _, window, cx| {
                            window.focus(&p.list_focus, cx);
                            p.pick_download_dir(None, true, cx);
                        }))
                        .child(icon("download", 12.0, color::TEXT_SECONDARY))
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_color(c(if chosen.is_some() {
                                    color::TEXT
                                } else {
                                    color::TEXT_SECONDARY
                                }))
                                .child(folder),
                        ),
                )
                .when(chosen.is_some(), |d| {
                    d.child(
                        div()
                            .id("files-dest-reset")
                            .flex_none()
                            .size(px(18.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(size::R_SM))
                            .cursor_pointer()
                            .hover(|s| s.bg(c(color::HOVER)))
                            .tooltip(tip(
                                if crate::downloads::ask() {
                                    tr!("Ask where to save each download again")
                                } else if crate::downloads::folder().is_empty() {
                                    tr!("Download to your Downloads folder again")
                                } else {
                                    tr!("Download to the folder from Settings again")
                                },
                                &[],
                            ))
                            .on_click(cx.listener(|p, _, _, cx| p.reset_download_dir(cx)))
                            .child(icon("close", 10.0, color::TEXT_SECONDARY)),
                    )
                })
            })
    }

    /// The inline question for the oldest conflict: what exists where (size and date on both sides), the four answers
    /// and "apply to all" for the rest of the batch. Nothing is replaced until a button is pressed.
    fn conflict_card(
        &self,
        tm: &TransferModel,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<gpui::Div>> {
        let card: &ConflictCard = tm.conflicts.first()?;
        let id = card.id;
        let rest = tm.batch_rest(card);
        let lines = conflict_lines(card, &self.label, now_secs());
        let renamed = myxterm_files::numbered(&card.name, 1);
        let owns = self.nav.id == Some(CardId::Conflict(id));
        let mut d = div()
            .id("conflict-card")
            .when(owns, |d| {
                d.track_focus(&self.nav.focus)
                    .key_context(crate::keybinds::CARD_KEYS)
                    .on_key_down(cx.listener(Self::card_key))
            })
            .mx(px(6.0))
            .my(px(4.0))
            .px(px(8.0))
            .py(px(6.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .rounded(px(size::R_SM))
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
                    .when(self.is_prod(), |d| {
                        d.child(plate("PROD".into(), color::PROD, true))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(c(color::TEXT))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(lines.headline),
                    ),
            )
            .child(
                // Where it goes, whole or shortened in the folder part only (the name always shows; a name wider
                // than the dock wraps rather than hides). The full path is in the tooltip.
                div()
                    .id("conflict-target")
                    .font_family(theme::MONO_FONT)
                    .text_size(px(11.0))
                    .text_color(c(color::TEXT_TERTIARY))
                    .tooltip(tip(display_name(&card.target).into_owned(), &[]))
                    .child(conflict_target_line(
                        card,
                        card_path_cols(self.width.get()),
                    )),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(lines.existing),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(lines.incoming),
            )
            .children(lines.risk.map(|t| {
                div()
                    .text_size(px(11.0))
                    .text_color(c(color::TEXT))
                    .child(t)
            }))
            .child(
                div()
                    .pt(px(2.0))
                    .flex()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(
                        self.card_button(0, CardAction::Skip, tr!(button, ctx = "conflict card", "Skip").into(), owns, cx)
                            .tooltip(tip(tr!("Keep the existing file; nothing is written (Esc)"), &[])),
                    )
                    .child(
                        self.card_button(1, CardAction::Rename, tr!(button, ctx = "conflict card", "Rename").into(), owns, cx)
                            .tooltip(tip(
                                tr!("Keep both: save the new one as “{renamed}” (or the next free name)", renamed = renamed),
                                &[],
                            )),
                    )
                    .child(
                        self.card_button(2, CardAction::NewerOnly, tr!(button, ctx = "conflict card", "Newer only").into(), owns, cx)
                            .tooltip(tip(tr!("Replace only if the new file is newer; otherwise skip"), &[])),
                    )
                    .child(
                        self.card_button(3, CardAction::Overwrite, tr!(button, ctx = "conflict card", "Overwrite").into(), owns, cx)
                            .tooltip(tip(tr!("Replace {name} (only the version shown here)", name = display_name(&card.target)), &[])),
                    ),
            )
            .when(owns, |d| d.child(self.card_hint()));
        if rest > 0 {
            let on = tm.apply_all;
            d = d.child(
                div()
                    .id("conflict-apply-all")
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .cursor_pointer()
                    .text_size(px(11.0))
                    .text_color(c(color::TEXT_SECONDARY))
                    .on_click(cx.listener(|p, _, _, cx| {
                        p.fc.update(cx, |c, cx| c.toggle_apply_all(cx));
                    }))
                    .child(
                        div()
                            .size(px(12.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(2.0))
                            .border_1()
                            .border_color(c(if on {
                                color::ACCENT
                            } else {
                                color::SEPARATOR_STRONG
                            }))
                            .when(on, |d| d.bg(c(color::ACCENT)))
                            .when(on, |d| d.child(icon("check", 10.0, color::ON_FILL))),
                    )
                    .child(if self.is_prod() {
                        tr!(
                            safety,
                            "Apply to the other {rest} in this batch ({key}); on PROD each overwrite is still asked",
                            rest = rest,
                            key = "A" // l10n: not-ui the key typed on the card
                        )
                    } else {
                        tr!(
                            "Apply to the other {rest} in this batch ({key}; asks again for a new batch)",
                            rest = rest,
                            key = "A" // l10n: not-ui the key typed on the card
                        )
                    }),
            );
        }
        if tm.conflicts.len() > 1 {
            d = d.child(
                div()
                    .text_size(px(11.0))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(tr!("{n} more waiting", n = tm.conflicts.len() - 1)),
            );
        }
        Some(d)
    }

    fn transfers(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        // A snapshot of the shared queue (bounded: queue cap, history cap), so listeners can borrow `cx`.
        let tm = self.fc.read(cx).transfers.clone();
        if tm.is_empty() {
            return None;
        }
        let ready = self.fc.read(cx).takes_transfers();
        let mut list = div().flex().flex_col();
        // Above the list and as high as it is: in the list its end was cut off, in a narrow panel with some of the buttons.
        // In a low panel it scrolls.
        let folded = self.pane.folded(cx);
        let asked = tm.conflicts.first().map_or(0, |c| c.id);
        let question = self.conflict_card(&tm, cx).filter(|_| !folded).map(|card| {
            let whole = || div().w_full().min_h_0().flex().flex_col();
            let scrolls = crate::page_scroll::block(
                "transfers-question-bar",
                whole(),
                div()
                    .id("transfers-question")
                    .debug_selector(|| "transfers-question".into())
                    .min_h_0()
                    .overflow_y_scroll()
                    .pr(px(crate::page_scroll::ROOM))
                    .child(card),
            );
            // Each with a scroll position of its own: the next one is seen from its start.
            whole().id(("question", asked as usize)).child(scrolls)
        });
        for t in &tm.active {
            let id = t.id;
            let frac = if t.total > 0 {
                (t.done as f32 / t.total as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let bytes = match t.folder {
                _ if t.retry.is_some() => t.waits().unwrap_or_default(),
                Some((done, seen)) => tr!("{done} / {seen}+ files", done = done, seen = seen),
                None if t.done == 0 && t.total == 0 => tr!("queued").to_string(),
                None => format!("{} / {}", human_size(t.done), human_size(t.total)),
            };
            list = list.child(
                div()
                    .px(px(10.0))
                    .py(px(4.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(icon(
                                if t.upload { "arrow-up" } else { "arrow-down" },
                                14.0,
                                color::TEXT_SECONDARY,
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(px(size::UI_SECONDARY))
                                    .text_color(c(color::TEXT))
                                    .child(t.name.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .font_family(theme::MONO_FONT)
                                    .text_size(px(11.0))
                                    .text_color(c(color::TEXT_SECONDARY))
                                    .child(t.row_text(bytes)),
                            )
                            .child(
                                div()
                                    .id(("cancel-transfer", id as usize))
                                    .size(px(20.0))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(size::R_SM))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c(color::HOVER)))
                                    .tooltip(tip(tr!("Cancel transfer"), &[]))
                                    .on_click(cx.listener(move |p, _, _, cx| {
                                        p.cancel_transfer(id, cx);
                                        cx.notify();
                                    }))
                                    .child(icon("close", 12.0, color::TEXT_SECONDARY)),
                            ),
                    )
                    .child(
                        div()
                            .h(px(2.0))
                            .w_full()
                            .rounded(px(1.0))
                            .bg(c(color::SEPARATOR))
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(frac))
                                    .rounded(px(1.0))
                                    .bg(c(color::ACCENT)),
                            ),
                    ),
            );
        }
        for (i, f) in tm.history.iter().take(HISTORY_SHOWN).enumerate() {
            let (icon_name, icon_col, detail) = match &f.outcome {
                Outcome::Done(at, check) => {
                    let (icon, col) = f.arrived_mark(true);
                    (icon, col, format!("{check} · {at}"))
                }
                Outcome::Folder(at, line, complete) => {
                    let (icon, col) = f.arrived_mark(*complete);
                    (icon, col, format!("{line} · {at}"))
                }
                Outcome::Failed(m) => (
                    "status-error",
                    color::ERROR,
                    self.fc.read(cx).failed_text(f, m),
                ),
                Outcome::Skipped(why) => (
                    "info",
                    color::TEXT_TERTIARY,
                    tr!("skipped: {why}", why = why),
                ),
                Outcome::Unknown { why, .. } => ("warning", color::WARN, unknown_text(why)),
                Outcome::Rename(r, why) => ("warning", color::WARN, rename_text(r, why)),
                Outcome::Cancelled => ("close", color::TEXT_TERTIARY, tr!("cancelled").to_string()),
            };
            let reveal = match &f.outcome {
                Outcome::Done(at, _) | Outcome::Folder(at, ..) if !f.upload => {
                    Some(PathBuf::from(at))
                }
                _ => None,
            };
            let detail = f.row_text(detail);
            let full = tr!("{name}: {detail}", name = f.name, detail = detail);
            list = list.child(
                div()
                    .id(("transfer-done", i))
                    .h(px(22.0))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(11.0))
                    .tooltip(tip(
                        if reveal.is_some() {
                            tr!("{full} — click to open in file manager", full = full)
                        } else {
                            full
                        },
                        &[],
                    ))
                    .when_some(reveal, |d, path| {
                        d.cursor_pointer()
                            .hover(|s| s.bg(c(color::HOVER)))
                            .on_click(cx.listener(move |_, _, _, cx| cx.reveal_path(&path)))
                    })
                    .child(icon(icon_name, 14.0, icon_col))
                    .child(
                        div()
                            .flex_none()
                            .max_w(px(140.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(f.name.clone()),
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
                    .when(ready && f.can_retry(), |d| {
                        d.child(retry_link(&self.fc, f.id))
                    }),
            );
        }
        if tm.history.len() > HISTORY_SHOWN {
            let n = tm.history.len() - HISTORY_SHOWN;
            list = list.child(
                div()
                    .px(px(10.0))
                    .text_size(px(11.0))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(tr!("{n} older ones not shown", n = n)),
            );
        }
        let active = tm.active.len();
        // What gives way in a low panel: the files down to their least, then the list, then the question to a few lines.
        let rows = active as f32 * transfers_pane::ROW
            + tm.history.len() as f32 * transfers_pane::DONE_ROW
            + 4.0;
        let least = match (&question, transfers_pane::kept(Place::Dock, cx).height) {
            (Some(_), _) => QUESTION_MIN,
            (_, None) => rows.min(transfers_pane::LEAST),
            _ => transfers_pane::LEAST,
        };
        Some(
            transfers_pane::block(self, least, cx)
                .child(
                    transfers_pane::title(&self.pane, &tm, 0, cx)
                        .when(folded, |d| {
                            d.children(transfers_pane::unseen(tm.conflicts.len(), &tm, 0, cx))
                        })
                        .child(div().flex_1())
                        .children(queue_links(&self.fc, &tm, ready))
                        .when(!tm.history.is_empty(), |d| {
                            d.child(
                                div()
                                    .id("transfers-clear")
                                    .debug_selector(|| "transfers-clear".into())
                                    .px(px(6.0))
                                    .rounded(px(size::R_SM))
                                    .cursor_pointer()
                                    .font_weight(FontWeight::NORMAL)
                                    .text_size(px(11.0))
                                    .hover(|s| s.bg(c(color::HOVER)).text_color(c(color::TEXT)))
                                    .on_click(cx.listener(|p, _, _, cx| {
                                        p.fc.update(cx, |c, cx| c.clear_history(cx));
                                    }))
                                    .child(tr!(ctx = "transfers header", "Clear")),
                            )
                        }),
                )
                .children(question)
                .when(!folded, |d| {
                    d.child(transfers_pane::list(
                        &self.pane,
                        div()
                            .id("transfers-list")
                            .debug_selector(|| "transfers-list".into())
                            .track_scroll(&self.pane.scroll)
                            .overflow_y_scroll()
                            .pr(px(crate::page_scroll::ROOM))
                            .pb(px(4.0))
                            .child(list),
                        cx,
                    ))
                })
                .child(transfers_pane::arrow(self, cx)),
        )
    }

    /// Whether the transfers are drawn.
    pub(crate) fn has_transfers(&self, cx: &App) -> bool {
        !self.fc.read(cx).transfers.is_empty()
    }
}

impl transfers_pane::Host for FilesPanel {
    fn pane(&self) -> &Pane {
        &self.pane
    }

    fn pane_mut(&mut self) -> &mut Pane {
        &mut self.pane
    }

    fn keyboard_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.list_focus, cx);
    }
}

/// What both queues say of an upload the server never confirmed.
pub(crate) fn unknown_text(why: &str) -> String {
    tr!(
        safety,
        "it may or may not be there: look before you try again ({why})",
        why = why
    )
}

/// What the queue says of a rename on the server that didn't end well.
pub(crate) fn rename_text(r: &crate::file_conn::SlowRename, why: &str) -> String {
    tr!(
        "not renamed to \u{201c}{to}\u{201d}, or not completely: {why}",
        to = display_name(&r.to),
        why = why
    )
}

/// A text link of the transfer strip.
pub(crate) fn strip_link(
    id: impl Into<gpui::ElementId>,
    label: SharedString,
) -> gpui::Stateful<gpui::Div> {
    crate::workspace::focusable_flat(div().id(id))
        .flex_none()
        .px(px(6.0))
        .rounded(px(size::R_SM))
        .cursor_pointer()
        .font_weight(FontWeight::NORMAL)
        .text_size(px(11.0))
        .text_color(c(color::TEXT_SECONDARY))
        .hover(|s| s.bg(c(color::HOVER)).text_color(c(color::TEXT)))
        .child(label)
}

/// "Retry" on the row of finished transfer `id`.
pub(crate) fn retry_link(fc: &Entity<FileConn>, id: u64) -> impl IntoElement + use<> {
    let fc = fc.clone();
    strip_link(
        ("transfer-retry", id as usize),
        tr!(ctx = "transfers", "Retry").into(),
    )
    .debug_selector(move || format!("transfer-retry-{id}"))
    .tooltip(tip(
        tr!("Copy it again from the start; an existing file is asked about"),
        &[],
    ))
    .on_click(move |_, _, cx| {
        cx.stop_propagation();
        fc.update(cx, |c, cx| c.retry(&[id], cx));
    })
}

/// What acts on the whole queue of a connection, in the dock and in the Commander: "Paused", Pause or Resume, and
/// Retry failed.
pub(crate) fn queue_links(
    fc: &Entity<FileConn>,
    tm: &TransferModel,
    ready: bool,
) -> Vec<gpui::AnyElement> {
    let mut v = Vec::new();
    if tm.paused {
        v.push(
            div()
                .flex_none()
                .text_size(px(11.0))
                .text_color(c(color::WARN))
                .child(tr!("Paused, {n} waiting", n = tm.active.len()))
                .into_any_element(),
        );
    }
    let failed = tm.failed();
    if ready && failed.len() > 1 {
        let fc = fc.clone();
        v.push(
            strip_link(
                "transfers-retry",
                tr!("Retry {n} failed", n = failed.len()).into(),
            )
            .debug_selector(|| "transfers-retry".into())
            .on_click(move |_, _, cx| fc.update(cx, |c, cx| c.retry(&failed, cx)))
            .into_any_element(),
        );
    }
    if ready && (tm.paused || !tm.active.is_empty()) {
        let fc = fc.clone();
        v.push(
            strip_link(
                "transfers-pause",
                if tm.paused {
                    tr!(ctx = "transfers", "Resume").into()
                } else {
                    tr!(ctx = "transfers", "Pause").into()
                },
            )
            .debug_selector(|| "transfers-pause".into())
            .tooltip(tip(
                if tm.paused {
                    tr!("Go on with the transfers of this connection")
                } else {
                    tr!("Hold every transfer of this connection. The file being copied waits where it is; over FTP and SCP it is finished first.")
                },
                &[],
            ))
            .on_click(move |_, _, cx| fc.update(cx, |c, cx| c.toggle_paused(cx)))
            .into_any_element(),
        );
    }
    v
}

// ---------- Edit in a local editor: texts (pure, tested) ----------

/// Every edit card names the host and the full remote path (UI_SPEC §5).
pub(crate) fn edit_save_lines(
    name: &str,
    path: &str,
    host: &str,
    old: u64,
    new: u64,
) -> Vec<String> {
    let mut v = vec![
        tr!(
            safety,
            "\u{201c}{name}\u{201d} was saved in your editor. Upload it to {path} on {host}?",
            name = display_name(name),
            path = display_name(path),
            host = host
        ),
        format!("{} \u{2192} {}", human_size(old), human_size(new)),
    ];
    if new == 0 {
        v.push(
            tr!(
                safety,
                "The file is now empty: uploading empties it on the server too."
            )
            .into(),
        );
    }
    v
}

/// `size`: what the file had when it was opened. `tab`: it is edited in a tab, and there is no copy.
pub(crate) fn edit_question_lines(
    name: &str,
    size: Option<u64>,
    tab: bool,
    kind: &EditQuestionKind,
    path: &str,
    host: &str,
) -> Vec<String> {
    let name = display_name(name);
    let opened = size.unwrap_or(0);
    let path = display_name(path);
    match kind {
        EditQuestionKind::Changed { size, .. } => vec![
            tr!(
                safety,
                "\u{201c}{name}\u{201d} changed on {host} since you opened it",
                name = name,
                host = host
            ),
            tr!(
                safety,
                "{path}: {before} when you opened it, {now} now",
                path = path,
                before = human_size(opened),
                now = human_size(*size)
            ),
            if tab {
                tr!(
                    safety,
                    "Overwrite theirs replaces that version with yours; Don\u{2019}t save writes nothing."
                )
            } else {
                tr!(
                    safety,
                    "Overwrite theirs replaces that version with yours; Keep my copy uploads nothing."
                )
            }
            .into(),
        ],
        EditQuestionKind::Missing => vec![
            tr!(
                safety,
                "\u{201c}{name}\u{201d} is no longer on {host}",
                name = name,
                host = host
            ),
            tr!(
                safety,
                "{path} was deleted or moved since you opened it.",
                path = path
            ),
        ],
        EditQuestionKind::Retargeted { now } => vec![
            tr!(
                safety,
                "\u{201c}{name}\u{201d} on {host} is not the file you opened any more",
                name = name,
                host = host
            ),
            tr!(safety, "Opened: {path}", path = path),
            tr!(safety, "Now: {path}", path = display_name(now)),
            if tab {
                tr!(
                    safety,
                    "Your text is not written through a changed path; it stays in this tab."
                )
            } else {
                tr!(
                    safety,
                    "Your copy is not written through a changed path; it stays on this computer."
                )
            }
            .into(),
        ],
        EditQuestionKind::AttributesLost { lost } => {
            let mut v = vec![tr!(
                safety,
                "Saving \u{201c}{name}\u{201d} on {host} can't keep everything",
                name = name,
                host = host
            )];
            v.push(path.to_string());
            v.extend(as_root::lost_lines(lost));
            v.push(tr!(safety, "Nothing is written yet.").into());
            v
        }
        EditQuestionKind::TwoSteps => vec![
            tr!(
                safety,
                "{host} can't replace \u{201c}{name}\u{201d} in one step",
                host = host,
                name = name
            ),
            path.to_string(),
            tr!(
                safety,
                "The old file is renamed first, then yours takes its place. If the connection ends between the two, there is no file at this path until you put the old one back."
            )
            .into(),
            tr!(safety, "Nothing is written yet.").into(),
        ],
        EditQuestionKind::OnlyInPlace => vec![
            tr!(
                safety,
                "No new file can be made in the folder of \u{201c}{name}\u{201d} on {host}",
                name = name,
                host = host
            ),
            path.to_string(),
            tr!(
                safety,
                "Your user may write into the file itself, though. Nothing is written yet."
            )
            .into(),
        ],
        EditQuestionKind::OwnerChange { from, to } => {
            let id = |o: &(Option<u32>, Option<u32>)| {
                let n = |v: Option<u32>| v.map_or_else(|| "?".to_string(), |v| v.to_string());
                format!("{}:{}", n(o.0), n(o.1))
            };
            vec![
                tr!(
                    safety,
                    "Uploading would change the owner of \u{201c}{name}\u{201d} on {host}",
                    name = name,
                    host = host
                ),
                tr!(
                    safety,
                    "{path}: owner {from} \u{2192} {to} (the server didn't let MyXterm keep it); a service that reads it may stop working.",
                    path = path,
                    from = id(from),
                    to = id(to)
                ),
            ]
        }
    }
}

fn edit_action_label(a: CardAction, name: &str) -> String {
    match a {
        CardAction::NotNow => tr!(button, "Not now").into(),
        CardAction::Upload => tr!(button, ctx = "edited file", "Upload").into(),
        CardAction::StopTracking => tr!(button, ctx = "edited file", "Stop tracking").into(),
        CardAction::KeepMine => tr!(button, "Keep my copy").into(),
        CardAction::OverwriteTheirs => tr!(button, "Overwrite theirs").into(),
        CardAction::CreateAgain => tr!(button, "Create it again").into(),
        CardAction::UploadAnyway => tr!(button, "Upload anyway").into(),
        CardAction::Discard => tr!(
            button,
            "Discard changes to {name}",
            name = display_name(name)
        ),
        CardAction::Cancel => tr!(button, ctx = "files card", "Cancel").into(),
        _ => String::new(),
    }
}

/// The strip's state line: failures say the copy is kept, and that files needing root can't be saved this way.
pub(crate) fn edit_state_line(state: &EditState) -> String {
    match state {
        EditState::Failed(_) => tr!("{state} \u{b7} your copy is kept", state = state.text()),
        other => other.text(),
    }
}

impl FilesPanel {
    /// The open edit card (save, question, discard) for the copy `t`, keyboard-driven like the other cards.
    fn edit_card(
        &self,
        t: &TrackedView,
        id: CardId,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let owns = self.nav.id == Some(id);
        let host = self.label.clone();
        let path = t.path.clone();
        let (lines, border) = match id {
            CardId::EditSave(_) => {
                let s = t.save.clone().unwrap_or(crate::edit_copy::SaveAsk {
                    sha256: String::new(),
                    old: 0,
                    new: 0,
                });
                let mut lines = edit_save_lines(&t.name, &path, &host, s.old, s.new);
                if self.is_root() {
                    lines.extend(as_root::save_lines(&path));
                }
                (lines, color::WARN)
            }
            CardId::EditAsk(..) => match &t.question {
                Some(q) => {
                    let mut lines =
                        edit_question_lines(&t.name, t.base_size, false, &q.kind, &q.path, &host);
                    if matches!(id, CardId::EditAsk(_, AskKind::Gone)) {
                        lines.push(tr!(safety, "Files as root doesn't make a file.").into());
                    }
                    (lines, color::WARN)
                }
                None => (Vec::new(), color::WARN),
            },
            _ => (
                vec![
                    tr!(
                        safety,
                        "Discard your changes to \u{201c}{name}\u{201d}?",
                        name = display_name(&t.name)
                    ),
                    tr!(
                        safety,
                        "The copy and its folder are deleted; {path} on {host} stays as it is. This can't be undone.",
                        path = display_name(&path),
                        host = host
                    ),
                ],
                color::ERROR,
            ),
        };
        let mut lines = lines.into_iter();
        let head = lines.next().unwrap_or_default();
        let mut buttons = div().flex().flex_wrap().gap(px(6.0));
        for (i, &a) in card_actions(id).iter().enumerate() {
            buttons =
                buttons.child(self.card_button(i, a, edit_action_label(a, &t.name), true, cx));
        }
        self.card_frame("edit-card", border, owns, cx)
            .child(self.card_header("status-error", border, head))
            .children(lines.map(|l| {
                div()
                    .text_size(px(11.0))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(l)
            }))
            .child(buttons)
            .child(self.card_hint())
    }

    /// The temporary folders in the listed folder that uploads left when their connection was lost (XFER-106).
    fn broken_uploads(&self, cx: &App) -> Vec<FileEntry> {
        if self.conn != Conn::Ready || !self.fc.read(cx).transfers.active.is_empty() {
            // One of them may be in use.
            return Vec::new();
        }
        (self.list.entries.iter())
            .filter(|e| e.is_dir && !e.is_symlink && myxterm_files::is_staging_name(&e.name))
            .cloned()
            .collect()
    }

    /// "An upload that broke off left…", with a button that asks as Delete always does.
    fn broken_uploads_row(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let n = self.broken_uploads(cx).len();
        // As root nothing is deleted here.
        if n == 0 || self.is_root() || self.confirm_delete.is_some() {
            return None;
        }
        Some(
            div()
                .flex_none()
                .px(px(8.0))
                .py(px(5.0))
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .border_t_1()
                .border_color(c(color::SEPARATOR))
                .bg(c(color::RAISED))
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT_SECONDARY))
                .child(icon("info", 14.0, color::WARN))
                .child(div().flex_1().min_w_0().child(trn!(
                    n = n,
                    one = "An upload that broke off left {n} temporary folder here.",
                    other = "Uploads that broke off left {n} temporary folders here."
                )))
                .child(
                    text_button(
                        "broken-uploads-delete",
                        tr!(button, ctx = "temporary folder", "Delete…"),
                        false,
                    )
                    .debug_selector(|| "broken-uploads-delete".into())
                    .tooltip(tip(
                        tr!("Asks first. Leave it if somebody is copying into this folder now."),
                        &[],
                    ))
                    .on_click(cx.listener(|p, _, window, cx| {
                        let left = p.broken_uploads(cx);
                        window.focus(&p.list_focus, cx);
                        p.begin_delete_of(left, cx);
                        cx.notify();
                    })),
                ),
        )
    }

    /// "N edited files from last time were not uploaded": once, until answered (R1 M8). No re-attach, no upload.
    fn leftovers_row(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let n = crate::edit_copy::leftover_count();
        if n == 0 {
            return None;
        }
        let armed = self.leftovers_armed;
        Some(
            div()
                .flex_none()
                .px(px(8.0))
                .py(px(5.0))
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .border_t_1()
                .border_color(c(color::SEPARATOR))
                .bg(c(color::RAISED))
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT_SECONDARY))
                .child(icon("info", 14.0, color::WARN))
                .child(div().flex_1().min_w_0().child(trn!(
                    n = n,
                    one = "{n} edited file from last time was not uploaded.",
                    other = "{n} edited files from last time were not uploaded."
                )))
                .child(
                    text_button(
                        "edit-leftovers-show",
                        tr!(button, ctx = "edited file", "Show in folder"),
                        false,
                    )
                    .tooltip(tip(
                        tr!("Opens the folder with the copies; they stay until you delete them"),
                        &[],
                    ))
                    .on_click(cx.listener(|p, _, _, cx| {
                        if let Some(root) = myxterm_paths::edit_dir() {
                            cx.reveal_path(&root);
                        }
                        crate::edit_copy::forget_leftovers();
                        p.leftovers_armed = false;
                        cx.notify();
                    })),
                )
                .child(
                    text_button(
                        "edit-leftovers-discard",
                        if armed {
                            tr!(button, "Press again: delete them")
                        } else {
                            tr!(button, ctx = "leftover copies", "Discard")
                        },
                        false,
                    )
                    .text_color(c(color::ERROR))
                    .tooltip(tip(
                        trn!(
                            safety,
                            n = n,
                            one = "Deletes the {n} copy with your changes; this can't be undone",
                            other =
                                "Deletes the {n} copies with your changes; this can't be undone"
                        ),
                        &[],
                    ))
                    .on_click(cx.listener(|p, _, _, cx| {
                        if !p.leftovers_armed {
                            p.leftovers_armed = true;
                        } else {
                            p.leftovers_armed = false;
                            let left = crate::edit_copy::discard_leftovers();
                            if left > 0 {
                                p.notice = Some(trn!(
                                    n = left,
                                    one = "{n} copy couldn't be deleted (open in another MyXterm?)",
                                    other =
                                        "{n} copies couldn't be deleted (open in another MyXterm?)"
                                ));
                            }
                        }
                        cx.notify();
                    })),
                ),
        )
    }

    /// The Edited files strip (R1 §5 item 4): one row per tracked copy with its state as text and Upload, Stop
    /// tracking and Show in folder; the open edit card above the rows. Shown while anything is tracked.
    fn edits_strip(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        // A snapshot (at most 20 rows), so listeners can borrow `cx`.
        let items: Vec<TrackedView> = self
            .fc
            .read(cx)
            .edits
            .items
            .iter()
            .map(|t| t.view())
            .collect();
        if items.is_empty() {
            return None;
        }
        let card = match self.nav.id {
            Some(id @ (CardId::EditSave(k) | CardId::EditAsk(k, _) | CardId::EditDiscard(k))) => {
                items
                    .iter()
                    .find(|t| t.key == k)
                    .map(|t| self.edit_card(t, id, cx))
            }
            _ => None,
        };
        let host = self.label.clone();
        let mut rows = div().flex().flex_col();
        for t in &items {
            let key = t.key;
            let path = t.path.as_str();
            let folder = parent_remote(path);
            let can_upload = t.base_size.is_some()
                && !matches!(
                    t.state,
                    EditState::Uploading | EditState::Asking | EditState::Opening
                );
            let file = t.file.clone();
            let name = display_name(&t.name).into_owned();
            let state = edit_state_line(&t.state);
            let state_col = match &t.state {
                EditState::Failed(_) => color::ERROR,
                EditState::Changed | EditState::Asking => color::WARN,
                _ => color::TEXT_TERTIARY,
            };
            rows = rows.child(
                div()
                    .id(("edit-row", key as usize))
                    .px(px(10.0))
                    .py(px(3.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(icon("file", 14.0, color::TEXT_SECONDARY))
                            .child(
                                div()
                                    .flex_none()
                                    .max_w(px(140.0))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(px(size::UI_SECONDARY))
                                    .text_color(c(color::TEXT))
                                    .child(name.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .font_family(theme::MONO_FONT)
                                    .text_size(px(11.0))
                                    .text_color(c(color::TEXT_TERTIARY))
                                    .child(display_name(&folder).into_owned()),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(c(state_col))
                            .child(state),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(4.0))
                            .child(
                                text_button_owned(("edit-upload", key as usize), tr!(button, ctx = "edited file", "Upload"), can_upload)
                                    .tooltip(tip(tr!("Upload {name} to {path} on {host}", name = name, path = display_name(path), host = host), &[]))
                                    .when(can_upload, |d| {
                                        d.on_click(cx.listener(move |p, _, _, cx| {
                                            p.fc.update(cx, |c, cx| c.edit_upload(key, cx));
                                        }))
                                    }),
                            )
                            .child(
                                text_button_owned(("edit-stop", key as usize), tr!(button, ctx = "edited file", "Stop tracking"), true)
                                    .tooltip(tip(tr!("Stop tracking {name}: an unchanged copy is deleted, a changed one asks first", name = name), &[]))
                                    .on_click(cx.listener(move |p, _, _, cx| {
                                        p.fc.update(cx, |c, cx| c.edit_stop(key, cx));
                                    })),
                            )
                            .child(
                                text_button_owned(("edit-reveal", key as usize), tr!(button, ctx = "edited file", "Show in folder"), true)
                                    .tooltip(tip(tr!("Show the copy of {name} in the file manager", name = name), &[]))
                                    .on_click(cx.listener(move |_, _, _, cx| cx.reveal_path(&file))),
                            ),
                    ),
            );
        }
        let n = items.len();
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(c(color::SEPARATOR))
                .bg(c(color::SURFACE))
                .child(
                    div()
                        .h(px(FOOTER_H))
                        .px(px(10.0))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(px(10.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(tr!("EDITED FILES"))
                        .child(format!("{n}"))
                        .child(div().flex_1())
                        .child(
                            div()
                                .id("edits-check")
                                .px(px(6.0))
                                .rounded(px(size::R_SM))
                                .cursor_pointer()
                                .font_weight(FontWeight::NORMAL)
                                .text_size(px(11.0))
                                .hover(|s| s.bg(c(color::HOVER)).text_color(c(color::TEXT)))
                                .tooltip(tip(tr!("Look for saves in your editor now (also done when you come back to MyXterm)"), &[]))
                                .on_click(cx.listener(|p, _, _, cx| {
                                    p.fc.update(cx, |c, cx| c.check_edits(cx));
                                }))
                                .child(tr!("Check now")),
                        ),
                )
                .children(card)
                .child(
                    crate::page_scroll::block("edits-list-bar", div().w_full().min_h_0().flex().flex_col(), div()
                        .id("edits-list")
                        .max_h(px(180.0))
                        .overflow_y_scroll()
.pr(px(crate::page_scroll::ROOM))
                        .pb(px(4.0))
                        .child(rows)),
                ),
        )
    }
}

/// A small text button with a full name in its tooltip (S6); disabled ones are dimmed and do nothing.
fn text_button_owned(
    id: (&'static str, usize),
    label: &'static str,
    enabled: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(20.0))
        .px(px(8.0))
        .flex_none()
        .flex()
        .items_center()
        .rounded(px(size::R_SM))
        .border_1()
        .border_color(c(color::BORDER))
        .text_size(px(11.0))
        .text_color(c(color::TEXT))
        .when(enabled, |d| {
            d.cursor_pointer().hover(|s| s.bg(c(color::HOVER)))
        })
        .when(!enabled, |d| d.opacity(0.4))
        .child(label)
}

impl Render for FilesPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.take_root_focus(window, cx);
        self.sync_card(window, cx);
        let asks = !self.fc.read(cx).transfers.conflicts.is_empty();
        transfers_pane::sync(self, asks, window, cx);
        if let Some(root) = self.root_shown() {
            // What this panel still does and asks stays in sight, below the other one's frame.
            return div()
                .size_full()
                .flex()
                .flex_col()
                .bg(c(color::SURFACE))
                .font_family(theme::UI_FONT)
                .text_size(px(size::UI_TEXT))
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .child(self.pane.measure_files())
                        .child(root),
                )
                .children(self.transfers(cx))
                .children(self.edits_strip(cx))
                .into_any_element();
        }
        if self.in_commander {
            let Conn::Scp(reason) = &self.conn else {
                return div().into_any_element();
            };
            let focused = (self.scp_field.as_ref()).is_some_and(|f| f.focus.is_focused(window));
            return div()
                .size_full()
                .flex()
                .flex_col()
                .children(self.notice_row(cx))
                .child(self.scp_body(reason, focused, cx))
                .into_any_element();
        }
        let ready = self.conn == Conn::Ready;
        let width = self.width.clone();
        let entity = cx.entity().downgrade();
        let list_focused = self.list_focus.is_focused(window);
        let scp_focused = self
            .scp_field
            .as_ref()
            .is_some_and(|f| f.focus.is_focused(window));
        let current = self.list.path.clone();
        let show_list_chrome = ready && self.error.is_none();
        #[cfg(test)]
        {
            self.renders += 1;
        }
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(c(color::SURFACE))
            // Loud, whatever is in it: this panel writes as root (SFTP-101).
            .when(self.is_root(), |d| {
                d.border_2().border_color(c(color::ERROR))
            })
            // Drag out (SFTP-108): every move of a dock drag, inside or outside the window, and every release.
            .on_drag_move(
                cx.listener(|p, e: &DragMoveEvent<DraggedRemote>, window, cx| {
                    p.drag_moved(e.event.position, window, cx)
                }),
            )
            .capture_any_mouse_up(cx.listener(Self::drag_released))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::drag_released))
            .font_family(theme::UI_FONT)
            .text_size(px(size::UI_TEXT))
            // Measures the dock once per layout change (no per-frame work when the width is stable).
            .child(
                div().absolute().top_0().left_0().size_full().child(
                    canvas(
                        move |bounds, _, cx| {
                            let w = f32::from(bounds.size.width);
                            if (w - width.get()).abs() > 0.5 {
                                width.set(w);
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
            .map(|d| {
                if self.is_root() {
                    d.child(self.root_header(cx)).child(self.root_toolbar(cx))
                } else {
                    d.child(self.binding_header(cx)).child(self.toolbar(cx))
                }
            })
            .child(self.path_row(window, cx))
            .children(self.notice_row(cx))
            .children(self.drag_notice_row(cx))
            .children(self.root_card_row(cx))
            .children(self.new_folder_row(window, cx))
            .children(self.rename_row(window, cx))
            .children(self.delete_row(cx))
            .children(self.chmod_confirm_row(cx))
            .children(self.chmod_row(window, cx))
            .children(self.hop_row())
            .when(show_list_chrome, |d| {
                d.child(self.list.column_headers(
                    Side::Remote,
                    Columns::for_width(self.width.get()),
                    cx,
                ))
            })
            .child(
                div()
                    .id("files-list-area")
                    .flex_1()
                    // Room for the parent folder's row before the toolbar gets its second one, and for some more before
                    // the transfers get theirs.
                    .flex_basis(px(if self.has_transfers(cx) && !self.pane.folded(cx) {
                        Place::Dock.files()
                    } else {
                        crate::file_list::ROW_H + 2.0
                    }))
                    .map(|d| match self.has_transfers(cx) {
                        // After the transfers, before the toolbar; a file stays.
                        true => transfers_pane::shrinks(d, 1000.0)
                            .min_h(px(crate::file_list::ROW_H + 2.0)),
                        false => d.min_h_0(),
                    })
                    .relative()
                    .child(self.pane.measure_files())
                    // Nothing in the list area ever paints over the footer below it (BUG-161).
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .pt(px(2.0))
                    .track_focus(&self.list_focus)
                    .key_context("FilesList FilesPanel")
                    .on_key_down(cx.listener(Self::list_key))
                    .on_action(cx.listener(|p, _: &crate::Copy, _, cx| p.copy_path(cx)))
                    .on_action(cx.listener(|p, _: &crate::NewFolder, window, cx| {
                        p.begin_new_folder(window, cx)
                    }))
                    .on_action(cx.listener(|p, _: &crate::SessionActions, window, cx| {
                        let at = p.list.menu_point();
                        p.ask_menu(at, true, window, cx);
                    }))
                    // On empty space: the folder's own menu (a row stops the press before it gets here).
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|p, ev: &MouseDownEvent, window, cx| {
                            if p.conn == Conn::Ready {
                                p.list.marked.clear();
                                p.list.selected = None;
                                p.selection_changed();
                            }
                            p.ask_menu(ev.position, false, window, cx);
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|p, _: &MouseDownEvent, window, cx| {
                            window.focus(&p.list_focus, cx);
                            // After the press has reached the rows: one that no row took was on empty space, and
                            // clears the selection (Explorer, M4).
                            cx.defer_in(window, |p, _, cx| {
                                if !std::mem::take(&mut p.row_hit) && p.conn == Conn::Ready {
                                    p.list.marked.clear();
                                    p.list.selected = None;
                                    p.selection_changed();
                                    cx.notify();
                                }
                            });
                            cx.notify();
                        }),
                    )
                    .when(ready && !self.is_root(), |d| {
                        d.drag_over::<ExternalPaths>(|s, _, _, _| {
                            s.border_1()
                                .border_dashed()
                                .border_color(c(color::ACCENT))
                                .bg(c(color::SELECTED).opacity(0.35))
                        })
                        .on_drop(cx.listener(
                            move |p, paths: &ExternalPaths, window, cx| {
                                // A drop is the user's action here: its questions may take the keyboard (S8.05).
                                window.focus(&p.list_focus, cx);
                                p.upload_paths(paths.paths().to_vec(), current.clone(), cx);
                                cx.notify();
                            },
                        ))
                    })
                    .when(list_focused, |d| {
                        d.border_t_1().border_color(c(color::ACCENT).opacity(0.5))
                    })
                    // A stale listing stays readable while the next one loads.
                    .when(self.loading, |d| d.opacity(0.6))
                    .child(self.body(list_focused, scp_focused, cx)),
            )
            .child(self.footer(cx))
            .children(self.transfers(cx))
            .children(self.broken_uploads_row(cx))
            .children((!self.is_root()).then(|| self.leftovers_row(cx)).flatten())
            .children(self.edits_strip(cx))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_list::{Sort, SortKey, build_view, civil_from_days};
    use myxterm_files::FileEntry;
    use unicode_width::UnicodeWidthStr;

    fn entry(name: &str, is_dir: bool, size: u64, mtime: u32) -> FileEntry {
        FileEntry {
            name: name.into(),
            is_dir,
            is_symlink: false,
            size,
            mtime: Some(mtime),
            permissions: Some(0o644),
        }
    }

    fn names(entries: &[FileEntry], view: &[usize]) -> Vec<String> {
        view.iter().map(|&i| entries[i].name.clone()).collect()
    }

    #[test]
    fn view_puts_folders_first_and_sorts_by_each_column() {
        let e = vec![
            entry("b.log", false, 300, 10),
            entry("Zeta", true, 0, 50),
            entry("a.txt", false, 100, 30),
            entry(".hidden", false, 999, 99),
            entry("alpha", true, 0, 20),
            entry("C.bin", false, 200, 20),
        ];
        let by = |key, ascending, hidden| {
            let (v, h) = build_view(&e, hidden, Sort { key, ascending });
            (names(&e, &v), h)
        };
        assert_eq!(
            by(SortKey::Name, true, false),
            (
                vec!["alpha", "Zeta", "a.txt", "b.log", "C.bin"]
                    .into_iter()
                    .map(String::from)
                    .collect(),
                1
            )
        );
        assert_eq!(
            by(SortKey::Name, false, false).0,
            vec!["Zeta", "alpha", "C.bin", "b.log", "a.txt"]
        );
        assert_eq!(
            by(SortKey::Size, false, false).0,
            vec!["Zeta", "alpha", "b.log", "C.bin", "a.txt"],
            "folders stay first; sizes biggest first"
        );
        assert_eq!(
            by(SortKey::Modified, false, true).0,
            vec!["Zeta", "alpha", ".hidden", "a.txt", "C.bin", "b.log"]
        );
        assert_eq!(by(SortKey::Name, true, true).1, 0);
    }

    #[test]
    fn sizes_are_short_and_human() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1024), "1.0 KB");
        assert_eq!(human_size(4300), "4.2 KB");
        assert_eq!(human_size(187 << 20), "187 MB");
        assert_eq!(human_size(64 << 20), "64 MB");
        assert_eq!(human_size((13 << 30) / 10), "1.3 GB");
    }

    #[test]
    fn modified_is_relative_within_a_week_then_a_date() {
        let now = 1_764_000_000; // 2025-11-24
        assert_eq!(modified_label(Some(now as u32), now), "now");
        assert_eq!(modified_label(Some((now - 125) as u32), now), "2 min");
        assert_eq!(modified_label(Some((now - 3 * 3600) as u32), now), "3 h");
        assert_eq!(modified_label(Some((now - 6 * 86_400) as u32), now), "6 d");
        assert_eq!(modified_label(Some(1_700_000_000), now), "Nov 2023");
        assert_eq!(modified_label(Some(0), now), "Jan 1970");
        assert_eq!(
            modified_label(Some(1_750_000_000), now),
            "Jun 15",
            "same year: month and day"
        );
        assert_eq!(
            modified_label(Some((now + 86_400) as u32), now),
            "Nov 25",
            "future (clock skew) shows the date"
        );
        assert_eq!(modified_label(None, now), "");
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
    }

    #[test]
    fn permissions_render_like_ls() {
        assert_eq!(perms_label(Some(0o755)), "rwxr-xr-x");
        assert_eq!(perms_label(Some(0o100_644)), "rw-r--r--");
        assert_eq!(perms_label(Some(0o4755)), "rwsr-xr-x");
        assert_eq!(perms_label(Some(0o2750)), "rwxr-s---");
        assert_eq!(perms_label(Some(0o1777)), "rwxrwxrwt");
        assert_eq!(perms_label(Some(0o1666)), "rw-rw-rwT");
        assert_eq!(perms_label(None), "");
    }

    #[test]
    fn middle_ellipsis_keeps_both_ends_and_the_extension() {
        assert_eq!(middle_ellipsis("short.txt", 20), None);
        let s = middle_ellipsis("very_long_report_for_2026.tar.gz", 18).expect("shortened");
        assert_eq!(s.width(), 18);
        assert!(
            s.starts_with("very_lon") && s.ends_with(".tar.gz") && s.contains('…'),
            "{s}"
        );
        let wide = middle_ellipsis("日本語のとても長いファイル名.txt", 12).expect("shortened");
        assert!(wide.width() <= 12 && wide.ends_with(".txt"), "{wide}");
    }

    #[test]
    fn breadcrumbs_collapse_the_middle_and_keep_the_last() {
        let all = crumbs("/var/log/nginx");
        assert_eq!(
            all.iter().map(|c| c.1.as_str()).collect::<Vec<_>>(),
            vec!["/", "/var", "/var/log", "/var/log/nginx"]
        );
        assert_eq!(fit_crumbs(&all, 1000.0), (1, false));
        let deep = crumbs("/srv/data/projects/customer-a/releases/2026/november/build-42");
        let (start, collapsed) = fit_crumbs(&deep, 260.0);
        assert!(collapsed && start > 1 && start < deep.len());
        let (start, _) = fit_crumbs(&deep, 10.0);
        assert_eq!(start, deep.len() - 1, "the last segment is always shown");
        assert_eq!(crumbs("/"), vec![("/".to_string(), "/".to_string())]);
    }

    #[test]
    fn typed_paths_resolve_against_home_and_current() {
        assert_eq!(
            resolve_typed_path("/etc", "/home/u", "/home/u").as_deref(),
            Some("/etc")
        );
        assert_eq!(
            resolve_typed_path("~", "/tmp", "/home/u").as_deref(),
            Some("/home/u")
        );
        assert_eq!(
            resolve_typed_path("~/logs", "/tmp", "/home/u/").as_deref(),
            Some("/home/u/logs")
        );
        assert_eq!(
            resolve_typed_path("sub", "/", "/home/u").as_deref(),
            Some("/sub")
        );
        assert_eq!(resolve_typed_path("", "/", "/"), None);
        assert_eq!(resolve_typed_path("a\0b", "/", "/"), None);
    }

    #[test]
    fn platform_shortcuts_match_their_keystrokes() {
        for k in [
            keys::PARENT,
            keys::OPEN,
            keys::REFRESH,
            keys::EDIT_PATH,
            keys::NEW_FOLDER,
            keys::TOGGLE_HIDDEN,
            "enter",
            "f5",
            "backspace",
        ] {
            let ks = gpui::Keystroke::parse(k).expect("parse");
            assert_eq!(combo(&ks), k);
        }
        if cfg!(target_os = "macos") {
            assert_eq!(keys::PARENT, "cmd-up");
        } else {
            assert_eq!((keys::PARENT, keys::REFRESH), ("alt-up", "ctrl-r"));
        }
    }

    #[test]
    fn terminal_folder_is_used_only_on_the_bound_host() {
        let wd = |host: &str, path: &str| WorkingDir {
            host: host.into(),
            path: path.into(),
        };
        let bound = vec!["10.0.0.5".to_string()];
        assert_eq!(term_folder(None, &bound), TermFolder::Unknown);
        // Connected by IP: the shell's name only matches once `hostname` on the server is known.
        let here = wd("web01", "/var/log");
        assert_eq!(
            term_folder(Some(&here), &bound),
            TermFolder::Elsewhere("web01")
        );
        let bound = vec!["10.0.0.5".to_string(), "web01".to_string()];
        assert_eq!(
            term_folder(Some(&here), &bound),
            TermFolder::Here("/var/log")
        );
        // A nested ssh to another machine is never followed.
        let nested = wd("db02", "/root");
        assert_eq!(
            term_folder(Some(&nested), &bound),
            TermFolder::Elsewhere("db02")
        );
        let anonymous = wd("", "/tmp");
        assert_eq!(
            term_folder(Some(&anonymous), &bound),
            TermFolder::Elsewhere("")
        );
    }

    #[test]
    fn the_servers_own_hostname_replaces_a_typed_alias() {
        // Design review R1 M5: after `hostname` answers, an alias like "web01" no longer matches a nested web01.dev shell.
        assert_eq!(
            bound_after_hostname("web01", "web01.prod.example".into()),
            vec!["web01.prod.example".to_string()]
        );
        // An IP the user connected to stays valid next to the server's name.
        assert_eq!(
            bound_after_hostname("10.0.0.5", "web01".into()),
            vec!["web01".to_string(), "10.0.0.5".to_string()]
        );
        assert_eq!(
            bound_after_hostname("::1", "box".into()),
            vec!["box".to_string(), "::1".to_string()]
        );
        let bound = bound_after_hostname("10.0.0.5", "web01".into());
        let short = WorkingDir {
            host: "10".into(),
            path: "/x".into(),
        };
        assert_eq!(
            term_folder(Some(&short), &bound),
            TermFolder::Elsewhere("10")
        );
    }

    #[test]
    fn cards_are_keyboard_operable_with_a_safe_default() {
        // Tab / arrows move, Enter / Space press, Escape cancels, A toggles apply-to-all.
        assert_eq!(nav_key("tab", false), NavKey::Move(1));
        assert_eq!(nav_key("tab", true), NavKey::Move(-1));
        assert_eq!(nav_key("right", false), NavKey::Move(1));
        assert_eq!(nav_key("left", false), NavKey::Move(-1));
        assert_eq!(nav_key("enter", false), NavKey::Press);
        assert_eq!(nav_key("space", false), NavKey::Press);
        assert_eq!(nav_key("escape", false), NavKey::Cancel);
        assert_eq!(nav_key("a", false), NavKey::ToggleAll);
        assert_eq!(nav_key("x", false), NavKey::Ignored);
        assert_eq!(move_selection(Some(3), 1, 4), Some(0), "wraps");
        assert_eq!(move_selection(Some(0), -1, 4), Some(3));
        assert_eq!(move_selection(None, 1, 2), Some(0));
        assert_eq!(move_selection(None, -1, 2), Some(1));
        // The first button of every card is the safe one (Escape presses it), and it is the default off PROD.
        for id in [CardId::Conflict(1), CardId::Delete(1), CardId::Chmod] {
            let first = card_actions(id)[0];
            assert!(!first.destructive(), "{id:?}");
            assert!(card_actions(id).iter().any(|a| a.destructive()), "{id:?}");
        }
        assert_eq!(default_selection(false), Some(0), "Enter = the safe button");
        assert_eq!(default_selection(true), None, "no Enter default on PROD");
    }

    #[test]
    fn prod_needs_a_second_deliberate_press_for_destructive_actions() {
        for action in [
            CardAction::Overwrite,
            CardAction::Delete,
            CardAction::ChmodApply,
        ] {
            assert_eq!(press_outcome(action, false, None), PressOutcome::Execute);
            assert_eq!(press_outcome(action, true, None), PressOutcome::Arm);
            assert_eq!(
                press_outcome(action, true, Some(action)),
                PressOutcome::Execute
            );
            // Arming one button doesn't arm another.
            assert_eq!(
                press_outcome(action, true, Some(CardAction::Skip)),
                PressOutcome::Arm
            );
        }
        for safe in [
            CardAction::Skip,
            CardAction::Rename,
            CardAction::NewerOnly,
            CardAction::Cancel,
        ] {
            assert_eq!(press_outcome(safe, true, None), PressOutcome::Execute);
        }
    }

    #[test]
    fn permissions_parse_as_octal_only() {
        assert_eq!(parse_octal("755"), Some(0o755));
        assert_eq!(parse_octal(" 0644 "), Some(0o644));
        assert_eq!(parse_octal("4755"), Some(0o4755));
        assert_eq!(parse_octal("888"), None);
        assert_eq!(parse_octal("77777"), None);
        assert_eq!(parse_octal(""), None);
        assert_eq!(parse_octal("rwx"), None);
    }

    #[test]
    fn conflict_cards_name_both_sides_and_the_host() {
        let now = 1_800_000_000u64;
        let card = ConflictCard {
            id: 1,
            name: "app.conf".into(),
            upload: true,
            target: "/etc/app.conf".into(),
            local: (2048, Some((now - 120) as u32)),
            remote: (10, None),
            folder: None,
            from: None,
            two_steps: false,
        };
        let l = conflict_lines(&card, "root@web01:22", now);
        assert_eq!(l.headline, "“app.conf” already exists on root@web01:22");
        assert!(
            l.existing.starts_with("On root@web01:22: 10 B"),
            "{}",
            l.existing
        );
        assert!(l.existing.ends_with("date unknown"), "{}", l.existing);
        assert!(
            l.incoming
                .starts_with("Uploading from this computer: 2.0 KB"),
            "{}",
            l.incoming
        );
        let down = ConflictCard {
            upload: false,
            ..card
        };
        // S8.05 (BUG-043): a download names the host it comes from.
        let l = conflict_lines(&down, "root@web01:22", now);
        assert_eq!(
            l.headline,
            "“app.conf” from root@web01:22 already exists on your computer"
        );
        assert!(
            l.existing.starts_with("On this computer: 2.0 KB"),
            "{}",
            l.existing
        );
        assert!(
            l.incoming
                .starts_with("Downloading from root@web01:22: 10 B"),
            "{}",
            l.incoming
        );
    }

    /// Remote names are data: a bidi override in a file name can't reorder the card's question.
    #[test]
    fn conflict_cards_show_control_and_bidi_characters_in_names() {
        let card = ConflictCard {
            id: 1,
            name: "invoice\u{202E}fdp.exe".into(),
            upload: false,
            target: "/Users/me/Downloads/invoice\u{202E}fdp.exe".into(),
            local: (1, None),
            remote: (1, None),
            folder: None,
            from: None,
            two_steps: false,
        };
        let l = conflict_lines(&card, "u@h:22", 0);
        assert!(!l.headline.contains('\u{202E}'), "{}", l.headline);
        assert!(!conflict_target_line(&card, 200).contains('\u{202E}'));
    }

    /// S8.05 (BUG-043): the destination keeps the file name whole and shortens only the folder part.
    #[test]
    fn the_conflict_destination_keeps_the_file_name_whole() {
        let card = ConflictCard {
            id: 1,
            name: "small.txt".into(),
            upload: false,
            target: "/Users/someone/Library/Mobile Documents/Downloads/2026/small.txt".into(),
            local: (1, None),
            remote: (1, None),
            folder: None,
            from: None,
            two_steps: false,
        };
        // Fits: shown whole.
        assert_eq!(conflict_target_line(&card, 200), card.target);
        // A narrow dock: folder shortened in the middle, name whole, exactly the budget.
        let short = conflict_target_line(&card, 30);
        assert!(short.ends_with("/small.txt"), "{short}");
        assert!(short.starts_with("/Users"), "{short}");
        assert!(short.contains('…'), "{short}");
        assert_eq!(short.width(), 30, "{short}");
        // Narrower than the name plus a little folder: the name still shows whole.
        assert_eq!(conflict_target_line(&card, 12), "…/small.txt");
        assert_eq!(conflict_target_line(&card, 4), "…/small.txt");
        // Windows local paths split at backslashes too.
        let win = ConflictCard {
            target: r"C:\Users\someone\Downloads\nested\folder\report-final.xlsx".into(),
            ..card
        };
        let w = conflict_target_line(&win, 32);
        assert!(
            w.ends_with(r"\report-final.xlsx") && w.starts_with("C:"),
            "{w}"
        );
        // The dock's column budget grows with its width and never collapses.
        assert!(card_path_cols(600.0) > card_path_cols(300.0));
        assert_eq!(card_path_cols(0.0), 16);
    }

    /// S8.05 (BUG-043): Esc is the safe choice for every card, also while the keyboard is on the list.
    #[test]
    fn escape_in_the_list_answers_the_card_with_its_safe_button() {
        assert_eq!(list_escape(None), None, "no card: Esc clears the selection");
        assert_eq!(
            list_escape(Some(CardId::Conflict(7))),
            Some(CardAction::Skip)
        );
        assert_eq!(
            list_escape(Some(CardId::Delete(1))),
            Some(CardAction::Cancel)
        );
        assert_eq!(list_escape(Some(CardId::Chmod)), Some(CardAction::Cancel));
        for id in [CardId::Conflict(1), CardId::Delete(1), CardId::Chmod] {
            let safe = list_escape(Some(id)).expect("a card");
            assert!(!safe.destructive(), "{id:?}");
            // On PROD too, Esc acts at once: it never arms.
            assert_eq!(press_outcome(safe, true, None), PressOutcome::Execute);
            assert_eq!(conflict_choice(safe), ConflictChoice::Skip);
        }
    }

    /// The card's key hint promises Esc only where Esc reaches it; elsewhere it says how to get the keys.
    #[test]
    fn the_card_hint_says_where_the_keys_work() {
        for prod in [false, true] {
            assert!(card_hint_text(prod, true).contains("Esc is the safe choice"));
            let away = card_hint_text(prod, false);
            assert!(away.starts_with("Click the card"), "{away}");
        }
        assert!(card_hint_text(true, true).contains("second press on PROD"));
    }
}

/// Edit in a local editor (SFTP-006): the panel's keyboard and card rules, on a connection without an engine.
/// Tests: text that comes without a key press of its own, as from an input method, the emoji panel, dictation or
/// Windows' `VK_PACKET`: the key listeners see nothing they could type, the window's input handler gets the text.
#[cfg(test)]
pub(crate) fn text_without_a_key(text: &str, cx: &mut gpui::VisualTestContext) {
    let keystroke = gpui::Keystroke {
        modifiers: Modifiers {
            control: true,
            alt: true,
            ..Modifiers::default()
        },
        key: "packet".into(),
        key_char: Some(text.into()),
    };
    cx.update(|window, cx| window.dispatch_keystroke(keystroke, cx));
    cx.run_until_parked();
}

#[cfg(test)]
impl FilesPanel {
    /// F2 on its file, the keyboard in the field.
    pub(crate) fn rename_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.list
            .select(self.list.position_of("app.conf").expect("file"));
        self.begin_rename(window, cx);
        assert!(self.rename.is_some());
    }

    /// What is in the field of an open rename.
    pub(crate) fn renaming_for_test(&self, cx: &App) -> Option<String> {
        self.rename.as_ref().map(|r| r.1.typed(cx))
    }

    pub(crate) fn terminal_folder_for_test(&self) -> Option<String> {
        self.term_cwd.as_ref().map(|w| w.path.clone())
    }
}

/// A panel with a folder in it and no engine behind it.
#[cfg(test)]
pub(crate) fn panel_for_picture(cx: &mut App) -> Entity<FilesPanel> {
    let copies = std::env::temp_dir().join("myxterm-files-picture.noindex");
    let fc = cx.new(|_| FileConn::for_test("ops@web-1.example.test", None, Conn::Ready, copies));
    let target = SshTarget {
        host: "web-1.example.test".into(),
        ..Default::default()
    };
    let file = |name: &str, is_dir| myxterm_files::FileEntry {
        name: name.into(),
        is_dir,
        is_symlink: false,
        size: 48_213,
        mtime: Some(1_700_000_000),
        permissions: Some(if is_dir { 0o40755 } else { 0o100644 }),
    };
    let files = vec![file("logs", true), file("app.conf", false)];
    cx.new(|cx| {
        let mut p = FilesPanel::new(fc, &target, cx);
        p.list.set_listing("/srv/app".into(), files, None);
        p
    })
}

#[cfg(test)]
#[path = "root_panel_tests.rs"]
mod root_panel_tests;

#[cfg(test)]
mod edit_ui_tests {
    use super::*;
    use crate::edit_copy::{EditAsk, Origin};
    use gpui::{TestAppContext, VisualTestContext};
    use myxterm_files::{EditBaseline, FileEntry};
    use std::path::Path;

    /// The terminal pane around the dock: holds the keyboard when the panel doesn't.
    struct Host {
        panel: Entity<FilesPanel>,
        focus: FocusHandle,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            // What a window's root does with the keys.
            crate::held_key::guard(div().key_context("Workspace"))
                // Bound to Tab where no card walks its own buttons.
                .on_action(|_: &crate::FocusNextControl, _, _| {})
                .on_action(|_: &crate::FocusPrevControl, _, _| {})
                .size_full()
                .flex()
                .track_focus(&self.focus)
                .child(self.panel.clone())
        }
    }

    pub(super) struct Open<'a> {
        pub(super) panel: Entity<FilesPanel>,
        pub(super) fc: Entity<FileConn>,
        pub(super) cx: &'a mut VisualTestContext,
        pub(super) dir: PathBuf,
    }

    impl Drop for Open<'_> {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    pub(super) fn open(cx: &mut TestAppContext, prod: bool) -> Open<'_> {
        let dir = std::env::temp_dir().join(format!(
            "myxterm-edit-ui-{}-{}",
            std::process::id(),
            crate::edit_copy::random_hex().expect("random")
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let root = dir.join("edit.noindex");
        let (host, cx) = cx.add_window_view(|window, cx| {
            let fc = cx.new(|_| {
                FileConn::for_test(
                    "ops@files.example",
                    prod.then(|| "prod".to_string()),
                    Conn::Ready,
                    root,
                )
            });
            let target = SshTarget {
                host: "files.example".into(),
                ..Default::default()
            };
            let panel = cx.new(|cx| FilesPanel::new(fc, &target, cx));
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            Host { panel, focus }
        });
        cx.run_until_parked();
        let panel = host.read_with(cx, |h, _| h.panel.clone());
        let fc = panel.read_with(cx, |p, _| p.fc.clone());
        Open { panel, fc, cx, dir }
    }

    /// The reason under a greyed menu row ran out of the window's edge in one line (seen on rc.10).
    #[gpui::test]
    fn a_long_tooltip_has_lines_and_a_short_one_none(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        let mut size_of = |text: &str| {
            let text = SharedString::from(text.to_string());
            cx.draw(
                gpui::point(px(0.0), px(0.0)),
                gpui::AvailableSpace::min_size(),
                |_, cx| gpui::AnyView::from(cx.new(|_| Tip { text, keys: &[] })).into_any_element(),
            );
            cx.debug_bounds("tip-text").expect("drawn").size
        };
        let short = size_of("Close the tab");
        let long = size_of(crate::admin_launch::writable_text());
        assert!(short.width < px(TIP_WIDE));
        assert_eq!(long.width, px(TIP_WIDE));
        assert!(
            long.height >= short.height * 3.0,
            "it wraps: {short:?} {long:?}"
        );
    }

    /// CONTAINERS_R1 M5: the Files panel of a tab in a container says whose files these are, and nothing the terminal
    /// says about folders moves it, whatever host name it gives.
    #[gpui::test]
    fn files_of_a_container_tab_never_follow_it(cx: &mut TestAppContext) {
        let o = open(cx, false);
        let report = |path: &str| WorkingDir {
            host: "files.example".into(),
            path: path.into(),
        };
        o.panel.update(o.cx, |p, cx| {
            p.toggle_follow(cx);
            assert!(p.follow, "the host's own terminal is followed");
            p.set_terminal_cwd(report("/etc"), cx);
            assert_eq!(p.term_cwd, Some(report("/etc")));
        });
        assert!(o.cx.debug_bounds("files-not-container").is_none());
        o.panel.update(o.cx, |p, cx| {
            p.toggle_follow(cx);
            (p.term_cwd, p.osc7_seen) = (None, false);
            p.container = Some("nginx".into());
            p.toggle_follow(cx);
            assert!(!p.follow);
            p.set_terminal_cwd(report("/etc"), cx);
            assert_eq!(p.term_cwd, None);
            cx.notify();
        });
        o.cx.run_until_parked();
        assert!(o.cx.debug_bounds("files-not-container").is_some());
    }

    pub(super) fn entry(name: &str, is_dir: bool, size: u64) -> FileEntry {
        FileEntry {
            name: name.into(),
            is_dir,
            is_symlink: false,
            size,
            mtime: Some(1_700_000_000),
            permissions: Some(if is_dir { 0o40755 } else { 0o100644 }),
        }
    }

    /// A copy of /srv/app/app.conf (`a=1\n`) as the engine leaves it after the download; returns its key.
    fn tracked(o: &mut Open) -> (u64, PathBuf) {
        o.fc.update(o.cx, |c, _| {
            let origin = Origin {
                host: c.label.clone(),
                server_name: None,
            };
            let t = c
                .edits
                .start("/srv/app/app.conf", "app.conf", origin)
                .expect("copy dir");
            std::fs::write(t.file(), b"a=1\n").expect("write copy");
            let sha = crate::edit_copy::sha256_file(t.file()).expect("hash");
            t.downloaded(EditBaseline {
                path: "/srv/app/app.conf".into(),
                size: 4,
                mtime: Some(1_700_000_000),
                sha256: sha,
                uid: Some(1000),
                gid: Some(1000),
                permissions: Some(0o100644),
            });
            (t.key, t.file().to_path_buf())
        })
    }

    /// The editor saved a new version and MyXterm looked (window activation, Files focus or Check now).
    fn saved_in_editor(o: &mut Open, file: &Path) {
        std::fs::write(file, b"a=2 more\n").expect("save");
        o.fc.update(o.cx, |c, cx| c.check_edits(cx));
        o.cx.run_until_parked();
        o.cx.update(|window, _| window.refresh());
        o.cx.run_until_parked();
    }

    fn uploads(o: &mut Open, key: u64) -> u32 {
        o.fc.read_with(o.cx, |c, _| c.edits.get(key).map_or(0, |t| t.uploads))
    }

    pub(super) fn top(o: &mut Open) -> Option<CardId> {
        o.panel.read_with(o.cx, |p, _| p.nav.id)
    }

    pub(super) fn press(o: &mut Open, action: CardAction) {
        let panel = o.panel.clone();
        o.cx.update(|window, cx| panel.update(cx, |p, cx| p.press(action, window, cx)));
        o.cx.run_until_parked();
    }

    /// Every edit card names the host and the full path; an emptied file is called out; a failure keeps the copy.
    #[test]
    fn edit_card_texts_name_host_path_and_empty_saves() {
        let l = edit_save_lines("app.conf", "/srv/app/app.conf", "ops@files.example", 4, 0);
        assert!(
            l[0].contains("/srv/app/app.conf") && l[0].contains("ops@files.example"),
            "{l:?}"
        );
        assert!(l[1].contains('\u{2192}'), "{l:?}");
        assert!(l.iter().any(|s| s.contains("now empty")), "{l:?}");
        assert_eq!(edit_save_lines("a", "/a", "h", 1, 2).len(), 2);
        let f = edit_state_line(&EditState::Failed("permission denied".into()));
        assert!(f.starts_with("not uploaded: permission denied"), "{f}");
        assert!(f.contains("kept"), "{f}");
        assert!(CardAction::Upload.destructive() && CardAction::Discard.destructive());
        assert!(!CardAction::NotNow.destructive() && !CardAction::KeepMine.destructive());
        // Esc / the first button is always the safe one.
        for id in [
            CardId::EditSave(1),
            CardId::EditAsk(1, AskKind::Changed),
            CardId::EditAsk(1, AskKind::Missing),
            CardId::EditAsk(1, AskKind::Retargeted),
            CardId::EditAsk(1, AskKind::Owner),
            CardId::EditDiscard(1),
        ] {
            assert!(!card_actions(id)[0].destructive(), "{id:?}");
        }
        assert_eq!(
            card_actions(CardId::EditAsk(1, AskKind::Retargeted)),
            &[CardAction::KeepMine]
        );
    }

    /// BUG-161 (QA B45: Windows 10 at 200 %, a split PROD tab, the dock on an empty folder): the empty-folder message
    /// never runs under the item-count footer, from a roomy dock down to one barely taller than its chrome. It keeps
    /// to the space above the footer and scrolls there.
    #[gpui::test]
    fn the_empty_folder_message_never_overlaps_the_footer(cx: &mut TestAppContext) {
        let o = &mut open(cx, false);
        let panel = o.panel.clone();
        o.cx.update(|_, cx| {
            panel.update(cx, |p, _| {
                p.list.set_listing("/srv/empty".into(), Vec::new(), None);
            })
        });
        for (w, h) in [
            (420.0, 700.0),
            (300.0, 320.0),
            (240.0, 230.0),
            (200.0, 190.0),
        ] {
            o.cx.simulate_resize(gpui::size(px(w), px(h)));
            o.cx.run_until_parked();
            o.cx.simulate_mouse_move(gpui::point(px(1.0), px(1.0)), None, gpui::Modifiers::none());
            let footer = o.cx.debug_bounds("files-footer").expect("footer drawn");
            let empty =
                o.cx.debug_bounds("files-empty")
                    .expect("empty-folder message drawn");
            assert!(
                empty.bottom() <= footer.top() + px(0.5),
                "{w}x{h}: message {empty:?} runs under the footer {footer:?}"
            );
            assert!(
                footer.bottom() <= px(h) + px(0.5),
                "{w}x{h}: footer {footer:?} off the dock"
            );
        }
    }

    /// BUG-232: 285 px is the dock of a 950 px window at 150 %; its last toolbar buttons were cut off.
    #[gpui::test]
    fn a_narrow_dock_shows_every_toolbar_button(cx: &mut TestAppContext) {
        let o = &mut open(cx, false);
        for w in [380.0, 285.0, 200.0] {
            o.cx.simulate_resize(gpui::size(px(w), px(600.0)));
            o.cx.run_until_parked();
            let last = o.cx.debug_bounds("files-hidden").expect("drawn");
            assert!(last.right() <= px(w), "{w}: {last:?}");
            assert_eq!(last.size.height, px(24.0), "{w}");
        }
    }

    // ---- Several entries (issues #369, #326; FABLE_FILES_MULTI) ----

    #[test]
    fn a_batch_is_started_whole_or_not_at_all() {
        assert!(batch_fits(MAX_QUEUED_TRANSFERS, 0).is_ok());
        assert!(batch_fits(10, MAX_QUEUED_TRANSFERS - 10).is_ok());
        let why = batch_fits(1500, 0).expect_err("over the queue cap");
        assert!(
            why.contains("1500") && why.contains("nothing was started"),
            "{why}"
        );
        assert!(batch_fits(1, MAX_QUEUED_TRANSFERS).is_err());
        assert_eq!(selection_status(3, 120, 0), "3 of 120 selected");
        assert_eq!(selection_status(1, 2, 2048), "1 of 2 selected · 2.0 KB");
    }

    #[test]
    fn the_toggle_modifier_is_cmd_on_macos_and_ctrl_elsewhere() {
        let cmd = Modifiers {
            platform: true,
            ..Default::default()
        };
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        assert_eq!(toggle_modifier(&cmd), cfg!(target_os = "macos"));
        assert_eq!(toggle_modifier(&ctrl), !cfg!(target_os = "macos"));
        assert!(!toggle_modifier(&Modifiers::default()));
    }

    /// A delete card holds what it showed; a listing where any of it is gone or changed kind no longer matches.
    #[test]
    fn a_delete_card_matches_only_the_listing_it_showed() {
        let d = DeleteConfirm {
            dir: "/srv".into(),
            items: vec![entry("a.log", false, 1), entry("old", true, 0)],
            generation: 1,
            count: None,
        };
        assert_eq!(d.folders(), 1);
        let same = vec![
            entry("a.log", false, 9),
            entry("old", true, 0),
            entry("new", false, 1),
        ];
        assert!(d.still_matches(&same), "other entries and sizes may change");
        assert!(!d.still_matches(&[entry("old", true, 0)]), "a.log is gone");
        assert!(
            !d.still_matches(&[entry("a.log", true, 0), entry("old", true, 0)]),
            "a.log is a folder now"
        );
    }

    fn listed(o: &mut Open, names: &[(&str, bool)]) {
        let panel = o.panel.clone();
        let entries: Vec<FileEntry> = names.iter().map(|(n, d)| entry(n, *d, 10)).collect();
        o.cx.update(|window, cx| {
            panel.update(cx, |p, cx| {
                p.list.set_listing("/srv".into(), entries, None);
                window.focus(&p.list_focus, cx);
            })
        });
        o.cx.run_until_parked();
    }

    /// A question about a file that exists already is above the list of transfers, whole with its four buttons, however many
    /// of them run. In a low panel it scrolls, and nothing of it is cut off at the panel's end.
    #[gpui::test]
    fn a_question_is_seen_whole_or_scrolls(cx: &mut TestAppContext) {
        let o = &mut open(cx, false);
        listed(o, &[("a", false), ("b", false)]);
        o.fc.update(o.cx, |c, cx| {
            let items = (1..=40).map(|id| (id, format!("copy-{id}"), 10)).collect();
            let copy = myxterm_files::Mode::Copy;
            c.transfers.started(items, true, copy, "/srv".into());
            c.transfers.conflicts.push(ConflictCard {
                id: 1,
                name: "copy-1".into(),
                upload: true,
                target: "/srv/copy-1".into(),
                local: (1, None),
                remote: (2, None),
                folder: None,
                from: None,
                two_steps: false,
            });
            cx.notify();
        });
        for (w, h, whole) in [
            (380.0, 800.0, true),
            (246.0, 800.0, true),
            (246.0, 340.0, false),
            (380.0, 800.0, true),
        ] {
            o.cx.simulate_resize(gpui::size(px(w), px(h)));
            o.cx.run_until_parked();
            let question = o.cx.debug_bounds("transfers-question").expect("asked");
            let last = o.cx.debug_bounds("card-button-3").expect("four buttons");
            assert!(question.bottom() <= px(h), "{w} x {h}: {question:?}");
            assert_eq!(last.bottom() <= question.bottom(), whole, "{w} x {h}");
            assert!(question.size.height >= px(72.0), "{w} x {h}: {question:?}");
        }
    }

    /// XFER-106: what an upload left when its connection was lost is offered for deletion, which asks as always.
    #[gpui::test]
    fn the_folder_of_a_broken_upload_is_offered_for_deletion(cx: &mut TestAppContext) {
        let o = &mut open(cx, false);
        let left = ".tar.myxterm-0123456789abcdef01234567.part";
        let offered = |o: &mut Open| {
            o.panel
                .read_with(o.cx, |p, cx| p.broken_uploads(cx))
                .into_iter()
                .map(|e| e.name)
                .collect::<Vec<_>>()
        };
        listed(o, &[("a", false), (".tar.myxterm-1.part", true)]);
        assert!(offered(o).is_empty());
        // A file of that name isn't one, and hidden names needn't be shown.
        listed(o, &[("a", false), (left, false)]);
        assert!(offered(o).is_empty());
        listed(o, &[("a", false), (left, true)]);
        assert_eq!(offered(o), [left]);
        o.panel.update(o.cx, |_, cx| cx.notify());
        o.cx.run_until_parked();
        let at =
            o.cx.debug_bounds("broken-uploads-delete")
                .expect("a button");
        o.cx.simulate_click(at.center(), gpui::Modifiers::none());
        let asks = o.panel.read_with(o.cx, |p, _| p.test_delete_card());
        assert_eq!(asks, Some(vec![left.to_string()]));
    }

    fn marked(o: &mut Open) -> Vec<String> {
        o.panel.read_with(o.cx, |p, _| {
            p.list.targets().into_iter().map(|e| e.name).collect()
        })
    }

    fn app_keys(o: &mut Open) {
        o.cx.update(|_, cx| {
            crate::bindings(cx);
            crate::text_input::bind_keys(cx);
        });
    }

    /// "report.txt" with F2 pressed on it, and the app's own keys.
    fn renaming(o: &mut Open) -> Entity<TextInput> {
        app_keys(o);
        listed(o, &[("report.txt", false)]);
        o.cx.simulate_keystrokes("down down f2");
        let input = (o.panel).read_with(o.cx, |p, _| p.rename.as_ref().map(|r| r.1.input.clone()));
        input.expect("renaming")
    }

    fn text_of(input: &Entity<TextInput>, o: &mut Open) -> String {
        input.read_with(o.cx, |i, _| i.text())
    }

    /// BUG-243: only `key_char` of a key press got into the names of the Files panel. Every field of it takes text that
    /// comes any other way, and never a control character.
    #[gpui::test]
    fn names_take_text_that_comes_without_a_key(cx: &mut TestAppContext) {
        let o = &mut open(cx, false);
        let input = renaming(o);
        text_without_a_key(" 報告", o.cx);
        assert_eq!(
            text_of(&input, o),
            "report 報告.txt",
            "before the extension"
        );
        text_without_a_key("\u{1b}😀\n", o.cx);
        o.cx.simulate_input("é");
        assert_eq!(text_of(&input, o), "report 報告😀é.txt");
        o.cx.simulate_keystrokes("enter");
        o.panel.read_with(o.cx, |p, _| {
            assert!(p.rename.is_none());
            assert_eq!(p.reselect.as_deref(), Some("report 報告😀é.txt"));
        });

        type Begin = fn(&mut FilesPanel, &mut Window, &mut Context<FilesPanel>);
        type Shown = fn(&FilesPanel) -> Option<&Field>;
        let fields: [(Begin, Shown, &str); 3] = [
            (
                FilesPanel::begin_new_folder,
                |p| p.new_folder.as_ref(),
                "新",
            ),
            (
                FilesPanel::begin_path_edit,
                |p| p.path_field.as_ref(),
                "/srv新",
            ),
            (
                |p, window, cx| {
                    p.scp_field = Some(Field::new("", "", cx));
                    p.conn = Conn::Scp("no SFTP".into());
                    window.focus(&p.scp_field.as_ref().expect("field").focus, cx);
                },
                |p| p.scp_field.as_ref(),
                "新",
            ),
        ];
        for (begin, field, want) in fields {
            let panel = o.panel.clone();
            o.cx.update(|window, cx| {
                panel.update(cx, |p, cx| {
                    p.loading = false;
                    begin(p, window, cx);
                    cx.notify();
                })
            });
            o.cx.run_until_parked();
            text_without_a_key("新", o.cx);
            let typed = (o.panel).read_with(o.cx, |p, cx| field(p).expect("open").typed(cx));
            assert_eq!(typed, want);
        }
    }

    /// The digits of the permissions dialog too, and its boxes follow them.
    #[gpui::test]
    fn permissions_follow_text_that_comes_without_a_key(cx: &mut TestAppContext) {
        let o = &mut open(cx, false);
        app_keys(o);
        listed(o, &[("a", false)]);
        o.cx.simulate_keystrokes("down down");
        o.cx.simulate_keystrokes(keys::PERMISSIONS);
        o.cx.simulate_keystrokes(keys::SELECT_ALL);
        text_without_a_key("600", o.cx);
        let mode = (o.panel).read_with(o.cx, |p, _| p.chmod.as_ref().map(|c| c.mode));
        assert_eq!(mode, Some(0o600));
    }

    /// BUG-243: what an input method composes is shown in the name while it does, and it is told where the caret is.
    #[gpui::test]
    fn a_composed_name_is_shown_at_the_caret(cx: &mut TestAppContext) {
        use gpui::EntityInputHandler as _;
        let o = &mut open(cx, false);
        let input = renaming(o);
        let mark = |text: &str, o: &mut Open| {
            o.cx.update(|window, cx| {
                input.update(cx, |i, cx| {
                    i.replace_and_mark_text_in_range(None, text, None, window, cx)
                })
            });
            o.cx.run_until_parked();
            o.cx.update(|window, cx| {
                input.update(cx, |i, cx| {
                    let marked = i.marked_text_range(window, cx).expect("composing");
                    let field = i.painted_bounds().expect("drawn");
                    let at = i.bounds_for_range(marked.end..marked.end, field, window, cx);
                    (marked, field, at.expect("the caret's place"))
                })
            })
        };
        let (marked, field, first) = mark("ni\r", o);
        assert_eq!(text_of(&input, o), "reportni.txt");
        assert_eq!(marked, 6..8);
        assert!(first.left() > field.left() && first.right() < field.right());
        let (_, _, later) = mark("nihao", o);
        assert!(later.left() > first.left(), "it moves along");
        text_without_a_key("你好", o.cx);
        assert_eq!(text_of(&input, o), "report你好.txt");
        let composing =
            o.cx.update(|window, cx| input.update(cx, |i, cx| i.marked_text_range(window, cx)));
        assert_eq!(composing, None);
    }

    /// BUG-057 and the keys the fields have always had: Select All, then typing replaces; the clipboard; caret moves by
    /// word; a Tab is no text; Escape leaves the name alone.
    #[gpui::test]
    fn a_names_editing_keys_stay_in_the_field(cx: &mut TestAppContext) {
        let o = &mut open(cx, false);
        let input = renaming(o);
        let (copy, cut, paste) = (
            crate::platform::key("cmd-c", "ctrl-c"),
            crate::platform::key("cmd-x", "ctrl-x"),
            crate::platform::key("cmd-v", "ctrl-v"),
        );
        let word = crate::platform::key("alt", "ctrl");
        let mut text = |keys: &str, typed: &str| {
            o.cx.simulate_keystrokes(keys);
            o.cx.simulate_input(typed);
            input.read_with(o.cx, |i, _| i.text())
        };
        assert_eq!(text("up", "x"), "xreport.txt");
        assert_eq!(text("down", "y"), "xreport.txty");
        assert_eq!(text("shift-backspace backspace", ""), "xreport.tx");
        assert_eq!(text(&format!("{word}-left"), "_"), "xreport._tx");
        assert_eq!(text("backspace", ""), "xreport.tx");
        assert_eq!(
            text(&format!("{word}-left {word}-right"), "1"),
            "xreport1.tx"
        );
        assert_eq!(text(&format!("{word}-backspace"), ""), ".tx");
        assert_eq!(text(keys::SELECT_ALL, "new"), "new");
        assert_eq!(text(&format!("{} {cut}", keys::SELECT_ALL), ""), "");
        assert_eq!(text(&format!("{paste} {paste}"), ""), "newnew");
        assert_eq!(
            text(&format!("{} {copy} left", keys::SELECT_ALL), "a"),
            "anewnew"
        );
        // The first line of the clipboard, its spaces too.
        o.cx.write_to_clipboard(ClipboardItem::new_string(" (copy)\nb".into()));
        o.cx.simulate_keystrokes(&format!("end {paste}"));
        assert_eq!(text_of(&input, o), "anewnew (copy)");
        o.cx.simulate_keystrokes(keys::SELECT_ALL);
        o.cx.simulate_keystrokes("tab");
        text_without_a_key("\t", o.cx);
        assert_eq!(
            text_of(&input, o),
            "anewnew (copy)",
            "a Tab deletes nothing"
        );
        o.cx.simulate_keystrokes("escape");
        o.panel.read_with(o.cx, |p, _| {
            assert!(p.rename.is_none() && p.reselect.is_none());
            assert!(p.path_field.is_none() && p.new_folder.is_none());
        });
        let list = o.panel.read_with(o.cx, |p, _| p.list_focus.clone());
        assert!(o.cx.update(|window, _| list.is_focused(window)));
    }

    /// Keyboard selection in the dock: Select all, Shift+arrows, Space, Esc.
    #[gpui::test]
    fn the_dock_selects_several_from_the_keyboard(cx: &mut TestAppContext) {
        let o = &mut open(cx, false);
        listed(o, &[("a", false), ("b", false), ("c", false), ("d", true)]);
        // Rows: 0 `..`, 1 d, 2 a, 3 b, 4 c.
        o.cx.simulate_keystrokes("down down down");
        o.cx.simulate_keystrokes("shift-down shift-down");
        assert_eq!(marked(o), ["a", "b", "c"]);
        o.cx.simulate_keystrokes("space");
        assert_eq!(marked(o), ["a", "b"], "Space takes the cursor's entry out");
        o.cx.simulate_keystrokes("up up up space");
        assert_eq!(marked(o), ["d", "a", "b"], "and puts another in");
        o.cx.simulate_keystrokes("escape");
        assert_eq!(marked(o), ["d"], "Esc clears the marks; the cursor stays");
        o.cx.simulate_keystrokes(keys::SELECT_ALL);
        assert_eq!(marked(o), ["d", "a", "b", "c"], "`..` is never selected");
        // Rename and permissions want one item.
        o.cx.simulate_keystrokes("f2");
        let (renaming, notice) = o
            .panel
            .read_with(o.cx, |p, _| (p.rename.is_some(), p.notice.clone()));
        assert!(!renaming);
        assert!(notice.is_some_and(|n| n.contains("one item")));
    }

    /// BUG-230: on Windows and Linux Ctrl+Shift+N in the list opened New session (an app-wide key), and Ctrl+C, which the
    /// menu names, did nothing.
    #[gpui::test]
    fn the_lists_keys_win_over_the_apps_off_macos(cx: &mut TestAppContext) {
        cx.update(|cx| cx.bind_keys(crate::key_bindings_for(false)));
        let o = &mut open(cx, false);
        listed(o, &[("a", false), ("b", false)]);
        o.cx.simulate_keystrokes("down down ctrl-c");
        let copied = o.cx.read_from_clipboard().and_then(|c| c.text());
        assert_eq!(copied.as_deref(), Some("/srv/a"));
        o.cx.simulate_keystrokes("ctrl-shift-n");
        assert!(o.panel.read_with(o.cx, |p, _| p.new_folder.is_some()));
    }

    /// BUG-241 and BUG-234: Tab reaches the card's buttons, also from the list as the card's hint says, and one held
    /// Enter arms Delete on PROD but never confirms it.
    #[gpui::test]
    fn a_held_enter_arms_delete_and_never_confirms_it(cx: &mut TestAppContext) {
        let o = &mut open(cx, true);
        o.cx.update(|_, cx| crate::bindings(cx));
        let armed = |o: &mut Open| {
            o.panel
                .read_with(o.cx, |p, _| (p.nav.armed, p.confirm_delete.is_some()))
        };
        for marked in [true, false] {
            listed(o, &[("a", false), ("b", false)]);
            // Past "..".
            o.cx.simulate_keystrokes("down down");
            o.cx.simulate_keystrokes(keys::DELETE);
            o.cx.simulate_keystrokes("tab");
            assert_eq!(o.panel.read_with(o.cx, |p, _| p.nav.selected), Some(0));
            // Back on the list: Tab goes on with the card.
            let list = o.panel.read_with(o.cx, |p, _| p.list_focus.clone());
            o.cx.update(|window, cx| window.focus(&list, cx));
            o.cx.simulate_keystrokes("tab");
            assert_eq!(o.panel.read_with(o.cx, |p, _| p.nav.selected), Some(0));
            o.cx.simulate_keystrokes("tab shift-tab tab");
            assert_eq!(o.panel.read_with(o.cx, |p, _| p.nav.selected), Some(1));
            crate::held_key::hold("enter", marked, o.cx);
            assert_eq!(armed(o), (Some(CardAction::Delete), true), "{marked}");
            crate::held_key::hold("space", marked, o.cx);
            assert_eq!(armed(o), (None, false), "a new press answers ({marked})");
        }
    }

    /// BUG-234: now that Tab stays on the card, "Shift+Tab, Enter" typed for the list at the moment a question comes up
    /// must not replace the file. The question after an answered one takes keys at once.
    #[gpui::test]
    fn keys_typed_for_the_list_answer_no_question(cx: &mut TestAppContext) {
        let o = &mut open(cx, false);
        o.cx.update(|_, cx| crate::bindings(cx));
        listed(o, &[("a", false)]);
        let ask = |ids: &[u64], o: &mut Open| {
            o.fc.update(o.cx, |c, cx| {
                c.transfers.conflicts = (ids.iter())
                    .map(|&id| ConflictCard {
                        id,
                        name: "a".into(),
                        upload: true,
                        target: "/srv/a".into(),
                        local: (1, None),
                        remote: (2, None),
                        folder: None,
                        from: None,
                        two_steps: false,
                    })
                    .collect();
                // The card is in the transfers list, which shows while something is there.
                c.transfers.paused = true;
                cx.notify();
            });
            o.cx.run_until_parked();
        };
        let later = |ms: u64, o: &mut Open| {
            o.cx.executor()
                .advance_clock(std::time::Duration::from_millis(ms))
        };
        let at = |o: &mut Open| o.panel.read_with(o.cx, |p, _| (p.nav.id, p.nav.selected));
        ask(&[1, 2], o);
        let first = Some(CardId::Conflict(1));
        assert_eq!(at(o), (first, Some(0)));
        for _ in 0..3 {
            o.cx.simulate_keystrokes("shift-tab enter");
            assert_eq!(at(o), (first, Some(0)), "typed for the list");
            later(300, o);
        }
        later(300, o);
        o.cx.simulate_keystrokes("shift-tab");
        let last = CONFLICT_ACTIONS.len() - 1;
        assert_eq!(at(o), (first, Some(last)));
        // Answered: the next question follows, and the same keys work on it at once.
        o.panel.update_in(o.cx, |p, window, cx| {
            p.press(CONFLICT_ACTIONS[0], window, cx)
        });
        ask(&[2], o);
        assert_eq!(at(o), (Some(CardId::Conflict(2)), Some(0)));
        o.cx.simulate_keystrokes("shift-tab");
        assert_eq!(at(o).1, Some(last));
    }

    /// One card for the whole selection; on PROD the button needs a second press; moving the selection while the card
    /// is open drops it, and so does a listing in which a selected entry changed kind (M2).
    #[gpui::test]
    fn deleting_several_is_one_card_bound_to_what_it_showed(cx: &mut TestAppContext) {
        let o = &mut open(cx, true);
        listed(o, &[("a", false), ("b", false), ("c", false)]);
        o.cx.simulate_keystrokes(keys::SELECT_ALL);
        o.cx.simulate_keystrokes(keys::DELETE);
        let card = o.panel.read_with(o.cx, |p, _| p.confirm_delete.clone());
        let card = card.expect("a delete card");
        assert_eq!(card.dir, "/srv");
        assert_eq!(card.items.len(), 3);
        assert_eq!(card.count, Some((3, false)), "files only: no count needed");
        assert!(matches!(top(o), Some(CardId::Delete(_))));
        // PROD: the first press only arms.
        press(o, CardAction::Delete);
        assert!(o.panel.read_with(o.cx, |p, _| p.confirm_delete.is_some()));
        press(o, CardAction::Delete);
        let (gone, marks) = o.panel.read_with(o.cx, |p, _| {
            (p.confirm_delete.is_none(), p.list.marked.len())
        });
        assert!(gone && marks == 0);

        // The card has the keyboard (arrows move between its buttons); a click that changes the selection drops it.
        listed(o, &[("a", false), ("b", false), ("c", false)]);
        o.cx.simulate_keystrokes(keys::SELECT_ALL);
        o.cx.simulate_keystrokes(keys::DELETE);
        o.cx.simulate_keystrokes("shift-up");
        assert!(o.panel.read_with(o.cx, |p, _| p.confirm_delete.is_some()));
        let panel = o.panel.clone();
        o.cx.update(|window, cx| {
            panel.update(cx, |p, cx| {
                p.row_pressed(Side::Remote, 2, 1, Modifiers::default(), window, cx)
            })
        });
        o.cx.run_until_parked();
        assert!(o.panel.read_with(o.cx, |p, _| p.confirm_delete.is_none()));
        assert_eq!(marked(o), ["b"], "a plain click selects one");

        // A refresh in which `b` became a folder drops the card and says nothing was deleted.
        o.cx.simulate_keystrokes(keys::SELECT_ALL);
        o.cx.simulate_keystrokes(keys::DELETE);
        let g = o.panel.read_with(o.cx, |p, _| p.generation);
        let changed = vec![
            entry("a", false, 1),
            entry("b", true, 0),
            entry("c", false, 1),
        ];
        o.panel.update(o.cx, |p, cx| {
            p.on_conn(
                &ConnEvent::Listing {
                    generation: g,
                    path: "/srv".into(),
                    entries: changed,
                    not_shown: Default::default(),
                },
                cx,
            )
        });
        let (card, notice) = o
            .panel
            .read_with(o.cx, |p, _| (p.confirm_delete.is_some(), p.notice.clone()));
        assert!(!card);
        assert!(
            notice.is_some_and(|n| n.contains("nothing was deleted")),
            "the card says why it went"
        );
    }

    /// EDIT-002: one file is chosen, the next one is compared with it; two selected ones at once.
    #[gpui::test]
    fn files_are_chosen_and_compared(cx: &mut TestAppContext) {
        use crate::editor_view::Place;
        let o = &mut open(cx, false);
        listed(o, &[("a", false), ("b", false), ("c", false)]);
        let asked = Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = asked.clone();
        o.cx.update(|_, cx| {
            cx.subscribe(&o.panel, move |_, ev: &FilesEvent, _| {
                if let FilesEvent::Compare([(Place::Remote(_), a), (Place::Remote(_), b)]) = ev {
                    seen.borrow_mut().push(format!("{a} {b}"));
                }
            })
            .detach();
        });
        let does = |o: &mut Open<'_>, name: &str| {
            o.panel.update(o.cx, |p, cx| {
                let row = p.list.position_of(name).expect("row");
                p.list.select(row);
                p.compares(cx).map(|(what, _)| what)
            })
        };
        let run = |o: &mut Open<'_>| {
            o.panel.update(o.cx, |p, cx| p.compare_selected(cx));
            o.cx.run_until_parked();
        };
        assert_eq!(does(o, "a"), Ok(Compare::Choose));
        run(o);
        let notice = o.panel.read_with(o.cx, |p, _| p.notice.clone());
        assert!(notice.is_some_and(|n| n.contains("\u{201c}a\u{201d}")));
        assert_eq!(does(o, "a"), Ok(Compare::WithLocal));
        assert_eq!(does(o, "b"), Ok(Compare::With("a".into())));
        run(o);
        assert_eq!(asked.take(), ["/srv/a /srv/b"]);
        assert_eq!(does(o, "b"), Ok(Compare::Choose), "used once");
        o.panel.update(o.cx, |p, _| {
            p.list.marked = ["a".to_string(), "c".to_string()].into_iter().collect()
        });
        run(o);
        assert_eq!(asked.take(), ["/srv/a /srv/c"]);
        o.cx.simulate_keystrokes(keys::SELECT_ALL);
        assert!(
            o.panel.read_with(o.cx, |p, cx| p.compares(cx).is_err()),
            "three"
        );
    }

    /// A Commander on the same connection renames and deletes: its fresh listing of the folder shown here is taken too,
    /// one of another folder or beside a request of our own is not.
    #[gpui::test]
    fn a_change_made_in_the_commander_shows_in_the_dock(cx: &mut TestAppContext) {
        let o = &mut open(cx, false);
        listed(o, &[("a", false), ("b", false), ("c", false)]);
        o.panel.update(o.cx, |p, _| {
            let row = p.list.position_of("c").expect("row");
            p.list.select(row);
        });
        let told = |o: &mut Open<'_>, path: &str, names: &[&str]| {
            let entries = names.iter().map(|n| entry(n, false, 1)).collect();
            let path = path.to_string();
            o.fc.update(o.cx, |c, cx| {
                let generation = c.generation();
                cx.emit(ConnEvent::Listing {
                    generation,
                    path,
                    entries,
                    not_shown: Default::default(),
                });
            });
            o.cx.run_until_parked();
            o.panel.read_with(o.cx, |p, _| {
                let names: Vec<_> = p.list.entries.iter().map(|e| e.name.clone()).collect();
                let on = p.list.selected_entry().map(|e| e.name.clone());
                (names.join(" "), on.unwrap_or_default())
            })
        };
        assert_eq!(told(o, "/srv", &["a2", "c"]), ("a2 c".into(), "c".into()));
        assert_eq!(told(o, "/etc", &["x"]).0, "a2 c", "another folder");
        o.panel.update(o.cx, |p, _| p.loading = true);
        assert_eq!(told(o, "/srv", &["old"]).0, "a2 c", "our own is on its way");
    }

    /// The right-click menu acts on what was clicked: a row outside the selection is selected alone, one inside keeps
    /// it, and a list that changed under the open menu gets nothing.
    #[gpui::test]
    fn the_right_click_menu_acts_only_on_what_it_was_opened_on(cx: &mut gpui::TestAppContext) {
        let o = &mut open(cx, false);
        listed(o, &[("a", false), ("b", false), ("c", false)]);
        let menus = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = menus.clone();
        let _sub = o.cx.update(|_, cx| {
            cx.subscribe(&o.panel, move |_, ev: &FilesEvent, _| {
                if matches!(ev, FilesEvent::Menu { .. }) {
                    seen.set(seen.get() + 1);
                }
            })
        });
        fn right(o: &mut Open<'_>, vi: usize) -> MenuFor {
            let panel = o.panel.clone();
            o.cx.update(|window, cx| {
                panel.update(cx, |p, cx| {
                    p.row_menu(Side::Remote, vi, gpui::Point::default(), window, cx)
                })
            });
            o.cx.run_until_parked();
            o.panel.read_with(o.cx, |p, _| p.menu_for())
        }
        fn run(o: &mut Open<'_>, on: &MenuFor, act: FileAct) {
            let (panel, on) = (o.panel.clone(), on.clone());
            o.cx.update(|window, cx| {
                panel.update(cx, |p, cx| p.run_menu(&on, act, window, cx));
            });
            o.cx.run_until_parked();
        }
        // Row 0 is `..`: the folder's own menu.
        assert_eq!(right(o, 0).names, Vec::<String>::new());
        assert_eq!(right(o, 2).names, ["b"]);
        o.cx.simulate_keystrokes(keys::SELECT_ALL);
        assert_eq!(right(o, 2).names, ["a", "b", "c"], "inside the selection");
        assert_eq!(menus.get(), 3);

        let on = right(o, 2);
        o.panel.update(o.cx, |p, _| {
            p.list.marked.clear();
            p.list.selected = Some(1);
        });
        run(o, &on, FileAct::Delete);
        let (card, notice) =
            (o.panel).read_with(o.cx, |p, _| (p.confirm_delete.is_some(), p.notice.clone()));
        assert!(!card, "another selection: no delete card");
        assert!(notice.is_some_and(|n| n.contains("nothing was done")));

        // The same selection: the usual card, with its question.
        let on = right(o, 3);
        run(o, &on, FileAct::Delete);
        let card = o.panel.read_with(o.cx, |p, _| p.confirm_delete.clone());
        let names: Vec<_> = (card.expect("a delete card").items.iter())
            .map(|e| e.name.clone())
            .collect();
        assert_eq!(names, ["c"]);
        let on = o.panel.read_with(o.cx, |p, _| p.menu_for());
        run(o, &on, FileAct::Rename);
        let renaming = (o.panel).read_with(o.cx, |p, _| p.rename.as_ref().map(|r| r.0.clone()));
        assert_eq!(renaming.as_deref(), Some("c"));
    }

    /// F4 on a folder opens nothing (no copy, no editor) and says why.
    #[gpui::test]
    fn f4_on_a_folder_opens_nothing(cx: &mut TestAppContext) {
        let o = &mut open(cx, false);
        let panel = o.panel.clone();
        o.cx.update(|window, cx| {
            panel.update(cx, |p, cx| {
                p.list.set_listing(
                    "/srv".into(),
                    vec![entry("conf.d", true, 4096), entry("app.conf", false, 4)],
                    None,
                );
                let row = p.list.position_of("conf.d").expect("row");
                p.list.select(row);
                window.focus(&p.list_focus, cx);
            })
        });
        o.cx.run_until_parked();
        o.cx.simulate_keystrokes("f4");
        let n = o.fc.read_with(o.cx, |c, _| c.edits.items.len());
        let notice = o.panel.read_with(o.cx, |p, _| p.notice.clone());
        assert_eq!(n, 0, "nothing tracked for a folder");
        assert!(
            notice
                .as_deref()
                .is_some_and(|s| s.contains("Folders can't be edited")),
            "{notice:?}"
        );
        // A file over the size limit is refused the same way.
        o.panel.update(o.cx, |p, cx| {
            p.list.set_listing(
                "/srv".into(),
                vec![entry("big.log", false, MAX_EDIT_BYTES + 1)],
                None,
            );
            let row = p.list.position_of("big.log").expect("row");
            p.list.select(row);
            p.edit_selected(cx);
        });
        assert_eq!(o.fc.read_with(o.cx, |c, _| c.edits.items.len()), 0);
    }

    /// F3 asks for the selected file's tab with its full path; on a folder it says why not.
    #[gpui::test]
    fn f3_shows_a_file_and_not_a_folder(cx: &mut TestAppContext) {
        let o = &mut open(cx, false);
        let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = asked.clone();
        let panel = o.panel.clone();
        o.cx.update(|_, cx| {
            cx.subscribe(&panel, move |_, ev: &FilesEvent, _| {
                if let FilesEvent::Preview(path) = ev {
                    seen.borrow_mut().push(path.clone());
                }
            })
            .detach();
        });
        for name in ["logs", "app.conf"] {
            o.panel.update_in(o.cx, |p, window, cx| {
                p.list.set_listing(
                    "/srv".into(),
                    vec![entry("logs", true, 0), entry("app.conf", false, 10)],
                    None,
                );
                let row = p.list.position_of(name).expect("row");
                p.list.select(row);
                window.focus(&p.list_focus, cx);
            });
            o.cx.run_until_parked();
            o.cx.simulate_keystrokes("f3");
            let notice = o.panel.read_with(o.cx, |p, _| p.notice.clone());
            assert_eq!(notice.is_some(), name == "logs", "{notice:?}");
        }
        assert_eq!(*asked.borrow(), ["/srv/app.conf"]);
    }

    /// Issue #517: a double-click shows a file if Settings say so, also one behind a link; a folder is entered, and
    /// without the setting nothing is shown.
    #[gpui::test]
    fn a_double_click_shows_a_file_only_when_settings_say_so(cx: &mut TestAppContext) {
        let o = &mut open(cx, false);
        let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = asked.clone();
        o.fc.update(o.cx, |c, _| c.test_lists = true);
        let panel = o.panel.clone();
        o.cx.update(|_, cx| {
            cx.subscribe(&panel, move |_, ev: &FilesEvent, _| {
                if let FilesEvent::Preview(path) = ev {
                    seen.borrow_mut().push(path.clone());
                }
            })
            .detach();
        });
        let press = |o: &mut Open<'_>, name: &str| {
            o.panel.update_in(o.cx, |p, window, cx| {
                let mut link = entry("now.log", false, 0);
                link.is_symlink = true;
                p.list.set_listing(
                    "/srv".into(),
                    vec![entry("logs", true, 0), entry("a.png", false, 10), link],
                    None,
                );
                (p.pending, p.loading) = (Pending::Browse, false);
                let row = p.list.position_of(name).expect("row");
                for n in [1, 2] {
                    p.row_pressed(Side::Remote, row, n, Modifiers::default(), window, cx);
                }
                p.pending.clone()
            })
        };
        press(o, "a.png");
        assert_eq!(press(o, "now.log"), Pending::OpenLink);
        o.cx.run_until_parked();
        assert!(asked.borrow().is_empty(), "it downloads");
        crate::downloads::set_click_shows(true);
        press(o, "a.png");
        let folder = press(o, "logs");
        let link = press(o, "now.log");
        crate::downloads::set_click_shows(false);
        o.cx.run_until_parked();
        assert_eq!((folder, link), (Pending::Browse, Pending::ShowLink));
        assert_eq!(*asked.borrow(), ["/srv/a.png"]);
    }

    /// The save card is found in the background: it never takes the keyboard, so Enter typed after coming back to
    /// the window (into the terminal or the file list) uploads nothing.
    #[gpui::test]
    fn the_save_card_takes_no_focus_and_enter_uploads_nothing(cx: &mut TestAppContext) {
        let o = &mut open(cx, false);
        let (key, file) = tracked(o);
        saved_in_editor(o, &file);
        assert_eq!(top(o), Some(CardId::EditSave(key)));
        let card_focus = o.panel.read_with(o.cx, |p, _| p.nav.focus.clone());
        assert!(!o.cx.update(|window, _| card_focus.is_focused(window)));
        o.cx.simulate_keystrokes("enter");
        o.cx.simulate_keystrokes("space");
        assert_eq!(uploads(o, key), 0);
        // In the file list too: Enter there is the list's, never the card's.
        let list = o.panel.read_with(o.cx, |p, _| p.list_focus.clone());
        o.cx.update(|window, cx| window.focus(&list, cx));
        o.cx.run_until_parked();
        o.cx.simulate_keystrokes("enter");
        assert_eq!(uploads(o, key), 0);
        assert!(!o.cx.update(|window, _| card_focus.is_focused(window)));
        // Esc in the list is the safe choice: Not now.
        o.cx.simulate_keystrokes("escape");
        assert_eq!(top(o), None);
        assert_eq!(uploads(o, key), 0);
    }

    /// On PROD, Upload arms first and only the second press uploads.
    #[gpui::test]
    fn upload_on_prod_needs_a_second_press(cx: &mut TestAppContext) {
        let o = &mut open(cx, true);
        let (key, file) = tracked(o);
        saved_in_editor(o, &file);
        assert_eq!(top(o), Some(CardId::EditSave(key)));
        assert_eq!(
            o.panel.read_with(o.cx, |p, _| p.nav.selected),
            None,
            "no Enter default on PROD"
        );
        press(o, CardAction::Upload);
        assert_eq!(uploads(o, key), 0, "the first press only arms");
        assert_eq!(
            o.panel.read_with(o.cx, |p, _| p.nav.armed),
            Some(CardAction::Upload)
        );
        press(o, CardAction::Upload);
        assert_eq!(uploads(o, key), 1);
    }

    /// Off PROD one press uploads (attempted: this connection has no engine, so the copy is kept with a reason).
    #[gpui::test]
    fn upload_off_prod_is_one_press_and_a_failure_keeps_the_copy(cx: &mut TestAppContext) {
        let o = &mut open(cx, false);
        let (key, file) = tracked(o);
        saved_in_editor(o, &file);
        press(o, CardAction::Upload);
        assert_eq!(uploads(o, key), 1);
        let state =
            o.fc.read_with(o.cx, |c, _| c.edits.get(key).map(|t| t.state.clone()));
        assert!(matches!(state, Some(EditState::Failed(_))), "{state:?}");
        assert_eq!(std::fs::read(&file).expect("copy kept"), b"a=2 more\n");
    }

    /// "Keep my copy" on the server-changed question uploads nothing and leaves the local file as it is.
    #[gpui::test]
    fn keep_my_copy_leaves_the_local_file(cx: &mut TestAppContext) {
        let o = &mut open(cx, false);
        let (key, file) = tracked(o);
        std::fs::write(&file, b"mine\n").expect("save");
        o.fc.update(o.cx, |c, cx| {
            let t = c.edits.get_mut(key).expect("tracked");
            t.question = Some(EditAsk {
                id: 7,
                kind: EditQuestionKind::Changed {
                    size: 10,
                    mtime: Some(1_700_000_100),
                    sha256: Some("0".repeat(64)),
                },
                path: "/srv/app/app.conf".into(),
                detail: String::new(),
            });
            t.state = EditState::Asking;
            cx.notify();
        });
        o.cx.update(|window, _| window.refresh());
        o.cx.run_until_parked();
        assert_eq!(top(o), Some(CardId::EditAsk(key, AskKind::Changed)));
        press(o, CardAction::KeepMine);
        assert_eq!(top(o), None);
        let (state, q) = o.fc.read_with(o.cx, |c, _| {
            let t = c.edits.get(key).expect("still tracked");
            (t.state.clone(), t.question.is_some())
        });
        assert_eq!(state, EditState::Changed);
        assert!(!q);
        assert_eq!(std::fs::read(&file).expect("copy kept"), b"mine\n");
        assert_eq!(uploads(o, key), 0);
    }

    // ---- Drag out of the window (SFTP-108; FABLE_FILES_DRAG_OUT tests for PR A and the dock side of PR B) ----

    use crate::drag_host::{DRAG_GRACE, fake::FakeOs};
    use crate::drag_out::{Answer, DragOutBackend, OsEvent, OsItem};
    use crate::file_conn::Ended;
    use gpui::{Pixels, Point, point};
    use myxterm_files::{Inside, NoInsides};
    use std::cell::RefCell;

    fn with_backend(o: &mut Open, os: &Rc<FakeOs>) {
        let backend: Rc<dyn DragOutBackend> = os.clone();
        o.panel.update(o.cx, |p, _| p.out.backend = backend);
    }

    fn row(o: &mut Open, vi: usize) -> Point<Pixels> {
        o.cx.update(|window, _| window.refresh());
        o.cx.run_until_parked();
        o.cx.debug_bounds(Box::leak(format!("file-row-{vi}").into_boxed_str()))
            .unwrap_or_else(|| panic!("row {vi} drawn"))
            .center()
    }

    /// Presses on row `vi` and moves far enough for GPUI to start the drag.
    fn start_drag(o: &mut Open, vi: usize) -> Point<Pixels> {
        let at = row(o, vi);
        o.cx.simulate_mouse_move(at, None, Modifiers::none());
        o.cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        let moved = point(at.x + px(12.0), at.y + px(3.0));
        o.cx.simulate_mouse_move(moved, MouseButton::Left, Modifiers::none());
        o.cx.run_until_parked();
        moved
    }

    fn outside() -> Point<Pixels> {
        point(px(-30.0), px(120.0))
    }

    fn drag_active(o: &mut Open) -> bool {
        o.cx.update(|_, cx| cx.has_active_drag())
    }

    fn notice(o: &mut Open) -> Option<(String, bool)> {
        o.panel.read_with(o.cx, |p, _| {
            p.drag_notice
                .as_ref()
                .map(|n| (n.text.clone(), n.snapshot.is_some()))
        })
    }

    fn select_a_and_b(o: &mut Open) {
        listed(o, &[("a", false), ("b", false), ("c", false), ("d", true)]);
        // Rows: 0 `..`, 1 d, 2 a, 3 b, 4 c.
        o.cx.simulate_keystrokes("down down down shift-down");
        assert_eq!(marked(o), ["a", "b"]);
    }

    fn downloads(o: &mut Open) -> Vec<crate::file_conn::TestDownload> {
        o.fc.read_with(o.cx, |c, _| c.test_downloads.clone())
    }

    /// Dock rows drag out only while SFTP is ready; a drag of a selected row carries the selection.
    #[gpui::test]
    fn dock_rows_drag_out_only_when_ready(cx: &mut TestAppContext) {
        let o = &mut open(cx, false);
        assert!(o.panel.read_with(o.cx, |p, _| p.drags_out(Side::Remote)));
        o.panel.update(o.cx, |p, _| p.conn = Conn::Starting);
        assert!(!o.panel.read_with(o.cx, |p, _| p.drags_out(Side::Remote)));
        o.panel.update(o.cx, |p, _| p.conn = Conn::Ready);
        select_a_and_b(o);
        start_drag(o, 2);
        assert!(drag_active(o));
        let items = o.panel.read_with(o.cx, |p, _| {
            p.out
                .gesture
                .as_ref()
                .and_then(|g| g.snapshot.as_ref())
                .map(|s| {
                    (
                        s.dir.clone(),
                        s.items.iter().map(|e| e.name.clone()).collect::<Vec<_>>(),
                    )
                })
        });
        assert_eq!(
            items,
            Some(("/srv".to_string(), vec!["a".to_string(), "b".to_string()]))
        );
    }

    /// macOS path (fake OS): the gesture goes to the OS once, when the pointer first leaves the window, with the
    /// planned items; GPUI's in-app drag is stopped. The 16 ms synthetic moves GPUI keeps replaying during the OS
    /// drag trigger nothing and redraw nothing; afterwards the first click and the next drag work (M3, M4).
    #[gpui::test]
    fn leaving_the_window_hands_the_drag_to_the_os_once(cx: &mut TestAppContext) {
        let o = &mut open(cx, false);
        let os = Rc::new(FakeOs {
            hands_off: true,
            ..FakeOs::default()
        });
        with_backend(o, &os);
        select_a_and_b(o);
        let inside = start_drag(o, 2);
        assert_eq!(
            os.armed.get(),
            1,
            "armed while the starting event is dispatched"
        );
        assert!(os.begun.borrow().is_empty());
        o.cx.simulate_mouse_move(
            point(inside.x, inside.y + px(20.0)),
            MouseButton::Left,
            Modifiers::none(),
        );
        assert!(
            os.begun.borrow().is_empty(),
            "nothing before the pointer leaves"
        );
        for _ in 0..5 {
            o.cx.simulate_mouse_move(outside(), MouseButton::Left, Modifiers::none());
        }
        o.cx.run_until_parked();
        assert_eq!(
            *os.begun.borrow(),
            [vec![
                OsItem {
                    remote_name: "a".into(),
                    is_dir: false,
                    size: 10,
                    modified: Some(1_700_000_000),
                    inside: Vec::new(),
                },
                OsItem {
                    remote_name: "b".into(),
                    is_dir: false,
                    size: 10,
                    modified: Some(1_700_000_000),
                    inside: Vec::new(),
                },
            ]]
        );
        assert!(!drag_active(o), "the in-app drag was stopped");
        // GPUI's synthetic replays: a stale move outside with the button held, every 16 ms.
        let renders = o.panel.read_with(o.cx, |p, _| p.renders);
        for _ in 0..20 {
            o.cx.simulate_mouse_move(outside(), MouseButton::Left, Modifiers::none());
            o.cx.run_until_parked();
        }
        assert_eq!(os.begun.borrow().len(), 1, "no second hand-off");
        assert_eq!(
            o.panel.read_with(o.cx, |p, _| p.renders),
            renders,
            "no redraw per tick"
        );
        assert_eq!(marked(o), ["a", "b"], "the selection is untouched");
        assert!(notice(o).is_none());
        // After the drop (AppKit keeps the mouse-up): the first click selects, the next drag starts a new gesture.
        let c_row = row(o, 4);
        o.cx.simulate_click(c_row, Modifiers::none());
        assert_eq!(marked(o), ["c"]);
        start_drag(o, 4);
        o.cx.simulate_mouse_move(outside(), MouseButton::Left, Modifiers::none());
        o.cx.run_until_parked();
        assert_eq!(os.begun.borrow().len(), 2);
        assert_eq!(os.begun.borrow()[1][0].remote_name, "c");
    }

    /// The OS's requests become dock downloads into the dropped-on folder, all in one batch; each is answered once
    /// when its transfer ends, or as lost when the connection changes; the session keeps the OS objects until every
    /// request was answered (M5).
    #[gpui::test]
    fn os_requests_download_into_the_drop_folder_and_are_answered_once(cx: &mut TestAppContext) {
        let o = &mut open(cx, false);
        let os = Rc::new(FakeOs {
            hands_off: true,
            ..FakeOs::default()
        });
        with_backend(o, &os);
        select_a_and_b(o);
        start_drag(o, 2);
        o.cx.simulate_mouse_move(outside(), MouseButton::Left, Modifiers::none());
        o.cx.run_until_parked();
        assert_eq!(os.alive.get(), 1);
        let answers: Rc<RefCell<Vec<(usize, Answer)>>> = Rc::default();
        let send = |o: &mut Open, e: OsEvent| {
            os.tx
                .borrow()
                .as_ref()
                .expect("drag")
                .unbounded_send(e)
                .expect("send");
            o.cx.run_until_parked();
        };
        let done = |i: usize| -> crate::drag_out::Done {
            let answers = answers.clone();
            Box::new(move |r| answers.borrow_mut().push((i, r)))
        };
        let dest = o.dir.clone();
        // The drag ends (dropped) before any promise is written: the OS objects stay.
        send(o, OsEvent::Ended { dropped: true });
        assert_eq!(os.alive.get(), 1);
        send(
            o,
            OsEvent::Write {
                index: 0,
                dir: dest.clone(),
                done: done(0),
            },
        );
        send(
            o,
            OsEvent::Write {
                index: 1,
                dir: dest.clone(),
                done: done(1),
            },
        );
        let got = downloads(o);
        assert_eq!(
            got,
            [
                (
                    vec![("/srv/a".to_string(), "a".to_string(), 10)],
                    dest.clone()
                ),
                (
                    vec![("/srv/b".to_string(), "b".to_string(), 10)],
                    dest.clone()
                ),
            ]
        );
        let batches: Vec<u64> = o.fc.read_with(o.cx, |c, _| {
            c.transfers.active.iter().map(|t| t.batch).collect()
        });
        assert_eq!(batches.len(), 2);
        assert_eq!(
            batches[0], batches[1],
            "one drop, one batch (one apply-to-all scope)"
        );
        assert!(
            answers.borrow().is_empty(),
            "nothing answered before the transfers end"
        );
        // Item a arrives.
        let fc = o.fc.clone();
        o.cx.update(|_, cx| {
            fc.update(cx, |_, cx| {
                cx.emit(ConnEvent::TransferEnded(Ended {
                    id: 10_001,
                    upload: false,
                    dir: dest.display().to_string(),
                    last_into_dir: false,
                    ok: true,
                    error: None,
                    cancelled: false,
                }))
            })
        });
        o.cx.run_until_parked();
        assert_eq!(*answers.borrow(), [(0, Answer::Done)]);
        assert_eq!(os.alive.get(), 1, "b still waits: the OS objects stay");
        // The engine is replaced (reconnect) while b runs: b fails as lost, exactly once.
        o.fc.update(o.cx, |c, cx| {
            c.bump_epoch_for_test();
            cx.emit(ConnEvent::State);
        });
        o.cx.run_until_parked();
        {
            let a = answers.borrow();
            assert_eq!(a.len(), 2, "{a:?}");
            assert!(
                matches!(&a[1], (1, Answer::Failed(m)) if m.contains("ops@files.example")),
                "{a:?}"
            );
        }
        // A late end of b answers nothing more; the session is gone and its OS objects with it.
        o.cx.update(|_, cx| {
            fc.update(cx, |_, cx| {
                cx.emit(ConnEvent::TransferEnded(Ended {
                    id: 10_002,
                    upload: false,
                    dir: String::new(),
                    last_into_dir: true,
                    ok: false,
                    error: Some("late".into()),
                    cancelled: false,
                }))
            })
        });
        o.cx.run_until_parked();
        assert_eq!(answers.borrow().len(), 2);
        assert_eq!(os.alive.get(), 0);
        assert!(o.panel.read_with(o.cx, |p, _| p.out.sessions.is_empty()));
    }

    /// Review C1 at the dock: six entries; the OS asks for four (its queue), the grace period passes while they
    /// download, all four end in one turn. The OS objects stay for the last two requests and go only after their
    /// answers; every request is answered exactly once.
    #[gpui::test]
    fn queued_os_requests_after_the_grace_period_still_get_written(cx: &mut TestAppContext) {
        let o = &mut open(cx, false);
        let os = Rc::new(FakeOs {
            hands_off: true,
            ..FakeOs::default()
        });
        with_backend(o, &os);
        let names = ["a", "b", "c", "e", "f", "g"];
        let rows: Vec<(&str, bool)> = names.iter().map(|n| (*n, false)).collect();
        listed(o, &rows);
        o.cx.simulate_keystrokes(keys::SELECT_ALL);
        assert_eq!(marked(o), names);
        start_drag(o, 1);
        o.cx.simulate_mouse_move(outside(), MouseButton::Left, Modifiers::none());
        o.cx.run_until_parked();
        assert_eq!(os.begun.borrow().last().map(Vec::len), Some(6));
        let answers: Rc<RefCell<Vec<(usize, Answer)>>> = Rc::default();
        let send = |o: &mut Open, e: OsEvent| {
            os.tx
                .borrow()
                .as_ref()
                .expect("drag")
                .unbounded_send(e)
                .expect("send");
            o.cx.run_until_parked();
        };
        let write = |i: usize, dir: &PathBuf| {
            let answers = answers.clone();
            OsEvent::Write {
                index: i,
                dir: dir.clone(),
                done: Box::new(move |r| answers.borrow_mut().push((i, r))),
            }
        };
        let end_all = |o: &mut Open, ids: std::ops::RangeInclusive<u64>| {
            let fc = o.fc.clone();
            o.cx.update(|_, cx| {
                fc.update(cx, |_, cx| {
                    for id in ids {
                        cx.emit(ConnEvent::TransferEnded(Ended {
                            id,
                            upload: false,
                            dir: String::new(),
                            last_into_dir: false,
                            ok: true,
                            error: None,
                            cancelled: false,
                        }));
                    }
                })
            });
            o.cx.run_until_parked();
        };
        let dest = o.dir.clone();
        let later = DRAG_GRACE + std::time::Duration::from_secs(1);
        send(o, OsEvent::Ended { dropped: true });
        for i in 0..4 {
            send(o, write(i, &dest));
        }
        o.cx.executor().advance_clock(later);
        o.cx.run_until_parked();
        assert_eq!(os.alive.get(), 1, "four wait: the OS objects stay");
        end_all(o, 10_001..=10_004);
        assert_eq!(answers.borrow().len(), 4);
        assert_eq!(os.alive.get(), 1, "the OS may still ask for two");
        send(o, write(4, &dest));
        send(o, write(5, &dest));
        assert_eq!(downloads(o).len(), 6);
        o.cx.executor().advance_clock(later);
        o.cx.run_until_parked();
        assert_eq!(os.alive.get(), 1, "two wait");
        end_all(o, 10_005..=10_006);
        let mut got: Vec<usize> = answers.borrow().iter().map(|(i, _)| *i).collect();
        got.sort_unstable();
        assert_eq!(
            got,
            [0, 1, 2, 3, 4, 5],
            "each request answered exactly once"
        );
        assert!(answers.borrow().iter().all(|(_, a)| *a == Answer::Done));
        assert_eq!(os.alive.get(), 0, "every item asked for and answered");
        // A drop that asks for fewer: the objects go one whole grace period after the last answer.
        start_drag(o, 1);
        o.cx.simulate_mouse_move(outside(), MouseButton::Left, Modifiers::none());
        o.cx.run_until_parked();
        assert_eq!(os.alive.get(), 1);
        send(o, OsEvent::Ended { dropped: true });
        send(o, write(0, &dest));
        o.cx.executor().advance_clock(later);
        o.cx.run_until_parked();
        end_all(o, 10_007..=10_007);
        o.cx.executor().advance_clock(DRAG_GRACE / 2);
        o.cx.run_until_parked();
        assert_eq!(
            os.alive.get(),
            1,
            "half a grace period after the last answer"
        );
        o.cx.executor().advance_clock(DRAG_GRACE);
        o.cx.run_until_parked();
        assert_eq!(os.alive.get(), 0);
    }

    /// What the server says is in the dragged folder.
    fn insides_told(o: &mut Open, found: Result<Vec<Vec<Inside>>, NoInsides>) {
        o.fc.update(o.cx, |c, cx| {
            let generation = c.last_generation_for_test();
            cx.emit(ConnEvent::Insides {
                generation,
                found: found.map(std::sync::Arc::new),
            })
        });
        o.cx.run_until_parked();
    }

    /// Windows (SFTP-108): Explorer wants every name at once, so a dragged folder stays in the app until the server has
    /// listed it; then the next move outside hands it over.
    #[gpui::test]
    fn a_folder_goes_to_the_os_once_its_contents_are_known(cx: &mut TestAppContext) {
        let o = &mut open(cx, false);
        let os = Rc::new(FakeOs {
            hands_off: true,
            wants_all: true,
            ..FakeOs::default()
        });
        with_backend(o, &os);
        listed(o, &[("a", false), ("d", true)]);
        start_drag(o, 1);
        o.cx.simulate_mouse_move(outside(), MouseButton::Left, Modifiers::none());
        assert!(drag_active(o));
        assert!(os.begun.borrow().is_empty(), "not listed yet");
        let inside = vec![Inside {
            path: "x".into(),
            is_dir: false,
            size: 3,
            mtime: None,
        }];
        insides_told(o, Ok(vec![inside.clone()]));
        assert!(
            os.begun.borrow().is_empty(),
            "the pointer decides, not an answer"
        );
        o.cx.simulate_mouse_move(
            point(px(-40.0), px(130.0)),
            MouseButton::Left,
            Modifiers::none(),
        );
        assert!(!drag_active(o));
        let begun = os.begun.borrow();
        assert_eq!(begun.len(), 1);
        assert_eq!(begun[0][0].inside, inside);
    }

    /// Let go before the folder was listed, or it can't be listed: nothing is handed over, and the notice says why.
    #[gpui::test]
    fn a_folder_that_isnt_listed_leaves_a_notice(cx: &mut TestAppContext) {
        for (found, says) in [
            (None, "hadn't listed the folder yet"),
            (Some(NoInsides::TooMany), "too many for one drag"),
            (Some(NoInsides::TooSlow), "too long to list"),
            (Some(NoInsides::Unreadable("denied".into())), "denied"),
        ] {
            let o = &mut open(cx, false);
            let os = Rc::new(FakeOs {
                hands_off: true,
                wants_all: true,
                ..FakeOs::default()
            });
            with_backend(o, &os);
            listed(o, &[("a", false), ("d", true)]);
            start_drag(o, 1);
            if let Some(why) = found {
                insides_told(o, Err(why));
            }
            o.cx.simulate_mouse_move(outside(), MouseButton::Left, Modifiers::none());
            o.cx.simulate_mouse_up(outside(), MouseButton::Left, Modifiers::none());
            o.cx.run_until_parked();
            let (text, has_button) = notice(o).expect("a notice");
            assert!(text.contains(says), "{text}");
            assert!(has_button, "Download to… is still there");
            assert!(os.begun.borrow().is_empty());
        }
    }

    /// Wayland takes files that exist only: a small selection is downloaded while it is dragged and handed over when every
    /// file is there; not before, and not to a window of MyXterm's own.
    #[gpui::test]
    fn files_are_handed_over_once_they_are_all_here(cx: &mut TestAppContext) {
        let ended = |o: &mut Open, id: u64, error: Option<&str>| {
            let e = Ended {
                id,
                upload: false,
                dir: String::new(),
                last_into_dir: false,
                ok: error.is_none(),
                error: error.map(str::to_owned),
                cancelled: false,
            };
            o.fc.update(o.cx, |_, cx| cx.emit(ConnEvent::TransferEnded(e)));
            o.cx.run_until_parked();
        };
        let hand_over = |o: &mut Open| o.panel.update(o.cx, |p, cx| p.files_to_hand_over(cx));
        let started = |cx: &mut TestAppContext| -> Rc<FakeOs> {
            let _ = cx;
            Rc::new(FakeOs {
                hands_off: true,
                wants_files: true,
                ..FakeOs::default()
            })
        };

        let os = started(cx);
        let o = &mut open(cx, false);
        with_backend(o, &os);
        select_a_and_b(o);
        start_drag(o, 2);
        let asked = downloads(o);
        assert_eq!(asked.len(), 2);
        let folder = asked[0].1.clone();
        assert!(crate::drag_out::is_staged(&folder), "{}", folder.display());
        ended(o, 10_001, None);
        assert_eq!(hand_over(o), None, "b is still on its way");
        ended(o, 10_002, None);
        let files = hand_over(o).expect("both are here");
        assert_eq!(
            files,
            [(folder.join("a"), false), (folder.join("b"), false)]
        );
        assert_eq!(hand_over(o), None, "once per drag");
        assert!(folder.is_dir(), "the other program copies from it now");
        assert!(crate::drag_out::from_elsewhere(vec![folder.join("a")]).is_empty());
        assert_eq!((os.armed.get(), os.begun.borrow().len()), (0, 0));
        // The button goes up over the other program: that isn't a drag that failed.
        o.cx.simulate_mouse_up(outside(), MouseButton::Left, Modifiers::none());
        assert_eq!(notice(o), None);

        // Let go outside before they are here: nothing is handed over, and the notice says so.
        for (error, says) in [
            (None, "weren't on this computer yet"),
            (Some("denied"), "denied"),
        ] {
            start_drag(o, 2);
            let first = 10_000 + downloads(o).len() as u64 - 1;
            if error.is_some() {
                ended(o, first, error);
            }
            assert_eq!(hand_over(o), None);
            o.cx.simulate_mouse_move(outside(), MouseButton::Left, Modifiers::none());
            o.cx.simulate_mouse_up(outside(), MouseButton::Left, Modifiers::none());
            o.cx.run_until_parked();
            let (text, has_button) = notice(o).expect("a notice");
            assert!(text.contains(says) && has_button, "{text}");
        }
    }

    /// Files of a PROD server aren't handed to a system whose own question can't name the server.
    #[gpui::test]
    fn prod_files_stay_in_the_app_where_the_os_would_ask(cx: &mut TestAppContext) {
        let o = &mut open(cx, false);
        let os = Rc::new(FakeOs {
            hands_off: true,
            wants_all: true,
            ..FakeOs::default()
        });
        with_backend(o, &os);
        o.panel
            .update(o.cx, |p, _| p.environment = Some("production".into()));
        select_a_and_b(o);
        start_drag(o, 2);
        o.cx.simulate_mouse_move(outside(), MouseButton::Left, Modifiers::none());
        o.cx.simulate_mouse_up(outside(), MouseButton::Left, Modifiers::none());
        o.cx.run_until_parked();
        assert_eq!(notice(o), Some(("not PROD".into(), true)));
        assert_eq!((os.armed.get(), os.begun.borrow().len()), (0, 0));
    }

    /// A write after a reconnect is refused with the binding text and starts nothing (design §4.1).
    #[gpui::test]
    fn a_write_after_a_reconnect_is_refused(cx: &mut TestAppContext) {
        let o = &mut open(cx, false);
        let os = Rc::new(FakeOs {
            hands_off: true,
            ..FakeOs::default()
        });
        with_backend(o, &os);
        select_a_and_b(o);
        start_drag(o, 2);
        o.cx.simulate_mouse_move(outside(), MouseButton::Left, Modifiers::none());
        o.cx.run_until_parked();
        o.fc.update(o.cx, |c, cx| {
            c.bump_epoch_for_test();
            cx.emit(ConnEvent::State);
        });
        o.cx.run_until_parked();
        let answer: Rc<RefCell<Option<Answer>>> = Rc::default();
        let a = answer.clone();
        os.tx
            .borrow()
            .as_ref()
            .expect("drag")
            .unbounded_send(OsEvent::Write {
                index: 0,
                dir: o.dir.clone(),
                done: Box::new(move |r| *a.borrow_mut() = Some(r)),
            })
            .expect("send");
        o.cx.run_until_parked();
        assert!(
            matches!(&*answer.borrow(), Some(Answer::Failed(m)) if m.contains("changed after the drag started")),
            "{:?}",
            answer.borrow()
        );
        assert!(downloads(o).is_empty());
    }

    /// Windows and Linux (and a macOS drag the OS refused): a release outside the window shows the notice, without
    /// taking the keyboard; its "Download to…" downloads the drag-start snapshot even after the folder and the
    /// selection changed (M1).
    #[gpui::test]
    fn a_release_outside_offers_download_to_for_exactly_the_dragged_entries(
        cx: &mut TestAppContext,
    ) {
        for refused_by_os in [false, true] {
            let o = &mut open(cx, false);
            // A platform without OS drags (Windows, Linux), or one whose OS refused this drag.
            let os = Rc::new(FakeOs {
                hands_off: refused_by_os,
                refuse: refused_by_os,
                ..FakeOs::default()
            });
            with_backend(o, &os);
            select_a_and_b(o);
            start_drag(o, 2);
            o.cx.simulate_mouse_move(outside(), MouseButton::Left, Modifiers::none());
            assert!(drag_active(o), "no OS drag: the in-app drag goes on");
            let focused = o.cx.update(|window, cx| window.focused(cx));
            o.cx.simulate_mouse_up(outside(), MouseButton::Left, Modifiers::none());
            o.cx.run_until_parked();
            let (text, has_button) = notice(o).expect("notice after a release outside");
            assert!(has_button);
            assert_eq!(text, crate::drag_out::fallback_text(refused_by_os));
            assert_eq!(
                o.cx.update(|window, cx| window.focused(cx)),
                focused,
                "no focus change"
            );
            // The user moves on before pressing the button.
            let panel = o.panel.clone();
            o.cx.update(|_, cx| {
                panel.update(cx, |p, cx| {
                    p.list
                        .set_listing("/elsewhere".into(), vec![entry("x", false, 1)], None);
                    p.list.click_row(0);
                    cx.notify();
                })
            });
            o.cx.run_until_parked();
            let button =
                o.cx.debug_bounds("files-drag-download")
                    .expect("Download to… drawn")
                    .center();
            o.cx.simulate_click(button, Modifiers::none());
            o.cx.run_until_parked();
            let dest = o.dir.clone();
            o.cx.simulate_path_prompt_response(|_| Some(vec![dest.clone()]));
            o.cx.run_until_parked();
            assert_eq!(
                downloads(o),
                [(
                    vec![
                        ("/srv/a".to_string(), "a".to_string(), 10),
                        ("/srv/b".to_string(), "b".to_string(), 10)
                    ],
                    dest
                )]
            );
            assert!(notice(o).is_none(), "the notice went with its button");
        }
    }

    /// The notice's button after a reconnect: the connection is no longer the one the drag started on, nothing is
    /// downloaded, and the dock says why.
    #[gpui::test]
    fn the_notice_refuses_after_a_reconnect(cx: &mut TestAppContext) {
        let o = &mut open(cx, false);
        select_a_and_b(o);
        start_drag(o, 2);
        o.cx.simulate_mouse_move(outside(), MouseButton::Left, Modifiers::none());
        o.cx.simulate_mouse_up(outside(), MouseButton::Left, Modifiers::none());
        o.cx.run_until_parked();
        assert!(notice(o).is_some());
        o.fc.update(o.cx, |c, cx| {
            c.bump_epoch_for_test();
            cx.emit(ConnEvent::State);
        });
        o.cx.run_until_parked();
        let button =
            o.cx.debug_bounds("files-drag-download")
                .expect("Download to… drawn")
                .center();
        o.cx.simulate_click(button, Modifiers::none());
        o.cx.run_until_parked();
        assert!(!o.cx.did_prompt_for_paths());
        assert!(downloads(o).is_empty());
        let why = o
            .panel
            .read_with(o.cx, |p, _| p.notice.clone())
            .unwrap_or_default();
        assert!(why.contains("changed after the drag started"), "{why}");
    }

    /// Pause, Resume and Retry in the transfer strip. A pause with nothing left to copy stays visible.
    #[gpui::test]
    fn the_strip_pauses_and_retries(cx: &mut TestAppContext) {
        use crate::file_conn::Again;
        let o = &mut open(cx, false);
        o.fc.update(o.cx, |c, cx| {
            let t = &mut c.transfers;
            t.started(vec![(1, "a".into(), 10)], false, Mode::Copy, "/tmp".into());
            let again =
                Again::Download("/srv/a".into(), 10, "/tmp".into(), ExistingFolder::KeepBoth);
            t.remember(1, again);
            cx.notify();
        });
        o.cx.run_until_parked();
        let click = |o: &mut Open, what: &'static str| {
            let at = o.cx.debug_bounds(what).expect(what).center();
            o.cx.simulate_click(at, Modifiers::none());
            o.cx.run_until_parked();
        };
        assert!(o.cx.debug_bounds("transfer-retry-1").is_none(), "it runs");
        click(o, "transfers-pause");
        assert!(o.fc.read_with(o.cx, |c, _| c.transfers.paused));
        o.fc.update(o.cx, |c, cx| {
            c.transfers.on_event(&myxterm_files::Event::TransferFailed {
                id: 1,
                name: "a".into(),
                message: "no data moved for 120 s".into(),
            });
            cx.notify();
        });
        o.cx.run_until_parked();
        click(o, "transfers-pause");
        assert!(!o.fc.read_with(o.cx, |c, _| c.transfers.paused));
        assert!(
            o.cx.debug_bounds("transfers-pause").is_none(),
            "nothing to hold"
        );
        click(o, "transfer-retry-1");
        assert_eq!(
            downloads(o),
            [(
                vec![("/srv/a".to_string(), "a".to_string(), 10)],
                PathBuf::from("/tmp")
            )]
        );
        assert!(o.fc.read_with(o.cx, |c, _| c.transfers.history.is_empty()));
    }

    /// Over the transfer queue's cap the drag is refused at its start: no OS drag, and a release outside says why
    /// with no button.
    #[gpui::test]
    fn a_drag_over_the_queue_cap_is_refused_at_its_start(cx: &mut TestAppContext) {
        let o = &mut open(cx, false);
        let os = Rc::new(FakeOs {
            hands_off: true,
            ..FakeOs::default()
        });
        with_backend(o, &os);
        o.fc.update(o.cx, |c, _| {
            c.transfers.started(
                (0..MAX_QUEUED_TRANSFERS as u64 - 1)
                    .map(|i| (i, format!("f{i}"), 1))
                    .collect(),
                false,
                Mode::Copy,
                "/tmp".into(),
            )
        });
        select_a_and_b(o);
        start_drag(o, 2);
        assert_eq!(os.armed.get(), 0);
        o.cx.simulate_mouse_move(outside(), MouseButton::Left, Modifiers::none());
        assert!(os.begun.borrow().is_empty());
        o.cx.simulate_mouse_up(outside(), MouseButton::Left, Modifiers::none());
        o.cx.run_until_parked();
        let (text, has_button) = notice(o).expect("notice");
        assert!(!has_button);
        assert!(text.contains("nothing was started"), "{text}");
    }

    /// Nothing in the app accepts a dragged remote entry: released on a folder row or the list of the dock it lands
    /// nowhere (no upload, no download, no notice). No other view registers a drop for it (source check).
    #[gpui::test]
    fn nothing_in_the_app_accepts_a_dragged_remote_entry(cx: &mut TestAppContext) {
        let o = &mut open(cx, false);
        select_a_and_b(o);
        start_drag(o, 2);
        let folder = row(o, 1);
        o.cx.simulate_mouse_move(folder, MouseButton::Left, Modifiers::none());
        o.cx.simulate_mouse_up(folder, MouseButton::Left, Modifiers::none());
        o.cx.run_until_parked();
        assert!(!drag_active(o));
        assert!(downloads(o).is_empty());
        assert!(o.fc.read_with(o.cx, |c, _| c.transfers.active.is_empty()));
        assert!(notice(o).is_none());
        // Every in-app drop target names its payload type; none may take DraggedRemote.
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let ty = concat!("Dragged", "Remote");
        for f in std::fs::read_dir(&src).expect("src") {
            let path = f.expect("entry").path();
            if path.extension().is_some_and(|x| x == "rs") {
                let text = std::fs::read_to_string(&path).expect("read");
                for (n, line) in text.lines().enumerate() {
                    let t = line.trim_start();
                    if t.starts_with("//") || t.starts_with("assert") || t.contains("let t = line")
                    {
                        continue;
                    }
                    assert!(
                        !(t.contains(ty) && (t.contains("on_drop") || t.contains("drag_over"))),
                        "{}:{}: an in-app drop target for DraggedRemote",
                        path.display(),
                        n + 1
                    );
                }
            }
        }
    }

    /// Explorer/Finder: a plain click on a row of a several-entry selection selects that row; a drag from it carries
    /// the whole selection, which shows again.
    #[gpui::test]
    fn a_drag_from_a_selected_row_carries_the_selection(cx: &mut TestAppContext) {
        let o = &mut open(cx, false);
        select_a_and_b(o);
        let b = row(o, 3);
        o.cx.simulate_mouse_move(b, None, Modifiers::none());
        o.cx.simulate_mouse_down(b, MouseButton::Left, Modifiers::none());
        o.cx.simulate_mouse_up(b, MouseButton::Left, Modifiers::none());
        assert_eq!(marked(o), ["b"], "a click selects one");
        // A drag from a selected row carries the whole selection.
        o.cx.simulate_keystrokes("shift-up");
        assert_eq!(marked(o), ["a", "b"]);
        start_drag(o, 3);
        let names = o.panel.read_with(o.cx, |p, _| {
            p.out
                .gesture
                .as_ref()
                .and_then(|g| g.snapshot.as_ref())
                .map(|s| s.items.len())
        });
        assert_eq!(names, Some(2));
        o.cx.simulate_mouse_up(b, MouseButton::Left, Modifiers::none());
        assert_eq!(marked(o), ["a", "b"], "a drag is not a click");
    }

    /// The drag-out texts exist in all seven UI languages.
    #[test]
    fn drag_out_texts_are_translated() {
        let texts = [
            "Dragging files out of MyXterm isn't supported on macOS yet.",
            "The files weren't on this computer yet when the pointer left the window, so nothing was saved.",
            "This drag couldn't be handed to the system, so nothing was saved.",
            "The connection to {host} changed after the drag started; nothing was saved. Drag again.",
        ];
        for lang in ["de", "es", "fr", "pt-BR", "ru", "uk", "zh-CN"] {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../l10n/app")
                .join(format!("{lang}.toml"));
            let table = std::fs::read_to_string(&path).expect("translation table");
            for t in texts {
                assert!(table.contains(t), "{lang}: {t}");
            }
        }
    }
}
