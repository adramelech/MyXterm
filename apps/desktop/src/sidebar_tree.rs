//! The Sessions sidebar tree (SESSION_TREE_R1): a virtualized list (`uniform_list`) over the cached index in
//! `session_tree`, rebuilt only when the store, the filter or the collapse state changes; its own keyboard focus
//! with the full navigation table of R1 §1.8; collapse state persisted in `settings.toml`; and the confirmation
//! sheet that guards "Open all" (R1 F7).

use super::*;
use crate::app_settings::SessionList;
use crate::session_icons::Glyph;
use crate::session_tree::{self as st, Group, Index, Key, Row};
use crate::snippet_sheet::Owner;
use gpui::{ScrollStrategy, UniformListScrollHandle};
use myxterm_l10n::{tr, trn};
use myxterm_sessions::Op;
use myxterm_sessions::query::{LOCAL_SHELL, Query};
use std::collections::HashSet;

/// "Open all" never opens more than this at once.
pub(super) const OPEN_ALL_MAX: usize = 50;
/// First run with more sessions than this: top-level folders start collapsed (R1 §4 #1).
const COLLAPSE_DEFAULT_ABOVE: usize = 200;
/// Indentation stops growing after this level; the tooltip carries the full path (R1 §1.2).
const MAX_INDENT_LEVEL: u16 = 6;
/// The address column shows only in a sidebar at least this wide; never per row (ENV_COLOUR_R1 §2.7).
pub(super) const ADDRESS_MIN_SIDEBAR: f32 = 320.0;
/// The chevron slot before every row's glyph (ENV_COLOUR_R1 §7.2): a chevron for folders, empty for sessions.
const CHEVRON_SLOT: f32 = 14.0;

/// The left edge of a row's chevron slot at `depth` (ENV_COLOUR_R1 §7.2: `x0(d) = 8 + 14·d`). Folders and sessions
/// at one depth share the glyph column at `x0 + 14`; a child's glyph is exactly 14 px right of its parent's.
pub(super) fn row_x0(depth: u16) -> f32 {
    8.0 + 14.0 * depth.min(MAX_INDENT_LEVEL) as f32
}

/// The chevron slot plus the 16 px glyph: the same 30 px prefix on every tree row, so glyphs form one column.
fn row_prefix(slot: Option<gpui::AnyElement>, glyph: gpui::AnyElement) -> gpui::Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .child(
            div()
                .w(px(CHEVRON_SLOT))
                .h(px(16.0))
                .flex_none()
                .flex()
                .items_center()
                .children(slot),
        )
        .child(glyph)
}

/// The line a drop beside a row draws, at that row's indent.
fn drop_line(indent: f32, after: bool) -> gpui::Div {
    div()
        .absolute()
        .left(px(indent))
        .right_0()
        .h(px(2.0))
        .map(|d| if after { d.bottom_0() } else { d.top_0() })
        .bg(c(if theme::tints() {
            color::ACCENT
        } else {
            color::TEXT
        }))
}

/// (index key, filter, collapse generation, Local matches, new-folder parent, `~/.ssh/config` shown, the folder whose
/// heading is typed).
type RowsKey = (
    (u64, u64),
    String,
    u64,
    bool,
    Option<Vec<String>>,
    bool,
    Option<Vec<String>>,
);

/// A drag's origin and what it moves: (session id, folder) pairs and top-most folders.
pub(super) type DragPayload = (Key, Vec<(String, Vec<String>)>, Vec<Vec<String>>);

/// What a confirmation sheet does when confirmed.
#[derive(Clone)]
pub(super) enum ConfirmAction {
    /// Open these sessions (ids), at most [`OPEN_ALL_MAX`].
    OpenAll(Vec<String>),
    /// The same, and the folders' logins may be used for what was listed (SESS-002). The second choice opens them without.
    OpenWithLogin(Vec<String>, Vec<myxterm_sessions::Offer>),
    /// Open these terminal sessions as one split tab (and these remote desktops in their own tabs);
    /// `shared`: multi-input Ready when it connects (MULTI_HOST_SPLIT.md §3a). `move_open`: the confirm button is
    /// "Move them here" (sessions open in other tabs move into it); the second choice opens second connections.
    OpenSplit {
        terminals: Vec<String>,
        desktops: Vec<String>,
        shared: bool,
        move_open: bool,
    },
    /// Delete a saved workspace or template (WS-001), by id. Open tabs stay.
    DeleteWorkspace(String),
    /// Delete folders (with everything inside) and sessions, in one undoable write.
    Delete {
        sessions: Vec<String>,
        folders: Vec<Vec<String>>,
        label: String,
    },
    /// Save a parsed import (RC1 S12.01: the summary comes first, nothing is written before Import).
    Import(Box<import_view::PendingImport>),
    /// Import, first card: read the settings file found on this computer, or choose a file.
    PickImport(ImportSource, Option<std::path::PathBuf>),
    /// Prepare this backup to be restored at the next start (APP-104).
    Restore(Box<myxterm_backup::Snapshot>),
    /// Empty the list of recently deleted sessions (SESS-119).
    ForgetRemoved,
    /// Delete this file of the recordings folder (REC-001).
    DeleteRecording(std::path::PathBuf),
    /// After an import: copy by selecting, paste with a right click, as that program does.
    MouseHabits,
    /// The field of a session's detail was left with another value (`session_details`): save it, or (Cancel) discard it.
    LeftDetail(Box<session_details::Left>),
}

impl ConfirmAction {
    /// The look of the confirm button: the danger look only where something is lost.
    pub(super) fn ok_kind(&self) -> ButtonKind {
        match self {
            ConfirmAction::Delete { .. }
            | ConfirmAction::DeleteWorkspace(_)
            | ConfirmAction::Restore(_)
            | ConfirmAction::DeleteRecording(_)
            | ConfirmAction::ForgetRemoved => ButtonKind::Danger,
            ConfirmAction::OpenAll(_)
            | ConfirmAction::OpenWithLogin(..)
            | ConfirmAction::OpenSplit { .. }
            | ConfirmAction::Import(_)
            | ConfirmAction::PickImport(..)
            | ConfirmAction::LeftDetail(_)
            | ConfirmAction::MouseHabits => ButtonKind::Primary,
        }
    }

    /// The confirm button is there, but does nothing: what it is about can't be done, and the question says why.
    fn ok_off(&self) -> bool {
        matches!(self, ConfirmAction::LeftDetail(l) if !l.valid)
    }

    /// The Cancel button, of the same kind as the confirm button beside it: one question never shows one button
    /// translated and the other in English.
    pub(super) fn cancel_label(&self) -> &'static str {
        match self {
            ConfirmAction::Import(_)
            | ConfirmAction::PickImport(..)
            | ConfirmAction::MouseHabits => tr!(ctx = "import question", "Cancel"),
            ConfirmAction::Delete { .. }
            | ConfirmAction::DeleteWorkspace(_)
            | ConfirmAction::Restore(_)
            | ConfirmAction::ForgetRemoved
            | ConfirmAction::DeleteRecording(_)
            | ConfirmAction::OpenAll(_)
            | ConfirmAction::OpenWithLogin(..)
            | ConfirmAction::OpenSplit { .. } => tr!(button, ctx = "session tree", "Cancel"),
            ConfirmAction::LeftDetail(_) => tr!(button, ctx = "changed detail", "Discard"),
        }
    }
}

/// A tree confirmation (R1 §1.5 / F7): default focus on Cancel; Enter on Cancel never acts.
pub(super) struct Confirm {
    pub title: String,
    pub lines: Vec<String>,
    pub prod: usize,
    pub button: String,
    /// A second choice between Cancel and the confirm button ("Open second connections", MULTI_HOST_SPLIT.md §3a
    /// step 8).
    pub alt: Option<String>,
    pub action: ConfirmAction,
    /// Where the keyboard is (Cancel unless the sheet says otherwise).
    pub at: Stop,
}

/// A button of a tree confirmation, left to right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stop {
    Cancel,
    /// The second choice, when there is one.
    Alt,
    Confirm,
}

/// Tab or → (Shift+Tab or ← with `back`) on a tree confirmation: Cancel, the second choice (`alt`), the confirm
/// button, round. The keyboard never leaves the sheet.
pub(super) fn next_stop(at: Stop, alt: bool, back: bool) -> Stop {
    let ring: &[Stop] = if alt {
        &[Stop::Cancel, Stop::Alt, Stop::Confirm]
    } else {
        &[Stop::Cancel, Stop::Confirm]
    };
    let i = ring.iter().position(|&s| s == at).unwrap_or(0);
    let n = ring.len();
    ring[if back { (i + n - 1) % n } else { (i + 1) % n }]
}

/// Sidebar tree state: the index, the visible rows, cursor, collapse set and focus.
pub(super) struct TreeState {
    pub index: Index,
    pub rows: Vec<Row>,
    /// (store revision, imported generation) the index was built from.
    index_of: Option<(u64, u64)>,
    /// What the rows were built from: index key, filter, collapse generation, local-visible, new-folder parent.
    rows_of: Option<RowsKey>,
    pub collapsed: HashSet<Vec<String>>,
    collapsed_gen: u64,
    /// The collapse set came from settings or a user action (persist it); false = the first-run default.
    collapsed_saved: bool,
    pub focus: FocusHandle,
    pub scroll: UniformListScrollHandle,
    /// The keyboard cursor (a row identity, so it survives rebuilds).
    pub cursor: Option<Key>,
    pub imported_gen: u64,
    pub confirm: Option<Confirm>,
    /// The English title and lines of `confirm` when its words include a translation no native reader reviewed yet
    /// (review M7); the sheet shows them under the draft. `None` in English and for a reviewed translation.
    pub confirm_original: Option<(Option<String>, Vec<String>)>,
    /// Where the text of `confirm` is scrolled to.
    pub confirm_scroll: gpui::ScrollHandle,
    pub confirm_focus: FocusHandle,
    /// What is typed for something else while a question comes up doesn't answer it (`session_details`).
    pub confirm_came_up: crate::held_key::CameUp,
    /// The inline create / rename row.
    pub edit: Option<TreeEdit>,
    /// While a detail is edited: a mouse button is down ([`Workspace::details_mouse`]).
    pub pressed: std::rc::Rc<std::cell::Cell<bool>>,
    /// Undoable tree operations, oldest first.
    pub undo: Vec<UndoItem>,
    undo_seq: u64,
    /// The sessions of the last move that can use their new folder's login, for the toast of that operation.
    pub(super) moved_in: (u64, Vec<String>),
    /// Multi-selection (empty or one row = just the cursor) and the Shift anchor (R1 §2.1).
    pub sel: HashSet<Key>,
    pub anchor: Option<Key>,
    /// Mouse went down on a row of a multi-selection: a click (no drag) makes it the only selected row.
    pending_collapse: Option<Key>,
    /// Rows cut with Cmd/Ctrl+X, waiting for a paste (drawn at 50 %).
    pub cut: Vec<Key>,
    /// The list's scrollbar (issue #448), and how far its names are moved sideways.
    pub bar: crate::page_scroll::PageScroll,
    pub shift: tree_shift::Shift,
    /// Counts the rebuilds of `rows`.
    pub rows_gen: u64,
    /// The top level keeps a hand-made order ([`Workspace::arranged_by_hand`], once per index).
    pub top_arranged: bool,
    /// Where the current drag would drop (from the last drag move).
    pub drag: Option<DropTarget>,
    /// What the current drag moves, resolved once per drag (not per pointer move).
    pub drag_payload: Option<DragPayload>,
    expand_seq: u64,
    expand_path: Option<Vec<String>>,
    scroll_speed: f32,
    autoscrolling: bool,
    pub picker: Option<MovePicker>,
    /// "Change icon…" (issue #343), while open.
    pub icon_pick: Option<IconPick>,
    /// "Lock arrangement" (settings.toml).
    pub locked: bool,
    /// The `~/.ssh/config` group is in the tree (Settings → Hosts, issue #342).
    pub show_ssh_config: bool,
    /// Groups of which only the header shows ([`Group::fold_id`]).
    pub folded: Vec<String>,
}

impl TreeState {
    pub fn new(settings: &crate::app_settings::Settings, cx: &mut App) -> TreeState {
        let (collapsed, saved) = match &settings.collapsed_folders {
            Some(list) => (list.iter().cloned().collect(), true),
            None => (HashSet::new(), false),
        };
        let scroll = UniformListScrollHandle::new();
        TreeState {
            bar: crate::page_scroll::PageScroll::of_list(&scroll),
            shift: tree_shift::Shift::default(),
            rows_gen: 0,
            top_arranged: false,
            index: Index::default(),
            rows: Vec::new(),
            index_of: None,
            rows_of: None,
            collapsed,
            collapsed_gen: 0,
            collapsed_saved: saved,
            focus: cx.focus_handle(),
            scroll,
            cursor: None,
            imported_gen: 0,
            confirm: None,
            confirm_original: None,
            confirm_scroll: gpui::ScrollHandle::new(),
            confirm_focus: cx.focus_handle(),
            confirm_came_up: Default::default(),
            edit: None,
            pressed: Default::default(),
            undo: Vec::new(),
            undo_seq: 0,
            moved_in: Default::default(),
            sel: HashSet::new(),
            anchor: None,
            pending_collapse: None,
            cut: Vec::new(),
            drag: None,
            drag_payload: None,
            expand_seq: 0,
            expand_path: None,
            scroll_speed: 0.0,
            autoscrolling: false,
            picker: None,
            icon_pick: None,
            locked: settings.lock_arrangement,
            show_ssh_config: settings.show_ssh_config,
            folded: settings.folded_groups.clone(),
        }
    }

    /// The collapse set to persist (`None` while it is still the untouched first-run default).
    pub fn collapsed_for_settings(&self) -> Option<Vec<Vec<String>>> {
        self.collapsed_saved.then(|| {
            let mut v: Vec<Vec<String>> = self.collapsed.iter().cloned().collect();
            v.sort();
            v
        })
    }
}

/// The secondary modifier: ⌘ on macOS, Ctrl elsewhere.
pub(super) fn secondary(m: &gpui::Modifiers) -> bool {
    if crate::platform::IS_MAC {
        m.platform
    } else {
        m.control
    }
}

impl Workspace {
    /// The height of a row of the session list ("Session list" in Settings).
    pub(super) fn row_h(&self) -> f32 {
        match self.session_list {
            SessionList::Roomy => ROW_H,
            SessionList::Compact => 24.0,
        }
    }

    pub(super) fn saved_entries(&self) -> &[Entry] {
        self.store.as_ref().map(|s| s.entries()).unwrap_or(&[])
    }

    /// Rebuilds the index and rows if (and only if) something they derive from changed.
    pub(super) fn refresh_tree(&mut self) {
        let index_key = (
            self.store.as_ref().map_or(0, |s| s.revision()),
            self.tree.imported_gen,
        );
        if self.tree.index_of != Some(index_key) {
            let folders = self.store.as_ref().map(|s| s.folders()).unwrap_or_default();
            self.tree.index = Index::build(self.saved_entries(), &folders, &self.imported);
            if let Some(store) = self.store.as_ref() {
                self.tree.index.set_folder_looks(store.folder_looks());
            }
            if !self.tree.collapsed_saved && self.tree.index_of.is_none() {
                // First run: a big inventory starts with its top level collapsed (R1 §4 #1).
                if self.tree.index.saved_count() > COLLAPSE_DEFAULT_ABOVE {
                    self.tree.collapsed = self
                        .tree
                        .index
                        .root_folders
                        .iter()
                        .map(|f| self.tree.index.folders[*f as usize].path.clone())
                        .collect();
                }
            }
            self.tree.top_arranged = self.arranged_by_hand(&[]);
            self.tree.index_of = Some(index_key);
        }
        let f = self.filter.trim().to_lowercase();
        // The App Store edition has no shell of its own to offer; saved ones stay listed and say why they don't open.
        let local = !crate::edition::STORE
            && (f.is_empty()
                || "local terminal".contains(&f) // l10n: not-ui search word (English always matches)
                || tr!(ctx = "session tree search word", "local terminal").contains(&f)
                || shell_name().contains(&f)
                || Query::parse(&f).fits(LOCAL_SHELL));
        let new_in = match self.tree.edit.as_ref().map(|e| &e.target) {
            Some(EditTarget::NewFolder(p)) => Some(p.clone()),
            _ => None,
        };
        let heading_of = match self.tree.edit.as_ref().map(|e| &e.target) {
            Some(EditTarget::Heading(p)) => Some(p.clone()),
            _ => None,
        };
        let rows_key = (
            index_key,
            self.filter.clone(),
            self.tree.collapsed_gen,
            local,
            new_in,
            self.tree.show_ssh_config,
            heading_of,
        );
        if self.tree.rows_of.as_ref() != Some(&rows_key) {
            self.tree.rows = st::rows(
                &self.tree.index,
                &st::ViewOpts {
                    filter: &self.filter,
                    collapsed: &self.tree.collapsed,
                    local,
                    new_folder_in: rows_key.4.as_deref(),
                    heading_of: rows_key.6.as_deref(),
                    ssh_config: self.tree.show_ssh_config,
                    folded: &self.tree.folded,
                },
            );
            self.tree.rows_of = Some(rows_key);
            self.tree.rows_gen += 1;
        }
        self.sync_cursor();
    }

    /// The tree cursor follows `selected` when something else (Hosts page, palette, editor) changed it.
    fn sync_cursor(&mut self) {
        let agrees = match (&self.tree.cursor, self.selected.as_deref()) {
            (Some(Key::Folder(_)), None) => true,
            (Some(Key::Local), Some("local")) => true,
            (
                Some(Key::Session(a) | Key::Favorite(a) | Key::LocalSaved(a) | Key::SshConfig(a)),
                Some(b),
            ) => a == b,
            (None, None) => true,
            _ => false,
        };
        if !agrees {
            self.tree.cursor = self.selected.as_deref().map(|id| self.key_for_id(id));
        }
    }

    fn key_for_id(&self, id: &str) -> Key {
        if id == "local" {
            Key::Local
        } else if self.store.as_ref().is_some_and(|s| s.get(id).is_some()) {
            Key::Session(id.to_string())
        } else {
            Key::SshConfig(id.to_string())
        }
    }

    /// Where a new session goes: the highlighted folder, or the one of the highlighted session.
    pub(super) fn highlighted_folder(&self) -> Vec<String> {
        if let Some(id) = self.selected.as_deref() {
            let session = self.store.as_ref().and_then(|s| s.get(id));
            return session.map(|e| e.folder.clone()).unwrap_or_default();
        }
        match &self.tree.cursor {
            Some(Key::Folder(path)) => path.clone(),
            _ => Vec::new(),
        }
    }

    /// Expands the folder at `path`, so that what is in it can be seen.
    pub(super) fn show_folder(&mut self, path: &[String]) {
        for n in 1..=path.len() {
            self.set_collapsed(&path[..n], false);
        }
    }

    /// Moves the cursor (and the shared session selection) to `key`.
    pub(super) fn set_cursor(&mut self, key: Option<Key>) {
        self.selected = match &key {
            Some(Key::Local) => Some("local".into()),
            Some(
                Key::Session(id) | Key::Favorite(id) | Key::LocalSaved(id) | Key::SshConfig(id),
            ) => Some(id.clone()),
            Some(Key::Folder(_)) | None => None,
        };
        self.tree.cursor = key;
    }

    pub(super) fn key_at(&self, i: usize) -> Option<Key> {
        let row = self.tree.rows.get(i)?;
        st::key_of(row, &self.tree.index, self.saved_entries(), &self.imported)
    }

    /// The cursor's row index in the visible rows.
    pub(super) fn cursor_row(&self) -> Option<usize> {
        let key = self.tree.cursor.as_ref()?;
        let (ix, entries, imported) = (&self.tree.index, self.saved_entries(), &self.imported);
        self.tree
            .rows
            .iter()
            .position(|r| st::row_is(r, key, ix, entries, imported))
    }

    fn row_selected(&self, i: usize) -> bool {
        let Some(key) = self.tree.cursor.as_ref() else {
            return false;
        };
        self.tree.rows.get(i).is_some_and(|r| {
            st::row_is(
                r,
                key,
                &self.tree.index,
                self.saved_entries(),
                &self.imported,
            )
        })
    }

    /// The first selectable session row (the filter's default selection).
    pub(super) fn first_match(&mut self) -> Option<Key> {
        self.refresh_tree();
        let i = self.tree.rows.iter().position(|r| {
            matches!(
                r,
                Row::Session { .. }
                    | Row::Favorite { .. }
                    | Row::LocalSaved { .. }
                    | Row::SshConfig { .. }
                    | Row::Local
            )
        })?;
        self.key_at(i)
    }

    /// Whether the cursor is on a visible row.
    pub(super) fn cursor_visible(&mut self) -> bool {
        self.refresh_tree();
        self.cursor_row().is_some()
    }

    pub(super) fn set_collapsed(&mut self, path: &[String], collapsed: bool) {
        let changed = if collapsed {
            self.tree.collapsed.insert(path.to_vec())
        } else {
            self.tree.collapsed.remove(path)
        };
        if changed {
            self.collapsed_changed();
        }
    }

    /// Expands or collapses a folder and every folder below it (Alt+Right / Alt+Left, Alt-click).
    fn set_subtree(&mut self, path: &[String], collapsed: bool) {
        let paths: Vec<Vec<String>> = self
            .tree
            .index
            .folders
            .iter()
            .filter(|f| f.path.starts_with(path))
            .map(|f| f.path.clone())
            .collect();
        for p in paths {
            if collapsed {
                self.tree.collapsed.insert(p);
            } else {
                self.tree.collapsed.remove(&p);
            }
        }
        self.collapsed_changed();
    }

    /// A folder was renamed: its collapse state (and its sub-folders') follows the new path (R1 §1.4).
    pub(super) fn folder_renamed(&mut self, path: &[String], name: &str) {
        let mut to = path.to_vec();
        if let Some(last) = to.last_mut() {
            *last = name.to_string();
        }
        if self.tree.collapsed.iter().any(|p| p.starts_with(path)) {
            st::rekey(&mut self.tree.collapsed, |p| Some(st::rebase(p, path, &to)));
            self.collapsed_changed();
        }
        if let Some(Key::Folder(p)) = &self.tree.cursor
            && p.starts_with(path)
        {
            self.tree.cursor = Some(Key::Folder(st::rebase(p, path, &to)));
        }
    }

    pub(super) fn collapsed_changed(&mut self) {
        self.tree.collapsed_gen += 1;
        self.tree.collapsed_saved = true;
        self.save_settings();
    }

    /// Settings > Hosts > "Show hosts from ~/.ssh/config", and View > "Hosts from ~/.ssh/config".
    pub(super) fn toggle_ssh_config(&mut self, cx: &mut Context<Self>) {
        // A shortcut of the user's sends the command past the greyed row.
        if let Some(why) = settings_page::Policy::current().lock_of("show_ssh_config") {
            self.push_hint(why.to_string(), cx);
            return cx.notify();
        }
        self.tree.show_ssh_config = !self.tree.show_ssh_config;
        // The cursor follows what was chosen elsewhere, e.g. in the command box.
        self.refresh_tree();
        // A host that is hidden isn't selected any more: Enter would connect to what nobody sees.
        if !self.tree.show_ssh_config {
            self.tree.sel.retain(|k| !matches!(k, Key::SshConfig(_)));
            if matches!(self.tree.cursor, Some(Key::SshConfig(_))) {
                self.set_cursor(None);
            }
        }
        self.save_settings();
        cx.notify();
    }

    /// Folds the rows of group `g` away, or shows them again (a click on its header).
    pub(super) fn fold_group(&mut self, g: Group, cx: &mut Context<Self>) {
        let Some(id) = g.fold_id() else { return };
        self.refresh_tree();
        let shown = |r: &Row| matches!(r, Row::Group(x, _) if *x == g);
        // By command: nothing is folded that nobody sees.
        if self.filters() || !self.tree.rows.iter().any(shown) {
            return;
        }
        let seen = self.cursor_visible();
        let before = self.tree.folded.len();
        self.tree.folded.retain(|f| f != id);
        if self.tree.folded.len() == before {
            self.tree.folded.push(id.to_string());
        }
        self.tree.collapsed_gen += 1;
        // A row that is folded away isn't selected any more: Delete, F2 and Enter would act on what nobody sees.
        self.tree.sel.clear();
        if seen && !self.cursor_visible() {
            self.set_cursor(None);
        }
        self.save_settings();
        cx.notify();
    }

    /// Whether the filter field narrows the tree (`kind:` alone doesn't yet).
    fn filters(&self) -> bool {
        !Query::parse(&self.filter).is_empty()
    }

    fn toggle_folder(&mut self, path: &[String], subtree: bool, cx: &mut Context<Self>) {
        let collapse = !self.tree.collapsed.contains(path);
        if subtree {
            self.set_subtree(path, collapse);
        } else {
            self.set_collapsed(path, collapse);
        }
        cx.notify();
    }

    pub(super) fn scroll_to_cursor(&mut self) {
        if let Some(i) = self.cursor_row() {
            self.tree.scroll.scroll_to_item(i, ScrollStrategy::Nearest);
        }
    }

    /// Rows that fit in the list's viewport (PageUp / PageDown step).
    fn page_rows(&self) -> usize {
        let h = f32::from(self.tree.scroll.0.borrow().base_handle.bounds().size.height);
        ((h / self.row_h()).floor() as usize)
            .saturating_sub(1)
            .max(1)
    }

    /// The window position of a row's bottom-left corner (keyboard-opened menus anchor there).
    fn row_anchor(&self, i: usize, window: &Window) -> gpui::Point<gpui::Pixels> {
        let state = self.tree.scroll.0.borrow();
        let b = state.base_handle.bounds();
        let off = state.base_handle.offset().y;
        let y = b.origin.y + off + px(self.row_h() * (i as f32 + 1.0));
        let y = y.clamp(b.origin.y, b.origin.y + b.size.height);
        gpui::point(self.tree_menu_x(window), y)
    }

    /// Where the tree's keyboard-opened menus start: over the sidebar's inner edge, so that they lie mostly beside
    /// the rows. On the right that means to the left of it.
    pub(super) fn tree_menu_x(&self, window: &Window) -> gpui::Pixels {
        let x = self.sidebar_x(window);
        if self.sidebar_right {
            (x - px(200.0)).max(px(0.0))
        } else {
            x + px(self.sidebar_w(window) - 40.0)
        }
    }

    /// Opens the cursor row's context menu (Shift+F10, the Menu key, R1 §1.8).
    pub(super) fn open_cursor_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.refresh_tree();
        let Some(i) = self.cursor_row() else {
            return false;
        };
        let at = self.row_anchor(i, window);
        let target = match self.tree.cursor.clone() {
            Some(Key::Folder(p)) => MenuTarget::Folder(p),
            Some(
                Key::Session(id) | Key::Favorite(id) | Key::LocalSaved(id) | Key::SshConfig(id),
            ) => MenuTarget::Session(id),
            _ => return false,
        };
        self.open_menu(target, at, cx);
        true
    }

    /// Down in the filter field: the tree takes the keyboard with the cursor on the first (or next) row.
    pub(super) fn enter_tree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_tree();
        if self.cursor_row().is_none() {
            let first = if self.filter.trim().is_empty() {
                self.tree.rows.iter().position(st::selectable)
            } else {
                self.tree.rows.iter().position(|r| {
                    matches!(
                        r,
                        Row::Session { .. }
                            | Row::Favorite { .. }
                            | Row::LocalSaved { .. }
                            | Row::SshConfig { .. }
                    )
                })
            };
            let key = first.and_then(|i| self.key_at(i));
            self.set_cursor(key);
        } else {
            self.move_cursor(1);
        }
        window.focus(&self.tree.focus, cx);
        self.scroll_to_cursor();
        cx.notify();
    }

    /// Moves the cursor `delta` selectable rows (clamped at both ends).
    fn move_cursor(&mut self, delta: isize) {
        let sel: Vec<usize> = (0..self.tree.rows.len())
            .filter(|i| st::selectable(&self.tree.rows[*i]))
            .collect();
        if sel.is_empty() {
            return;
        }
        let at = self
            .cursor_row()
            .and_then(|r| sel.iter().position(|i| *i >= r));
        let next = match at {
            None => 0,
            Some(p) => (p as isize + delta).clamp(0, sel.len() as isize - 1) as usize,
        };
        let key = self.key_at(sel[next]);
        self.set_cursor(key);
    }

    /// Keys while the tree has focus (R1 §1.8). Printable keys go back to the filter (search-first).
    pub(super) fn tree_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let k = &ev.keystroke;
        let m = k.modifiers;
        if self.tree.edit.is_some() {
            // The inline name field has the keyboard: Enter commits, Escape cancels, the rest is typing.
            match k.key.as_str() {
                "enter" => self.commit_edit(false, window, cx),
                "escape" => self.end_edit(false, window, cx),
                _ => return,
            }
            cx.stop_propagation();
            return;
        }
        self.refresh_tree();
        if self.menu_access_key(k.key.as_str(), &m, window, cx) {
            cx.stop_propagation();
            return;
        }
        let cur = self.cursor_row();
        let row = cur.and_then(|i| self.tree.rows.get(i).copied());
        let sec = secondary(&m);
        match k.key.as_str() {
            "down" | "up" if m.alt && !sec && !m.shift => {
                self.nudge_session(if k.key == "down" { 1 } else { -1 }, cx);
            }
            "down" | "up" if !sec => {
                let d = if k.key == "down" { 1 } else { -1 };
                if m.shift {
                    self.extend_selection(d);
                } else {
                    self.tree.sel.clear();
                    self.move_cursor(d);
                    self.tree.anchor = self.tree.cursor.clone();
                }
            }
            "home" => self.move_cursor(isize::MIN / 2),
            "end" => self.move_cursor(isize::MAX / 2),
            "pagedown" => self.move_cursor(self.page_rows() as isize),
            "pageup" => self.move_cursor(-(self.page_rows() as isize)),
            // Issue #448: a name that doesn't fit is read by moving the names, as with the bar under the list.
            "right" | "left" if m.shift && !m.alt && !sec => {
                let by = tree_shift::KEY_STEP;
                let by = if k.key == "right" { by } else { -by };
                self.set_tree_shift(self.tree_shift() + by, cx);
            }
            "right" => match row {
                Some(Row::Folder {
                    folder, expanded, ..
                }) => {
                    let path = self.tree.index.folders[folder as usize].path.clone();
                    if m.alt {
                        self.set_subtree(&path, false);
                    } else if !expanded {
                        self.set_collapsed(&path, false);
                    } else if let Some(i) = cur
                        && let Some(Row::Folder { depth, .. }) = self.tree.rows.get(i).copied()
                        && self
                            .tree
                            .rows
                            .get(i + 1)
                            .and_then(st::tree_depth)
                            .is_some_and(|d| d > depth)
                    {
                        let key = self.key_at(i + 1);
                        self.set_cursor(key);
                    }
                }
                _ => return,
            },
            "left" => {
                if let Some(Row::Folder {
                    folder, expanded, ..
                }) = row
                {
                    let path = self.tree.index.folders[folder as usize].path.clone();
                    if m.alt {
                        self.set_subtree(&path, true);
                    } else if expanded && self.filter.trim().is_empty() {
                        self.set_collapsed(&path, true);
                    } else if let Some(p) = cur.and_then(|i| st::parent_row(&self.tree.rows, i)) {
                        let key = self.key_at(p);
                        self.set_cursor(key);
                    }
                } else if let Some(p) = cur.and_then(|i| st::parent_row(&self.tree.rows, i)) {
                    let key = self.key_at(p);
                    self.set_cursor(key);
                } else {
                    return;
                }
            }
            "enter" => match row {
                Some(Row::Folder { folder, .. }) => {
                    let path = self.tree.index.folders[folder as usize].path.clone();
                    self.toggle_folder(&path, false, cx);
                }
                Some(_) if self.tree.sel.len() > 1 => self.open_tree_selection(window, cx),
                Some(_) => self.open_selected(m.shift, window, cx),
                None => return,
            },
            "escape" => {
                // Escape: cancel a drag → clear the cut → clear the multi-selection → clear the filter → back to
                // the active tab (R1 §1.8).
                if self.cancel_tree_drag(window, cx) || self.tree_escape_step() {
                } else if self.filter.is_empty() {
                    self.activate(self.active_in(window), window, cx);
                } else {
                    self.set_filter(String::new(), cx);
                }
            }
            "menu" | "contextmenu" | "apps" => {
                self.open_cursor_menu(window, cx);
            }
            "f2" => self.start_rename(window, cx),
            "delete" => {
                let (s, f) = self.selection_payload();
                self.request_delete(s, f, window, cx);
            }
            "backspace" if crate::platform::IS_MAC && m.platform => {
                let (s, f) = self.selection_payload();
                self.request_delete(s, f, window, cx);
            }
            "/" => window.focus(&self.filter_focus, cx),
            _ => {
                // A printable key returns to the filter and types there (R1 §1.8: search-first is kept).
                let printable = k.key_char.as_deref().filter(|c| {
                    !c.is_empty()
                        && !c.chars().any(char::is_control)
                        && !sec
                        && !m.control
                        && !m.alt
                });
                let Some(text) = printable else { return };
                let f = format!("{}{text}", self.filter);
                window.focus(&self.filter_focus, cx);
                self.set_filter(f, cx);
            }
        }
        self.scroll_to_cursor();
        cx.stop_propagation();
        cx.notify();
    }

    /// Access keys of the folder and session menus while the tree has the keyboard (R1 §1.8). True if handled.
    fn menu_access_key(
        &mut self,
        key: &str,
        m: &gpui::Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(target) = self.menu.as_ref().map(|m| m.target.clone()) else {
            return false;
        };
        if key == "escape" {
            self.menu = None;
            cx.notify();
            return true;
        }
        if secondary(m) || m.alt || m.control {
            return false;
        }
        match target {
            MenuTarget::Folder(path) => self.folder_menu_key(&path, key, window, cx),
            MenuTarget::Session(id) => self.session_menu_key(&id, key, window, cx),
            _ => false,
        }
    }

    /// Folder menu by access key: new **S**ession here, **A**dd many, **N**ew subfolder, **O**pen all, **R**ename, change **I**con…,
    /// **W**atch on the board of hosts, **H**eading above…, no**T**es (runbook), **U**ngroup, **D**elete folder….
    pub(super) fn folder_menu_key(
        &mut self,
        path: &[String],
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match key {
            "o" => {
                self.menu = None;
                self.open_folder_all(path, window, cx);
            }
            "s" => {
                self.menu = None;
                self.open_editor(None, path.to_vec(), window, cx);
            }
            "k" => {
                self.menu = None;
                let ids = (self.store.as_ref())
                    .map(|s| s.in_folder(path))
                    .unwrap_or_default();
                self.check_hosts(&ids, cx);
            }
            "x" => {
                self.menu = None;
                // S4: the menu acts on this folder, never on an invisible earlier selection.
                let key = Key::Folder(path.to_vec());
                if !self.tree.sel.contains(&key) {
                    self.tree.sel.clear();
                    self.set_cursor(Some(key));
                }
                self.open_run_on(window, cx);
            }
            "t" => self.edit_runbook(Owner::Folder(path.to_vec()), window, cx),
            "w" => {
                self.menu = None;
                let ids = (self.store.as_ref())
                    .map(|s| s.in_folder(path))
                    .unwrap_or_default();
                self.open_board(ids, window, cx);
            }
            "a" => {
                self.menu = None;
                self.open_add_many(Some(path.to_vec()), window, cx);
            }
            "g" => {
                self.menu = None;
                self.open_folder_sheet(path, window, cx);
            }
            "n" => {
                self.menu = None;
                self.start_new_folder(Some(path.to_vec()), window, cx);
            }
            "r" => {
                self.menu = None;
                self.set_cursor(Some(Key::Folder(path.to_vec())));
                self.start_rename(window, cx);
            }
            "u" => {
                self.menu = None;
                self.ungroup(path, cx);
            }
            "h" => {
                self.menu = None;
                self.start_heading(path, window, cx);
            }
            "b" if self.arranged_by_hand(path) => {
                self.menu = None;
                self.sort_by_name(path, cx);
            }
            "d" => {
                self.menu = None;
                let key = Key::Folder(path.to_vec());
                if self.tree.sel.len() > 1 && self.tree.sel.contains(&key) {
                    let (s, f) = self.selection_payload();
                    self.request_delete(s, f, window, cx);
                } else {
                    self.request_delete(Vec::new(), vec![path.to_vec()], window, cx);
                }
            }
            "m" | "i" => {
                self.menu = None;
                let k = Key::Folder(path.to_vec());
                if !self.tree.sel.contains(&k) {
                    self.tree.sel.clear();
                    self.set_cursor(Some(k));
                }
                if key == "m" {
                    self.open_move_picker(window, cx);
                } else {
                    self.open_icon_picker(true, window, cx);
                }
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    /// Session menu by access key: **O**pen selected, open in sp**L**it, with s**H**ared input, **C**onnect, connect
    /// in a new **T**ab, **E**dit, **R**ename, change **I**con…, **D**elete….
    pub(super) fn session_menu_key(
        &mut self,
        id: &str,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(e) = self.entry_by_id(id).cloned() else {
            return false;
        };
        let has_host = !matches!(e.kind, Kind::Local | Kind::Serial);
        match key {
            "o" if self.selection_size_with(id).is_some() => {
                self.menu = None;
                self.open_tree_selection(window, cx);
            }
            // MULTI_HOST_SPLIT.md §3a: in sp**l**it, with s**h**ared input.
            "l" | "h" if self.selection_size_with(id).is_some() => {
                self.menu = None;
                self.open_tree_selection_split(key == "h", window, cx);
            }
            "c" | "t" => {
                self.menu = None;
                self.open_entry_by_hand(&e, key == "t", window, cx);
            }
            "e" => {
                self.menu = None;
                self.open_editor(Some(id.to_string()), Vec::new(), window, cx);
            }
            "x" if myxterm_sessions::bulk::fits(e.kind) => self.open_tools_for(e, window, cx),
            "k" if has_host => {
                self.menu = None;
                self.check_hosts_with(id, cx);
            }
            // AUTO-106.
            "n" => self.edit_runbook(Owner::Session(id.to_owned()), window, cx),
            // "Change saved password…": offered only when the menu found a stored login password.
            "p" if self.menu_password.as_deref() == Some(id) => {
                self.open_password_sheet(id, window, cx);
            }
            "r" | "d" | "m" | "i" if e.origin == myxterm_sessions::Origin::Saved => {
                self.menu = None;
                if self.store.as_ref().is_some_and(|s| s.get(id).is_none()) {
                    return true;
                }
                if !matches!(
                    &self.tree.cursor,
                    Some(Key::Session(c) | Key::Favorite(c) | Key::LocalSaved(c)) if c == id
                ) {
                    self.tree.sel.clear();
                    self.set_cursor(Some(Key::Session(id.to_string())));
                }
                let in_sel = self.tree.sel.len() > 1 && self.sel_holds_session(id);
                match key {
                    "r" => self.start_rename(window, cx),
                    "m" => self.open_move_picker(window, cx),
                    "i" => self.open_icon_picker(false, window, cx),
                    _ if in_sel => {
                        let (s, f) = self.selection_payload();
                        self.request_delete(s, f, window, cx);
                    }
                    _ => self.request_delete(vec![id.to_string()], Vec::new(), window, cx),
                }
            }
            "b" if e.origin == myxterm_sessions::Origin::Saved
                && self.arranged_by_hand(&e.folder) =>
            {
                self.menu = None;
                self.sort_by_name(&e.folder, cx);
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    /// "Open all" on a folder (SESS-102): every session inside it, sub-folders included, through the one bulk path
    /// (asks above ten; PROD always opens without connecting: WORKSPACES_R1 Q4/S4).
    pub(super) fn open_folder_all(
        &mut self,
        path: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ids = self
            .store
            .as_ref()
            .map(|s| s.in_folder(path))
            .unwrap_or_default();
        self.request_open_many(
            ids,
            tr!("Folder: {path}.", path = path.join(" / ")),
            window,
            cx,
        );
    }

    /// "Open N selected" / Enter on a multi-selection: the selected sessions, and every session inside selected
    /// folders, each once, in that order.
    pub(super) fn open_tree_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (sessions, folders) = self.selection_payload();
        let mut ids = sessions;
        if let Some(store) = self.store.as_ref() {
            for f in &folders {
                ids.extend(store.in_folder(f));
            }
        }
        let mut seen = HashSet::new();
        ids.retain(|id| seen.insert(id.clone()));
        self.request_open_many(ids, tr!("From the selection.").to_owned(), window, cx);
    }

    /// "Open {n} in split" / "with shared input" on the tree's selection (folders give the sessions inside them).
    pub(super) fn open_tree_selection_split(
        &mut self,
        shared: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (sessions, folders) = self.selection_payload();
        let mut ids = sessions;
        if let Some(store) = self.store.as_ref() {
            for f in &folders {
                ids.extend(store.in_folder(f));
            }
        }
        self.request_open_split(ids, shared, window, cx);
    }

    pub(super) fn ask(&mut self, confirm: Confirm, window: &mut Window, cx: &mut Context<Self>) {
        // Issue #342 (Fable R-1): only the main window draws the sheet.
        if self.asked_elsewhere(window) {
            self.in_main(cx, move |ws, window, cx| ws.ask(confirm, window, cx));
            return;
        }
        self.menu = None;
        self.tree.confirm = Some(confirm);
        self.tree.confirm_original = None;
        self.tree.confirm_scroll = gpui::ScrollHandle::new();
        window.focus(&self.tree.confirm_focus, cx);
        cx.notify();
    }

    /// [`Self::ask`] for a sheet built from `tr!(safety, …)` text: under an unreviewed draft it also keeps the
    /// English original to show beneath (review M7). `build` runs twice then, so it must not consume anything.
    pub(super) fn ask_modal(
        &mut self,
        build: impl FnMut() -> Confirm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let m = myxterm_l10n::modal(build);
        let original = m.original.map(|o| (Some(o.title), o.lines));
        self.ask_with_original(m.text, original, window, cx);
    }

    /// [`Self::ask`] with the English title and lines that go under it.
    pub(super) fn ask_with_original(
        &mut self,
        confirm: Confirm,
        original: Option<(Option<String>, Vec<String>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.asked_elsewhere(window) {
            self.in_main(cx, move |ws, window, cx| {
                ws.ask_with_original(confirm, original, window, cx)
            });
            return;
        }
        self.ask(confirm, window, cx);
        self.tree.confirm_original = original;
    }

    /// Up, Down, Page Up and Page Down on a tree confirmation whose text is higher than its room (as on the sign-in
    /// card, BUG-180). Whether the key was one of these.
    fn scroll_confirm(&self, k: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        let h = &self.tree.confirm_scroll;
        let max = h.max_offset().y;
        if k.modifiers.modified() || max < px(1.0) {
            return false;
        }
        let page = (h.bounds().size.height - px(24.0)).max(px(24.0));
        let step = match k.key.as_str() {
            "up" => px(24.0),
            "down" => px(-24.0),
            "pageup" => page,
            "pagedown" => -page,
            _ => return false,
        };
        let at = h.offset();
        h.set_offset(gpui::point(at.x, (at.y + step).clamp(-max, px(0.0))));
        cx.notify();
        true
    }

    /// The sheet's answer: Cancel does nothing, the confirm button runs its action, the second choice runs the
    /// action's other way ("Open second connections", "Another encoding").
    pub(super) fn close_confirm(
        &mut self,
        answer: Stop,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(c) = self.tree.confirm.take() else {
            return;
        };
        window.focus(&self.tree.focus, cx);
        if let ConfirmAction::LeftDetail(left) = c.action {
            return self.left_answered(*left, answer == Stop::Confirm, window, cx);
        }
        if answer == Stop::Alt {
            match c.action {
                ConfirmAction::OpenSplit {
                    terminals,
                    desktops,
                    shared,
                    ..
                } => self.open_split_now(&terminals, &desktops, shared, false, window, cx),
                ConfirmAction::OpenWithLogin(ids, _) => self.open_many(&ids, window, cx),
                ConfirmAction::Import(p) => self.import_next_encoding(*p, window, cx),
                ConfirmAction::PickImport(ImportSource::Csv, _) => self.save_csv_template(cx),
                ConfirmAction::PickImport(source, _) => self.pick_import(source, true, cx),
                ConfirmAction::OpenAll(_)
                | ConfirmAction::Restore(_)
                | ConfirmAction::ForgetRemoved
                | ConfirmAction::DeleteRecording(_)
                | ConfirmAction::DeleteWorkspace(_)
                | ConfirmAction::MouseHabits
                | ConfirmAction::LeftDetail(_)
                | ConfirmAction::Delete { .. } => {}
            }
        } else if answer == Stop::Confirm {
            match c.action {
                ConfirmAction::OpenAll(ids) => self.open_many(&ids, window, cx),
                ConfirmAction::OpenWithLogin(ids, offers) => {
                    self.open_with_login(&ids, offers, window, cx)
                }
                ConfirmAction::OpenSplit {
                    terminals,
                    desktops,
                    shared,
                    move_open,
                } => self.open_split_now(&terminals, &desktops, shared, move_open, window, cx),
                ConfirmAction::DeleteWorkspace(id) => self.delete_workspace(&id, window, cx),
                a @ ConfirmAction::Delete { .. } => self.run_delete(a, cx),
                ConfirmAction::Import(p) => {
                    self.backup_before_import(cx, move |ws, cx| ws.finish_import(*p, cx))
                }
                ConfirmAction::Restore(s) => self.stage_restore(*s, cx),
                ConfirmAction::ForgetRemoved => self.forget_removed(cx),
                ConfirmAction::DeleteRecording(path) => self.delete_recording(&path, cx),
                ConfirmAction::PickImport(source, None) => self.pick_import(source, false, cx),
                ConfirmAction::PickImport(source, Some(path)) => self.read_import(source, path, cx),
                ConfirmAction::MouseHabits => self.use_mouse_habits(cx),
                // Answered above.
                ConfirmAction::LeftDetail(_) => {}
            }
        }
        cx.notify();
    }

    /// The open question came up because a detail's field was left. Escape and a click beside it go back to the field.
    fn asks_about_left(&self) -> bool {
        (self.tree.confirm.as_ref())
            .is_some_and(|c| matches!(c.action, ConfirmAction::LeftDetail(_)))
    }

    /// Such a question comes up over what was clicked, a terminal for example: a key that is pressed before typing pauses is
    /// for that, and answers nothing.
    fn typed_for_another(&mut self, cx: &App) -> bool {
        let now = cx.background_executor().now();
        self.asks_about_left() && self.tree.confirm_came_up.takes_no_key(now)
    }

    /// A button of the question was pressed, with the mouse or a key.
    fn press_confirm(
        &mut self,
        answer: Stop,
        ev: &gpui::ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let off = |c: &Confirm| answer == Stop::Confirm && c.action.ok_off();
        let by_key = matches!(ev, gpui::ClickEvent::Keyboard(_));
        if self.tree.confirm.as_ref().is_some_and(off)
            || by_key && self.typed_for_another(cx)
            // The second half of the double click that left the field.
            || self.asks_about_left() && ev.click_count() > 1
        {
            return;
        }
        self.close_confirm(answer, window, cx)
    }

    /// The tree's confirmation sheet (Open all; Delete folder in slice 1).
    pub(super) fn tree_confirm_box(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let conf = self.tree.confirm.as_ref()?;
        let original = self.tree.confirm_original.clone();
        let prod = conf.prod > 0;
        let at = conf.at;
        let alt = conf.alt.clone();
        let say = |at: usize, text: String| crate::select_text::select_text("question", at, text);
        let mut body = div()
            .flex()
            .flex_col()
            .gap_1()
            .pr(px(crate::page_scroll::ROOM));
        for (i, l) in conf.lines.iter().enumerate() {
            body = body.child(
                div()
                    .debug_selector(|| format!("tree-confirm-line-{i}"))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(say(1 + i, l.clone())),
            );
        }
        let button: gpui::SharedString = conf.button.clone().into();
        let (ok_kind, cancel) = (conf.action.ok_kind(), conf.action.cancel_label());
        let (left, off) = (self.asks_about_left(), conf.action.ok_off());
        // An import's lines can be hundreds: they give way first, down to two rows, and the English of its warning (three
        // rows and the caption) stays in sight.
        let import = matches!(conf.action, ConfirmAction::Import(_)) && original.is_some();
        let part = |shrink: f32, least: f32| {
            let mut d = div().w_full().min_h_0().flex().flex_col();
            if import {
                d = d.min_h(px(least));
                d.style().flex_shrink = Some(shrink);
            }
            d
        };
        let (lines_part, original_part) = (part(1000.0, 42.0), part(1.0, 92.0));
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme::scrim())
                .occlude()
                .child(
                    div()
                        .track_focus(&self.tree.confirm_focus)
                        .debug_selector(|| "tree-confirm-sheet".into())
                        .key_context(crate::keybinds::CARD_KEYS)
                        .when(left, |d| {
                            d.on_mouse_down_out(cx.listener(
                                |ws, ev: &MouseDownEvent, window, cx| {
                                    if ev.click_count == 1 {
                                        ws.back_to_detail(window, cx);
                                    }
                                },
                            ))
                        })
                        .on_key_down(cx.listener(|ws, ev: &KeyDownEvent, window, cx| {
                            if ws.typed_for_another(cx) {
                                return cx.stop_propagation();
                            }
                            match ev.keystroke.key.as_str() {
                                "escape" if ws.asks_about_left() => ws.back_to_detail(window, cx),
                                "escape" => ws.close_confirm(Stop::Cancel, window, cx),
                                k @ ("tab" | "left" | "right") => {
                                    let back =
                                        k == "left" || (k == "tab" && ev.keystroke.modifiers.shift);
                                    if let Some(c) =
                                        ws.tree.confirm.as_mut().filter(|c| !c.action.ok_off())
                                    {
                                        c.at = next_stop(c.at, c.alt.is_some(), back);
                                    }
                                    // Not on a button that was clicked.
                                    window.focus(&ws.tree.confirm_focus, cx);
                                    cx.notify();
                                }
                                // A held key's repeats don't press: the Enter that opened the sheet, held a moment,
                                // must not answer it (Fable MTH S6).
                                "enter" | "space" if ev.is_held => {}
                                "enter" | "space" => {
                                    let at =
                                        ws.tree.confirm.as_ref().map_or(Stop::Cancel, |c| c.at);
                                    ws.close_confirm(at, window, cx);
                                }
                                _ if ws.scroll_confirm(&ev.keystroke, cx) => {}
                                _ => {
                                    let view = cx.entity_id();
                                    if !crate::select_text::box_key(
                                        view, "question", ev, window, cx,
                                    ) {
                                        return;
                                    }
                                }
                            }
                            cx.stop_propagation();
                        }))
                        .w(px(480.0))
                        .max_w(gpui::relative(0.92))
                        // In a low window the text scrolls; the title and the buttons always stay in sight.
                        .max_h(gpui::relative(0.96))
                        .p_4()
                        .bg(c(color::SURFACE))
                        .border_1()
                        .border_color(c(if prod {
                            color::PROD
                        } else {
                            color::SEPARATOR_STRONG
                        }))
                        .rounded(px(size::R_XL))
                        .shadow(theme::elevation(3))
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap_2()
                                .text_size(px(14.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c(color::TEXT))
                                .when(prod, |d| d.child(env_plate("prod", true)))
                                .child(say(0, conf.title.clone())),
                        )
                        .child(crate::page_scroll::tracked(
                            "tree-confirm-lines-bar",
                            lines_part,
                            &self.tree.confirm_scroll,
                            div()
                                .id("tree-confirm-lines")
                                .track_scroll(&self.tree.confirm_scroll)
                                .debug_selector(|| "tree-confirm-lines".into())
                                .w_full()
                                .min_h_0()
                                .overflow_y_scroll()
                                .child(body),
                        ))
                        .when_some(original, |d, (title, lines)| {
                            d.child(crate::page_scroll::block(
                                "tree-confirm-original-bar",
                                original_part,
                                div()
                                    .id("tree-confirm-original")
                                    .debug_selector(|| "tree-confirm-original".into())
                                    .max_h(px(160.0))
                                    .overflow_y_scroll()
                                    .child(crate::lang::original_block(title, lines)),
                            ))
                        })
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(size::CAPTION))
                                .text_color(c(color::TEXT_TERTIARY))
                                .child(match (alt.is_some(), left) {
                                    (true, _) => {
                                        tr!("tab between the buttons, then ↩ · esc cancels")
                                    }
                                    (_, true) => tr!(
                                        "tab to the other button, then ↩ · esc goes back to the field"
                                    ),
                                    _ => tr!("tab to the other button, then ↩ · esc cancels"),
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .flex_wrap()
                                .justify_end()
                                .items_center()
                                .gap_3()
                                .child(
                                    Self::button("tree-confirm-cancel", "", cancel, false)
                                        .debug_selector(|| "tree-confirm-cancel".into())
                                        .when(at == Stop::Cancel, |d| d.shadow(theme::focus_ring()))
                                        .on_click(cx.listener(|ws, ev, window, cx| {
                                            ws.press_confirm(Stop::Cancel, ev, window, cx)
                                        })),
                                )
                                .when_some(alt, |d, alt| {
                                    d.child(
                                        Self::button_kind(
                                            "tree-confirm-alt",
                                            "",
                                            alt,
                                            ButtonKind::Secondary,
                                        )
                                        // With PROD both answers act on it: both carry its colour (Fable MTH S7).
                                        .when(prod, |d| {
                                            d.bg(c(color::PROD)).text_color(c(color::ON_FILL))
                                        })
                                        .debug_selector(|| "tree-confirm-alt".into())
                                        .when(at == Stop::Alt, |d| d.shadow(theme::focus_ring()))
                                        .on_click(
                                            cx.listener(|ws, _, window, cx| {
                                                ws.close_confirm(Stop::Alt, window, cx)
                                            }),
                                        ),
                                    )
                                })
                                .child(
                                    Self::button_kind("tree-confirm-ok", "", button, ok_kind)
                                        .when(off, |d| d.opacity(0.45).cursor_default())
                                        .when(prod, |d| {
                                            d.bg(c(color::PROD)).text_color(c(color::ON_FILL))
                                        })
                                        .debug_selector(|| "tree-confirm-ok".into())
                                        .when(at == Stop::Confirm, |d| {
                                            d.shadow(theme::focus_ring())
                                        })
                                        .on_click(cx.listener(|ws, ev, window, cx| {
                                            ws.press_confirm(Stop::Confirm, ev, window, cx)
                                        })),
                                ),
                        ),
                ),
        )
    }

    /// The virtualized tree (R1 F3): only the visible rows are built each frame.
    pub(super) fn tree_list(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let n = self.tree.rows.len();
        // A target with a hint (Local, issue #361) takes the drop too, to say why nothing moved; the drop moves
        // only on a valid target.
        let can_drop = self
            .tree
            .drag
            .as_ref()
            .is_some_and(|t| t.valid || t.hint.is_some());
        div()
            .id("session-tree")
            .debug_selector(|| "session-tree".into())
            .flex_1()
            .min_h_0()
            .track_focus(&self.tree.focus)
            .key_context("SessionTree")
            .on_key_down(cx.listener(Self::tree_key))
            .on_action(cx.listener(|ws, _: &FocusSessionFilter, window, cx| {
                window.focus(&ws.filter_focus, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|ws, _: &TreeUndo, _, cx| ws.tree_undo(None, cx)))
            .on_action(cx.listener(|ws, _: &TreeSelectAll, _, cx| {
                ws.select_all_rows();
                cx.notify();
            }))
            .on_action(cx.listener(|ws, _: &TreeCut, _, cx| ws.tree_cut(cx)))
            .on_action(cx.listener(|ws, _: &TreePaste, _, cx| ws.tree_paste(cx)))
            // One drop target for the whole list (rows, "Saved", the empty area below): the target comes from
            // the last drag move, and `can_drop` uses the same answer, so highlight and drop always agree.
            .on_drag_move(cx.listener(Self::tree_drag_move))
            .can_drop(move |_, _, _| can_drop)
            .on_drop(cx.listener(|ws, d: &DraggedNodes, _, cx| ws.tree_drop(d, cx)))
            .relative()
            .child(self.tree_side_wheel(cx))
            .child(
                self.tree.bar.over(
                    div().size_full(),
                    gpui::uniform_list(
                        "session-tree-rows",
                        n,
                        cx.processor(|ws, range: std::ops::Range<usize>, window, cx| {
                            range
                                .map(|i| ws.tree_row(i, window, cx))
                                .collect::<Vec<_>>()
                        }),
                    )
                    .track_scroll(&self.tree.scroll)
                    // Rows are laid out as roots at the list's width and take `w_full` inside this 6 px inset. A row
                    // without a width shrinks to its content: that made the Local row a pill and put every marker
                    // right after the name (ENV_COLOUR_R1 §5.1, §2.2).
                    .px(px(6.0))
                    .size_full(),
                ),
            )
    }

    fn tree_row(
        &mut self,
        i: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let Some(row) = self.tree.rows.get(i).copied() else {
            return div().h(px(self.row_h())).into_any_element();
        };
        let tree_focused = self.tree.focus.is_focused(window);
        let wide = self.tree.shift.addresses;
        match row {
            Row::Group(g, count) => self.group_row(i, g, count, cx),
            Row::Folder {
                folder,
                depth,
                expanded,
                count,
            } => self.folder_row(i, folder, depth, expanded, count, tree_focused, cx),
            Row::Local => self.session_row(
                i,
                SessionRowData {
                    id: "local".into(),
                    name: shell_name(),
                    detail: crate::platform::local_label().into(),
                    env: None,
                    depth: 0,
                    kind: Kind::Local,
                    glyph: kind_icon(Kind::Local).into(),
                    mark: None,
                    note: None,
                    draggable: false,
                },
                tree_focused,
                wide,
                cx,
            ),
            Row::Session { entry, depth } => {
                let Some(e) = self.saved_entries().get(entry as usize) else {
                    return div().h(px(self.row_h())).into_any_element();
                };
                let data = SessionRowData::of(e, depth, true);
                self.session_row(i, data, tree_focused, wide, cx)
            }
            Row::Favorite { entry } => {
                let Some(e) = self.saved_entries().get(entry as usize) else {
                    return div().h(px(self.row_h())).into_any_element();
                };
                // Favorites list a session twice; drag it from its folder (R1 §2.1).
                let data = SessionRowData::of(e, 0, false);
                self.session_row(i, data, tree_focused, wide, cx)
            }
            Row::LocalSaved { entry } => {
                let Some(e) = self.saved_entries().get(entry as usize) else {
                    return div().h(px(self.row_h())).into_any_element();
                };
                // Issue #361: the Local copy of a saved local shell; like a Favorites copy, it is dragged from its
                // folder, and everything else (open, menu, rename, delete) works the same here.
                let data = SessionRowData::of(e, 0, false);
                self.session_row(i, data, tree_focused, wide, cx)
            }
            Row::SshConfig { entry } => {
                let Some(e) = self.imported.get(entry as usize) else {
                    return div().h(px(self.row_h())).into_any_element();
                };
                let data = SessionRowData::of(e, 0, false);
                self.session_row(i, data, tree_focused, wide, cx)
            }
            Row::NewFolder { depth } => self.new_folder_row(i, depth),
            Row::Heading { folder, depth } => self.heading_row(i, folder, depth, cx),
        }
    }

    fn group_row(
        &self,
        i: usize,
        g: Group,
        count: u32,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let label = match g {
            Group::Local => tr!(ctx = "session tree group", "Local"),
            Group::Favorites => tr!(ctx = "session tree group", "Favorites"),
            Group::Saved => tr!(ctx = "session tree group", "Saved"),
            Group::SshConfig => "~/.ssh/config", // l10n: not-ui a file path
        };
        let sorts =
            g == Group::Saved && self.tree.top_arranged && self.arrangement_locked().is_none();
        // ENV_COLOUR_R1 §5.3: caps 11 px secondary with 12 px above, so the labels read as headings and not as two
        // more rows (kept rather than dropped: "Saved" is the top level's drop target). The file path keeps its case.
        let label = if g == Group::SshConfig {
            gpui::SharedString::from(label)
        } else {
            gpui::SharedString::from(label.to_uppercase())
        };
        // The top level is a drop target: "Saved" lights up like a folder row (R1 §2.2).
        let target = g == Group::Saved
            && self
                .tree
                .drag
                .as_ref()
                .and_then(DropTarget::highlight)
                .is_some_and(<[String]>::is_empty);
        // A filter shows its matches in a folded group, too: nothing to fold then.
        let folds = g.fold_id().filter(|_| !self.filters());
        let folded = folds.is_some_and(|id| self.tree.folded.iter().any(|f| f == id));
        div()
            .id(("group-row", i))
            .debug_selector(move || format!("group-row-{}", g.fold_id().unwrap_or("saved")))
            .when(folds.is_some(), |d| {
                d.role(gpui::Role::Button)
                    .aria_expanded(!folded)
                    .cursor_pointer()
                    .hover(|s| s.text_color(c(color::TEXT)))
                    .on_click(cx.listener(move |ws, _, _, cx| ws.fold_group(g, cx)))
            })
            .when(target, |d| {
                d.bg(c(color::SELECTED))
                    .border_1()
                    .border_color(c(color::ACCENT))
                    .rounded(px(size::R_MD))
            })
            .w_full()
            .h(px(self.row_h()))
            .flex_none()
            .px(px(8.0))
            .pt(px(match (i == 0, self.session_list) {
                (true, SessionList::Roomy) => 4.0,
                (false, SessionList::Roomy) => 12.0,
                (true, SessionList::Compact) => 0.0,
                (false, SessionList::Compact) => 8.0,
            }))
            .flex()
            .items_center()
            .gap_1()
            .text_size(px(size::TAG))
            .font_weight(FontWeight::MEDIUM)
            .text_color(c(color::TEXT_SECONDARY))
            // The labels stay in one column: "Saved" has the space, without the arrow.
            .child(div().size(px(12.0)).flex_none().when(folds.is_some(), |d| {
                let arrow = if folded {
                    "chevron-right"
                } else {
                    "chevron-down"
                };
                d.child(icon(arrow, 12.0, color::TEXT_TERTIARY))
            }))
            .child(label)
            .when(g == Group::SshConfig, |d| {
                d.child(icon("lock", 12.0, color::TEXT_TERTIARY))
            })
            .when(sorts, |d| {
                d.child(
                    div()
                        .id("saved-sort")
                        .debug_selector(|| "saved-sort".into())
                        .ml_auto()
                        .size(px(16.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(size::R_SM))
                        .cursor_pointer()
                        .hover(|s| s.bg(c(color::HOVER)))
                        .tooltip(crate::files_panel::tip(
                            tr!("You arranged the top level by hand. Click to sort it by name."),
                            &[],
                        ))
                        .on_click(cx.listener(|ws, _, _, cx| ws.sort_by_name(&[], cx)))
                        .child(icon("arrow-down", 12.0, color::TEXT_TERTIARY)),
                )
            })
            .when(count > 0 && g != Group::Saved, |d| {
                d.child(
                    div()
                        .ml_auto()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(count.to_string()),
                )
            })
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn folder_row(
        &self,
        i: usize,
        folder: u32,
        depth: u16,
        expanded: bool,
        count: u32,
        tree_focused: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let node = &self.tree.index.folders[folder as usize];
        let path = node.path.clone();
        let selected = self.row_selected(i);
        let renaming = matches!(
            self.tree.edit.as_ref().map(|e| &e.target),
            Some(EditTarget::RenameFolder(p)) if *p == node.path
        );
        let indent = row_x0(depth);
        let shift = if renaming { 0.0 } else { self.tree_shift() };
        // "N prod" on a collapsed folder that holds PROD sessions, from the index (ENV_COLOUR_R1 §2.5).
        let prod = st::collapsed_prod(node, expanded);
        let empty = node.total == 0;
        let tip = trn!(
            n = node.total,
            one = "{path} · {n} session",
            other = "{path} · {n} sessions",
            path = path.join(" / ")
        );
        let selected = selected || self.row_in_selection(i);
        let cut = self.row_cut(i);
        let drop_here = self
            .tree
            .drag
            .as_ref()
            .and_then(DropTarget::highlight)
            .is_some_and(|p| p == path.as_slice());
        let place_line = self
            .tree
            .drag
            .as_ref()
            .and_then(|t| t.place.as_ref())
            .and_then(|p| {
                p.line_at(
                    i,
                    indent,
                    matches!(&p.anchor, Anchor::Folder(a) if *a == path),
                )
            });
        let draggable = !renaming && self.arrangement_locked().is_none();
        let (p_menu, p_click, p_chev) = (path.clone(), path.clone(), path.clone());
        let k_release = Key::Folder(path.clone());
        let label = if draggable {
            self.drag_label(i)
        } else {
            gpui::SharedString::default()
        };
        let ws_weak = cx.weak_entity();
        let hc = !theme::tints();
        // ENV_COLOUR_R1 §7.2: one filled glyph, closed whether expanded or not (the chevron is the only expansion
        // signal); the open variant in ACCENT only while this row is the drop target (HC: TEXT); 50 % when empty.
        let glyph = if drop_here {
            icon(
                "tree-folder-open",
                16.0,
                if hc { color::TEXT } else { color::ACCENT },
            )
            .into_any_element()
        } else {
            // Issue #343: the folder's own (filled) icon, in the folder colour, dimmed the same way when empty.
            let own = node.own_icon.filter(|&i| crate::own_icons::known(i));
            let glyph: Glyph = match (node.icon, own) {
                (Some(i), _) => crate::session_icons::folder_asset(i).into(),
                (None, Some(own)) => own.into(),
                (None, None) => "tree-folder".into(),
            };
            div()
                .flex_none()
                .when(empty, |d| d.opacity(0.5))
                .child(glyph.draw(16.0, color::FOLDER))
                .into_any_element()
        };
        div()
            .id(("folder-row", i))
            .debug_selector(move || format!("folder-row-{i}"))
            .relative()
            .children(place_line.map(|(x, after)| drop_line(x, after)))
            .w_full()
            .h(px(self.row_h()))
            .flex_none()
            .rounded(px(size::R_MD))
            .when(cut, |d| d.opacity(0.5))
            .when(selected, |d| {
                d.bg(c(color::SELECTED))
                    .when(tree_focused, |d| d.shadow(theme::focus_ring()))
            })
            .when(!selected, |d| d.hover(|s| s.bg(c(color::HOVER))))
            // Drop target: SELECTED + 1 px accent (R1 §2.2); also while hovering any row inside it.
            .when(drop_here && !hc, |d| {
                d.bg(c(color::SELECTED))
                    .border_1()
                    .border_color(c(color::ACCENT))
            })
            .when(drop_here && hc, |d| {
                d.bg(c(color::SELECTED))
                    .border_2()
                    .border_color(c(color::TEXT))
            })
            .tooltip(crate::files_panel::tip(tip, &[]))
            .when(draggable, |d| {
                d.on_drag(
                    DraggedNodes {
                        origin: Key::Folder(path.clone()),
                        label,
                    },
                    move |v, _, _, cx| chip(v, &ws_weak, cx),
                )
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |ws, ev: &MouseDownEvent, window, cx| {
                    let key = Key::Folder(p_menu.clone());
                    if !ws.tree.sel.contains(&key) {
                        ws.tree.sel.clear();
                    }
                    ws.set_cursor(Some(key));
                    window.focus(&ws.tree.focus, cx);
                    ws.open_menu(MenuTarget::Folder(p_menu.clone()), ev.position, cx)
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |ws, ev: &MouseDownEvent, window, cx| {
                    ws.click_select(i, &ev.modifiers);
                    window.focus(&ws.tree.focus, cx);
                    if ev.click_count >= 2 && !ev.modifiers.shift && !secondary(&ev.modifiers) {
                        ws.toggle_folder(&p_click, ev.modifiers.alt, cx);
                    }
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |ws, _, _, cx| {
                ws.click_release(&k_release);
                cx.notify();
            }))
            .flex()
            .items_center()
            .gap(px(8.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(c(color::TEXT_SECONDARY))
            .child(tree_shift::body(shift, indent, |d| {
                d.child(row_prefix(
                    Some(
                        div()
                            .id(("folder-chevron", i))
                            .w(px(CHEVRON_SLOT))
                            .h(px(16.0))
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .rounded(px(size::R_SM))
                            .cursor_pointer()
                            .hover(|s| s.bg(c(color::HOVER)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |ws, ev: &MouseDownEvent, window, cx| {
                                    ws.set_cursor(Some(Key::Folder(p_chev.clone())));
                                    window.focus(&ws.tree.focus, cx);
                                    ws.toggle_folder(&p_chev, ev.modifiers.alt, cx);
                                    cx.stop_propagation();
                                }),
                            )
                            .child(icon(
                                if expanded {
                                    "chevron-down"
                                } else {
                                    "chevron-right"
                                },
                                12.0,
                                color::TEXT_TERTIARY,
                            ))
                            .into_any_element(),
                    ),
                    glyph,
                ))
                .when(renaming, |d| d.children(self.edit_field()))
                .when(!renaming, |d| {
                    d.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(node.name().to_string()),
                    )
                })
            }))
            .when_some(prod, |d, n| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(px(size::UI_SECONDARY))
                        .font_weight(FontWeight::NORMAL)
                        .text_color(c(color::PROD_TEXT))
                        .child(tr!("{n} prod", n = n)),
                )
            })
            .child(
                div()
                    .pr_2()
                    .text_size(px(size::UI_SECONDARY))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(count.to_string()),
            )
            .into_any_element()
    }
}

/// What a session row shows (owned: only visible rows are built, so this is a handful per frame).
pub(super) struct SessionRowData {
    pub id: String,
    pub name: String,
    pub detail: String,
    pub env: Option<String>,
    pub depth: u16,
    pub kind: Kind,
    /// The row's glyph: the session's own icon or its type's (issue #343).
    pub glyph: Glyph,
    /// The protocol mark kept when the session's own icon replaced its type's glyph (B-M1), or `HTTP` for a web
    /// session over plain HTTP (PROTO-008: the cleartext mark, like Telnet's).
    pub mark: Option<&'static str>,
    /// The tooltip's protocol note of this session (a kind's own note comes from [`kind_note`]).
    pub note: Option<&'static str>,
    /// A saved session in its folder (not its Favorites copy, not `~/.ssh/config`).
    pub draggable: bool,
}

/// A web session whose address is plain `http://` (the row's `HTTP` mark). A prefix test, so the tree does no URL
/// parsing per frame; an address that fails the full check shows as invalid in the row's detail instead.
pub(super) fn web_cleartext(e: &Entry) -> bool {
    e.kind == Kind::Web
        && e.web
            .url
            .get(..7)
            .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
}

impl SessionRowData {
    fn of(e: &Entry, depth: u16, in_tree: bool) -> SessionRowData {
        let (glyph, mark) = crate::session_icons::row_glyph(e);
        let http = web_cleartext(e);
        let ftp = e.kind == Kind::Ftp && e.ftp.mode == myxterm_sessions::ftp::FtpMode::Plain;
        let s3 = e.kind == Kind::S3 && e.s3.security == myxterm_sessions::s3::S3Security::Plain;
        SessionRowData {
            glyph,
            mark: if http { Some("HTTP") } else { mark }, // l10n: not-ui protocol name
            note: if ftp {
                Some(tr!("FTP · not encrypted"))
            } else if s3 {
                Some(tr!("S3 over http · not encrypted"))
            } else {
                http.then(|| tr!("HTTP · not encrypted"))
            },
            id: e.id.clone(),
            name: e.name.clone(),
            detail: e.label(),
            env: e.environment.clone(),
            depth,
            kind: e.kind,
            draggable: in_tree && e.origin == myxterm_sessions::Origin::Saved,
        }
    }
}

impl Workspace {
    pub(super) fn session_row(
        &self,
        i: usize,
        d: SessionRowData,
        tree_focused: bool,
        wide: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let SessionRowData {
            id,
            name,
            detail,
            env,
            depth,
            kind,
            glyph,
            mark,
            note,
            draggable,
        } = d;
        let selected = self.row_selected(i);
        let renaming = selected
            && matches!(
                self.tree.edit.as_ref().map(|e| &e.target),
                Some(EditTarget::RenameSession(r)) if *r == id
            );
        let open = id != "local" && self.is_open(&id, cx);
        let key = self.key_at(i);
        let indent = row_x0(depth);
        let shift = if renaming { 0.0 } else { self.tree_shift() };
        // ENV_COLOUR_R1 §2.7: the address is a column decided per sidebar, not per row (a per-row fit made it
        // appear on 3 of 19 rows). Below the width it is in the tooltip, on the card and in the editor.
        let show_detail = wide;
        // The protocol stays in the tooltip too when an icon replaced the type's glyph (B-M1).
        let tip = match (kind_note(kind).or(note), mark) {
            (Some(note), _) => format!("{name}  {detail}  ·  {note}"),
            (None, Some(mark)) => format!("{name}  {detail}  ·  {mark}"),
            (None, None) => format!("{name}  {detail}"),
        };
        let reach = self.reach.row(&id).filter(|_| !renaming);
        let tip = match &reach {
            Some((_, _, what)) => format!("{tip}  ·  {what}"),
            None => tip,
        };
        // SYNC-001 M10: came from another computer and nobody has looked at it here.
        let new = (self.sync_mark(myxterm_sync::item::What::Session, &id)).map(str::to_owned);
        let tip = match &new {
            Some(from) => format!("{tip}  ·  {}", sync_run::new_from(from)),
            None => tip,
        };
        // TEAM-001: a session of a team that has a question open.
        let team =
            (self.entry_by_id(&id).filter(|_| new.is_none())).and_then(|e| self.team_mark(e));
        let tip = match self.last.row(&id) {
            Some(last) => format!("{tip}  ·  {last}"),
            None => tip,
        };
        let selected = selected || self.row_in_selection(i);
        let cut = self.row_cut(i);
        let draggable = draggable && !renaming && self.arrangement_locked().is_none();
        let label = if draggable {
            self.drag_label(i)
        } else {
            gpui::SharedString::default()
        };
        let ws_weak = cx.weak_entity();
        // Issue #228: a drop between sessions draws a line above or below this row (its own folder's row only,
        // never the Favorites copy).
        let place_line = self
            .tree
            .drag
            .as_ref()
            .and_then(|t| t.place.as_ref())
            .and_then(|p| {
                let here = matches!(&p.anchor, Anchor::Session(a) if *a == id)
                    && matches!(self.tree.rows.get(i), Some(Row::Session { .. }));
                p.line_at(i, indent, here)
            });
        let (k_menu, k_drag, k_middle, k_release) = (key.clone(), key.clone(), key.clone(), key);
        let (menu_id, middle_id, click_id) = (id.clone(), id.clone(), id.clone());
        div()
            .id(("session-row", i))
            .debug_selector(move || format!("session-row-{i}"))
            .relative()
            .children(place_line.map(|(x, after)| drop_line(x, after)))
            .w_full()
            .h(px(self.row_h()))
            .flex_none()
            .pr_2()
            .flex()
            .items_center()
            .gap(px(8.0))
            .rounded(px(size::R_MD))
            .tooltip(crate::files_panel::tip(tip, &[]))
            .when(cut, |d| d.opacity(0.5))
            .when(selected, |d| {
                d.bg(c(color::SELECTED))
                    .when(tree_focused, |d| d.shadow(theme::focus_ring()))
            })
            .when(!selected, |d| d.hover(|s| s.bg(c(color::HOVER))))
            .cursor_pointer()
            .when_some(k_drag.filter(|_| draggable), |d, origin| {
                d.on_drag(DraggedNodes { origin, label }, move |v, _, _, cx| {
                    chip(v, &ws_weak, cx)
                })
            })
            .when(id != "local", |d| {
                d.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |ws, ev: &MouseDownEvent, window, cx| {
                        if !k_menu.as_ref().is_some_and(|k| ws.tree.sel.contains(k)) {
                            ws.tree.sel.clear();
                        }
                        ws.set_cursor(k_menu.clone());
                        window.focus(&ws.tree.focus, cx);
                        ws.open_menu(MenuTarget::Session(menu_id.clone()), ev.position, cx)
                    }),
                )
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |ws, ev: &MouseDownEvent, window, cx| {
                    ws.click_select(i, &ev.modifiers);
                    window.focus(&ws.tree.focus, cx);
                    // Exactly the second press: a third one must not open yet another tab (issue #466).
                    if ev.click_count == 2 && !secondary(&ev.modifiers) {
                        ws.double_click_selected(ev.modifiers.shift, window, cx);
                        // Opening is the user's act, so the opened tab keeps the keyboard (BUG-078). The list's
                        // `track_focus` runs after this row's handler in the same mouse-down and would take focus
                        // back to the tree, sending the next typed keys to its filter; stop it here. Nothing else
                        // moves: without a tab yet (a keychain read first, a system client) focus stays on the tree,
                        // where it was put above.
                        window.prevent_default();
                    }
                    cx.notify();
                }),
            )
            // Middle-click opens the session in a new tab, like a link in a browser (SESS-104, issue #259). The
            // opened tab keeps the keyboard, as after a double-click (BUG-078).
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |ws, _: &MouseDownEvent, window, cx| {
                    if !k_middle.as_ref().is_some_and(|k| ws.tree.sel.contains(k)) {
                        ws.tree.sel.clear();
                    }
                    ws.set_cursor(k_middle.clone());
                    ws.middle_open(&middle_id, window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                }),
            )
            // On release, so a drag never switches tabs. A click that selects (Shift, Cmd / Ctrl) or renames only does
            // that (issue #466).
            .on_click(cx.listener(move |ws, ev: &gpui::ClickEvent, window, cx| {
                if let Some(k) = &k_release {
                    ws.click_release(k);
                }
                if open && !renaming && ev.click_count() == 1 && !ev.modifiers().modified() {
                    ws.show_open_tab(&click_id, window, cx);
                }
                cx.notify();
            }))
            .child(tree_shift::body(shift, indent, |d| {
                d.child(row_prefix(
                    None,
                    // Built in, or the user's own.
                    glyph.draw(16.0, color::TEXT_TERTIARY),
                ))
                .when(renaming, |d| d.children(self.edit_field()))
                .when(!renaming, |d| {
                    d.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(c(color::TEXT))
                            .when(selected, |d| d.font_weight(FontWeight::MEDIUM))
                            .child(name),
                    )
                })
                .when(show_detail && !renaming, |d| {
                    d.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .font_family(theme::MONO_FONT)
                            .text_size(px(size::CAPTION))
                            .text_color(c(color::TEXT_TERTIARY))
                            .child(detail),
                    )
                })
            }))
            // SESS-112: the last check of this session's host, beside the marks.
            .when_some(reach, |d, (glyph, colour, _)| {
                d.child(icon(glyph, 14.0, colour))
            })
            .children(new.filter(|_| !renaming).map(|f| sync_run::new_mark(&f)))
            .children(team.filter(|_| !renaming))
            // B-M1: the protocol of a session whose own icon replaced its type's glyph, before the marker column.
            .when_some(mark.filter(|_| !renaming), |d, mark| {
                d.child(crate::session_icons::protocol_tag(mark))
            })
            // ENV_COLOUR_R1 §2.1 / §2.2: the marker (PROD plate, quiet marker or label) at the row's right edge,
            // so marks form one column; then the open ring, whose slot is always kept so the column stays straight.
            .children(env_marker(env.as_deref()))
            .when(id != "local", |d| {
                d.child(if open {
                    open_mark()
                } else {
                    div().w(px(6.0)).flex_none()
                })
            })
            .into_any_element()
    }
}

/// What the inline edit row edits (R1 §1.3 / §1.4: one inline row serves create and rename).
#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) enum EditTarget {
    /// A new folder under this parent (empty = the top level).
    NewFolder(Vec<String>),
    RenameFolder(Vec<String>),
    RenameSession(String),
    /// The heading above this folder (issue #448).
    Heading(Vec<String>),
    /// A value of this session in the pane below the list (`session_details`).
    Detail(String, crate::session_editor::Detail),
}

pub(super) struct TreeEdit {
    pub target: EditTarget,
    pub input: Entity<TextInput>,
    pub error: Option<String>,
    _blur: Subscription,
}

/// One undoable tree operation (the workspace keeps the last [`UNDO_MAX`]).
pub(super) struct UndoItem {
    seq: u64,
    label: String,
    undo: myxterm_sessions::Undo,
    /// The store revision right after the operation: undo only applies while nothing else changed since.
    after: u64,
    collapsed: HashSet<Vec<String>>,
}

pub(super) const UNDO_MAX: usize = 20;

/// "3 folders", "1 folder": a count with its noun, one message per noun (the noun agrees with the count).
pub(crate) fn folders_n(n: usize) -> String {
    trn!(
        ctx = "count of folders",
        n = n,
        one = "{n} folder",
        other = "{n} folders"
    )
}

/// "3 sessions", "1 session".
fn sessions_n(n: usize) -> String {
    trn!(
        ctx = "count of sessions",
        n = n,
        one = "{n} session",
        other = "{n} sessions"
    )
}

/// "2 folders and 5 sessions" (only the nonzero parts), for messages.
fn what_n(folders: usize, sessions: usize) -> String {
    let mut parts = Vec::new();
    if folders > 0 {
        parts.push(folders_n(folders));
    }
    if sessions > 0 {
        parts.push(sessions_n(sessions));
    }
    crate::lang::and_list(parts)
}

/// "{why}." as a sentence: the full stop is the language's own.
fn sentence(why: &str) -> String {
    tr!(ctx = "refusal sentence", "{why}.", why = why)
}

/// A folder path for messages ("the top level" for the root).
fn place(path: &[String]) -> String {
    if path.is_empty() {
        tr!("the top level").to_owned()
    } else {
        path.join(" / ")
    }
}

impl Workspace {
    /// Why the tree can't be changed right now (mutation items show this and stay disabled), or `None`.
    pub(super) fn tree_lock_reason(&self) -> Option<&'static str> {
        match &self.store {
            None => Some(tr!("Saved sessions are unavailable")),
            Some(s) if s.read_only() => Some(tr!("Saved by a newer MyXterm: read-only here")),
            Some(s) if s.locked().is_some() => Some(tr!("The portable data folder is read-only")),
            Some(_) if self.tree.locked => {
                Some(tr!("The session tree is locked (Settings › Hosts)"))
            }
            Some(_) => None,
        }
    }

    /// One tree mutation: one write, one undo entry, and a toast that offers Undo (R1 §1.6).
    /// `Ok(false)`: nothing to do (no write, no toast). `Err`: the refusal in words; nothing changed.
    pub(super) fn tree_apply(
        &mut self,
        op: Op,
        done: String,
        cx: &mut Context<Self>,
    ) -> Result<bool, String> {
        if let Some(why) = self.tree_lock_reason() {
            return Err(sentence(why));
        }
        let collapsed = self.tree.collapsed.clone();
        let Some(store) = self.store.as_mut() else {
            return Ok(false);
        };
        let moved = folder_login::Moved::before(&op, store);
        match store.apply(op) {
            Ok(None) => Ok(false),
            Ok(Some(undo)) => {
                self.tree.undo_seq += 1;
                let seq = self.tree.undo_seq;
                let after = store.revision();
                self.tree.undo.push(UndoItem {
                    seq,
                    label: done.clone(),
                    undo,
                    after,
                    collapsed,
                });
                if self.tree.undo.len() > UNDO_MAX {
                    self.tree.undo.remove(0);
                }
                let (hint, ids) = moved.map(|m| m.after(store)).unwrap_or_default();
                let toast =
                    self.push_toast_with(done + &hint, Some(toasts::ToastAction::Undo(seq)), cx);
                if !ids.is_empty() {
                    self.offer_in_toast(toast, seq, ids);
                }
                Ok(true)
            }
            Err(e) => Err(e.to_string()),
        }
    }

    /// [`Self::tree_apply`] with a refusal shown as a banner.
    pub(super) fn tree_apply_or_say(
        &mut self,
        op: Op,
        done: String,
        cx: &mut Context<Self>,
    ) -> bool {
        match self.tree_apply(op, done, cx) {
            Ok(changed) => changed,
            Err(why) => {
                self.banner = Some(tr!("Couldn't change the saved sessions: {why}", why = why));
                cx.notify();
                false
            }
        }
    }

    /// Undoes the latest tree operation (`seq`: only if it is still the latest; the toast's Undo).
    /// Refused when the store changed in between, so an undo never overwrites a later edit.
    pub(super) fn tree_undo(&mut self, seq: Option<u64>, cx: &mut Context<Self>) {
        let Some(top) = self.tree.undo.last() else {
            self.info = Some(tr!("Nothing to undo in the session tree.").to_owned());
            cx.notify();
            return;
        };
        if seq.is_some_and(|s| s != top.seq) {
            self.banner =
                Some(tr!("Can't undo that any more: a later change came after it.").to_owned());
            cx.notify();
            return;
        }
        let Some(store) = self.store.as_mut() else {
            return;
        };
        if store.revision() != top.after {
            self.tree.undo.clear();
            self.banner = Some(
                tr!("Can't undo: the saved sessions changed since (nothing was changed).")
                    .to_owned(),
            );
            cx.notify();
            return;
        }
        let Some(item) = self.tree.undo.pop() else {
            return;
        };
        let tops = self.teams_tops();
        let Some(store) = self.store.as_mut() else {
            return;
        };
        match store.undo(item.undo) {
            Ok(()) => {
                let rev = store.revision();
                self.teams_undone(&tops);
                // The state now equals the one right after the previous operation.
                if let Some(prev) = self.tree.undo.last_mut() {
                    prev.after = rev;
                }
                self.tree.collapsed = item.collapsed;
                self.collapsed_changed();
                self.push_toast(
                    tr!("Undone: {what}", what = item.label.trim_end_matches('.')),
                    cx,
                );
            }
            Err(e) => self.banner = Some(tr!("Couldn't undo: {e}", e = e)),
        }
        cx.notify();
    }

    /// Where "New folder" goes: the cursor's folder, the cursor session's folder, or the top level (R1 §1.3).
    fn new_folder_parent(&self) -> Vec<String> {
        match &self.tree.cursor {
            Some(Key::Folder(p)) => p.clone(),
            Some(Key::Session(id)) => self
                .store
                .as_ref()
                .and_then(|s| s.get(id))
                .map(|e| e.folder.clone())
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    /// New folder / New subfolder: an inline edit row under the parent, "New folder" selected.
    pub(super) fn start_new_folder(
        &mut self,
        parent: Option<Vec<String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(why) = self.tree_lock_reason() {
            self.banner = Some(tr!("Can't add a folder: {why}.", why = why));
            cx.notify();
            return;
        }
        let parent = parent.unwrap_or_else(|| self.new_folder_parent());
        if !self.sidebar_open {
            self.sidebar_open = true;
            self.save_settings();
        }
        if !self.filter.is_empty() {
            self.set_filter(String::new(), cx);
        }
        self.begin_edit(
            EditTarget::NewFolder(parent),
            tr!(ctx = "session tree", "New folder"),
            window,
            cx,
        );
    }

    /// "Heading above…" on a folder (issue #448): typed in place; empty takes the heading away.
    pub(super) fn start_heading(
        &mut self,
        path: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(why) = self.arrangement_locked() {
            self.banner = Some(tr!("Can't add a heading: {why}.", why = why));
            cx.notify();
            return;
        }
        if !self.filter.is_empty() {
            self.set_filter(String::new(), cx);
        }
        self.set_cursor(Some(Key::Folder(path.to_vec())));
        let now = self
            .tree
            .index
            .folder(path)
            .and_then(|f| f.heading.clone())
            .unwrap_or_default();
        self.begin_edit(EditTarget::Heading(path.to_vec()), &now, window, cx);
    }

    /// F2: rename the cursor's folder or saved session inline.
    pub(super) fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(why) = self.tree_lock_reason() {
            self.banner = Some(tr!("Can't rename: {why}.", why = why));
            cx.notify();
            return;
        }
        match self.tree.cursor.clone() {
            Some(Key::Folder(p)) => {
                let name = p.last().cloned().unwrap_or_default();
                self.begin_edit(EditTarget::RenameFolder(p), &name, window, cx);
            }
            Some(Key::Session(id) | Key::Favorite(id) | Key::LocalSaved(id)) => {
                let Some(name) = self
                    .store
                    .as_ref()
                    .and_then(|s| s.get(&id))
                    .map(|e| e.name.clone())
                else {
                    return;
                };
                self.begin_edit(EditTarget::RenameSession(id), &name, window, cx);
            }
            _ => {}
        }
    }

    pub(super) fn begin_edit(
        &mut self,
        target: EditTarget,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Issue #342 (Fable R-1): the inline name field is in the main window's sidebar; its blur commits, so it
        // must never have its keyboard taken back by another window's repair.
        if self.asked_elsewhere(window) {
            let text = text.to_owned();
            self.in_main(cx, move |ws, window, cx| {
                ws.begin_edit(target, &text, window, cx)
            });
            return;
        }
        // A field that is still open is left, not dropped.
        let then = session_details::Then::Field(target.clone(), text.to_owned());
        if self.detail_asks(then, window, cx) {
            return;
        }
        self.commit_edit(true, window, cx);
        self.menu = None;
        let placeholder = match target {
            EditTarget::RenameSession(_) => tr!(ctx = "session tree", "Session name"),
            EditTarget::Heading(_) => tr!(ctx = "session tree", "Heading (empty: none)"),
            EditTarget::Detail(..) => "",
            _ => tr!(ctx = "session tree", "Folder name"),
        };
        let max = match target {
            EditTarget::RenameSession(_) => 128,
            // As in the session window; the checks there say what is too long.
            EditTarget::Detail(_, detail) => detail.max_len(),
            _ => 64,
        };
        let input = cx.new(|cx| TextInput::new(placeholder, text, cx).bare().max_len(max));
        input.update(cx, |i, cx| i.select_whole(cx));
        let fh = input.focus_handle(cx);
        window.focus(&fh, cx);
        // Leaving the field commits a valid name and drops an invalid one (R1 §1.3).
        let blur = cx.on_blur(&fh, window, |ws, window, cx| {
            ws.commit_edit(true, window, cx)
        });
        if let EditTarget::NewFolder(p) = &target
            && !p.is_empty()
        {
            self.set_collapsed(p, false);
        }
        self.tree.edit = Some(TreeEdit {
            target,
            input,
            error: None,
            _blur: blur,
        });
        self.refresh_tree();
        if let Some(i) = self.edit_row() {
            self.tree.scroll.scroll_to_item(i, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    /// The row the inline editor is drawn in.
    fn edit_row(&self) -> Option<usize> {
        let edit = self.tree.edit.as_ref()?;
        match &edit.target {
            EditTarget::NewFolder(_) => self
                .tree
                .rows
                .iter()
                .position(|r| matches!(r, Row::NewFolder { .. })),
            EditTarget::RenameFolder(p) => self.row_of(&Key::Folder(p.clone())),
            // Its row is right above the folder's.
            EditTarget::Heading(p) => self
                .row_of(&Key::Folder(p.clone()))
                .and_then(|i| i.checked_sub(1)),
            EditTarget::Detail(..) => None,
            // The row the rename started on (the cursor's: a folder row, a Favorites or a Local copy), else any.
            EditTarget::RenameSession(id) => self
                .cursor_row()
                .filter(|_| {
                    matches!(
                        &self.tree.cursor,
                        Some(Key::Session(c) | Key::Favorite(c) | Key::LocalSaved(c)) if c == id
                    )
                })
                .or_else(|| self.row_of(&Key::Session(id.clone())))
                .or_else(|| self.row_of(&Key::Favorite(id.clone())))
                .or_else(|| self.row_of(&Key::LocalSaved(id.clone()))),
        }
    }

    pub(super) fn row_of(&self, key: &Key) -> Option<usize> {
        let (ix, entries, imported) = (&self.tree.index, self.saved_entries(), &self.imported);
        self.tree
            .rows
            .iter()
            .position(|r| st::row_is(r, key, ix, entries, imported))
    }

    /// BUG-263: on Windows a click into a running terminal took the keyboard, but the field wasn't told and stayed open,
    /// its name not saved. A field without the keyboard is left, however it came about. (In a window that isn't active it
    /// stays: coming back goes on typing.)
    pub(super) fn settle_name_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let left = |ws: &Self, window: &Window, cx: &App| {
            window.is_window_active()
                && (ws.tree.edit.as_ref())
                    .is_some_and(|e| !e.input.focus_handle(cx).is_focused(window))
        };
        if left(self, window, cx) {
            self.in_main(cx, move |ws, window, cx| {
                if left(ws, window, cx) {
                    ws.commit_edit(true, window, cx);
                }
            });
        }
    }

    pub(super) fn end_edit(
        &mut self,
        from_blur: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tree.edit = None;
        if !from_blur {
            window.focus(&self.tree.focus, cx);
        }
        self.scroll_to_cursor();
        cx.notify();
    }

    /// Enter (or leaving the field): create or rename. An invalid name keeps the field open with the reason, except
    /// on blur, where it is dropped. An empty new folder creates nothing.
    pub(super) fn commit_edit(
        &mut self,
        from_blur: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(edit) = self.tree.edit.as_ref() else {
            return;
        };
        let name = edit.input.read(cx).text().trim().to_string();
        let target = edit.target.clone();
        let fail =
            |ws: &mut Workspace, why: String, window: &mut Window, cx: &mut Context<Self>| {
                if from_blur {
                    ws.end_edit(true, window, cx);
                } else if let Some(e) = ws.tree.edit.as_mut() {
                    e.error = Some(why);
                    cx.notify();
                }
            };
        match target {
            EditTarget::NewFolder(parent) => {
                if name.is_empty() {
                    return self.end_edit(from_blur, window, cx);
                }
                if let Err(why) = myxterm_sessions::validate_folder_name(&name) {
                    return fail(self, why, window, cx);
                }
                let mut path = parent.clone();
                path.push(name);
                let done = tr!("Created folder {place}.", place = place(&path));
                match self.tree_apply(Op::CreateFolder(path.clone()), done, cx) {
                    Ok(_) => {
                        self.end_edit(from_blur, window, cx);
                        self.set_cursor(Some(Key::Folder(path)));
                        self.scroll_to_cursor();
                    }
                    Err(why) => fail(self, why, window, cx),
                }
            }
            EditTarget::RenameFolder(path) => {
                if name.is_empty() || path.last() == Some(&name) {
                    return self.end_edit(from_blur, window, cx);
                }
                if let Err(why) = myxterm_sessions::validate_folder_name(&name) {
                    return fail(self, why, window, cx);
                }
                let done = tr!(
                    "Renamed {old} to {name}.",
                    old = path.last().map(String::as_str).unwrap_or_default(),
                    name = name
                );
                let op = Op::RenameFolder {
                    path: path.clone(),
                    name: name.clone(),
                };
                match self.tree_apply(op, done, cx) {
                    Ok(_) => {
                        self.folder_renamed(&path, &name);
                        self.teams_folder_renamed(&path, &name);
                        self.end_edit(from_blur, window, cx);
                    }
                    Err(why) => fail(self, why, window, cx),
                }
            }
            EditTarget::Heading(path) => {
                let name = Some(name).filter(|n| !n.is_empty());
                let done = match &name {
                    Some(h) => tr!("Heading: {heading}.", heading = h),
                    None => tr!("Heading removed.").to_owned(),
                };
                let op = Op::SetFolderHeading {
                    path,
                    heading: name,
                };
                match self.tree_apply(op, done, cx) {
                    Ok(_) => self.end_edit(from_blur, window, cx),
                    Err(why) => fail(self, why, window, cx),
                }
            }
            EditTarget::RenameSession(id) => {
                let Some(old) = self
                    .store
                    .as_ref()
                    .and_then(|s| s.get(&id))
                    .map(|e| e.name.clone())
                else {
                    return self.end_edit(from_blur, window, cx);
                };
                if name.is_empty() || name == old {
                    return self.end_edit(from_blur, window, cx);
                }
                // One undoable operation (RC1 S12.02): ⌘Z right after F2 restores the old name, and the toast
                // offers Undo. A plain `update` here left the history pointing past it ("changed since").
                let done = tr!("Renamed {old} to {name}.", old = old, name = name);
                match self.tree_apply(Op::RenameSession { id, name }, done, cx) {
                    Ok(_) => self.end_edit(from_blur, window, cx),
                    Err(why) => fail(self, why, window, cx),
                }
            }
            // Only left: where a session leads isn't changed by a click elsewhere, nor is what was typed lost.
            EditTarget::Detail(_, detail) if from_blur && detail.leads() => {
                self.leave_detail(window, cx)
            }
            EditTarget::Detail(id, detail) => {
                match self.commit_detail(&id, detail, &name, window, cx) {
                    // The session window has the keyboard.
                    Ok(()) if self.editor.is_some() && !from_blur => {}
                    Ok(()) => self.end_edit(from_blur, window, cx),
                    Err(why) => fail(self, why, window, cx),
                }
            }
        }
    }

    /// The inline name field, with the refusal reason when there is one.
    pub(super) fn edit_field(&self) -> Option<gpui::AnyElement> {
        let edit = self.tree.edit.as_ref()?;
        let err = edit.error.clone();
        // There it stands above the field.
        let beside = !matches!(edit.target, EditTarget::Detail(..));
        Some(
            div()
                .id("tree-edit")
                .flex_1()
                .min_w_0()
                .h(px(22.0))
                .px_1()
                .flex()
                .items_center()
                .gap_1()
                .rounded(px(size::R_SM))
                .bg(c(color::APP))
                .border_1()
                .border_color(c(if err.is_some() {
                    color::ERROR
                } else {
                    color::ACCENT
                }))
                // Clicks in the field place the caret; they must not reach the row (that would commit).
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(div().flex_1().min_w_0().child(edit.input.clone()))
                .when_some(err, |d, err| {
                    d.tooltip(crate::files_panel::tip(err.clone(), &[]))
                        .child(icon("warning", 12.0, color::ERROR))
                        .when(beside, |d| {
                            d.child(
                                div()
                                    .max_w(px(96.0))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(px(size::CAPTION))
                                    .text_color(c(color::ERROR))
                                    .child(err),
                            )
                        })
                })
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .into_any_element(),
        )
    }

    /// The heading above a folder (issue #448). A click selects nothing; its menu is the folder's, which edits it.
    fn heading_row(
        &self,
        i: usize,
        folder: u32,
        depth: u16,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let node = &self.tree.index.folders[folder as usize];
        let editing = matches!(
            self.tree.edit.as_ref().map(|e| &e.target),
            Some(EditTarget::Heading(p)) if *p == node.path
        );
        let (p_menu, p_edit) = (node.path.clone(), node.path.clone());
        let shift = self.tree_shift();
        div()
            .id(("heading-row", i))
            .debug_selector(move || format!("heading-row-{i}"))
            .w_full()
            .h(px(self.row_h()))
            .flex_none()
            .pr_2()
            .flex()
            .items_center()
            .text_size(px(size::UI_SECONDARY))
            .font_weight(FontWeight::MEDIUM)
            .text_color(c(color::TEXT_TERTIARY))
            .when(editing, |d| {
                d.pl(px(row_x0(depth))).children(self.edit_field())
            })
            .when_some(node.heading.clone().filter(|_| !editing), |d, text| {
                d.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |ws, ev: &MouseDownEvent, window, cx| {
                        ws.tree.sel.clear();
                        ws.set_cursor(Some(Key::Folder(p_menu.clone())));
                        window.focus(&ws.tree.focus, cx);
                        ws.open_menu(MenuTarget::Folder(p_menu.clone()), ev.position, cx)
                    }),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |ws, ev: &MouseDownEvent, window, cx| {
                        if ev.click_count == 2 {
                            ws.start_heading(&p_edit, window, cx);
                            window.prevent_default();
                        }
                    }),
                )
                .tooltip(crate::files_panel::tip(text.clone(), &[]))
                .child(tree_shift::body(shift, row_x0(depth), |d| {
                    d.child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(text),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(8.0))
                            .h(px(1.0))
                            .bg(c(color::SEPARATOR)),
                    )
                }))
            })
            .into_any_element()
    }

    fn new_folder_row(&self, i: usize, depth: u16) -> gpui::AnyElement {
        div()
            .id(("new-folder-row", i))
            .w_full()
            .h(px(self.row_h()))
            .flex_none()
            .pl(px(row_x0(depth)))
            .pr_2()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(row_prefix(
                None,
                icon("tree-folder", 16.0, color::FOLDER).into_any_element(),
            ))
            .children(self.edit_field())
            .into_any_element()
    }

    /// What the Delete key and "Delete…" act on: (session ids, folder paths), descendants of a folder dropped.
    pub(super) fn selection_payload(&self) -> (Vec<String>, Vec<Vec<String>>) {
        self.payload_of(&self.selected_keys())
    }

    pub(super) fn payload_of(&self, keys: &[Key]) -> (Vec<String>, Vec<Vec<String>>) {
        let (sessions, folders) = self.payload(keys);
        (sessions.into_iter().map(|(id, _)| id).collect(), folders)
    }

    /// (session id, its folder) pairs and top-most folders of `keys`, each item once. Linear in the store size:
    /// one id map, not a scan per key.
    pub(super) fn payload(&self, keys: &[Key]) -> st::Payload {
        let by_id: std::collections::HashMap<&str, &Entry> = self
            .saved_entries()
            .iter()
            .map(|e| (e.id.as_str(), e))
            .collect();
        let mut sessions = Vec::new();
        let mut folders = Vec::new();
        for k in keys {
            match k {
                Key::Folder(p) => folders.push(p.clone()),
                Key::Session(id) | Key::Favorite(id) | Key::LocalSaved(id) => {
                    if let Some(e) = by_id.get(id.as_str()) {
                        sessions.push((id.clone(), e.folder.clone()));
                    }
                }
                Key::Local | Key::SshConfig(_) => {}
            }
        }
        st::normalize(sessions, folders)
    }

    /// Delete key / "Delete…": the §1.5 sheet for anything that holds sessions; an empty folder goes at once.
    pub(super) fn request_delete(
        &mut self,
        sessions: Vec<String>,
        folders: Vec<Vec<String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(why) = self.tree_lock_reason() {
            self.banner = Some(tr!("Can't delete: {why}.", why = why));
            cx.notify();
            return;
        }
        if sessions.is_empty() && folders.is_empty() {
            return;
        }
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let mut ids: Vec<String> = sessions.clone();
        for f in &folders {
            ids.extend(store.in_folder(f));
        }
        let subfolders: usize = folders
            .iter()
            .filter_map(|f| self.tree.index.folder(f))
            .map(|n| n.subfolders as usize)
            .sum();
        let by_id: std::collections::HashMap<&str, &Entry> =
            store.entries().iter().map(|e| (e.id.as_str(), e)).collect();
        let prod = ids
            .iter()
            .filter(|id| {
                by_id
                    .get(id.as_str())
                    .and_then(|e| e.environment.as_deref())
                    .is_some_and(myxterm_sessions::is_prod_env)
            })
            .count();
        let open = ids.iter().filter(|id| self.is_open(id, cx)).count();
        let n = ids.len();
        let one_folder = folders.len() == 1
            && ids.iter().all(|id| {
                by_id
                    .get(id.as_str())
                    .is_some_and(|e| e.folder.starts_with(&folders[0]))
            });
        let label = match (folders.as_slice(), sessions.as_slice()) {
            ([f], []) => format!(
                "\u{201c}{}\u{201d}",
                f.last().map(String::as_str).unwrap_or_default()
            ),
            ([], [id]) => format!(
                "\u{201c}{}\u{201d}",
                store.get(id).map(|e| e.name.as_str()).unwrap_or_default()
            ),
            (f, s) => what_n(f.len(), s.len()),
        };
        let action = ConfirmAction::Delete {
            sessions,
            folders: folders.clone(),
            label: label.clone(),
        };
        if n == 0 {
            // Empty folders destroy nothing: no question, the toast offers Undo (R1 §1.5).
            return self.run_delete(action, cx);
        }
        let labelled = label.clone();
        let build = move || {
            let title = if one_folder {
                trn!(
                    safety,
                    n = n,
                    one = "Delete {label} and its {n} session?",
                    other = "Delete {label} and its {n} sessions?",
                    label = labelled
                )
            } else {
                tr!(safety, "Delete {label}?", label = labelled)
            };
            let mut lines = Vec::new();
            if subfolders > 0 {
                lines.push(trn!(
                    safety,
                    n = subfolders,
                    one = "{n} subfolder.",
                    other = "{n} subfolders."
                ));
            }
            if prod > 0 {
                lines.push(trn!(
                    safety,
                    n = prod,
                    one = "{n} session is PROD.",
                    other = "{n} sessions are PROD."
                ));
            }
            if open > 0 {
                lines.push(trn!(
                    safety,
                    n = open,
                    one = "{n} is open now: its tab stays open and becomes unsaved.",
                    other = "{n} are open now: their tabs stay open and become unsaved."
                ));
            }
            lines.push(
                tr!(
                    safety,
                    "Saved credentials and one-time codes in the keychain are not deleted. Undo brings everything back; after that, Settings \u{203a} Backups does for 30 days."
                )
                .to_owned(),
            );
            (title, lines)
        };
        let sessions_for = action.clone();
        self.ask_modal(
            || {
                let (title, lines) = build();
                Confirm {
                    title,
                    lines,
                    prod,
                    button: trn!(
                        safety,
                        n = n,
                        one = "Delete {n} session",
                        other = "Delete {n} sessions"
                    ),
                    alt: None,
                    action: sessions_for.clone(),
                    at: Stop::Cancel,
                }
            },
            window,
            cx,
        );
    }

    fn run_delete(&mut self, action: ConfirmAction, cx: &mut Context<Self>) {
        let ConfirmAction::Delete {
            sessions,
            folders,
            label,
        } = action
        else {
            return;
        };
        // Sessions open in a tab keep their identity (PROD strip, paste guard) after the saved copy is gone.
        if let Some(store) = self.store.as_ref() {
            let gone: Vec<Entry> = store
                .entries()
                .iter()
                .filter(|e| {
                    sessions.contains(&e.id) || folders.iter().any(|f| e.folder.starts_with(f))
                })
                .filter(|e| self.tabs.iter().any(|t| self.is_tab_of(t, &e.id)))
                .cloned()
                .collect();
            self.detached.extend(gone);
        }
        let kept = self.keep_removed(&sessions, &folders);
        let mut ops: Vec<Op> = folders.iter().cloned().map(Op::DeleteFolder).collect();
        if !sessions.is_empty() {
            ops.push(Op::DeleteSessions(sessions));
        }
        let done = format!("Deleted {label}.");
        if self.tree_apply_or_say(Op::Batch(ops), done, cx) {
            if let Err(e) = kept {
                self.banner = Some(tr!(
                    "Deleted, but not listed under \u{201c}Recently deleted\u{201d}: {e}. Undo still works.",
                    e = e
                ));
            }
            let gone = folders.clone();
            st::rekey(&mut self.tree.collapsed, |p| {
                (!gone.iter().any(|g| p.starts_with(g))).then(|| p.to_vec())
            });
            self.collapsed_changed();
            if !self.cursor_visible() {
                let parent = folders
                    .first()
                    .map(|f| f[..f.len().saturating_sub(1)].to_vec())
                    .filter(|p| !p.is_empty());
                self.set_cursor(parent.map(Key::Folder));
            }
        }
        cx.notify();
    }

    /// "Ungroup": the folder goes, its sessions and sub-folders move up one level. Destroys nothing, so no question.
    pub(super) fn ungroup(&mut self, path: &[String], cx: &mut Context<Self>) {
        let n = self.tree.index.folder(path).map_or(0, |f| f.total as usize);
        let parent = path[..path.len().saturating_sub(1)].to_vec();
        let done = trn!(
            n = n,
            one = "Ungrouped {name}: {n} session moved to {place}.",
            other = "Ungrouped {name}: {n} sessions moved to {place}.",
            name = path.last().map(String::as_str).unwrap_or_default(),
            place = place(&parent)
        );
        if self.tree_apply_or_say(Op::Ungroup(path.to_vec()), done, cx) {
            let at = path.len() - 1;
            st::rekey(&mut self.tree.collapsed, |p| {
                if p == path {
                    None
                } else if p.starts_with(path) {
                    let mut q = p.to_vec();
                    q.remove(at);
                    Some(q)
                } else {
                    Some(p.to_vec())
                }
            });
            self.collapsed_changed();
            self.set_cursor(if parent.is_empty() {
                None
            } else {
                Some(Key::Folder(parent))
            });
        }
        cx.notify();
    }

    /// The folder menu's items (R1 §1.5 verbs; every item has an access key).
    pub(super) fn folder_menu_items(
        &self,
        mut items: gpui::Div,
        path: &[String],
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let n = self.store.as_ref().map_or(0, |s| s.in_folder(path).len());
        let lock = self.tree_lock_reason();
        let sep = menu_line;
        let p = path.to_vec();
        items = items.child(
            div()
                .px_3()
                .py_1()
                .text_size(px(size::CAPTION))
                .text_color(c(color::TEXT_TERTIARY))
                .child(trn!(
                    n = n,
                    one = "{path} · {n} session",
                    other = "{path} · {n} sessions",
                    path = path.join(" / ")
                )),
        );
        let entry = |id: &'static str,
                     icon_name: &'static str,
                     label: String,
                     key: &'static str,
                     danger: bool,
                     mutation: bool,
                     cx: &mut Context<Self>|
         -> gpui::AnyElement {
            match (mutation, lock) {
                (true, Some(why)) => menu_disabled(id, icon_name, label, why),
                _ => {
                    let p = p.clone();
                    with_access_key(Self::menu_item(id, icon_name, label, danger), key)
                        .on_click(cx.listener(move |ws, _, window, cx| {
                            ws.folder_menu_key(&p, key, window, cx);
                        }))
                        .into_any_element()
                }
            }
        };
        items = items
            .child(entry(
                "f-new",
                "plus",
                tr!("New session here…").into(),
                "s",
                false,
                false,
                cx,
            ))
            .child(entry(
                "f-many",
                "plus",
                tr!("Add many sessions here…").into(),
                "a",
                false,
                false,
                cx,
            ))
            .child(entry(
                "f-sub",
                "folder-plus",
                tr!("New subfolder").into(),
                "n",
                false,
                true,
                cx,
            ))
            .child(entry(
                "f-open",
                "plug",
                tr!("Open all ({n})", n = n),
                "o",
                false,
                false,
                cx,
            ))
            // AUTO-002: opens the Run on hosts tab with this folder's sessions (sub-folders included); runs nothing.
            .child(entry(
                "f-run",
                "server",
                trn!(
                    n = n,
                    one = "Run command on {n} hosts\u{2026}",
                    other = "Run command on {n} hosts\u{2026}"
                ),
                "x",
                false,
                false,
                cx,
            ))
            // MON-002: signs in to these hosts and shows their load while the board is in front.
            .child(entry(
                "f-board",
                "pulse",
                tr!("Watch on the board of hosts").into(),
                "w",
                false,
                false,
                cx,
            ))
            // SESS-112: one TCP connection to each, nothing sent.
            .child(entry(
                "f-reach",
                "pulse",
                tr!("Check which hosts answer").into(),
                "k",
                false,
                false,
                cx,
            ))
            .child(sep())
            // SESS-002.
            .child(entry(
                "f-sign-in",
                "key",
                tr!("Sign-in for this folder…").into(),
                "g",
                false,
                true,
                cx,
            ))
            .child(entry(
                "f-move",
                "arrow-right",
                tr!(ctx = "session tree menu", "Move to…").into(),
                "m",
                false,
                true,
                cx,
            ))
            .child(entry(
                "f-rename",
                "gear",
                tr!(ctx = "session tree menu", "Rename").into(),
                "r",
                false,
                true,
                cx,
            ))
            .child(entry(
                "f-icon",
                "",
                tr!(ctx = "session tree menu", "Change icon…").into(),
                "i",
                false,
                true,
                cx,
            ))
            .child(entry(
                "f-heading",
                "",
                tr!(ctx = "session tree menu", "Heading above…").into(),
                "h",
                false,
                true,
                cx,
            ))
            // AUTO-106: kept in a file of its own; only the first writing changes the folder.
            .child(entry(
                "f-runbook",
                "",
                tr!(ctx = "session tree menu", "Runbook…").into(),
                "t",
                false,
                false,
                cx,
            ))
            .child(entry(
                "f-ungroup",
                "folder",
                tr!("Ungroup").into(),
                "u",
                false,
                true,
                cx,
            ))
            // Issue #228: only while this folder keeps a hand-made order.
            .when(self.arranged_by_hand(path), |d| {
                d.child(entry(
                    "f-sort-name",
                    "arrow-down",
                    tr!(ctx = "session tree menu", "Sort by name").into(),
                    "b",
                    false,
                    true,
                    cx,
                ))
            })
            .child(sep())
            .child(entry(
                "f-delete",
                "trash",
                tr!("Delete folder…").into(),
                "d",
                true,
                true,
                cx,
            ));
        if let Some(why) = lock {
            items = items.child(
                div()
                    .px_3()
                    .py_1()
                    .text_size(px(size::CAPTION))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(sentence(why)),
            );
        }
        items
    }
}

/// A menu row with its access key shown at the right (R1 §1.8).
pub(super) fn with_access_key(
    item: gpui::Stateful<gpui::Div>,
    key: &'static str,
) -> gpui::Stateful<gpui::Div> {
    item.child(
        div()
            .ml_auto()
            .font_family(theme::MONO_FONT)
            .text_size(px(size::CAPTION))
            .text_color(c(color::TEXT_TERTIARY))
            .child(key.to_uppercase()),
    )
}

/// A menu row that can't run now: greyed, no click, the reason in its tooltip.
pub(super) fn menu_disabled(
    id: &'static str,
    icon_name: &'static str,
    label: String,
    why: &'static str,
) -> gpui::AnyElement {
    div()
        .id(id)
        .h(px(28.0))
        .px_2()
        .mx_1()
        .flex()
        .items_center()
        .gap_2()
        .rounded(px(size::R_MD))
        .text_size(px(size::UI_TEXT))
        .text_color(c(color::TEXT_TERTIARY))
        .tooltip(crate::files_panel::tip(sentence(why), &[]))
        .when(!icon_name.is_empty(), |d| {
            d.child(icon(icon_name, 14.0, color::TEXT_TERTIARY))
        })
        .child(label)
        .into_any_element()
}

/// What is dragged in the tree (R1 §2.1): the row the drag started on; the moved set is resolved at the drop
/// (the whole multi-selection when that row is in it).
#[derive(Clone)]
pub(super) struct DraggedNodes {
    pub origin: Key,
    pub label: gpui::SharedString,
}

/// The chip that follows the pointer: what moves, and (over a valid target) where to.
pub(super) struct NodesChip {
    label: gpui::SharedString,
    ws: gpui::WeakEntity<Workspace>,
}

impl Render for NodesChip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let line = self
            .ws
            .upgrade()
            .and_then(|w| w.read(cx).tree.drag.as_ref().and_then(DropTarget::line));
        div()
            .py_1()
            .px_2()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .rounded(px(size::R_SM))
            .bg(c(color::RAISED))
            .border_1()
            .border_color(c(color::ACCENT))
            .shadow(theme::elevation(2))
            .text_size(px(size::UI_TEXT))
            .text_color(c(color::TEXT))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(icon("folder", 14.0, color::TEXT_SECONDARY))
                    .child(self.label.clone()),
            )
            .when_some(line, |d, line| {
                d.child(
                    div()
                        .text_size(px(size::CAPTION))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(line),
                )
            })
    }
}

/// Where a drag would drop right now.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct DropTarget {
    /// The destination folder (empty = top level); `None` over a row that takes no drop.
    pub to: Option<Vec<String>>,
    /// The drop would move something (not into itself, not onto the current parent).
    pub valid: bool,
    /// Between two sessions (issue #228): the line is drawn there and the folder takes this order.
    pub place: Option<Place>,
    /// Why nothing drops here, said on the drag chip and after the drop (issue #361: over Local).
    pub hint: Option<&'static str>,
}

/// The row a drop goes beside.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Anchor {
    Session(String),
    Folder(Vec<String>),
}

/// A drop between sessions (issue #228) or between folders (issue #448).
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Place {
    /// The row the pointer is over, and whether the drop goes below it (else above).
    pub anchor: Anchor,
    pub after: bool,
    /// The folder's sessions (ids), or its folders (names), in their new order.
    pub order: Vec<String>,
    /// After an open folder: the last visible row in it and the folder's depth. The line is drawn there.
    pub below: Option<(usize, u16)>,
}

impl Place {
    /// The line this drop draws on row `i`: its left end and whether it is at the bottom. `anchor`: the row is the
    /// anchor's own, at `indent`.
    fn line_at(&self, i: usize, indent: f32, anchor: bool) -> Option<(f32, bool)> {
        match self.below {
            Some((row, depth)) => (row == i).then(|| (row_x0(depth), true)),
            None => anchor.then_some((indent, self.after)),
        }
    }
}

impl DropTarget {
    fn line(&self) -> Option<String> {
        match self.to.as_ref().filter(|_| self.valid) {
            Some(to) => Some(format!("→ {}", place(to))),
            None => self.hint.map(str::to_string),
        }
    }

    /// The highlighted destination: a folder path, or the empty path for the top level ("Saved" header). A drop
    /// between sessions shows a line instead.
    pub fn highlight(&self) -> Option<&[String]> {
        self.to
            .as_deref()
            .filter(|_| self.valid && self.place.is_none())
    }
}

/// The "Move to…" picker (R1 §2.6): a filtered, virtualized list of every folder, "Top level" first.
pub(super) struct MovePicker {
    pub input: Entity<TextInput>,
    pub keys: Vec<Key>,
    pub items: Vec<PickItem>,
    pub cursor: usize,
    pub scroll: UniformListScrollHandle,
    pub at: gpui::Point<gpui::Pixels>,
    _sub: Subscription,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum PickItem {
    Top,
    Folder(Vec<String>),
    /// No folder matches the typed path: create it there and move.
    Create(Vec<String>),
}

/// What "Change icon…" changes: saved sessions or folders, never both at once (they have different sets).
#[derive(Clone, Debug, PartialEq)]
pub(super) enum IconTarget {
    Sessions(Vec<String>),
    Folders(Vec<Vec<String>>),
}

/// "Change icon…" (issue #343, FABLE_TINT_ICONS B-S9): the searchable list picker over the icons, anchored at the row.
/// Picking reports; the tree applies it as one undoable change, then the keyboard goes back to the tree (B-M8).
pub(super) struct IconPick {
    pub picker: Entity<crate::list_picker::ListPicker>,
    pub target: IconTarget,
    pub at: gpui::Point<gpui::Pixels>,
    _sub: Subscription,
}

/// The icon id every one of a selection has (`""` = all default), or a value no row matches when they differ.
fn one_icon(icons: HashSet<Option<String>>) -> String {
    match icons.into_iter().collect::<Vec<_>>().as_slice() {
        [one] => one.clone().unwrap_or_default(),
        _ => "\u{0}mixed".to_string(),
    }
}

/// How far autoscroll reaches into the list from each edge, and its top speed (R1 §2.2).
const AUTOSCROLL_ZONE: f32 = 28.0;
const AUTOSCROLL_ROWS_PER_S: f32 = 20.0;
/// A pointer resting this long on a collapsed folder during a drag expands it (one-shot timer).
const AUTO_EXPAND: std::time::Duration = std::time::Duration::from_millis(700);

impl Workspace {
    /// The rows a selection-wide action acts on: the multi-selection, or the cursor.
    pub(super) fn selected_keys(&self) -> Vec<Key> {
        if self.tree.sel.len() > 1 {
            // In row order (one pass over the rows), then any selected rows a collapse or filter hid.
            let mut out: Vec<Key> = (0..self.tree.rows.len())
                .filter_map(|i| self.key_at(i))
                .filter(|k| self.tree.sel.contains(k))
                .collect();
            if out.len() < self.tree.sel.len() {
                let shown: HashSet<&Key> = out.iter().collect();
                let rest: Vec<Key> = self
                    .tree
                    .sel
                    .iter()
                    .filter(|k| !shown.contains(k))
                    .cloned()
                    .collect();
                out.extend(rest);
            }
            out
        } else {
            self.tree.cursor.iter().cloned().collect()
        }
    }

    pub(super) fn row_in_selection(&self, i: usize) -> bool {
        if self.tree.sel.len() < 2 {
            return false;
        }
        self.key_at(i).is_some_and(|k| self.tree.sel.contains(&k))
    }

    pub(super) fn row_cut(&self, i: usize) -> bool {
        !self.tree.cut.is_empty() && self.key_at(i).is_some_and(|k| self.tree.cut.contains(&k))
    }

    /// A click on row `i` with modifiers (R1 §1.8 / §2.1): Cmd/Ctrl toggles, Shift extends from the anchor.
    /// A plain mouse-down inside a multi-selection keeps it (it may start a drag); the click collapses it.
    pub(super) fn click_select(&mut self, i: usize, m: &gpui::Modifiers) {
        let Some(key) = self.key_at(i) else {
            return;
        };
        if m.shift {
            let anchor = self
                .tree
                .anchor
                .clone()
                .or_else(|| self.tree.cursor.clone())
                .unwrap_or_else(|| key.clone());
            self.select_range(&anchor, &key);
            self.tree.anchor = Some(anchor);
            self.set_cursor(Some(key));
        } else if secondary(m) {
            if self.tree.sel.is_empty()
                && let Some(c) = self.tree.cursor.clone()
            {
                self.tree.sel.insert(c);
            }
            if !self.tree.sel.remove(&key) {
                self.tree.sel.insert(key.clone());
            }
            self.tree.anchor = Some(key.clone());
            self.set_cursor(Some(key));
        } else if self.tree.sel.len() > 1 && self.tree.sel.contains(&key) {
            self.tree.pending_collapse = Some(key.clone());
            self.set_cursor(Some(key));
        } else {
            self.tree.sel.clear();
            self.tree.anchor = Some(key.clone());
            self.set_cursor(Some(key));
        }
    }

    /// Mouse-up without a drag on a row of a multi-selection: the selection becomes that row.
    pub(super) fn click_release(&mut self, key: &Key) {
        if self.tree.pending_collapse.as_ref() == Some(key) {
            self.tree.sel.clear();
            self.tree.anchor = Some(key.clone());
        }
        self.tree.pending_collapse = None;
    }

    /// Selects every selectable row between two keys (visible rows only: a collapsed folder counts as itself).
    fn select_range(&mut self, a: &Key, b: &Key) {
        let (Some(i), Some(j)) = (self.row_of(a), self.row_of(b)) else {
            return;
        };
        let (lo, hi) = (i.min(j), i.max(j));
        self.tree.sel = (lo..=hi)
            .filter(|r| st::selectable(&self.tree.rows[*r]))
            .filter_map(|r| self.key_at(r))
            .collect();
    }

    /// Shift+Up / Shift+Down.
    pub(super) fn extend_selection(&mut self, delta: isize) {
        let anchor = self
            .tree
            .anchor
            .clone()
            .or_else(|| self.tree.cursor.clone());
        self.move_cursor(delta);
        if let (Some(a), Some(c)) = (anchor.clone(), self.tree.cursor.clone()) {
            self.select_range(&a, &c);
            self.tree.anchor = Some(a);
        }
    }

    /// Cmd/Ctrl+A: every visible row.
    pub(super) fn select_all_rows(&mut self) {
        self.refresh_tree();
        self.tree.sel = (0..self.tree.rows.len())
            .filter(|r| st::selectable(&self.tree.rows[*r]))
            .filter_map(|r| self.key_at(r))
            .collect();
        if self.tree.cursor.is_none() {
            let first = (0..self.tree.rows.len()).find_map(|r| self.key_at(r));
            self.set_cursor(first);
        }
    }

    /// Escape in the tree: clear the cut, then the multi-selection; false when there was nothing to clear.
    pub(super) fn tree_escape_step(&mut self) -> bool {
        if !self.tree.cut.is_empty() {
            self.tree.cut.clear();
            return true;
        }
        if self.tree.sel.len() > 1 {
            self.tree.sel.clear();
            return true;
        }
        false
    }

    /// Why the arrangement can't change (read-only store, or "Lock arrangement").
    pub(super) fn arrangement_locked(&self) -> Option<&'static str> {
        self.tree_lock_reason()
    }

    /// Cmd/Ctrl+X: mark the selection for a move (rows dim until pasted or Escape).
    pub(super) fn tree_cut(&mut self, cx: &mut Context<Self>) {
        if let Some(why) = self.arrangement_locked() {
            self.banner = Some(tr!("Can't move: {why}.", why = why));
            cx.notify();
            return;
        }
        self.tree.cut = self
            .selected_keys()
            .into_iter()
            .filter(|k| matches!(k, Key::Session(_) | Key::Folder(_)))
            .collect();
        cx.notify();
    }

    /// Cmd/Ctrl+V: move the cut rows into the cursor's folder.
    pub(super) fn tree_paste(&mut self, cx: &mut Context<Self>) {
        if self.tree.cut.is_empty() {
            return;
        }
        let to = self.new_folder_parent();
        let keys = std::mem::take(&mut self.tree.cut);
        self.move_keys(&keys, &to, cx);
        cx.notify();
    }

    /// Moves sessions and folders into `to` in one undoable write. Silent when nothing would change.
    pub(super) fn move_keys(
        &mut self,
        keys: &[Key],
        to: &[String],
        cx: &mut Context<Self>,
    ) -> bool {
        let (sessions, folders) = self.payload(keys);
        if folders.iter().any(|f| to.starts_with(f)) {
            self.banner =
                Some(tr!("Can't move a folder into itself or one of its sub-folders.").to_owned());
            cx.notify();
            return false;
        }
        let store = self.store.as_ref();
        let ids: Vec<String> = sessions
            .into_iter()
            .filter(|(_, f)| f != to)
            .map(|(id, _)| id)
            .collect();
        let folders: Vec<Vec<String>> = folders
            .into_iter()
            .filter(|f| f[..f.len() - 1] != *to)
            .collect();
        if ids.is_empty() && folders.is_empty() {
            return false; // onto its own parent: no write, no toast (R1 §2.2)
        }
        let what = match (ids.as_slice(), folders.as_slice()) {
            ([id], []) => store
                .and_then(|s| s.get(id))
                .map(|e| e.name.clone())
                .unwrap_or_default(),
            ([], [f]) => f.last().cloned().unwrap_or_default(),
            (i, f) => what_n(f.len(), i.len()),
        };
        let mut ops: Vec<Op> = folders
            .iter()
            .map(|f| Op::MoveFolder {
                path: f.clone(),
                parent: to.to_vec(),
            })
            .collect();
        if !ids.is_empty() {
            ops.push(Op::Move {
                ids,
                folder: to.to_vec(),
            });
        }
        let done = tr!("Moved {what} to {place}.", what = what, place = place(to));
        if !self.tree_apply_or_say(Op::Batch(ops), done, cx) {
            return false;
        }
        self.folders_moved(&folders, to);
        if !to.is_empty() {
            self.set_collapsed(to, false);
        }
        true
    }

    /// After `folders` moved into `to`: the collapse state, the cursor and the selection follow them.
    fn folders_moved(&mut self, folders: &[Vec<String>], to: &[String]) {
        for f in folders {
            let mut dest = to.to_vec();
            dest.push(f[f.len() - 1].clone());
            st::rekey(&mut self.tree.collapsed, |p| Some(st::rebase(p, f, &dest)));
            if let Some(Key::Folder(c)) = &self.tree.cursor
                && c.starts_with(f)
            {
                self.tree.cursor = Some(Key::Folder(st::rebase(c, f, &dest)));
            }
            let sel: HashSet<Key> = self
                .tree
                .sel
                .drain()
                .map(|k| match k {
                    Key::Folder(p) => Key::Folder(st::rebase(&p, f, &dest)),
                    k => k,
                })
                .collect();
            self.tree.sel = sel;
        }
        if !folders.is_empty() {
            self.collapsed_changed();
        }
    }

    /// Issue #448: the folders directly in `to` take `order` (names as shown); `moved` are the ones the user moved,
    /// some perhaps from elsewhere. One write, one Undo.
    pub(super) fn arrange_folders(
        &mut self,
        to: &[String],
        order: Vec<String>,
        moved: &[Vec<String>],
        cx: &mut Context<Self>,
    ) -> bool {
        let what = match moved {
            [f] => f.last().cloned().unwrap_or_default(),
            m => folders_n(m.len()),
        };
        let from_elsewhere: Vec<Vec<String>> = moved
            .iter()
            .filter(|f| f[..f.len() - 1] != *to)
            .cloned()
            .collect();
        let done = if !from_elsewhere.is_empty() {
            tr!("Moved {what} to {place}.", what = what, place = place(to))
        } else {
            self.arranged_note(&what, to)
        };
        let mut ops: Vec<Op> = from_elsewhere
            .iter()
            .map(|f| Op::MoveFolder {
                path: f.clone(),
                parent: to.to_vec(),
            })
            .collect();
        ops.push(Op::ArrangeFolders {
            parent: to.to_vec(),
            names: order,
        });
        if !self.tree_apply_or_say(Op::Batch(ops), done, cx) {
            return false;
        }
        self.folders_moved(&from_elsewhere, to);
        if !to.is_empty() {
            self.set_collapsed(to, false);
        }
        true
    }

    /// What a hand-made order in `to` says, with the way back.
    fn arranged_note(&self, what: &str, to: &[String]) -> String {
        if to.is_empty() {
            tr!(
                "Moved {what}. The top level now keeps your order; the button beside Saved sorts it by name.",
                what = what
            )
        } else {
            tr!(
                "Moved {what}. This folder now keeps your order; its menu has {sort}.",
                what = what,
                sort = tr!(ctx = "session tree menu", "Sort by name")
            )
        }
    }

    /// The keys a drag that started on `origin` moves.
    fn drag_keys(&self, origin: &Key) -> Vec<Key> {
        if self.tree.sel.len() > 1 && self.tree.sel.contains(origin) {
            self.selected_keys()
        } else {
            vec![origin.clone()]
        }
    }

    /// The chip label for a drag from row `i` ("core-sw-1", "Firewalls (42)", "2 folders, 5 sessions").
    pub(super) fn drag_label(&self, i: usize) -> gpui::SharedString {
        if self.row_in_selection(i) {
            return gpui::SharedString::default(); // filled in by `chip_label` when the drag starts
        }
        self.single_label(i)
    }

    /// The chip text, computed once when a drag starts.
    pub(super) fn chip_label(&self, origin: &Key) -> gpui::SharedString {
        if self.tree.sel.len() > 1 && self.tree.sel.contains(origin) {
            let (ids, folders) = self.payload_of(&self.selected_keys());
            return match (folders.len(), ids.len()) {
                (f, i) if f > 0 && i > 0 => tr!(
                    ctx = "drag chip",
                    "{folders}, {sessions}",
                    folders = folders_n(f),
                    sessions = sessions_n(i)
                ),
                (f, 0) => folders_n(f),
                (_, i) => sessions_n(i),
            }
            .into();
        }
        self.row_of(origin)
            .map(|i| self.single_label(i))
            .unwrap_or_default()
    }

    fn single_label(&self, i: usize) -> gpui::SharedString {
        match self.tree.rows.get(i) {
            Some(Row::Folder { folder, .. }) => {
                let f = &self.tree.index.folders[*folder as usize];
                format!("{} ({})", f.name(), f.total).into()
            }
            Some(Row::Session { entry, .. }) => self
                .saved_entries()
                .get(*entry as usize)
                .map(|e| e.name.clone())
                .unwrap_or_default()
                .into(),
            _ => gpui::SharedString::default(),
        }
    }

    /// Where a drop on row `row` (`None` = below the last row) would go, and whether it would move anything. Over a
    /// session row, sessions (no folders) go above it in its upper half and below it in its lower half (issue #228).
    /// Folders (no sessions) go above a folder row in its upper quarter and below it in its lower one (issue #448),
    /// into it between them. `at` is the pointer's place: px from the row's left edge, and 0 to 1 down the row.
    fn drop_target(&self, row: Option<usize>, payload: &DragPayload, at: (f32, f32)) -> DropTarget {
        if let Some(t) = self
            .place_target(row, payload, at.1 >= 0.5)
            .or_else(|| self.folder_place_target(row, payload, at))
        {
            return t;
        }
        let over = row.and_then(|i| self.tree.rows.get(i));
        // Issue #361: Local lists local shells (saved ones too) but is not a folder; say so instead of refusing
        // silently.
        if over.is_some_and(st::in_local_group) {
            return DropTarget {
                to: None,
                valid: false,
                place: None,
                hint: Some(st::LOCAL_DROP_HINT),
            };
        }
        let to: Option<Vec<String>> = match over {
            None => Some(Vec::new()),
            Some(Row::Group(Group::Saved, _)) => Some(Vec::new()),
            Some(Row::Folder { folder, .. }) => {
                Some(self.tree.index.folders[*folder as usize].path.clone())
            }
            Some(Row::Session { entry, .. }) => self
                .saved_entries()
                .get(*entry as usize)
                .map(|e| e.folder.clone()),
            // ~/.ssh/config, Local, Favorites and the edit row take no drop in v1 (R1 §2.2). A heading is no folder:
            // it takes folders (above the one it belongs to), never sessions.
            Some(_) => None,
        };
        let valid = to.as_ref().is_some_and(|to| {
            let (sessions, folders) = (&payload.1, &payload.2);
            let into_itself = folders.iter().any(|f| to.starts_with(f));
            let moves = sessions.iter().any(|(_, f)| f != to)
                || folders.iter().any(|f| f[..f.len() - 1] != to[..]);
            !into_itself && moves
        });
        DropTarget {
            to,
            valid,
            place: None,
            hint: None,
        }
    }

    /// A drop of sessions between sessions of one folder (issue #228); `None` for anything else (folders dragged,
    /// a row that is not a saved session).
    fn place_target(
        &self,
        row: Option<usize>,
        payload: &DragPayload,
        after: bool,
    ) -> Option<DropTarget> {
        let Some(Row::Session { entry, .. }) = row.and_then(|i| self.tree.rows.get(i)) else {
            return None;
        };
        let (sessions, folders) = (&payload.1, &payload.2);
        if sessions.is_empty() || !folders.is_empty() {
            return None;
        }
        let entries = self.saved_entries();
        let anchor = entries.get(*entry as usize)?;
        let current: Vec<String> = self
            .tree
            .index
            .sessions_in(&anchor.folder)
            .iter()
            .filter_map(|i| entries.get(*i as usize).map(|e| e.id.clone()))
            .collect();
        let moved: Vec<String> = sessions.iter().map(|(id, _)| id.clone()).collect();
        let order = st::arranged(&current, &moved, &anchor.id, after);
        Some(DropTarget {
            to: Some(anchor.folder.clone()),
            valid: order.is_some(),
            place: order.map(|order| Place {
                anchor: Anchor::Session(anchor.id.clone()),
                after,
                order,
                below: None,
            }),
            hint: None,
        })
    }

    /// A drop of folders beside a folder (issue #448); `None` for anything else: sessions dragged too, or the middle of
    /// the row (into it). Below the last row of open folders it goes after the one whose indent the pointer is at;
    /// below the whole list, folders of the top level go to its end.
    fn folder_place_target(
        &self,
        row: Option<usize>,
        payload: &DragPayload,
        (x, part): (f32, f32),
    ) -> Option<DropTarget> {
        let (sessions, folders) = (&payload.1, &payload.2);
        if folders.is_empty() || !sessions.is_empty() {
            return None;
        }
        let path_of = |f: u32| &self.tree.index.folders[f as usize].path;
        // Beside itself, or beside a folder inside itself: the ordinary answer (nothing moves).
        let free = |f: u32| !folders.iter().any(|m| path_of(f).starts_with(m));
        let from_elsewhere = |to: &[String]| folders.iter().any(|f| f[..f.len() - 1] != *to);
        let (folder, after, below) = match row {
            None => {
                let last = self.tree.index.root_folders.iter().rev().copied();
                let last = last.into_iter().find(|f| free(*f))?;
                if from_elsewhere(&[]) {
                    return None;
                }
                let at = self.row_of(&Key::Folder(path_of(last).clone()))?;
                let rows = &self.tree.rows;
                let inside = |r: &Row| st::tree_depth(r).is_some_and(|d| d > 0);
                let end = at + rows[at + 1..].iter().take_while(|r| inside(r)).count();
                (last, true, Some((end, 0)))
            }
            Some(i) => {
                let edge = match *self.tree.rows.get(i)? {
                    Row::Heading { .. } => 1.0,
                    // A folder from elsewhere most often goes into this one: its zones beside it are narrower.
                    Row::Folder { folder, .. } => {
                        let p = path_of(folder);
                        if from_elsewhere(&p[..p.len() - 1]) {
                            1.0 / 6.0
                        } else {
                            0.25
                        }
                    }
                    Row::Session { .. } => 0.25,
                    _ => return None,
                };
                match self.tree.rows[i] {
                    Row::Heading { folder, .. } => (folder, false, None),
                    Row::Folder { folder, .. } if part < edge => (folder, false, None),
                    _ if part >= 1.0 - edge => {
                        let mut ends = st::folders_ending_at(&self.tree.rows, i);
                        ends.retain(|(f, _)| free(*f));
                        let (f, depth) = ends
                            .iter()
                            .find(|(_, d)| row_x0(*d) <= x)
                            .or(ends.last())
                            .copied()?;
                        (f, true, Some((i, depth)))
                    }
                    _ => return None,
                }
            }
        };
        if !free(folder) {
            return None;
        }
        let path = path_of(folder);
        let (name, to) = path.split_last()?;
        let moved: Vec<String> = folders.iter().filter_map(|f| f.last().cloned()).collect();
        let current = self.tree.index.folder_names_in(to);
        // The same order still moves a folder that comes from elsewhere (one that is there by the same name makes
        // the store refuse it, with the reason).
        let order = st::arranged(&current, &moved, name, after)
            .or_else(|| from_elsewhere(to).then(|| current.clone()));
        Some(DropTarget {
            to: Some(to.to_vec()),
            valid: order.is_some(),
            place: order.map(|order| Place {
                anchor: Anchor::Folder(path.clone()),
                after,
                order,
                below,
            }),
            hint: None,
        })
    }

    /// Pointer moves during a tree drag: target and highlight, not-allowed cursor, auto-expand, autoscroll.
    pub(super) fn tree_drag_move(
        &mut self,
        ev: &gpui::DragMoveEvent<DraggedNodes>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = ev.dragged_item().downcast_ref::<DraggedNodes>().cloned() else {
            return;
        };
        let b = ev.bounds;
        let pos = ev.event.position;
        if !b.contains(&pos) {
            self.tree.scroll_speed = 0.0;
            self.disarm_expand();
            if self.tree.drag.take().is_some() {
                cx.set_active_drag_cursor_style(gpui::CursorStyle::OperationNotAllowed, window);
                cx.notify();
            }
            return;
        }
        let off = f32::from(self.tree.scroll.0.borrow().base_handle.offset().y);
        let y = f32::from(pos.y - b.origin.y) - off;
        let i = (y / self.row_h()).floor().max(0.0) as usize;
        let row = (i < self.tree.rows.len()).then_some(i);
        let at = (
            f32::from(pos.x - b.origin.x) + self.tree_shift(),
            y / self.row_h() - i as f32,
        );
        if self
            .tree
            .drag_payload
            .as_ref()
            .is_none_or(|p| p.0 != drag.origin)
        {
            let (sessions, folders) = self.payload(&self.drag_keys(&drag.origin));
            self.tree.drag_payload = Some((drag.origin.clone(), sessions, folders));
        }
        let Some(payload) = self.tree.drag_payload.as_ref() else {
            return;
        };
        let target = self.drop_target(row, payload, at);
        // Auto-expand: a collapsed folder under the pointer, keyed by path (indices shift on expand).
        match row.and_then(|i| self.tree.rows.get(i).copied()) {
            Some(Row::Folder {
                folder,
                expanded: false,
                ..
            }) if target.valid && target.place.is_none() => {
                let path = self.tree.index.folders[folder as usize].path.clone();
                self.arm_expand(path, cx);
            }
            _ => self.disarm_expand(),
        }
        // Autoscroll near the edges, faster deeper into the zone.
        let top = f32::from(pos.y - b.origin.y);
        let bottom = f32::from(b.origin.y + b.size.height - pos.y);
        self.tree.scroll_speed = if top < AUTOSCROLL_ZONE {
            -AUTOSCROLL_ROWS_PER_S * (AUTOSCROLL_ZONE - top) / AUTOSCROLL_ZONE
        } else if bottom < AUTOSCROLL_ZONE {
            AUTOSCROLL_ROWS_PER_S * (AUTOSCROLL_ZONE - bottom) / AUTOSCROLL_ZONE
        } else {
            0.0
        };
        if self.tree.scroll_speed != 0.0 {
            self.ensure_autoscroll(cx);
        }
        if self.tree.drag.as_ref() != Some(&target) {
            let style = if target.valid {
                gpui::CursorStyle::Arrow
            } else {
                gpui::CursorStyle::OperationNotAllowed
            };
            cx.set_active_drag_cursor_style(style, window);
            self.tree.drag = Some(target);
            cx.notify();
        }
    }

    fn arm_expand(&mut self, path: Vec<String>, cx: &mut Context<Self>) {
        if self.tree.expand_path.as_ref() == Some(&path) {
            return;
        }
        self.tree.expand_seq += 1;
        let seq = self.tree.expand_seq;
        self.tree.expand_path = Some(path.clone());
        cx.spawn(async move |ws, cx| {
            cx.background_executor().timer(AUTO_EXPAND).await;
            let _ = ws.update(cx, |ws, cx| {
                if ws.tree.expand_seq == seq && cx.has_active_drag() {
                    ws.tree.expand_path = None;
                    ws.set_collapsed(&path, false);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn disarm_expand(&mut self) {
        if self.tree.expand_path.take().is_some() {
            self.tree.expand_seq += 1;
        }
    }

    /// Runs only while a drag is active and the pointer is in an edge zone; then it ends (idle stays at 0 %).
    fn ensure_autoscroll(&mut self, cx: &mut Context<Self>) {
        if self.tree.autoscrolling {
            return;
        }
        self.tree.autoscrolling = true;
        cx.spawn(async move |ws, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(16))
                    .await;
                let go = ws
                    .update(cx, |ws, cx| {
                        let v = ws.tree.scroll_speed;
                        if v == 0.0 || !cx.has_active_drag() {
                            ws.tree.autoscrolling = false;
                            ws.tree.scroll_speed = 0.0;
                            return false;
                        }
                        {
                            let state = ws.tree.scroll.0.borrow();
                            let h = &state.base_handle;
                            let off = h.offset();
                            let max = f32::from(h.max_offset().y);
                            let y = (f32::from(off.y) - v * ws.row_h() * 0.016).clamp(-max, 0.0);
                            h.set_offset(gpui::point(off.x, px(y)));
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !go {
                    break;
                }
            }
        })
        .detach();
    }

    /// Drop on the tree: the target recorded by the last drag move (so highlight and drop always agree).
    pub(super) fn tree_drop(&mut self, d: &DraggedNodes, cx: &mut Context<Self>) {
        let target = self.tree.drag.take();
        self.tree.drag_payload = None;
        self.disarm_expand();
        self.tree.scroll_speed = 0.0;
        match target {
            Some(DropTarget {
                to: Some(to),
                valid: true,
                place: Some(place),
                ..
            }) => {
                let (sessions, folders) = self.payload(&self.drag_keys(&d.origin));
                match place.anchor {
                    Anchor::Session(_) => {
                        let moved: Vec<String> = sessions.into_iter().map(|(id, _)| id).collect();
                        self.arrange(&to, place.order, &moved, cx);
                    }
                    Anchor::Folder(_) => {
                        self.arrange_folders(&to, place.order, &folders, cx);
                    }
                }
            }
            Some(DropTarget {
                to: Some(to),
                valid: true,
                place: None,
                ..
            }) => {
                let keys = self.drag_keys(&d.origin);
                self.move_keys(&keys, &to, cx);
            }
            // Issue #361: a drop on Local moves nothing, and says why rather than nothing.
            Some(DropTarget {
                hint: Some(hint), ..
            }) => self.banner = Some(hint.to_string()),
            _ => {}
        }
        cx.notify();
    }

    /// Issue #228: folder `to` takes `order` (session ids as shown); `moved` are the sessions the user moved, some
    /// perhaps from another folder. One write, one Undo.
    pub(super) fn arrange(
        &mut self,
        to: &[String],
        order: Vec<String>,
        moved: &[String],
        cx: &mut Context<Self>,
    ) -> bool {
        let store = self.store.as_ref();
        let what = match moved {
            [id] => store
                .and_then(|s| s.get(id))
                .map(|e| e.name.clone())
                .unwrap_or_default(),
            m => sessions_n(m.len()),
        };
        let from_elsewhere = moved.iter().any(|id| {
            store
                .and_then(|s| s.get(id))
                .is_some_and(|e| e.folder != to)
        });
        let done = if from_elsewhere {
            tr!("Moved {what} to {place}.", what = what, place = place(to))
        } else {
            self.arranged_note(&what, to)
        };
        if !self.tree_apply_or_say(
            Op::Arrange {
                folder: to.to_vec(),
                ids: order,
            },
            done,
            cx,
        ) {
            return false;
        }
        if !to.is_empty() {
            self.set_collapsed(to, false);
        }
        true
    }

    /// Whether sessions or folders directly in `path` keep a hand-made order (issues #228, #448).
    pub(super) fn arranged_by_hand(&self, path: &[String]) -> bool {
        self.saved_entries()
            .iter()
            .any(|e| e.folder == path && e.order.is_some())
            || self.tree.index.folders.iter().any(|f| {
                f.order.is_some() && f.path.len() == path.len() + 1 && f.path.starts_with(path)
            })
    }

    /// "Sort by name" (issue #228): the folder's sessions and folders go back to name order. One write, one Undo.
    pub(super) fn sort_by_name(&mut self, path: &[String], cx: &mut Context<Self>) {
        let index = &self.tree.index;
        let headed = index.folders.iter().any(|f| {
            f.heading.is_some() && f.path.len() == path.len() + 1 && f.path.starts_with(path)
        });
        let done = if headed {
            tr!(
                "Sorted {place} by name. Headings stay with their folders.",
                place = place(path)
            )
        } else {
            tr!("Sorted {place} by name.", place = place(path))
        };
        self.tree_apply_or_say(Op::SortByName(path.to_vec()), done, cx);
    }

    /// Alt+Up / Alt+Down on a saved session or a folder (issues #228, #448): one place up or down inside its folder.
    fn nudge_session(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let Some(Key::Folder(path)) = self.tree.cursor.clone() {
            if let Some(why) = self.arrangement_locked() {
                self.banner = Some(tr!("Can't move: {why}.", why = why));
                cx.notify();
                return;
            }
            if let Some((name, to)) = path.split_last()
                && let Some(order) = st::nudged(&self.tree.index.folder_names_in(to), name, delta)
            {
                self.tree.sel.clear();
                self.arrange_folders(to, order, std::slice::from_ref(&path), cx);
                self.scroll_to_cursor();
            }
            return;
        }
        let Some(Key::Session(id)) = self.tree.cursor.clone() else {
            return;
        };
        if !matches!(
            self.cursor_row().and_then(|i| self.tree.rows.get(i)),
            Some(Row::Session { .. })
        ) {
            return;
        }
        if let Some(why) = self.arrangement_locked() {
            self.banner = Some(tr!("Can't move: {why}.", why = why));
            cx.notify();
            return;
        }
        let entries = self.saved_entries();
        let Some(folder) = entries
            .iter()
            .find(|e| e.id == id)
            .map(|e| e.folder.clone())
        else {
            return;
        };
        let current: Vec<String> = self
            .tree
            .index
            .sessions_in(&folder)
            .iter()
            .filter_map(|i| entries.get(*i as usize).map(|e| e.id.clone()))
            .collect();
        if let Some(order) = st::nudged(&current, &id, delta) {
            self.tree.sel.clear();
            self.arrange(&folder, order, &[id], cx);
        }
    }

    /// Escape during a drag: nothing changes.
    pub(super) fn cancel_tree_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !cx.has_active_drag() {
            return false;
        }
        cx.stop_active_drag(window);
        self.tree.drag = None;
        self.tree.drag_payload = None;
        self.disarm_expand();
        self.tree.scroll_speed = 0.0;
        cx.notify();
        true
    }

    /// "Move to…": the keyboard and accessibility route for moves (R1 §2.6).
    pub(super) fn open_move_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Issue #342 (Fable R-1): a main-window picker.
        if self.asked_elsewhere(window) {
            self.in_main(cx, |ws, window, cx| ws.open_move_picker(window, cx));
            return;
        }
        if let Some(why) = self.arrangement_locked() {
            self.banner = Some(tr!("Can't move: {why}.", why = why));
            cx.notify();
            return;
        }
        let keys: Vec<Key> = self
            .selected_keys()
            .into_iter()
            .filter(|k| {
                matches!(
                    k,
                    Key::Session(_) | Key::Favorite(_) | Key::LocalSaved(_) | Key::Folder(_)
                )
            })
            .collect();
        if keys.is_empty() {
            return;
        }
        self.menu = None;
        let at = self
            .cursor_row()
            .map(|i| self.row_anchor(i, window))
            .unwrap_or_else(|| gpui::point(self.tree_menu_x(window), px(120.0)));
        let input = cx.new(|cx| {
            TextInput::new(tr!("Folder (type a new path to create it)"), "", cx)
                .bare()
                .max_len(256)
        });
        let sub = cx.subscribe(&input, |ws, _, _: &crate::text_input::InputEvent, cx| {
            ws.refresh_picker(cx);
            cx.notify();
        });
        window.focus(&input.focus_handle(cx), cx);
        self.tree.picker = Some(MovePicker {
            input,
            keys,
            items: Vec::new(),
            cursor: 0,
            scroll: UniformListScrollHandle::new(),
            at,
            _sub: sub,
        });
        self.refresh_picker(cx);
        cx.notify();
    }

    fn refresh_picker(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.tree.picker.as_ref() else {
            return;
        };
        let text = p.input.read(cx).text();
        let (_, moving) = self.payload_of(&p.keys);
        let w: Vec<String> = text
            .to_lowercase()
            .split_whitespace()
            .filter(|w| *w != "/")
            .map(str::to_string)
            .collect();
        let mut items = Vec::new();
        if w.is_empty() || "top level".contains(&text.trim().to_lowercase()) // l10n: not-ui search word (English always matches)
                || tr!(ctx = "move picker", "Top level")
                    .to_lowercase()
                    .contains(&text.trim().to_lowercase())
        {
            items.push(PickItem::Top);
        }
        let mut folders: Vec<&st::Folder> = self
            .tree
            .index
            .folders
            .iter()
            .filter(|f| !moving.iter().any(|m| f.path.starts_with(m)))
            .collect();
        folders.sort_by(|a, b| {
            let (x, y) = (a.path.join("\u{1}"), b.path.join("\u{1}"));
            st::natural_cmp(&x, &y)
        });
        for f in folders {
            let hay = f.path.join(" / ").to_lowercase();
            if w.iter().all(|w| hay.contains(w.as_str())) {
                items.push(PickItem::Folder(f.path.clone()));
            }
        }
        let typed: Vec<String> = text
            .split('/')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let exact = items
            .iter()
            .any(|i| matches!(i, PickItem::Folder(p) if *p == typed));
        if !typed.is_empty()
            && !exact
            && typed
                .iter()
                .all(|n| myxterm_sessions::validate_folder_name(n).is_ok())
            && items.iter().all(|i| !matches!(i, PickItem::Folder(_)))
        {
            items.push(PickItem::Create(typed));
        }
        if let Some(p) = self.tree.picker.as_mut() {
            p.cursor = p.cursor.min(items.len().saturating_sub(1));
            p.items = items;
        }
    }

    /// What "Change icon…" would change from the selection: folders when `folders`, else saved sessions
    /// (`~/.ssh/config` rows have no saved look). Empty when nothing applies.
    pub(super) fn icon_target(&self, folders: bool) -> IconTarget {
        let keys = self.selected_keys();
        if folders {
            IconTarget::Folders(
                keys.into_iter()
                    .filter_map(|k| match k {
                        Key::Folder(p) => Some(p),
                        _ => None,
                    })
                    .collect(),
            )
        } else {
            let mut ids: Vec<String> = Vec::new();
            for k in keys {
                if let Key::Session(id) | Key::Favorite(id) | Key::LocalSaved(id) = k
                    && self
                        .entry_by_id(&id)
                        .is_some_and(|e| e.origin == myxterm_sessions::Origin::Saved)
                    && !ids.contains(&id)
                {
                    ids.push(id);
                }
            }
            IconTarget::Sessions(ids)
        }
    }

    /// "Change icon…" on the selection (sessions, or folders when `folders`).
    pub(super) fn open_icon_picker(
        &mut self,
        folders: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Issue #342 (Fable R-1): a main-window picker.
        if self.asked_elsewhere(window) {
            self.in_main(cx, move |ws, window, cx| {
                ws.open_icon_picker(folders, window, cx)
            });
            return;
        }
        self.menu = None;
        if let Some(why) = self.tree_lock_reason() {
            self.banner = Some(tr!("Can't change the icon: {why}.", why = why));
            cx.notify();
            return;
        }
        let target = self.icon_target(folders);
        let store = self.store.as_ref();
        let (items, current) = match &target {
            IconTarget::Sessions(ids) => {
                let Some(first) = ids.first().and_then(|id| self.entry_by_id(id)) else {
                    return;
                };
                let icons: HashSet<Option<String>> = ids
                    .iter()
                    .filter_map(|id| self.entry_by_id(id))
                    .map(|e| match e.look.session_icon() {
                        Some(i) => Some(i.id().to_string()),
                        None => e.look.own_icon().map(|i| i.id()),
                    })
                    .collect();
                (
                    crate::session_icons::session_items(first.kind),
                    one_icon(icons),
                )
            }
            IconTarget::Folders(paths) => {
                if paths.is_empty() {
                    return;
                }
                let icons: HashSet<Option<String>> = paths
                    .iter()
                    .map(|p| match store.and_then(|s| s.folder_icon(p)) {
                        Some(i) => Some(i.id().to_string()),
                        None => store.and_then(|s| s.folder_own_icon(p)).map(|i| i.id()),
                    })
                    .collect();
                (crate::session_icons::folder_items(), one_icon(icons))
            }
        };
        let at = self
            .cursor_row()
            .map(|i| self.row_anchor(i, window))
            .unwrap_or_else(|| gpui::point(self.tree_menu_x(window), px(120.0)));
        let picker = crate::own_icons::picker(items, current, Self::icon_uses(cx), cx);
        let sub = self.hub_subscribe(
            &picker,
            cx,
            move |ws, _, ev: &crate::list_picker::PickerEvent, window, cx| {
                use crate::list_picker::PickerEvent;
                let Some(p) = ws.tree.icon_pick.as_ref() else {
                    return;
                };
                match ev {
                    PickerEvent::Remove(id) => {
                        return crate::own_icons::remove_from(
                            &p.picker,
                            id,
                            Self::icon_failed(cx),
                            cx,
                        );
                    }
                    PickerEvent::Picked(id) if id == crate::own_icons::ADD_ID => {
                        let target = p.target.clone();
                        ws.add_own_icon(target, cx);
                    }
                    PickerEvent::Picked(id) => {
                        let target = p.target.clone();
                        ws.apply_icon(target, id, cx);
                    }
                    PickerEvent::Dismissed => {}
                }
                ws.close_icon_picker(window, cx);
            },
        );
        window.focus(&picker.read(cx).focus_handle(cx), cx);
        self.tree.icon_pick = Some(IconPick {
            picker,
            target,
            at,
            _sub: sub,
        });
        cx.notify();
    }

    /// Says in the banner why an icon wasn't removed.
    pub(super) fn icon_failed(cx: &Context<Self>) -> crate::own_icons::Failed {
        let ws = cx.weak_entity();
        std::rc::Rc::new(move |why, cx| {
            let _ = ws.update(cx, |ws, cx| {
                ws.banner = Some(why);
                cx.notify();
            });
        })
    }

    /// Counts the saved sessions and the folders with an own icon, when it is asked. An open form that has it is one
    /// session, too, before it is saved.
    pub(super) fn icon_uses(cx: &Context<Self>) -> crate::own_icons::Uses {
        let ws = cx.weak_entity();
        std::rc::Rc::new(move |icon, cx| {
            let Some(ws) = ws.upgrade() else {
                return (0, 0);
            };
            let ws = ws.read(cx);
            let has = |look: &myxterm_sessions::look::Look| look.own_icon() == Some(icon);
            let form = ws.editor.as_ref().and_then(|e| e.read(cx).has_icon(icon));
            let sessions = ws.saved_entries().iter().filter(|e| has(&e.look));
            let (count, saved) = sessions.fold((0, false), |(n, saved), e| {
                (n + 1, saved || form == Some(&e.id))
            });
            let folders = (ws.store.iter()).flat_map(|s| s.folder_looks());
            (
                count + usize::from(form.is_some() && !saved),
                folders.filter(|(_, look)| has(look)).count(),
            )
        })
    }

    /// "Add your own…": the system's file dialog, then the picture becomes the icon of `target`.
    fn add_own_icon(&mut self, target: IconTarget, cx: &mut Context<Self>) {
        let chosen = crate::own_icons::choose(cx);
        cx.spawn(async move |ws, cx| {
            let Some(added) = chosen.await else { return };
            let _ = ws.update(cx, |ws, cx| {
                match added {
                    Ok(icon) => ws.apply_icon(target, &icon.id(), cx),
                    Err(why) => ws.banner = Some(why),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Applies a picked icon id (`""` = the default glyph) to `target`: one write, one undo.
    pub(super) fn apply_icon(&mut self, target: IconTarget, id: &str, cx: &mut Context<Self>) {
        let icon = (!id.is_empty()).then(|| id.to_string());
        let (op, done) = match target {
            IconTarget::Sessions(ids) => {
                let n = ids.len();
                (
                    Op::SetIcon { ids, icon },
                    trn!(
                        n = n,
                        one = "Changed the icon of {n} session",
                        other = "Changed the icon of {n} sessions"
                    ),
                )
            }
            IconTarget::Folders(paths) => {
                let n = paths.len();
                let mut ops: Vec<Op> = paths
                    .into_iter()
                    .map(|path| Op::SetFolderIcon {
                        path,
                        icon: icon.clone(),
                    })
                    .collect();
                let op = if ops.len() == 1 {
                    ops.remove(0)
                } else {
                    Op::Batch(ops)
                };
                (
                    op,
                    trn!(
                        n = n,
                        one = "Changed the icon of {n} folder",
                        other = "Changed the icon of {n} folders"
                    ),
                )
            }
        };
        self.tree_apply_or_say(op, done, cx);
        cx.notify();
    }

    /// Closes "Change icon…" and gives the keyboard back to the tree, on the row it was opened from.
    pub(super) fn close_icon_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = self.tree.icon_pick.take() {
            // Not after a click into a terminal, which closed it.
            if p.picker.read(cx).has_focus(window, cx) || self.keyboard_is_free(window, cx) {
                window.focus(&self.tree.focus, cx);
            }
            cx.notify();
        }
    }

    /// The "Change icon…" popover, anchored at the row it acts on.
    pub(super) fn icon_picker_box(&self) -> Option<impl IntoElement + use<>> {
        let p = self.tree.icon_pick.as_ref()?;
        Some(
            gpui::deferred(
                gpui::anchored()
                    .position(p.at)
                    .snap_to_window_with_margin(px(8.0))
                    .child(div().pt(px(4.0)).child(p.picker.clone())),
            )
            .with_priority(2),
        )
    }

    fn close_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tree.picker = None;
        window.focus(&self.tree.focus, cx);
        cx.notify();
    }

    fn pick(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.tree.picker.as_ref() else {
            return;
        };
        let Some(item) = p.items.get(i).cloned() else {
            return;
        };
        let keys = p.keys.clone();
        self.close_picker(window, cx);
        match item {
            PickItem::Top => {
                self.move_keys(&keys, &[], cx);
            }
            PickItem::Folder(to) => {
                self.move_keys(&keys, &to, cx);
            }
            PickItem::Create(to) => {
                // Create the missing levels and move, in one undoable write.
                let (ids, folders) = self.payload_of(&keys);
                let index = &self.tree.index;
                let mut ops: Vec<Op> = (1..=to.len())
                    .map(|n| to[..n].to_vec())
                    .filter(|p| index.folder(p).is_none())
                    .map(Op::CreateFolder)
                    .collect();
                ops.extend(folders.iter().map(|f| Op::MoveFolder {
                    path: f.clone(),
                    parent: to.clone(),
                }));
                if !ids.is_empty() {
                    ops.push(Op::Move {
                        ids,
                        folder: to.clone(),
                    });
                }
                let done = tr!("Moved to the new folder {place}.", place = place(&to));
                self.tree_apply_or_say(Op::Batch(ops), done, cx);
            }
        }
        cx.notify();
    }

    fn picker_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.tree.picker.as_mut() else {
            return;
        };
        let n = p.items.len();
        match ev.keystroke.key.as_str() {
            "down" => p.cursor = (p.cursor + 1).min(n.saturating_sub(1)),
            "up" => p.cursor = p.cursor.saturating_sub(1),
            "enter" => {
                let i = p.cursor;
                self.pick(i, window, cx);
                cx.stop_propagation();
                return;
            }
            "escape" => {
                self.close_picker(window, cx);
                cx.stop_propagation();
                return;
            }
            _ => return,
        }
        p.scroll.scroll_to_item(p.cursor, ScrollStrategy::Nearest);
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn move_picker_box(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let p = self.tree.picker.as_ref()?;
        let n = p.items.len();
        let what = {
            let (ids, folders) = self.payload_of(&p.keys);
            what_n(folders.len(), ids.len())
        };
        let list_h = (n.clamp(1, 10) as f32) * ROW_H;
        Some(
            gpui::deferred(
                gpui::anchored().position(p.at).snap_to_window().child(
                    div()
                        .id("move-picker")
                        .occlude()
                        .w(px(320.0))
                        .p_1()
                        .bg(c(color::RAISED))
                        .border_1()
                        .border_color(c(color::BORDER))
                        .rounded(px(size::R_LG))
                        .shadow(theme::elevation(2))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .on_key_down(cx.listener(Self::picker_key))
                        .on_mouse_down_out(
                            cx.listener(|ws, _, window, cx| ws.close_picker(window, cx)),
                        )
                        .child(
                            div()
                                .px_2()
                                .pt_1()
                                .text_size(px(size::CAPTION))
                                .text_color(c(color::TEXT_TERTIARY))
                                .child(tr!("Move {what} to…", what = what)),
                        )
                        .child(
                            div()
                                .h(px(ROW_H))
                                .mx_1()
                                .px_2()
                                .flex()
                                .items_center()
                                .gap_2()
                                .rounded(px(size::R_SM))
                                .bg(c(color::APP))
                                .border_1()
                                .border_color(c(color::ACCENT))
                                .child(icon("search", 14.0, color::TEXT_TERTIARY))
                                .child(div().flex_1().min_w_0().child(p.input.clone())),
                        )
                        .child(
                            div().h(px(list_h)).child(crate::page_scroll::tracked_rows(
                                "move-picker-rows-bar",
                                div().size_full(),
                                &p.scroll,
                                gpui::uniform_list(
                                    "move-picker-rows",
                                    n,
                                    cx.processor(|ws, range: std::ops::Range<usize>, _, cx| {
                                        range.map(|i| ws.picker_row(i, cx)).collect::<Vec<_>>()
                                    }),
                                )
                                .track_scroll(&p.scroll)
                                .size_full(),
                            )),
                        )
                        .child(
                            div()
                                .px_2()
                                .pb_1()
                                .text_size(px(size::CAPTION))
                                .text_color(c(color::TEXT_TERTIARY))
                                .child(tr!("↑↓ choose · ↩ move · esc cancel")),
                        ),
                ),
            )
            .with_priority(2),
        )
    }

    fn picker_row(&self, i: usize, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(p) = self.tree.picker.as_ref() else {
            return div().into_any_element();
        };
        let Some(item) = p.items.get(i) else {
            return div().h(px(ROW_H)).into_any_element();
        };
        let on = p.cursor == i;
        let (icon_name, label, count) = match item {
            PickItem::Top => (
                "home",
                tr!(ctx = "move picker", "Top level").to_string(),
                None,
            ),
            PickItem::Folder(path) => (
                "folder",
                path.join(" / "),
                self.tree.index.folder(path).map(|f| f.total),
            ),
            PickItem::Create(path) => (
                "folder-plus",
                tr!(
                    "Create folder \u{201c}{path}\u{201d} here",
                    path = path.join(" / ")
                ),
                None,
            ),
        };
        div()
            .id(("pick-row", i))
            .h(px(ROW_H))
            .mx_1()
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .rounded(px(size::R_SM))
            .cursor_pointer()
            .when(on, |d| d.bg(c(color::SELECTED)))
            .when(!on, |d| d.hover(|s| s.bg(c(color::HOVER))))
            .on_click(cx.listener(move |ws, _, window, cx| ws.pick(i, window, cx)))
            .child(icon(icon_name, 14.0, color::TEXT_TERTIARY))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(c(color::TEXT))
                    .child(label),
            )
            .when_some(count, |d, n| {
                d.child(
                    div()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(n.to_string()),
                )
            })
            .into_any_element()
    }

    /// "Lock arrangement" (R1 §2.3): no drag, cut/paste, rename or delete in the tree.
    pub(super) fn toggle_tree_lock(&mut self, cx: &mut Context<Self>) {
        self.tree.locked = !self.tree.locked;
        self.tree.cut.clear();
        self.save_settings();
        self.info = Some(if self.tree.locked {
            tr!("Session tree locked: no dragging, renaming or deleting.").to_owned()
        } else {
            tr!("Session tree unlocked.").to_owned()
        });
        cx.notify();
    }
}

/// The drag chip; a multi-selection's label is computed here, once, when the drag starts.
fn chip(v: &DraggedNodes, ws: &gpui::WeakEntity<Workspace>, cx: &mut App) -> Entity<NodesChip> {
    let label = if v.label.is_empty() {
        ws.upgrade()
            .map(|w| w.read(cx).chip_label(&v.origin))
            .unwrap_or_default()
    } else {
        v.label.clone()
    };
    let ws = ws.clone();
    cx.new(|_| NodesChip { label, ws })
}

#[cfg(test)]
mod tests {
    /// The keyboard goes round the sheet's buttons and never leaves it; Shift+Tab and ← go back (§3a step 8: three
    /// buttons when sessions can move here).
    #[test]
    fn a_confirmation_ring_has_two_or_three_stops() {
        use super::{Stop, next_stop};
        assert_eq!(next_stop(Stop::Cancel, false, false), Stop::Confirm);
        assert_eq!(next_stop(Stop::Confirm, false, false), Stop::Cancel);
        assert_eq!(next_stop(Stop::Cancel, false, true), Stop::Confirm);
        assert_eq!(next_stop(Stop::Cancel, true, false), Stop::Alt);
        assert_eq!(next_stop(Stop::Alt, true, false), Stop::Confirm);
        assert_eq!(next_stop(Stop::Confirm, true, false), Stop::Cancel);
        assert_eq!(next_stop(Stop::Cancel, true, true), Stop::Confirm);
        assert_eq!(next_stop(Stop::Confirm, true, true), Stop::Alt);
    }

    /// RC1 S12.02: F2 on a session goes through the tree's undo history (one `Op::RenameSession`), so ⌘Z right after
    /// it restores the old name instead of "Can't undo: the saved sessions changed since". Fails while the rename
    /// wrote with `Store::update`. The store side: myxterm-sessions `renaming_a_session_is_one_undoable_operation`.
    #[test]
    fn renaming_a_session_in_the_tree_is_undoable() {
        let src = include_str!("sidebar_tree.rs");
        let start = src
            .find("EditTarget::RenameSession(id) => {\n                let Some(old)")
            .expect("the session rename arm");
        let arm = &src[start..start + src[start..].find("\n            }\n").unwrap()];
        assert!(arm.contains("self.tree_apply(Op::RenameSession { id, name }, done, cx)"));
        assert!(
            !arm.contains(".update("),
            "a rename outside the undo history"
        );
    }

    /// BUG-078: a double-click on a session row opens it and stops the event there, so the session list's
    /// `track_focus` (which runs after the row's handler in the same mouse-down) can't take the keyboard back from the
    /// tab that just opened. Single clicks, folder rows and Enter are unchanged.
    #[test]
    fn opening_a_session_row_by_double_click_keeps_focus_on_the_opened_tab() {
        let src = include_str!("sidebar_tree.rs");
        let list = src
            .split("fn tree_list(")
            .nth(1)
            .and_then(|b| b.split("\n    pub(super) fn ").next())
            .expect("fn tree_list");
        assert!(
            list.contains(".track_focus(&self.tree.focus)"),
            "the rule below exists because the list tracks focus"
        );
        // Built from parts so this test's own text never matches.
        let open = &[
            "ws.double_click_selected(",
            "ev.modifiers.shift, window, cx);",
        ]
        .concat();
        assert_eq!(
            src.matches(open.as_str()).count(),
            1,
            "one double-click open path in the tree"
        );
        let after = src.split(open.as_str()).nth(1).expect("the open call");
        let block = &after[..after
            .find("\n                    }")
            .expect("end of the if")];
        assert!(
            block.contains("window.prevent_default();"),
            "the list would take focus back from the opened tab"
        );
        // The handler still puts focus on the tree first (single click, or an open that made no tab yet).
        let before = src.split(open.as_str()).next().expect("the handler");
        let handler = &before[before.rfind(".on_mouse_down(").expect("the row's handler")..];
        assert!(handler.contains("window.focus(&ws.tree.focus, cx);"));
        // Enter goes to the same opener; key handling never moves focus back afterwards.
        let key = src
            .split("fn tree_key(")
            .nth(1)
            .and_then(|b| b.split("\n    fn ").next())
            .expect("fn tree_key");
        assert!(key.contains("Some(_) => self.open_selected(m.shift, window, cx),"));
    }
}

/// BUG-078 on GPUI's test platform: the mechanism, with the tree's shape (a focus-tracking list, a row whose
/// double-click opens a tab and focuses its pane). Fails if GPUI stops letting a child keep focus with
/// `prevent_default`, or if a parent stops taking focus on mouse-down (then the rule above is moot).
#[cfg(test)]
mod focus_tests {
    use gpui::{
        Context, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, Modifiers,
        MouseButton, MouseDownEvent, MouseUpEvent, ParentElement, Render, Styled, TestAppContext,
        VisualTestContext, Window, div, point, px,
    };

    struct Tree {
        list: FocusHandle,
        pane: FocusHandle,
        /// What the fix does: the row's open path stops the list's focus-on-mouse-down.
        guard: bool,
        filter: String,
        shell: String,
    }

    impl Render for Tree {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .flex()
                .child(
                    div()
                        .id("list")
                        .w(px(200.0))
                        .h_full()
                        .track_focus(&self.list)
                        // "A printable key returns to the filter and types there."
                        .on_key_down(cx.listener(|t, ev: &KeyDownEvent, _, _| {
                            t.filter.push_str(&ev.keystroke.key);
                        }))
                        .child(div().id("row").w_full().h(px(24.0)).on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|t, ev: &MouseDownEvent, window, cx| {
                                window.focus(&t.list, cx);
                                if ev.click_count >= 2 {
                                    // open_selected → activate(): the new tab's pane gets the keyboard.
                                    window.focus(&t.pane, cx);
                                    if t.guard {
                                        window.prevent_default();
                                    }
                                }
                            }),
                        )),
                )
                .child(
                    div()
                        .id("pane")
                        .flex_1()
                        .h_full()
                        .track_focus(&self.pane)
                        .on_key_down(cx.listener(|t, ev: &KeyDownEvent, _, _| {
                            t.shell.push_str(&ev.keystroke.key);
                        })),
                )
        }
    }

    fn double_click(cx: &mut VisualTestContext) {
        let at = point(px(20.0), px(10.0));
        for n in 1..=2 {
            cx.simulate_event(MouseDownEvent {
                button: MouseButton::Left,
                position: at,
                modifiers: Modifiers::default(),
                click_count: n,
                first_mouse: false,
            });
            cx.simulate_event(MouseUpEvent {
                button: MouseButton::Left,
                position: at,
                modifiers: Modifiers::default(),
                click_count: n,
            });
        }
        cx.run_until_parked();
    }

    fn typed_after_double_click(cx: &mut TestAppContext, guard: bool) -> (String, String, bool) {
        let (view, cx) = cx.add_window_view(|_, cx| Tree {
            list: cx.focus_handle(),
            pane: cx.focus_handle(),
            guard,
            filter: String::new(),
            shell: String::new(),
        });
        cx.run_until_parked();
        double_click(cx);
        cx.simulate_keystrokes("l s");
        let pane_focused = cx.update(|window, cx| view.read(cx).pane.is_focused(window));
        view.read_with(cx, |t, _| (t.filter.clone(), t.shell.clone(), pane_focused))
    }

    #[gpui::test]
    fn the_list_takes_focus_back_unless_the_open_path_stops_it(cx: &mut TestAppContext) {
        // Before the fix: the keys typed after the double-click went to the tree's filter.
        assert_eq!(
            typed_after_double_click(cx, false),
            ("ls".to_string(), String::new(), false)
        );
    }

    #[gpui::test]
    fn after_a_double_click_open_typing_goes_to_the_opened_pane(cx: &mut TestAppContext) {
        assert_eq!(
            typed_after_double_click(cx, true),
            (String::new(), "ls".to_string(), true)
        );
    }
}

/// Issue #448: folders arranged by hand and headings above them in the real sidebar, in a throw-away profile.
#[cfg(test)]
mod folder_order_ui_tests {
    use super::super::hosts_ui_tests::{in_profile, open};
    use super::*;
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};

    fn top(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
        ws.update(cx, |ws, _| {
            ws.refresh_tree();
            ws.tree.index.folder_names_in(&[])
        })
    }

    fn folder_row(ws: &Entity<Workspace>, name: &str, cx: &mut VisualTestContext) -> usize {
        ws.update(cx, |ws, _| {
            ws.refresh_tree();
            ws.row_of(&Key::Folder(vec![name.to_string()])).expect(name)
        })
    }

    #[test]
    fn the_ssh_hosts_are_hidden_from_the_view_menu() {
        in_profile("workspace::sidebar_tree::folder_order_ui_tests::hide_ssh_child");
    }

    /// The command, which the View menu has with a check, does what Settings > Hosts does. A host that is hidden isn't
    /// selected any more; a session that is still there stays selected.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_ssh_hosts_are_hidden_from_the_view_menu"]
    fn hide_ssh_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 1);
        ws.update(cx, |ws, cx| {
            ws.imported = (0..3)
                .map(|i| Entry {
                    id: format!("ssh:h{i}"),
                    name: format!("h{i}"),
                    host: "192.0.2.1".into(),
                    ..Entry::default()
                })
                .collect();
            ws.tree.imported_gen += 1;
            cx.notify();
        });
        cx.run_until_parked();
        let saved = ws.read_with(cx, |ws, _| ws.saved_entries()[0].id.clone());
        // Of several that are selected only the hidden ones leave.
        let folder = Key::Folder(vec!["Imported 0".into()]);
        ws.update(cx, |ws, _| {
            let keys = [
                Key::Session(saved.clone()),
                folder.clone(),
                Key::SshConfig("ssh:h0".into()),
            ];
            ws.tree.sel = keys.into_iter().collect();
        });
        cx.dispatch_action(crate::ToggleSshConfigHosts);
        cx.run_until_parked();
        let left = ws.update(cx, |ws, _| std::mem::take(&mut ws.tree.sel));
        assert_eq!(left, [Key::Session(saved.clone()), folder].into());
        cx.dispatch_action(crate::ToggleSshConfigHosts);
        cx.run_until_parked();
        for (id, stays) in [("ssh:h1", false), (saved.as_str(), true)] {
            let key = ws.update(cx, |ws, _| {
                ws.refresh_tree();
                let key = if stays {
                    Key::Session(id.into())
                } else {
                    Key::SshConfig(id.into())
                };
                ws.set_cursor(Some(key));
                assert!(ws.cursor_visible());
                ws.selected.clone()
            });
            assert_eq!(key.as_deref(), Some(id));
            for shown in [false, true] {
                cx.dispatch_action(crate::ToggleSshConfigHosts);
                cx.run_until_parked();
                let (rows, checked, selected) = ws.update(cx, |ws, cx| {
                    ws.refresh_tree();
                    let rows = ws.tree.rows.iter();
                    let rows = rows.filter(|r| matches!(r, Row::SshConfig { .. }));
                    let checked = ws.command_checked(MAIN_STRIP, "a-ssh-config", cx);
                    (rows.count(), checked, ws.selected.clone())
                });
                assert_eq!((rows, checked), (if shown { 3 } else { 0 }, shown));
                assert_eq!(selected.is_some(), stays, "{id}");
                assert_eq!(crate::app_settings::load().0.show_ssh_config, shown);
            }
        }
        // Folded before, the group comes back folded.
        cx.dispatch_action(crate::FoldSshConfig);
        // A host chosen in the command box while its group is folded isn't selected any more, either.
        ws.update(cx, |ws, _| {
            ws.selected = Some("ssh:h1".into());
            assert!(!ws.cursor_visible());
        });
        for shown in [0, 1] {
            cx.dispatch_action(crate::ToggleSshConfigHosts);
            cx.run_until_parked();
            let (headers, hosts) = ws.update(cx, |ws, _| {
                ws.refresh_tree();
                let n = |f: fn(&Row) -> bool| ws.tree.rows.iter().filter(|r| f(r)).count();
                (
                    n(|r| matches!(r, Row::Group(Group::SshConfig, 3))),
                    n(|r| matches!(r, Row::SshConfig { .. })),
                )
            });
            assert_eq!((headers, hosts), (shown, 0));
            assert!(ws.read_with(cx, |ws, _| ws.selected.is_none()));
        }
    }

    #[test]
    fn groups_fold_and_stay_folded() {
        in_profile("workspace::sidebar_tree::folder_order_ui_tests::groups_fold_child");
    }

    /// A click on the header of ~/.ssh/config folds its hosts away, and the next start has it folded. What is
    /// folded away isn't selected any more.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by groups_fold_and_stay_folded"]
    fn groups_fold_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 1);
        ws.update(cx, |ws, cx| {
            ws.imported = (0..3)
                .map(|i| Entry {
                    id: format!("ssh:h{i}"),
                    name: format!("h{i}"),
                    host: "192.0.2.1".into(),
                    ..Entry::default()
                })
                .collect();
            ws.tree.imported_gen += 1;
            cx.notify();
        });
        cx.run_until_parked();
        // Header shown, hosts shown.
        let state = |cx: &mut VisualTestContext| {
            ws.update(cx, |ws, _| {
                ws.refresh_tree();
                let n = |f: fn(&Row) -> bool| ws.tree.rows.iter().filter(|r| f(r)).count();
                (
                    n(|r| matches!(r, Row::Group(Group::SshConfig, 3))),
                    n(|r| matches!(r, Row::SshConfig { .. })),
                )
            })
        };
        let saved = || crate::app_settings::load().0;
        let click = |cx: &mut VisualTestContext| {
            let b = cx.debug_bounds("group-row-ssh-config").expect("the header");
            cx.simulate_click(b.center(), Modifiers::none());
            cx.run_until_parked();
        };
        assert_eq!(state(cx), (1, 3));
        click(cx);
        assert_eq!(state(cx), (1, 0), "folded");
        assert_eq!(saved().folded_groups, ["ssh-config"]);
        ws.update(cx, |ws, cx| ws.set_filter("h1".into(), cx));
        cx.run_until_parked();
        let hits = ws.update(cx, |ws, _| {
            ws.refresh_tree();
            let hosts = ws
                .tree
                .rows
                .iter()
                .filter(|r| matches!(r, Row::SshConfig { .. }));
            hosts.count()
        });
        assert_eq!(hits, 1, "found all the same");
        ws.update(cx, |ws, cx| ws.set_filter(String::new(), cx));
        cx.run_until_parked();
        click(cx);
        assert_eq!(state(cx), (1, 3), "unfolded");
        cx.dispatch_action(crate::FoldSshConfig);
        cx.run_until_parked();
        assert_eq!(state(cx), (1, 0), "by command");
        let next = cx.update(|_, cx| TreeState::new(&saved(), cx));
        assert_eq!(next.folded, ["ssh-config"], "at the next start");

        // Each command folds its own group, and only one that is shown.
        cx.dispatch_action(crate::FoldFavorites);
        cx.run_until_parked();
        assert_eq!(saved().folded_groups, ["ssh-config"], "no favorites yet");
        let id = ws.update(cx, |ws, cx| {
            let id = ws.saved_entries()[0].id.clone();
            ws.toggle_favorite(&id, cx);
            ws.refresh_tree();
            ws.set_cursor(Some(Key::Favorite(id.clone())));
            assert!(ws.cursor_visible());
            id
        });
        cx.dispatch_action(crate::FoldFavorites);
        cx.run_until_parked();
        assert_eq!(saved().folded_groups, ["ssh-config", "favorites"]);
        let selected = |cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| (ws.selected.clone(), ws.tree.cursor.clone()))
        };
        assert_eq!(
            selected(cx),
            (None, None),
            "a favorite that was folded away"
        );
        ws.update(cx, |ws, _| ws.set_cursor(Some(Key::Session(id.clone()))));
        cx.dispatch_action(crate::FoldLocal);
        cx.run_until_parked();
        // The Mac App Store edition has no local terminals, so no such group.
        let local: &[&str] = if crate::edition::STORE {
            &[]
        } else {
            &["local"]
        };
        assert_eq!(
            saved().folded_groups,
            [&["ssh-config", "favorites"], local].concat()
        );
        assert_eq!(selected(cx).0, Some(id), "one that is still shown");
    }

    /// Drags folder `from` onto folder `onto`, to `part` of its height.
    fn drag(ws: &Entity<Workspace>, from: &str, onto: &str, part: f32, cx: &mut VisualTestContext) {
        let at = |name: &str, cx: &mut VisualTestContext| {
            let i = folder_row(ws, name, cx);
            let s: &'static str = Box::leak(format!("folder-row-{i}").into_boxed_str());
            cx.debug_bounds(s).expect(s)
        };
        let (start, b) = (at(from, cx).center(), at(onto, cx));
        let end = gpui::point(b.center().x, b.top() + b.size.height * part);
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        let near = start + gpui::point(px(0.0), px(4.0));
        cx.simulate_mouse_move(near, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
    }

    #[test]
    fn compact_rows_are_hit_where_they_are_drawn() {
        in_profile("workspace::sidebar_tree::folder_order_ui_tests::compact_child");
    }

    /// APP-117: rows of 24 px. A folder is dropped on the row under the pointer, a page is what fits, and a menu from the
    /// keyboard opens at its row.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by compact_rows_are_hit_where_they_are_drawn"]
    fn compact_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 250);
        ws.update(cx, |ws, cx| {
            ws.session_list = SessionList::Compact;
            for i in 0..3 {
                ws.set_collapsed(&[format!("Imported {i}")], true);
            }
            cx.notify();
        });
        cx.run_until_parked();
        drag(&ws, "Imported 2", "Imported 0", 0.1, cx);
        assert_eq!(top(&ws, cx), ["Imported 2", "Imported 0", "Imported 1"]);
        drag(&ws, "Imported 2", "Imported 1", 0.9, cx);
        assert_eq!(top(&ws, cx), ["Imported 0", "Imported 1", "Imported 2"]);

        ws.update_in(cx, |ws, window, cx| {
            for i in 0..3 {
                ws.set_collapsed(&[format!("Imported {i}")], false);
            }
            ws.refresh_tree();
            // Below the last heading of a group, which the cursor steps over.
            let folder = Key::Folder(vec!["Imported 0".into()]);
            ws.set_cursor(Some(folder));
            window.focus(&ws.tree.focus, cx);
            cx.notify();
        });
        cx.run_until_parked();
        let row = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| ws.cursor_row()).expect("a row")
        };
        let height = ws.read_with(cx, |ws, _| {
            f32::from(ws.tree.scroll.0.borrow().base_handle.bounds().size.height)
        });
        let from = row(&ws, cx);
        cx.simulate_keystrokes("pagedown");
        cx.run_until_parked();
        let page = row(&ws, cx) - from;
        assert_eq!(page, (height / 24.0) as usize - 1, "{height}");
        // In the middle: at the end of the list the menu stays inside it.
        cx.simulate_keystrokes("up up up up up up up up up up");
        cx.dispatch_action(crate::SessionActions);
        cx.run_until_parked();
        let at = ws.read_with(cx, |ws, _| ws.menu.as_ref().expect("a menu").at);
        let i = row(&ws, cx);
        let drawn: &'static str = format!("session-row-{i}").leak();
        let drawn = cx.debug_bounds(drawn).expect("drawn");
        assert!((at.y - drawn.bottom()).abs() <= px(1.0), "{at:?} {drawn:?}");
    }

    #[test]
    fn folders_are_arranged_by_hand() {
        in_profile("workspace::sidebar_tree::folder_order_ui_tests::folders_arranged_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by folders_are_arranged_by_hand"]
    fn folders_arranged_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 250);
        ws.update(cx, |ws, cx| {
            for i in 0..3 {
                ws.set_collapsed(&[format!("Imported {i}")], true);
            }
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(top(&ws, cx), ["Imported 0", "Imported 1", "Imported 2"]);
        assert!(cx.debug_bounds("saved-sort").is_none());

        // Above, below, and by keyboard.
        drag(&ws, "Imported 2", "Imported 0", 0.1, cx);
        assert_eq!(top(&ws, cx), ["Imported 2", "Imported 0", "Imported 1"]);
        drag(&ws, "Imported 2", "Imported 0", 0.9, cx);
        assert_eq!(top(&ws, cx), ["Imported 0", "Imported 2", "Imported 1"]);
        ws.update_in(cx, |ws, window, cx| {
            ws.set_cursor(Some(Key::Folder(vec!["Imported 1".into()])));
            window.focus(&ws.tree.focus, cx);
        });
        cx.simulate_keystrokes("alt-up alt-up");
        cx.run_until_parked();
        assert_eq!(top(&ws, cx), ["Imported 1", "Imported 0", "Imported 2"]);

        // A heading, typed in place; Escape leaves none behind.
        cx.simulate_keystrokes("alt-down");
        ws.update_in(cx, |ws, window, cx| {
            ws.start_heading(&["Imported 0".to_string()], window, cx)
        });
        cx.run_until_parked();
        let i = folder_row(&ws, "Imported 0", cx);
        assert_eq!(ws.read_with(cx, |ws, _| ws.edit_row()), Some(i - 1));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(
            folder_row(&ws, "Imported 0", cx),
            i - 1,
            "no empty heading row"
        );
        ws.update_in(cx, |ws, window, cx| {
            ws.start_heading(&["Imported 0".to_string()], window, cx)
        });
        cx.simulate_keystrokes("l a b enter");
        cx.run_until_parked();
        let data = myxterm_sessions::data_dir().expect("data dir");
        let store = Store::load(data.join("sessions.toml")).expect("reload");
        let looks = store.folder_looks();
        assert_eq!(looks[0].1.heading(), Some("lab"));
        assert_eq!(looks[0].1.order(), Some(0));

        // After an open folder: the lower edge of its last row. An open folder is dropped at the end of the level in
        // the empty space below the list; its line is under the last row.
        ws.update(cx, |ws, cx| {
            ws.set_filter(String::new(), cx);
            for (i, shut) in [(0, true), (1, true), (2, true)] {
                ws.set_collapsed(&[format!("Imported {i}")], shut);
            }
            ws.store
                .as_mut()
                .expect("store")
                .apply(Op::CreateFolder(vec!["Imported 0".into(), "in".into()]))
                .expect("create");
            cx.notify();
        });
        cx.run_until_parked();
        let target = |ws: &Workspace, row: Option<usize>, dragged: &[&str], at: (f32, f32)| {
            let path: Vec<String> = dragged.iter().map(|s| s.to_string()).collect();
            let payload = (Key::Folder(path.clone()), Vec::new(), vec![path]);
            ws.drop_target(row, &payload, at)
        };
        ws.update(cx, |ws, _| {
            // Shown: Imported 0, Imported 1, Imported 2, all closed; "Imported 1" goes to the end.
            ws.refresh_tree();
            let t = target(ws, None, &["Imported 0"], (40.0, 0.0));
            let p = t.place.expect("a place");
            assert_eq!(p.order, ["Imported 1", "Imported 2", "Imported 0"]);
            assert_eq!(p.below.map(|b| b.1), Some(0));
            // One from elsewhere moves to the top level without giving it a hand-made order.
            let t = target(ws, None, &["Imported 0", "in"], (40.0, 0.0));
            assert!(t.valid && t.place.is_none() && t.to == Some(vec![]));
            // Open "Imported 0": below its last row it goes after the folder.
            ws.set_collapsed(&["Imported 0".to_string()], false);
            ws.refresh_tree();
            let first = ws
                .row_of(&Key::Folder(vec!["Imported 0".into()]))
                .expect("row");
            let next = ws
                .row_of(&Key::Folder(vec!["Imported 1".into()]))
                .expect("row");
            assert!(next > first + 2);
            let last = Some(next - 1);
            let t = target(ws, last, &["Imported 2"], (10.0, 0.9));
            let p = t.place.expect("a place");
            assert_eq!(p.order, ["Imported 0", "Imported 2", "Imported 1"]);
            assert_eq!(p.below, Some((next - 1, 0)));
            // Its middle: into the folder, as ever. Sessions don't drop on a heading.
            let t = target(ws, last, &["Imported 2"], (10.0, 0.5));
            assert!(t.place.is_none() && t.to == Some(vec!["Imported 0".to_string()]));
            let s = &ws.saved_entries()[0];
            let one = vec![(s.id.clone(), s.folder.clone())];
            let payload = (Key::Session(s.id.clone()), one, Vec::new());
            assert!(!ws.drop_target(Some(first - 1), &payload, (10.0, 0.5)).valid);
            ws.set_collapsed(&["Imported 0".to_string()], true);
        });
        cx.run_until_parked();

        // The middle of a folder is still "into it".
        drag(&ws, "Imported 1", "Imported 2", 0.5, cx);
        assert_eq!(top(&ws, cx), ["Imported 0", "Imported 2"]);

        // The button beside "Saved" sorts by name; the heading stays.
        let b = cx.debug_bounds("saved-sort").expect("the button").center();
        cx.simulate_click(b, Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("saved-sort").is_none());
        ws.update(cx, |ws, _| {
            ws.refresh_tree();
            let f = ws
                .tree
                .index
                .folder(&["Imported 0".to_string()])
                .expect("folder");
            assert_eq!((f.order, f.heading.as_deref()), (None, Some("lab")));
        });
    }
}

/// Issue #228: saved sessions arranged by hand in the real sidebar, in a throw-away profile.
#[cfg(test)]
mod manual_order_ui_tests {
    use super::super::hosts_ui_tests::{in_profile, open};
    use super::*;
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};

    /// The session names of folder "Imported 0" as the sidebar shows them.
    fn shown(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
        ws.update(cx, |ws, _| {
            ws.refresh_tree();
            let f = vec!["Imported 0".to_string()];
            ws.tree
                .index
                .sessions_in(&f)
                .iter()
                .map(|i| ws.saved_entries()[*i as usize].name.clone())
                .collect()
        })
    }

    fn row_of(ws: &Entity<Workspace>, name: &str, cx: &mut VisualTestContext) -> usize {
        ws.update(cx, |ws, _| {
            ws.refresh_tree();
            (0..ws.tree.rows.len())
                .find(|i| {
                    matches!(ws.tree.rows[*i], Row::Session { entry, .. }
                        if ws.saved_entries()[entry as usize].name == name)
                })
                .expect(name)
        })
    }

    fn bounds(
        ws: &Entity<Workspace>,
        name: &str,
        cx: &mut VisualTestContext,
    ) -> gpui::Bounds<gpui::Pixels> {
        let i = row_of(ws, name, cx);
        let selector: &'static str = Box::leak(format!("session-row-{i}").into_boxed_str());
        cx.debug_bounds(selector).expect(selector)
    }

    /// A real drag: press on `from`, move, release over `onto` (its upper or lower part).
    fn drag(
        ws: &Entity<Workspace>,
        from: &str,
        onto: &str,
        lower: bool,
        cx: &mut VisualTestContext,
    ) {
        let a = bounds(ws, from, cx);
        let b = bounds(ws, onto, cx);
        let start = a.center();
        let end = gpui::point(
            b.center().x,
            if lower {
                b.bottom() - px(3.0)
            } else {
                b.top() + px(3.0)
            },
        );
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(
            start + gpui::point(px(0.0), px(4.0)),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
    }

    fn on_disk() -> Vec<(String, Option<u32>)> {
        let data = myxterm_sessions::data_dir().expect("data dir");
        let store = Store::load(data.join("sessions.toml")).expect("reload");
        let mut v: Vec<(String, Option<u32>)> = store
            .entries()
            .iter()
            .map(|e| (e.name.clone(), e.order))
            .collect();
        v.sort();
        v
    }

    #[test]
    fn sessions_are_arranged_by_drag_and_keys() {
        in_profile("workspace::sidebar_tree::manual_order_ui_tests::arranged_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by sessions_are_arranged_by_drag_and_keys"]
    fn arranged_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 3);
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            shown(&ws, cx),
            names(&["imported-000", "imported-001", "imported-002"]),
            "by name"
        );

        drag(&ws, "imported-002", "imported-000", false, cx);
        assert_eq!(
            shown(&ws, cx),
            names(&["imported-002", "imported-000", "imported-001"]),
            "dropped above"
        );
        assert_eq!(
            on_disk(),
            [
                ("imported-000".into(), Some(1)),
                ("imported-001".into(), Some(2)),
                ("imported-002".into(), Some(0))
            ],
            "kept in sessions.toml"
        );

        drag(&ws, "imported-002", "imported-001", true, cx);
        assert_eq!(
            shown(&ws, cx),
            names(&["imported-000", "imported-001", "imported-002"]),
            "dropped below"
        );

        // Alt+Up on the last one, with the tree focused.
        ws.update_in(cx, |ws, window, cx| {
            ws.set_cursor(Some(Key::Session(
                ws.saved_entries()
                    .iter()
                    .find(|e| e.name == "imported-002")
                    .unwrap()
                    .id
                    .clone(),
            )));
            window.focus(&ws.tree.focus, cx);
        });
        cx.simulate_keystrokes("alt-up");
        assert_eq!(
            shown(&ws, cx),
            names(&["imported-000", "imported-002", "imported-001"]),
            "Alt+Up"
        );
        cx.simulate_keystrokes("alt-up alt-up");
        assert_eq!(
            shown(&ws, cx),
            names(&["imported-002", "imported-000", "imported-001"]),
            "stops at the top"
        );

        // Back to name order from the folder menu.
        let f = vec!["Imported 0".to_string()];
        assert!(ws.read_with(cx, |ws, _| ws.arranged_by_hand(&f)));
        ws.update_in(cx, |ws, window, cx| {
            ws.folder_menu_key(&f, "b", window, cx);
        });
        assert_eq!(
            shown(&ws, cx),
            names(&["imported-000", "imported-001", "imported-002"]),
            "Sort by name"
        );
        assert!(
            on_disk().iter().all(|(_, o)| o.is_none()),
            "{:?}",
            on_disk()
        );
    }
}

/// Issue #361: saved local shells under Local in the real sidebar, in a throw-away profile.
#[cfg(test)]
mod local_group_ui_tests {
    use super::super::hosts_ui_tests::{in_profile, profile};
    use super::*;
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};

    fn open_with_a_local_shell(
        cx: &mut TestAppContext,
    ) -> (Entity<Workspace>, String, &mut VisualTestContext) {
        profile(2);
        let data = myxterm_sessions::data_dir().expect("data dir");
        let mut store = Store::load(data.join("sessions.toml")).expect("store");
        store
            .add(Entry {
                name: "cmd".into(),
                kind: Kind::Local,
                folder: vec!["Shells".into()],
                ..Entry::default()
            })
            .expect("add");
        let id = store
            .entries()
            .iter()
            .find(|e| e.name == "cmd")
            .expect("cmd")
            .id
            .clone();
        let (ws, cx) = cx.add_window_view(Workspace::new);
        cx.simulate_resize(gpui::size(px(1024.0), px(700.0)));
        cx.run_until_parked();
        (ws, id, cx)
    }

    fn row(ws: &Entity<Workspace>, key: &Key, cx: &mut VisualTestContext) -> usize {
        ws.update(cx, |ws, _| {
            ws.refresh_tree();
            ws.row_of(key).unwrap_or_else(|| panic!("no row {key:?}"))
        })
    }

    fn folder_on_disk(name: &str) -> Vec<String> {
        let data = myxterm_sessions::data_dir().expect("data dir");
        let store = Store::load(data.join("sessions.toml")).expect("reload");
        let e = store.entries().iter().find(|e| e.name == name).cloned();
        e.expect(name).folder
    }

    #[test]
    #[cfg_attr(
        feature = "mac-app-store",
        ignore = "works from the default shell's row, which this edition doesn't have"
    )]
    fn saved_local_shells_work_from_the_local_group() {
        in_profile("workspace::sidebar_tree::local_group_ui_tests::local_group_child");
    }

    #[test]
    #[cfg(feature = "mac-app-store")]
    fn the_store_edition_lists_saved_shells_without_a_default_one() {
        in_profile("workspace::sidebar_tree::local_group_ui_tests::store_edition_child");
    }

    #[gpui::test]
    #[cfg(feature = "mac-app-store")]
    #[ignore = "runs in a throw-away profile, started by the_store_edition_lists_saved_shells_without_a_default_one"]
    fn store_edition_child(cx: &mut TestAppContext) {
        let (ws, id, cx) = open_with_a_local_shell(cx);
        let copy = row(&ws, &Key::LocalSaved(id.clone()), cx);
        assert!(row(&ws, &Key::Session(id), cx) > copy, "and in its folder");
        ws.update(cx, |ws, _| {
            for filter in ["", "local terminal"] {
                ws.filter = filter.into();
                ws.refresh_tree();
                assert_eq!(ws.row_of(&Key::Local), None, "filter {filter:?}");
            }
        });
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by saved_local_shells_work_from_the_local_group"]
    fn local_group_child(cx: &mut TestAppContext) {
        let (ws, id, cx) = open_with_a_local_shell(cx);
        let local_copy = Key::LocalSaved(id.clone());
        let in_folder = Key::Session(id.clone());
        // Listed right under the default shell, and still in its folder.
        let (l, c, f) = (
            row(&ws, &Key::Local, cx),
            row(&ws, &local_copy, cx),
            row(&ws, &in_folder, cx),
        );
        assert_eq!(c, l + 1, "under the default shell");
        assert!(f > c, "and in Shells under Saved");

        // Keyboard: Down from the default shell lands on it; it selects the session like its folder row.
        ws.update_in(cx, |ws, window, cx| {
            ws.set_cursor(Some(Key::Local));
            window.focus(&ws.tree.focus, cx);
        });
        cx.simulate_keystrokes("down");
        ws.read_with(cx, |ws, _| {
            assert_eq!(ws.tree.cursor.as_ref(), Some(&local_copy));
            assert_eq!(
                ws.selected.as_deref(),
                Some(id.as_str()),
                "what Enter opens"
            );
            assert_eq!(
                ws.payload_of(std::slice::from_ref(&local_copy)),
                (vec![id.clone()], Vec::new()),
                "what Delete deletes"
            );
        });

        // F2 renames it in the Local row it was started on.
        cx.simulate_keystrokes("f2");
        ws.update(cx, |ws, _| {
            assert_eq!(ws.edit_row(), Some(c), "the field is in the Local row");
        });
        cx.simulate_keystrokes("w s l enter");
        cx.run_until_parked();
        assert_eq!(
            ws.read_with(cx, |ws, _| ws.entry_by_id(&id).map(|e| e.name.clone())),
            Some("wsl".to_string())
        );

        // Dragging it from its folder onto Local moves nothing and says why, on the chip and after the drop.
        let from = row(&ws, &in_folder, cx);
        let onto = row(&ws, &Key::Local, cx);
        let at = |i: usize, cx: &mut VisualTestContext| {
            let s: &'static str = Box::leak(format!("session-row-{i}").into_boxed_str());
            cx.debug_bounds(s).expect(s).center()
        };
        let (start, end) = (at(from, cx), at(onto, cx));
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(
            start + gpui::point(px(0.0), px(4.0)),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
        ws.read_with(cx, |ws, _| {
            let t = ws.tree.drag.as_ref().expect("a drag target");
            assert!(!t.valid);
            assert_eq!(t.line().as_deref(), Some(st::LOCAL_DROP_HINT));
        });
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            ws.read_with(cx, |ws, _| ws.banner.clone()).as_deref(),
            Some(st::LOCAL_DROP_HINT)
        );
        assert_eq!(folder_on_disk("wsl"), ["Shells"], "nothing moved");

        // A click into the terminal beside the list ends the field as well, and keeps the name.
        let term = ws.update_in(cx, |ws, window, cx| {
            let spec = myxterm_terminal::StreamSpec {
                connecting: None,
                connect: Box::new(|| {
                    loop {
                        std::thread::park();
                    }
                }),
            };
            let target = crate::connect::parse("ops@127.0.0.1").expect("target");
            let view = TerminalView::open_stream(spec, Identity::Ssh(target), cx).expect("view");
            let pane = Pane {
                view: view.clone(),
                session: None,
                files: None,
                conn: None,
                link: None,
                dock: Some(false),
                auto_dock: false,
                member: Member::IDLE,
                guard: Guard::None,
                prod_cluster: false,
            };
            ws.push_tab(MAIN_STRIP, Tab::Terminal(TermTab::single(pane, cx)));
            let i = ws.tabs.len() - 1;
            ws.activate(i, window, cx);
            ws.set_cursor(Some(local_copy.clone()));
            window.focus(&ws.tree.focus, cx);
            view
        });
        cx.update(|w, _| w.activate_window());
        cx.run_until_parked();
        cx.simulate_keystrokes("f2");
        cx.simulate_input("clicked");
        // As on Windows, where the field isn't told that it lost the keyboard (BUG-263).
        ws.update(cx, |ws, _| {
            ws.tree.edit.as_mut().expect("the field")._blur = gpui::Subscription::new(|| {});
        });
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.tree.edit.is_some()));
        cx.simulate_click(gpui::point(px(700.0), px(450.0)), Modifiers::none());
        cx.run_until_parked();
        cx.update(|w, cx| {
            assert!(
                term.focus_handle(cx).is_focused(w),
                "the terminal has the keyboard"
            )
        });
        assert_eq!(
            ws.read_with(cx, |ws, _| ws.entry_by_id(&id).map(|e| e.name.clone())),
            Some("clicked".to_string())
        );
        assert!(ws.read_with(cx, |ws, _| ws.tree.edit.is_none()));
    }
}

/// Issue #343: "Change icon…" in the real sidebar, in a throw-away profile.
#[cfg(test)]
mod icon_ui_tests {
    use super::super::hosts_ui_tests::{in_profile, open};
    use super::*;
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use myxterm_sessions::icon::{FolderIcon, SessionIcon};

    fn on_disk() -> Store {
        let data = myxterm_sessions::data_dir().expect("data dir");
        Store::load(data.join("sessions.toml")).expect("reload")
    }

    fn id_of(ws: &Entity<Workspace>, name: &str, cx: &mut VisualTestContext) -> String {
        ws.read_with(cx, |ws, _| {
            ws.saved_entries()
                .iter()
                .find(|e| e.name == name)
                .expect(name)
                .id
                .clone()
        })
    }

    fn tree_focused(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
        let f = ws.read_with(cx, |ws, _| ws.tree.focus.clone());
        cx.update(|window, _| f.is_focused(window))
    }

    #[test]
    fn an_own_picture_is_added_and_used() {
        in_profile("workspace::sidebar_tree::icon_ui_tests::own_picture_child");
    }

    /// Opens the list on `id`, picks "Add your own…" and answers the file dialog with `file`.
    fn add_own(
        ws: &Entity<Workspace>,
        id: &str,
        file: Option<std::path::PathBuf>,
        cx: &mut VisualTestContext,
    ) {
        ws.update_in(cx, |ws, window, cx| {
            ws.tree.sel.clear();
            ws.set_cursor(Some(Key::Session(id.to_string())));
            assert!(ws.session_menu_key(id, "i", window, cx));
        });
        cx.run_until_parked();
        cx.simulate_input("own");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.tree.icon_pick.is_none()));
        assert!(cx.did_prompt_for_paths());
        cx.simulate_path_prompt_response(|_| file.map(|f| vec![f]));
        cx.run_until_parked();
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by an_own_picture_is_added_and_used"]
    fn own_picture_child(cx: &mut TestAppContext) {
        use crate::own_icons::tests::file;
        use crate::session_icons::{Glyph, row_glyph};
        let (ws, cx) = open(cx, 3);
        cx.update(|_, cx| crate::text_input::bind_keys(cx));
        let (a, b) = (
            id_of(&ws, "imported-000", cx),
            id_of(&ws, "imported-001", cx),
        );
        let glyph = |id: &str| row_glyph(on_disk().get(id).expect("entry")).0;
        let before = glyph(&a);

        // Nothing chosen, or no picture: nothing changes, and the second says why.
        add_own(&ws, &a, None, cx);
        assert!(ws.read_with(cx, |ws, _| ws.banner.is_none()));
        let text = file("x.png", 8, 8, [1, 2, 3, 255]);
        std::fs::write(&text, "text").expect("write");
        add_own(&ws, &a, Some(text), cx);
        assert!(ws.read_with(cx, |ws, _| ws.banner.is_some()));
        assert_eq!(glyph(&a), before);

        // A picture: one change, one undo.
        let undo = ws.read_with(cx, |ws, _| ws.tree.undo.len());
        add_own(
            &ws,
            &a,
            Some(file("Proxmox.png", 90, 90, [200, 30, 40, 255])),
            cx,
        );
        let Glyph::Own(own) = glyph(&a) else {
            panic!(
                "{:?} {:?}",
                glyph(&a),
                ws.read_with(cx, |ws, _| ws.banner.clone())
            )
        };
        assert_eq!(ws.read_with(cx, |ws, _| ws.tree.undo.len()), undo + 1);
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();

        // At the next start it is read in the background: the first frames have the usual icon.
        crate::own_icons::tests::forget();
        assert_eq!(glyph(&a), before);
        cx.update(|_, cx| crate::own_icons::load(cx).detach());
        assert_eq!(glyph(&a), before, "not at once");
        cx.run_until_parked();
        assert_eq!(glyph(&a), Glyph::Own(own));

        // It is in the list, for another session and for a folder, also if the folder is read only now.
        crate::own_icons::tests::forget();
        ws.update_in(cx, |ws, window, cx| {
            assert!(ws.session_menu_key(&b, "i", window, cx));
        });
        cx.run_until_parked();
        cx.simulate_input("proxm");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(glyph(&b), Glyph::Own(own));
        let f = vec!["Imported 0".to_string()];
        ws.update_in(cx, |ws, window, cx| {
            assert!(ws.folder_menu_key(&f, "i", window, cx));
        });
        cx.run_until_parked();
        cx.simulate_input("proxm");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(on_disk().folder_own_icon(&f), Some(own));
        let shown = ws.update(cx, |ws, _| {
            ws.refresh_tree();
            ws.tree.index.folder(&f).and_then(|n| n.own_icon)
        });
        assert_eq!(shown, Some(own));
    }

    #[test]
    fn an_own_picture_is_removed_after_a_question() {
        in_profile("workspace::sidebar_tree::icon_ui_tests::remove_picture_child");
    }

    /// By the button and with Delete. The question says who has the icon, and nothing but a new Enter or a click on
    /// "Remove" answers it.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by an_own_picture_is_removed_after_a_question"]
    fn remove_picture_child(cx: &mut TestAppContext) {
        use crate::own_icons::{known, tests::file};
        use crate::session_icons::{Glyph, row_glyph};
        let (ws, cx) = open(cx, 3);
        cx.update(|_, cx| crate::text_input::bind_keys(cx));
        let (a, b) = (
            id_of(&ws, "imported-000", cx),
            id_of(&ws, "imported-001", cx),
        );
        let glyph = |id: &str| row_glyph(on_disk().get(id).expect("entry")).0;
        let usual = glyph(&a);
        let mut own = Vec::new();
        for (name, red) in [("aa", 200), ("bb", 100), ("cc", 10)] {
            let picture = file(&format!("{name}.png"), 40, 40, [red, 30, 40, 255]);
            add_own(&ws, &a, Some(picture), cx);
            let Glyph::Own(icon) = glyph(&a) else {
                panic!("{name} was added")
            };
            own.push(icon);
        }
        let [aa, bb, cc] = own[..] else {
            panic!("three")
        };
        // "aa" has two sessions and a folder, "bb" and "cc" nobody.
        let folder = vec!["Imported 0".to_string()];
        ws.update(cx, |ws, cx| {
            ws.apply_icon(
                IconTarget::Sessions(vec![a.clone(), b.clone()]),
                &aa.id(),
                cx,
            );
            ws.apply_icon(IconTarget::Folders(vec![folder.clone()]), &aa.id(), cx);
        });
        let list = |cx: &mut VisualTestContext| {
            ws.update_in(cx, |ws, window, cx| {
                ws.tree.sel.clear();
                ws.set_cursor(Some(Key::Session(a.clone())));
                assert!(ws.session_menu_key(&a, "i", window, cx));
            });
            cx.run_until_parked();
        };
        let picker = |cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| {
                ws.tree.icon_pick.as_ref().map(|p| p.picker.clone())
            })
        };
        let asked = |cx: &mut VisualTestContext| {
            let p = picker(cx).expect("the list stays open");
            p.read_with(cx, |p, _| p.asked().map(str::to_string))
        };
        let at = |what: String, cx: &mut VisualTestContext| {
            let b = cx.debug_bounds(Box::leak(what.into_boxed_str()));
            b.map(|b| b.center())
        };
        let button = |icon: myxterm_sessions::icon::OwnIcon| format!("pick-remove-{}", icon.id());
        let press = |at: gpui::Point<gpui::Pixels>, count: usize, cx: &mut VisualTestContext| {
            let button = MouseButton::Left;
            cx.simulate_event(gpui::MouseDownEvent {
                position: at,
                button,
                click_count: count,
                ..Default::default()
            });
            cx.simulate_event(gpui::MouseUpEvent {
                position: at,
                button,
                click_count: count,
                ..Default::default()
            });
            cx.run_until_parked();
        };

        // Delete on the highlighted row, the icon in use, asks. Held down it answers nothing, and Esc goes back.
        list(cx);
        cx.simulate_keystrokes("delete");
        cx.run_until_parked();
        let text = asked(cx).expect("asked");
        assert!(text.contains("\u{201c}aa\u{201d}"), "{text}");
        assert!(text.contains("2 sessions, 1 folder"), "{text}");
        for _ in 0..3 {
            cx.simulate_keystrokes("delete");
        }
        cx.run_until_parked();
        assert!(asked(cx).is_some() && known(aa), "held");
        assert!(at(button(aa), cx).is_none(), "the question is in its place");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(asked(cx).is_none() && known(aa));
        // So do Enter, which presses "Cancel" until another key goes to "Remove", and a search; in a text Delete is for the text.
        for keys in [
            "delete enter",
            "delete right left enter",
            "delete tab shift-tab enter",
            "delete x",
        ] {
            cx.simulate_keystrokes(keys);
            cx.run_until_parked();
            assert!(asked(cx).is_none() && known(aa), "{keys}");
        }
        cx.simulate_keystrokes("home delete end delete");
        cx.run_until_parked();
        assert!(asked(cx).is_some(), "the empty field again");
        cx.simulate_keystrokes("escape escape");
        cx.run_until_parked();
        assert!(picker(cx).is_none(), "the second Esc closes the list");

        // The button on a row: its double click removes nothing and picks nothing, "Cancel" goes back.
        list(cx);
        let x = at(button(cc), cx).expect("a button on each own icon");
        press(x, 1, cx);
        press(x, 2, cx);
        let text = asked(cx).expect("asked");
        assert!(text.contains("\u{201c}cc\u{201d}"), "{text}");
        assert!(text.contains("No session or folder has it."), "{text}");
        assert!(known(cc));
        let no = at("pick-remove-no".into(), cx).expect("Cancel");
        press(no, 1, cx);
        assert!(asked(cx).is_none() && known(cc));
        // A double click on "Remove" removes this one, and is no click on the row that is there then.
        press(at(button(cc), cx).expect("again"), 1, cx);
        let yes = at("pick-remove-yes".into(), cx).expect("Remove");
        press(yes, 1, cx);
        press(yes, 2, cx);
        assert!(!known(cc) && known(aa) && known(bb));
        assert!(asked(cx).is_none() && at(button(cc), cx).is_none());
        assert_eq!(glyph(&a), Glyph::Own(aa), "nothing was picked");

        // The keyboard is still in the list: Delete, then Enter. Sessions and folder keep the number and show the usual icon.
        // The highlight is in the place of the last one: "bb", with "aa" above it.
        cx.simulate_keystrokes("up");
        cx.run_until_parked();
        cx.simulate_keystrokes("delete right");
        cx.simulate_event(gpui::KeyDownEvent {
            keystroke: gpui::Keystroke::parse("enter").expect("key"),
            is_held: true,
            prefer_character_input: false,
        });
        cx.run_until_parked();
        assert!(asked(cx).is_some() && known(aa), "a held Enter");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(!known(aa) && known(bb));
        assert!(picker(cx).is_some(), "the list stays open");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!((glyph(&a), glyph(&b)), (usual, usual));
        let disk = on_disk();
        assert_eq!(disk.get(&a).expect("entry").look.own_icon(), Some(aa));
        assert_eq!(disk.folder_own_icon(&folder), Some(aa));
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        // The same picture again: they have it back.
        let picture = file("again.png", 40, 40, [200, 30, 40, 255]);
        add_own(&ws, &b, Some(picture), cx);
        assert_eq!(glyph(&a), Glyph::Own(aa));

        // An open form counts with what is chosen in it, once, also if its session is saved with that icon.
        let uses = |icon, cx: &mut VisualTestContext| {
            let uses = ws.update(cx, |_, cx| Workspace::icon_uses(cx));
            cx.update(|_, cx| uses(icon, cx))
        };
        assert_eq!((uses(aa, cx), uses(bb, cx)), ((2, 1), (0, 0)));
        for (chosen, now) in [(aa, [2, 0]), (bb, [2, 1])] {
            ws.update_in(cx, |ws, window, cx| {
                let entry = ws.entry_by_id(&a).cloned();
                ws.edit(entry, Vec::new(), window, cx);
                let form = ws.editor.clone().expect("open");
                form.update(cx, |f, _| f.choose_icon_for_test(chosen));
            });
            assert_eq!([uses(aa, cx).0, uses(bb, cx).0], now);
        }
        ws.update_in(cx, |ws, window, cx| {
            ws.edit(None, Vec::new(), window, cx);
            let form = ws.editor.clone().expect("open");
            form.update(cx, |f, _| f.choose_icon_for_test(aa));
        });
        assert_eq!(uses(aa, cx), (3, 1), "a new session");
        ws.update(cx, |ws, _| ws.editor = None);

        // A copy that can't be deleted, and the list was closed before that was known: the banner says why.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir = myxterm_sessions::data_dir().expect("folder").join("icons");
            let mode = |m| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(m));
            mode(0o500).expect("locked");
            // Nothing is locked for root.
            if std::fs::write(dir.join("probe"), "").is_err() {
                for closed in [false, true] {
                    list(cx);
                    ws.update(cx, |ws, cx| {
                        ws.banner = None;
                        let list = ws.tree.icon_pick.as_ref().expect("open").picker.clone();
                        let failed = Workspace::icon_failed(cx);
                        crate::own_icons::remove_from(&list, &bb.id(), failed, cx);
                        if closed {
                            ws.tree.icon_pick = None;
                        }
                    });
                    cx.run_until_parked();
                    let banner = ws.read_with(cx, |ws, _| ws.banner.clone());
                    assert_eq!(banner.is_some_and(|b| b.contains("Can't remove")), closed);
                    assert!(known(bb));
                    ws.update(cx, |ws, _| ws.tree.icon_pick = None);
                }
            }
            mode(0o700).expect("open again");
        }
    }

    #[test]
    fn icons_are_changed_from_the_tree_menu() {
        in_profile("workspace::sidebar_tree::icon_ui_tests::tree_icons_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by icons_are_changed_from_the_tree_menu"]
    fn tree_icons_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 3);
        let (a, b) = (
            id_of(&ws, "imported-000", cx),
            id_of(&ws, "imported-001", cx),
        );

        // Two sessions selected; the menu's I opens the list, the keyboard picks: one change, one undo.
        ws.update_in(cx, |ws, window, cx| {
            ws.refresh_tree();
            ws.set_cursor(Some(Key::Session(a.clone())));
            ws.tree.sel = [Key::Session(a.clone()), Key::Session(b.clone())]
                .into_iter()
                .collect();
            window.focus(&ws.tree.focus, cx);
            assert!(ws.session_menu_key(&a, "i", window, cx));
        });
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.tree.icon_pick.is_some()));
        assert!(!tree_focused(&ws, cx), "the list has the keyboard");
        let undo_before = ws.read_with(cx, |ws, _| ws.tree.undo.len());
        cx.simulate_input("db");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.tree.icon_pick.is_none()));
        assert!(tree_focused(&ws, cx), "the keyboard is back on the tree");
        let disk = on_disk();
        let icon = |s: &Store, id: &str| s.get(id).and_then(|e| e.look.session_icon());
        assert_eq!(icon(&disk, &a), Some(SessionIcon::Database));
        assert_eq!(icon(&disk, &b), Some(SessionIcon::Database));
        let c = id_of(&ws, "imported-002", cx);
        assert_eq!(icon(&disk, &c), None, "only the selection");
        assert_eq!(
            ws.read_with(cx, |ws, _| ws.tree.undo.len()),
            undo_before + 1
        );
        ws.update(cx, |ws, cx| ws.tree_undo(None, cx));
        let disk = on_disk();
        assert_eq!(icon(&disk, &a), None);
        assert_eq!(icon(&disk, &b), None);

        // Esc closes the list without a change.
        ws.update_in(cx, |ws, window, cx| {
            ws.tree.sel.clear();
            ws.set_cursor(Some(Key::Session(a.clone())));
            assert!(ws.session_menu_key(&a, "i", window, cx));
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.tree.icon_pick.is_none()));
        assert!(tree_focused(&ws, cx));
        assert_eq!(icon(&on_disk(), &a), None);

        // A folder: its own (filled) set, shown on the folder's row.
        let f = vec!["Imported 0".to_string()];
        ws.update_in(cx, |ws, window, cx| {
            assert!(ws.folder_menu_key(&f, "i", window, cx));
        });
        cx.run_until_parked();
        cx.simulate_input("rack");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(on_disk().folder_icon(&f), Some(FolderIcon::Rack));
        let shown = ws.update(cx, |ws, _| {
            ws.refresh_tree();
            ws.tree.index.folder(&f).and_then(|n| n.icon)
        });
        assert_eq!(shown, Some(FolderIcon::Rack));

        // A locked tree refuses with the reason, and opens nothing.
        ws.update_in(cx, |ws, window, cx| {
            ws.tree.locked = true;
            ws.banner = None;
            assert!(ws.session_menu_key(&a, "i", window, cx));
            assert!(ws.tree.icon_pick.is_none());
            assert!(ws.banner.is_some());
        });
    }
}
