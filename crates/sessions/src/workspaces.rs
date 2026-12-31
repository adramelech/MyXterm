//! Saved workspaces (WS-001) and the last session (`workspaces.toml`, `last-session.toml`, next to `sessions.toml`).
//!
//! A workspace is a list of tabs: per tab its panes, split layout, focused pane and the user's own tab title; per pane
//! only a **reference**: a saved-session id (with the session's name and environment when saved, so a deleted session
//! can be explained, never its address), a plain local shell with its folder, or an unsaved SSH destination
//! (`user@host[:port]`, untrusted on load: the app validates it like a typed quick-connect). Nothing else is ever
//! written here: no passwords, keys, scrollback, typed commands, environment variables or typed text. A local pane may
//! carry the random name of its own history file (discussion #473); the commands are in that file, not here.
//!
//! Migration rules (WORKSPACES_R1 M10):
//! - Every field added to the format bumps [`WORKSPACES_VERSION`]. A file with a higher version is shown read-only and
//!   never written, so an older build can't drop fields it doesn't know. Within one version unknown keys are refused
//!   (the file is reported damaged and left untouched), never silently dropped on the next save.
//! - A file over a cap ([`MAX_WORKSPACES`], [`MAX_TABS`], [`MAX_PANES`]) opens read-only; it is never truncated.
//! - Session ids that no longer exist are kept: only an explicit save by the user rewrites a workspace.
//! - Writes are atomic: temp file, fsync, rename; the previous file is kept as `.bak` (`myxterm_paths::store`, 0600).
//! - Two MyXterm windows (two processes) never silently overwrite each other's workspaces: a save merges by id with
//!   what the other wrote meanwhile, and refuses a clash (the same workspace changed in both) with a message.
//!
//! The last session lives in its own file so a quit never rewrites the curated workspaces (R1 M10).

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The newest workspaces format this build writes. 2 added [`SavedPane::history`]; a file without one is still written
/// as 1, so 0.1.5 and older keep working with it, and open one with it read-only. 3 added [`SavedTab::pinned`],
/// [`SavedTab::group`] and [`SavedWorkspace::groups`] (APP-126), 4 [`SavedTab::window`] and [`SavedWorkspace::windows`]
/// (issue #342); each is written only where one of its fields is used.
pub const WORKSPACES_VERSION: u32 = 4;
/// At most this many saved workspaces (and as many templates).
pub const MAX_WORKSPACES: usize = 200;
/// At most this many tabs in one workspace.
pub const MAX_TABS: usize = 100;
/// At most this many panes in one tab (the app's split limit).
pub const MAX_PANES: usize = 16;
/// At most this many windows beside the main one in one workspace.
pub const MAX_WINDOWS: usize = 32;
/// Longest workspace name and tab title, in characters.
pub const MAX_NAME: usize = 64;
/// Longest name of a tab group, in characters (as the app's own limit).
pub const MAX_GROUP_NAME: usize = 40;
/// Longest saved folder path, in bytes.
const MAX_PATH: usize = 4096;
/// Longest unsaved SSH destination, in bytes.
const MAX_ADDRESS: usize = 300;

/// How a tab's panes are arranged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SplitLayout {
    #[default]
    Columns,
    Rows,
    Grid,
}

/// What a pane is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaneKind {
    /// A saved (or `~/.ssh/config`) session, by id.
    #[default]
    Session,
    /// A plain local shell (the default shell, not a saved local session).
    Local,
    /// An unsaved SSH destination typed into the Connect box.
    Ssh,
}

/// One pane of a saved tab.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedPane {
    #[serde(default)]
    pub kind: PaneKind,
    /// `Session`: the saved session's id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// `Session`: the session's name when the workspace was saved (shown if the session was deleted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// `Session`: the session's environment when saved. The gate uses the current entry *or* this, whichever is PROD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    /// `Local`: the folder the shell last reported (only when it was on this machine); not in templates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// `Ssh`: `user@host[:port]`. Untrusted on load: validated like typed input before it is used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// A local shell's own history file ([`is_history_id`]); not in templates, not in copies of a workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<String>,
}

/// Whether `s` is the name of a pane's history file: exactly 32 lower-case hex digits.
pub fn is_history_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The format `all` needs.
fn version_for<'a>(all: impl IntoIterator<Item = &'a SavedWorkspace>) -> u32 {
    let mut version = 1;
    for w in all {
        if !w.windows.is_empty() {
            return 4;
        }
        let marked = |t: &SavedTab| t.pinned || t.group.is_some();
        if !w.groups.is_empty() || w.tabs.iter().any(marked) {
            version = 3;
        }
        if (w.tabs.iter().flat_map(|t| &t.panes)).any(|p| p.history.is_some()) {
            version = version.max(2);
        }
    }
    version
}

impl SavedPane {
    /// A pane of saved session `id`.
    pub fn session(id: &str, name: &str, environment: Option<&str>) -> SavedPane {
        SavedPane {
            kind: PaneKind::Session,
            session: Some(id.to_string()),
            name: Some(name.to_string()),
            environment: environment.map(str::to_string),
            ..SavedPane::default()
        }
    }

    /// A plain local shell starting in `cwd` (home when `None`).
    pub fn local(cwd: Option<&str>) -> SavedPane {
        SavedPane {
            kind: PaneKind::Local,
            cwd: cwd.map(str::to_string),
            ..SavedPane::default()
        }
    }

    /// An unsaved SSH destination.
    pub fn ssh(address: &str) -> SavedPane {
        SavedPane {
            kind: PaneKind::Ssh,
            address: Some(address.to_string()),
            ..SavedPane::default()
        }
    }
}

/// One saved tab.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedTab {
    /// The user's own title (Rename tab…); `None` = the automatic title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub layout: SplitLayout,
    /// The pane that had the keyboard.
    #[serde(default)]
    pub focused: usize,
    /// A pinned tab (APP-126).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// The tab's group: a place in [`SavedWorkspace::groups`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<usize>,
    /// The window it was in: a place in [`SavedWorkspace::windows`]; `None` = the main one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<usize>,
    #[serde(default, rename = "pane")]
    pub panes: Vec<SavedPane>,
}

/// How a window was shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WindowMode {
    #[default]
    Normal,
    Maximized,
    Fullscreen,
}

/// Where a window was, in whole logical pixels. Checked against the displays that are there before it is used.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedPlace {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    #[serde(default)]
    pub mode: WindowMode,
    /// The display's stable id, if it had one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
}

/// A window beside the main one (issue #342).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedWindow {
    /// The tab it showed (index into `tabs`).
    #[serde(default)]
    pub active: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<SavedPlace>,
}

/// A named group of tabs (APP-126).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedGroup {
    #[serde(default)]
    pub name: String,
    /// The colour's id; one this build doesn't know shows as the first colour and is kept as written.
    #[serde(default)]
    pub colour: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub folded: bool,
}

/// A named workspace (or a template, or the last session).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedWorkspace {
    /// Stable id; the name is display only (R1 S6).
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// When it was last saved, seconds since the Unix epoch (0 = unknown).
    #[serde(default)]
    pub saved: u64,
    /// The tab that was active (index into `tabs`).
    #[serde(default)]
    pub active: usize,
    #[serde(default, rename = "tab")]
    pub tabs: Vec<SavedTab>,
    /// The groups its tabs name by their place here.
    #[serde(default, rename = "group", skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<SavedGroup>,
    /// The windows beside the main one, which its tabs name by their place here.
    #[serde(default, rename = "window", skip_serializing_if = "Vec::is_empty")]
    pub windows: Vec<SavedWindow>,
}

impl SavedWorkspace {
    /// Keeps the tabs `keep` wants; the active tabs and the windows stay right.
    pub fn retain_tabs(&mut self, mut keep: impl FnMut(&SavedTab) -> bool) {
        let kept: Vec<bool> = self.tabs.iter().map(&mut keep).collect();
        // The place of the first kept tab from `i` on, else of the last kept one.
        let moved = |i: usize, among: &dyn Fn(usize) -> bool| {
            let ok = |j: &usize| kept[*j] && among(*j);
            let j = (i.min(kept.len())..kept.len())
                .find(ok)
                .or_else(|| (0..kept.len()).rev().find(ok))?;
            Some(kept[..j].iter().filter(|k| **k).count())
        };
        let of: Vec<Option<usize>> = self.tabs.iter().map(|t| t.window).collect();
        self.active = moved(self.active, &|j| of[j].is_none()).unwrap_or(0);
        let mut place = Vec::new();
        let mut left = Vec::new();
        for (n, w) in std::mem::take(&mut self.windows).into_iter().enumerate() {
            let active = moved(w.active, &|j| of[j] == Some(n));
            place.push(active.map(|_| left.len()));
            left.extend(active.map(|active| SavedWindow { active, ..w }));
        }
        self.windows = left;
        let mut i = 0;
        self.tabs.retain(|_| {
            i += 1;
            kept[i - 1]
        });
        for t in &mut self.tabs {
            t.window = t.window.and_then(|n| place.get(n).copied().flatten());
        }
    }

    /// Number of panes in all tabs.
    pub fn pane_count(&self) -> usize {
        self.tabs.iter().map(|t| t.panes.len()).sum()
    }

    /// Ids of every saved session referenced, in tab order, each once.
    pub fn session_ids(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for p in self.tabs.iter().flat_map(|t| t.panes.iter()) {
            if let Some(id) = &p.session
                && !out.contains(id)
            {
                out.push(id.clone());
            }
        }
        out
    }
}

/// The file format of `workspaces.toml`.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    version: u32,
    #[serde(default, rename = "workspace", skip_serializing_if = "Vec::is_empty")]
    workspaces: Vec<SavedWorkspace>,
    #[serde(default, rename = "template", skip_serializing_if = "Vec::is_empty")]
    templates: Vec<SavedWorkspace>,
}

/// The format of `last-session.toml`.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LastFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    last: Option<SavedWorkspace>,
}

/// Only the version, read first: a newer file may hold keys this build doesn't know.
#[derive(Deserialize)]
struct VersionOnly {
    #[serde(default)]
    version: u32,
}

/// Lenient forms for a newer file, shown read-only (unknown keys ignored; it is never written back).
mod lenient {
    use serde::Deserialize;

    #[derive(Deserialize, Default)]
    pub struct Pane {
        #[serde(default)]
        pub kind: Option<String>,
        #[serde(default)]
        pub session: Option<String>,
        #[serde(default)]
        pub name: Option<String>,
        #[serde(default)]
        pub environment: Option<String>,
        #[serde(default)]
        pub cwd: Option<String>,
        #[serde(default)]
        pub address: Option<String>,
        #[serde(default)]
        pub history: Option<String>,
    }
    #[derive(Deserialize, Default)]
    pub struct Tab {
        #[serde(default)]
        pub title: Option<String>,
        #[serde(default)]
        pub layout: Option<String>,
        #[serde(default)]
        pub focused: usize,
        #[serde(default)]
        pub pinned: bool,
        #[serde(default)]
        pub group: Option<usize>,
        #[serde(default)]
        pub window: Option<usize>,
        #[serde(default, rename = "pane")]
        pub panes: Vec<Pane>,
    }
    #[derive(Deserialize, Default)]
    pub struct Group {
        #[serde(default)]
        pub name: String,
        #[serde(default)]
        pub colour: String,
        #[serde(default)]
        pub folded: bool,
    }
    #[derive(Deserialize, Default)]
    pub struct Window {
        #[serde(default)]
        pub active: usize,
    }
    #[derive(Deserialize, Default)]
    pub struct Workspace {
        #[serde(default)]
        pub id: String,
        #[serde(default)]
        pub name: String,
        #[serde(default)]
        pub saved: u64,
        #[serde(default)]
        pub active: usize,
        #[serde(default, rename = "tab")]
        pub tabs: Vec<Tab>,
        #[serde(default, rename = "group")]
        pub groups: Vec<Group>,
        #[serde(default, rename = "window")]
        pub windows: Vec<Window>,
    }
    #[derive(Deserialize, Default)]
    pub struct File {
        #[serde(default, rename = "workspace")]
        pub workspaces: Vec<Workspace>,
        #[serde(default, rename = "template")]
        pub templates: Vec<Workspace>,
    }
    #[derive(Deserialize, Default)]
    pub struct LastFile {
        #[serde(default)]
        pub last: Option<Workspace>,
    }
}

fn from_lenient(w: lenient::Workspace) -> SavedWorkspace {
    SavedWorkspace {
        id: w.id,
        name: w.name,
        saved: w.saved,
        active: w.active,
        groups: (w.groups.into_iter())
            .map(|g| SavedGroup {
                name: g.name,
                colour: g.colour,
                folded: g.folded,
            })
            .collect(),
        // Where a newer version puts its windows isn't known here: they open in the usual place.
        windows: (w.windows.into_iter())
            .map(|w| SavedWindow {
                active: w.active,
                place: None,
            })
            .collect(),
        tabs: w
            .tabs
            .into_iter()
            .map(|t| SavedTab {
                title: t.title,
                layout: match t.layout.as_deref() {
                    Some("rows") => SplitLayout::Rows,
                    Some("grid") => SplitLayout::Grid,
                    _ => SplitLayout::Columns,
                },
                focused: t.focused,
                pinned: t.pinned,
                group: t.group,
                window: t.window,
                panes: t
                    .panes
                    .into_iter()
                    .filter_map(|p| {
                        let kind = match p.kind.as_deref() {
                            None | Some("session") => PaneKind::Session,
                            Some("local") => PaneKind::Local,
                            Some("ssh") => PaneKind::Ssh,
                            // A pane kind from the future: left out of the read-only view.
                            Some(_) => return None,
                        };
                        Some(SavedPane {
                            kind,
                            session: p.session,
                            name: p.name,
                            environment: p.environment,
                            cwd: p.cwd,
                            address: p.address,
                            history: p.history,
                        })
                    })
                    .collect(),
            })
            .collect(),
    }
}

/// Errors reading or writing the files.
#[derive(Debug)]
pub enum Error {
    Io(PathBuf, std::io::Error),
    Parse(PathBuf, String),
    /// The change was refused (bad name, clash, cap); nothing was written.
    Invalid(String),
    /// The file is read-only here (newer version, over a cap, or the data folder is locked); never written.
    ReadOnly(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(p, e) => write!(f, "{}: {e}", p.display()),
            Error::Parse(p, e) => write!(f, "{}: {e}", p.display()),
            Error::Invalid(why) | Error::ReadOnly(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for Error {}

/// Bidi controls that can make text read differently from what it is (U+202E …).
pub(crate) fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Text shown from the file (names, titles, labels): control and bidi characters dropped, trimmed, capped.
pub fn clean_text(raw: &str, max_chars: usize) -> String {
    let clean: String = raw
        .chars()
        .filter(|c| !c.is_control() && !is_bidi_control(*c))
        .collect();
    let t: String = clean.trim().chars().take(max_chars).collect();
    t.trim_end().to_string()
}

/// A workspace name as typed: cleaned, 1–64 characters, unique among `taken` (case-insensitive).
pub fn validate_name<'a>(
    raw: &str,
    mut taken: impl Iterator<Item = &'a str>,
) -> Result<String, String> {
    if raw.chars().any(|c| c.is_control() || is_bidi_control(c)) {
        return Err("Names can't contain control characters.".into());
    }
    let n = raw.trim();
    if n.is_empty() {
        return Err("A workspace needs a name.".into());
    }
    if n.chars().count() > MAX_NAME {
        return Err(format!("Names are at most {MAX_NAME} characters."));
    }
    if taken.any(|t| t.trim().to_lowercase() == n.to_lowercase()) {
        return Err(format!("\u{201c}{n}\u{201d} already exists."));
    }
    Ok(n.to_string())
}

/// An unsaved SSH destination from the file is plausible: no leading `-` (never an option), no whitespace or
/// control characters, bounded. The app additionally parses it like typed input and requires the same text back.
pub fn plausible_address(a: &str) -> bool {
    !a.is_empty()
        && a.len() <= MAX_ADDRESS
        && !a.starts_with('-')
        && !a
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || is_bidi_control(c))
}

/// Cleans what was read (texts shown, out-of-range indices, implausible values); never adds or drops tabs.
fn sanitize(w: &mut SavedWorkspace) {
    w.name = clean_text(&w.name, MAX_NAME);
    for g in &mut w.groups {
        g.name = clean_text(&g.name, MAX_GROUP_NAME);
        g.colour = clean_text(&g.colour, 16);
    }
    let windows = w.windows.len();
    for win in &mut w.windows {
        if win.active >= w.tabs.len() {
            win.active = 0;
        }
        if let Some(p) = &mut win.place {
            p.display = p.display.as_deref().map(|s| clean_text(s, MAX_NAME));
        }
    }
    let groups = w.groups.len();
    for t in &mut w.tabs {
        t.window = t.window.filter(|n| *n < windows);
        // A pinned tab is in no group, and a group that isn't there is none.
        t.group = t.group.filter(|g| *g < groups && !t.pinned);
        t.title = t
            .title
            .as_deref()
            .map(|s| clean_text(s, MAX_NAME))
            .filter(|s| !s.is_empty());
        if t.focused >= t.panes.len() {
            t.focused = 0;
        }
        for p in &mut t.panes {
            p.name = p.name.as_deref().map(|s| clean_text(s, MAX_NAME));
            p.environment = p
                .environment
                .as_deref()
                .map(|s| clean_text(s, 16))
                .filter(|s| !s.is_empty());
            if p.cwd.as_ref().is_some_and(|c| {
                c.len() > MAX_PATH || c.chars().any(|ch| ch.is_control() || is_bidi_control(ch))
            }) {
                p.cwd = None;
            }
            if p.address.as_deref().is_some_and(|a| !plausible_address(a)) {
                p.address = None;
            }
            if p.history.as_deref().is_some_and(|h| !is_history_id(h)) {
                p.history = None;
            }
        }
    }
    if w.active >= w.tabs.len() {
        w.active = 0;
    }
}

/// Why a workspace exceeds a cap, if it does.
fn over_cap(w: &SavedWorkspace) -> Option<String> {
    if w.tabs.len() > MAX_TABS {
        return Some(format!(
            "\u{201c}{}\u{201d} has {} tabs; at most {MAX_TABS} are supported",
            w.name,
            w.tabs.len()
        ));
    }
    if w.groups.len() > MAX_TABS {
        return Some(format!(
            "\u{201c}{}\u{201d} has {} tab groups; at most {MAX_TABS} are supported",
            w.name,
            w.groups.len()
        ));
    }
    if w.windows.len() > MAX_WINDOWS {
        return Some(format!(
            "\u{201c}{}\u{201d} has {} windows; at most {MAX_WINDOWS} are supported",
            w.name,
            w.windows.len()
        ));
    }
    if w.tabs.iter().any(|t| t.panes.len() > MAX_PANES) {
        return Some(format!(
            "\u{201c}{}\u{201d} has a tab with more than {MAX_PANES} panes",
            w.name
        ));
    }
    None
}

fn new_id(prefix: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!(
        "{prefix}-{nanos:x}-{:x}",
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// Seconds since the Unix epoch, now.
pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// What a template keeps of a workspace (R1 Q6): sessions and plain local shells, tab order, splits and the user's
/// tab titles, pins and groups. Left out: folders, history files, windows, the active tab and focused pane, and unsaved SSH destinations (a template is
/// sessions only and is the thing people share). Returns the template and how many panes were left out; a tab left
/// with no pane is dropped.
pub fn template_of(w: &SavedWorkspace, name: &str) -> (SavedWorkspace, usize) {
    let mut left_out = 0;
    let tabs = w
        .tabs
        .iter()
        .filter_map(|t| {
            let panes: Vec<SavedPane> = t
                .panes
                .iter()
                .filter_map(|p| match p.kind {
                    PaneKind::Ssh => {
                        left_out += 1;
                        None
                    }
                    PaneKind::Local => Some(SavedPane::local(None)),
                    PaneKind::Session => Some(SavedPane {
                        history: None,
                        ..p.clone()
                    }),
                })
                .collect();
            (!panes.is_empty()).then(|| SavedTab {
                title: t.title.clone(),
                layout: t.layout,
                focused: 0,
                pinned: t.pinned,
                group: t.group,
                window: None,
                panes,
            })
        })
        .collect();
    (
        SavedWorkspace {
            id: new_id("t"),
            name: name.to_string(),
            saved: now_secs(),
            active: 0,
            tabs,
            groups: w.groups.clone(),
            windows: Vec::new(),
        },
        left_out,
    )
}

/// The saved workspaces and templates.
#[derive(Debug)]
pub struct Workspaces {
    path: PathBuf,
    workspaces: Vec<SavedWorkspace>,
    templates: Vec<SavedWorkspace>,
    /// Why the file is never written here (newer version, over a cap, locked data folder).
    read_only: Option<String>,
    /// The file as last read or written here, and the lists it held (the base of a merge, F-SEC-1).
    disk: myxterm_paths::store::Fingerprint,
    base: (Vec<SavedWorkspace>, Vec<SavedWorkspace>),
    /// After a refused save: the file as it is now, taken over once the refused change is rolled back.
    on_disk: Option<(
        Vec<SavedWorkspace>,
        Vec<SavedWorkspace>,
        myxterm_paths::store::Fingerprint,
    )>,
}

impl Workspaces {
    /// An empty set that saves to `path`.
    pub fn empty(path: impl Into<PathBuf>) -> Workspaces {
        Workspaces {
            path: path.into(),
            workspaces: Vec::new(),
            templates: Vec::new(),
            read_only: None,
            disk: myxterm_paths::store::Fingerprint::MISSING,
            base: Default::default(),
            on_disk: None,
        }
    }

    /// Loads `path`; a missing file is an empty set. A damaged file is an error and is never overwritten.
    pub fn load(path: impl Into<PathBuf>) -> Result<Workspaces, Error> {
        let path = path.into();
        let bytes = match myxterm_paths::store::read_for_load(&path) {
            Ok(Some(b)) => b,
            Ok(None) => return Ok(Workspaces::empty(path)),
            Err(e) => return Err(Error::Io(path, e)),
        };
        let mut w = Self::parse(path, &bytes)?;
        w.disk = myxterm_paths::store::Fingerprint::of(Some(&bytes));
        w.base = (w.workspaces.clone(), w.templates.clone());
        Ok(w)
    }

    fn parse(path: PathBuf, bytes: &[u8]) -> Result<Workspaces, Error> {
        let text =
            std::str::from_utf8(bytes).map_err(|e| Error::Parse(path.clone(), e.to_string()))?;
        let version = toml::from_str::<VersionOnly>(text)
            .map_err(|e| Error::Parse(path.clone(), e.to_string()))?
            .version;
        let (mut workspaces, mut templates, mut read_only) = if version > WORKSPACES_VERSION {
            let f: lenient::File =
                toml::from_str(text).map_err(|e| Error::Parse(path.clone(), e.to_string()))?;
            (
                f.workspaces.into_iter().map(from_lenient).collect(),
                f.templates.into_iter().map(from_lenient).collect(),
                Some("Workspaces were saved by a newer MyXterm: shown read-only here".to_string()),
            )
        } else {
            let f: File =
                toml::from_str(text).map_err(|e| Error::Parse(path.clone(), e.to_string()))?;
            (f.workspaces, f.templates, None)
        };
        let all: Vec<&mut SavedWorkspace> =
            workspaces.iter_mut().chain(templates.iter_mut()).collect();
        for w in all {
            sanitize(w);
            if read_only.is_none()
                && let Some(why) = over_cap(w)
            {
                read_only = Some(format!(
                    "{why}: the file is shown read-only and not changed"
                ));
            }
            if w.id.is_empty() {
                w.id = new_id("w");
            }
        }
        if read_only.is_none()
            && (workspaces.len() > MAX_WORKSPACES || templates.len() > MAX_WORKSPACES)
        {
            read_only = Some(format!(
                "More than {MAX_WORKSPACES} workspaces or templates: the file is shown read-only and not changed"
            ));
        }
        Ok(Workspaces {
            path,
            workspaces,
            templates,
            read_only,
            disk: myxterm_paths::store::Fingerprint::MISSING,
            base: Default::default(),
            on_disk: None,
        })
    }

    /// Refuses every later change with `why` (a data folder that can't be written).
    pub fn lock(&mut self, why: impl Into<String>) {
        self.read_only.get_or_insert(why.into());
    }

    /// Why changes are refused, if they are.
    pub fn read_only(&self) -> Option<&str> {
        self.read_only.as_deref()
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn workspaces(&self) -> &[SavedWorkspace] {
        &self.workspaces
    }

    pub fn templates(&self) -> &[SavedWorkspace] {
        &self.templates
    }

    pub fn get(&self, id: &str) -> Option<&SavedWorkspace> {
        self.workspaces.iter().find(|w| w.id == id)
    }

    pub fn template(&self, id: &str) -> Option<&SavedWorkspace> {
        self.templates.iter().find(|w| w.id == id)
    }

    /// The workspace named `name` (case-insensitive).
    pub fn by_name(&self, name: &str) -> Option<&SavedWorkspace> {
        let n = name.trim().to_lowercase();
        self.workspaces
            .iter()
            .find(|w| w.name.trim().to_lowercase() == n)
    }

    fn writable(&self) -> Result<(), Error> {
        match &self.read_only {
            Some(why) => Err(Error::ReadOnly(why.clone())),
            None => Ok(()),
        }
    }

    fn check(w: &SavedWorkspace) -> Result<(), Error> {
        match over_cap(w) {
            Some(why) => Err(Error::Invalid(format!("{why}."))),
            None => Ok(()),
        }
    }

    /// Saves a new workspace `name` with `tabs`; returns its id. The name must be free (see [`validate_name`]).
    pub fn create(
        &mut self,
        name: &str,
        tabs: Vec<SavedTab>,
        active: usize,
    ) -> Result<String, Error> {
        let w = SavedWorkspace {
            tabs,
            active,
            ..SavedWorkspace::default()
        };
        self.create_from(name, w)
    }

    /// The same with everything `w` has (its groups); its own id, name and time don't count.
    pub fn create_from(&mut self, name: &str, w: SavedWorkspace) -> Result<String, Error> {
        self.writable()?;
        let snap = self.snapshot();
        let name = validate_name(name, self.workspaces.iter().map(|w| w.name.as_str()))
            .map_err(Error::Invalid)?;
        if self.workspaces.len() >= MAX_WORKSPACES {
            return Err(Error::Invalid(format!(
                "At most {MAX_WORKSPACES} workspaces: delete one first."
            )));
        }
        let mut w = SavedWorkspace {
            id: new_id("w"),
            name,
            saved: now_secs(),
            ..w
        };
        sanitize(&mut w);
        Self::check(&w)?;
        let id = w.id.clone();
        self.workspaces.push(w);
        self.commit(snap)?;
        Ok(id)
    }

    /// Replaces what workspace `id` has with `w` (an explicit Save by the user); the name stays.
    pub fn replace(&mut self, id: &str, w: SavedWorkspace) -> Result<(), Error> {
        self.writable()?;
        let snap = self.snapshot();
        let i = self
            .workspaces
            .iter()
            .position(|w| w.id == id)
            .ok_or_else(|| Error::Invalid("That workspace no longer exists.".into()))?;
        let mut w = SavedWorkspace {
            id: id.to_string(),
            name: self.workspaces[i].name.clone(),
            saved: now_secs(),
            ..w
        };
        sanitize(&mut w);
        Self::check(&w)?;
        self.workspaces[i] = w;
        self.commit(snap)
    }

    /// Renames workspace (or template) `id`.
    pub fn rename(&mut self, id: &str, name: &str) -> Result<(), Error> {
        self.writable()?;
        let snap = self.snapshot();
        let template = self.templates.iter().any(|w| w.id == id);
        let list = if template {
            &self.templates
        } else {
            &self.workspaces
        };
        let name = validate_name(
            name,
            list.iter().filter(|w| w.id != id).map(|w| w.name.as_str()),
        )
        .map_err(Error::Invalid)?;
        let list = if template {
            &mut self.templates
        } else {
            &mut self.workspaces
        };
        let w = list
            .iter_mut()
            .find(|w| w.id == id)
            .ok_or_else(|| Error::Invalid("That workspace no longer exists.".into()))?;
        w.name = name;
        self.commit(snap)
    }

    /// Deletes workspace or template `id`. True if it existed.
    pub fn delete(&mut self, id: &str) -> Result<bool, Error> {
        self.writable()?;
        let snap = self.snapshot();
        let before = self.workspaces.len() + self.templates.len();
        self.workspaces.retain(|w| w.id != id);
        self.templates.retain(|w| w.id != id);
        let gone = self.workspaces.len() + self.templates.len() != before;
        if gone {
            self.commit(snap)?;
        }
        Ok(gone)
    }

    /// A copy of workspace `id` named "<name> copy" (or "copy 2" …); returns the new id.
    pub fn duplicate(&mut self, id: &str) -> Result<String, Error> {
        self.writable()?;
        let src = self
            .get(id)
            .cloned()
            .ok_or_else(|| Error::Invalid("That workspace no longer exists.".into()))?;
        let base: String = format!("{} copy", src.name)
            .chars()
            .take(MAX_NAME)
            .collect();
        let mut name = base.clone();
        let mut n = 2;
        while self.by_name(&name).is_some() {
            name = format!("{base} {n}");
            n += 1;
        }
        // Two workspaces never share a history file: the copy's tabs start with an empty one.
        let mut src = src;
        for p in src.tabs.iter_mut().flat_map(|t| &mut t.panes) {
            p.history = None;
        }
        self.create_from(&name, src)
    }

    /// Saves workspace `id` as a template named `name`; returns (template id, panes left out).
    pub fn save_template(&mut self, id: &str, name: &str) -> Result<(String, usize), Error> {
        let src = self
            .get(id)
            .cloned()
            .ok_or_else(|| Error::Invalid("That workspace no longer exists.".into()))?;
        self.add_template(&src, name)
    }

    /// Saves `w` (e.g. the current tabs) as a template named `name`; returns (template id, panes left out).
    pub fn add_template(
        &mut self,
        w: &SavedWorkspace,
        name: &str,
    ) -> Result<(String, usize), Error> {
        self.writable()?;
        let snap = self.snapshot();
        let name = validate_name(name, self.templates.iter().map(|w| w.name.as_str()))
            .map_err(Error::Invalid)?;
        if self.templates.len() >= MAX_WORKSPACES {
            return Err(Error::Invalid(format!(
                "At most {MAX_WORKSPACES} templates: delete one first."
            )));
        }
        let (t, left_out) = template_of(w, &name);
        if t.tabs.is_empty() {
            return Err(Error::Invalid(
                "Nothing to keep: a template holds saved sessions and local shells only.".into(),
            ));
        }
        Self::check(&t)?;
        let id = t.id.clone();
        self.templates.push(t);
        self.commit(snap)?;
        Ok((id, left_out))
    }

    fn snapshot(&self) -> (Vec<SavedWorkspace>, Vec<SavedWorkspace>) {
        (self.workspaces.clone(), self.templates.clone())
    }

    /// Saves; on failure the lists go back to `snap` (nothing half-applied).
    fn commit(&mut self, snap: (Vec<SavedWorkspace>, Vec<SavedWorkspace>)) -> Result<(), Error> {
        let r = self.save();
        if r.is_err() {
            (self.workspaces, self.templates) = snap;
            // A clash: show the file as it is now, so the next attempt starts from the other window's version.
            if let Some((w, t, disk)) = self.on_disk.take() {
                self.base = (w.clone(), t.clone());
                (self.workspaces, self.templates) = (w, t);
                self.disk = disk;
            }
        }
        r
    }

    /// Writes the file. If another MyXterm changed it since it was read or written here, both are merged by id
    /// (this set then holds the merged lists); the same workspace changed in both is refused and nothing is written.
    pub fn save(&mut self) -> Result<(), Error> {
        self.writable()?;
        let path = self.path.clone();
        let mut merged = None;
        let mut clash_state = None;
        let disk = myxterm_paths::store::save_checked(&self.path, self.disk, true, |on_disk| {
            use myxterm_paths::store::{OnDisk, merge_keyed};
            let (workspaces, templates) = match on_disk {
                OnDisk::Unchanged | OnDisk::Changed(None) => self.snapshot(),
                OnDisk::Changed(Some(b)) => {
                    let theirs = Self::parse(path.clone(), &b).map_err(|e| {
                        Error::Invalid(format!(
                            "Workspaces were changed outside this window and can't be read now ({e}); nothing was saved."
                        ))
                    })?;
                    if let Some(why) = theirs.read_only.clone() {
                        return Err(Error::ReadOnly(why));
                    }
                    let fp = myxterm_paths::store::Fingerprint::of(Some(&b));
                    let clash = |ids: Vec<String>| {
                        let names: Vec<String> = ids
                            .iter()
                            .filter_map(|id| {
                                self.workspaces
                                    .iter()
                                    .chain(&self.templates)
                                    .chain(&self.base.0)
                                    .chain(&self.base.1)
                                    .find(|w| &w.id == id)
                                    .map(|w| format!("\u{201c}{}\u{201d}", w.name))
                            })
                            .collect();
                        Error::Invalid(format!(
                            "Not saved: {} was also changed in another MyXterm window at the same time. That version was kept.",
                            if names.is_empty() { "a workspace".to_string() } else { names.join(", ") }
                        ))
                    };
                    fn id(w: &SavedWorkspace) -> &str {
                        w.id.as_str()
                    }
                    let both = merge_keyed(&self.base.0, &self.workspaces, &theirs.workspaces, id)
                        .map_err(clash)
                        .and_then(|w| {
                            merge_keyed(&self.base.1, &self.templates, &theirs.templates, id)
                                .map_err(clash)
                                .map(|t| (w, t))
                        });
                    if both.is_err() {
                        clash_state = Some((theirs.workspaces, theirs.templates, fp));
                    }
                    both?
                }
            };
            let file = File {
                version: version_for(workspaces.iter().chain(&templates)),
                workspaces: workspaces.clone(),
                templates: templates.clone(),
            };
            let text = toml::to_string_pretty(&file)
                .map_err(|e| Error::Parse(path.clone(), e.to_string()))?;
            merged = Some((workspaces, templates));
            Ok(format!(
                "# MyXterm workspaces: tabs and the saved sessions they open. No passwords, keys or terminal output.\n\n{text}"
            )
            .into_bytes())
        })
        .map_err(|e| match e {
            Error::Io(_, e) => Error::Io(path.clone(), e),
            e => e,
        });
        let disk = match disk {
            Ok(d) => d,
            Err(e) => {
                self.on_disk = clash_state;
                return Err(e);
            }
        };
        let (workspaces, templates) = merged.unwrap_or_default();
        self.workspaces = workspaces.clone();
        self.templates = templates.clone();
        self.base = (workspaces, templates);
        self.disk = disk;
        Ok(())
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Io(PathBuf::new(), e)
    }
}

/// Reads the last session (`None`: no file, or nothing in it). A damaged file is an error and is left alone; a
/// newer one is read leniently (it is only ever replaced, never merged).
pub fn load_last(path: &Path) -> Result<Option<SavedWorkspace>, Error> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Error::Io(path.to_path_buf(), e)),
    };
    let version = toml::from_str::<VersionOnly>(&text)
        .map_err(|e| Error::Parse(path.to_path_buf(), e.to_string()))?
        .version;
    let mut last = if version > WORKSPACES_VERSION {
        toml::from_str::<lenient::LastFile>(&text)
            .map_err(|e| Error::Parse(path.to_path_buf(), e.to_string()))?
            .last
            .map(from_lenient)
    } else {
        toml::from_str::<LastFile>(&text)
            .map_err(|e| Error::Parse(path.to_path_buf(), e.to_string()))?
            .last
    };
    if let Some(w) = last.as_mut() {
        sanitize(w);
        // Over a cap: restore the first tabs only (this file is the app's own, rewritten on the next change).
        let mut n = 0;
        w.retain_tabs(|t| {
            n += 1;
            n <= MAX_TABS && !t.panes.is_empty()
        });
        for t in &mut w.tabs {
            t.panes.truncate(MAX_PANES);
            t.window = t.window.filter(|n| *n < MAX_WINDOWS);
        }
        w.windows.truncate(MAX_WINDOWS);
    }
    Ok(last.filter(|w| !w.tabs.is_empty()))
}

/// Writes the last session (replacing the file).
pub fn save_last(path: &Path, w: &SavedWorkspace) -> Result<(), Error> {
    let file = LastFile {
        version: version_for([w]),
        last: Some(w.clone()),
    };
    let text = toml::to_string_pretty(&file)
        .map_err(|e| Error::Parse(path.to_path_buf(), e.to_string()))?;
    let text = format!(
        "# MyXterm: the tabs open when the app last ran (Settings → Restore last session). Hosts and folders, no secrets.\n\n{text}"
    );
    // Only ever replaced (the last window to quit wins, by design): no change check.
    myxterm_paths::store::write_atomic(path, text.as_bytes(), true)
        .map_err(|e| Error::Io(path.to_path_buf(), e))
}

/// Deletes the last session and its backup (the setting was turned off: the list of hosts goes too, R1 S2).
pub fn delete_last(path: &Path) -> Result<(), Error> {
    for p in [path.to_path_buf(), path.with_extension("toml.bak")] {
        match std::fs::remove_file(&p) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(Error::Io(p, e)),
        }
    }
    Ok(())
}

/// The TOML text of the last session, for "skip the write when nothing changed".
pub fn last_text(w: &SavedWorkspace) -> String {
    let file = LastFile {
        version: version_for([w]),
        last: Some(w.clone()),
    };
    toml::to_string_pretty(&file).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "myxterm-ws-test-{}-{}",
            std::process::id(),
            new_id("d")
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn sample() -> Vec<SavedTab> {
        vec![
            SavedTab {
                title: Some("core".into()),
                layout: SplitLayout::Grid,
                focused: 2,
                panes: vec![
                    SavedPane::session("s-1", "fw-edge-01", Some("prod")),
                    SavedPane::session("s-2", "sw-acc-02", Some("lab")),
                    SavedPane::local(Some("/tmp")),
                ],
                ..SavedTab::default()
            },
            SavedTab {
                panes: vec![SavedPane::ssh("admin@10.0.0.1:2222")],
                ..SavedTab::default()
            },
        ]
    }

    #[test]
    fn a_workspace_round_trips_exactly() {
        let d = dir();
        let p = d.join("workspaces.toml");
        let mut ws = Workspaces::load(&p).unwrap();
        let id = ws.create("Customer A", sample(), 1).unwrap();
        let again = Workspaces::load(&p).unwrap();
        let w = again.get(&id).unwrap();
        assert_eq!(w.name, "Customer A");
        assert_eq!(
            w.tabs,
            sample(),
            "order, titles, layout, focus and panes kept"
        );
        assert_eq!(w.active, 1);
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.starts_with("# MyXterm workspaces"));
        assert!(!text.contains("password ="), "never a secret field");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn names_are_unique_clean_and_bounded() {
        let taken = ["Lab", "Core"];
        assert!(validate_name("lab", taken.iter().copied()).is_err());
        assert!(validate_name("  ", taken.iter().copied()).is_err());
        assert!(validate_name("a\u{202E}b", taken.iter().copied()).is_err());
        assert!(validate_name(&"x".repeat(65), taken.iter().copied()).is_err());
        assert_eq!(
            validate_name("  Night shift ", taken.iter().copied()).unwrap(),
            "Night shift"
        );
    }

    #[test]
    fn rename_delete_and_duplicate() {
        let d = dir();
        let p = d.join("workspaces.toml");
        let mut ws = Workspaces::load(&p).unwrap();
        let a = ws.create("A", sample(), 0).unwrap();
        let b = ws.create("B", Vec::new(), 0).unwrap();
        assert!(matches!(ws.rename(&b, "a"), Err(Error::Invalid(_))));
        ws.rename(&a, "Alpha").unwrap();
        let c = ws.duplicate(&a).unwrap();
        assert_eq!(ws.get(&c).unwrap().name, "Alpha copy");
        assert_eq!(ws.get(&c).unwrap().tabs, sample());
        assert!(ws.delete(&b).unwrap());
        assert!(!ws.delete(&b).unwrap());
        let again = Workspaces::load(&p).unwrap();
        let names: Vec<&str> = again.workspaces().iter().map(|w| w.name.as_str()).collect();
        assert_eq!(names, ["Alpha", "Alpha copy"]);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_template_keeps_sessions_and_drops_transient_state() {
        let w = SavedWorkspace {
            id: "w-1".into(),
            name: "A".into(),
            saved: 1,
            active: 1,
            tabs: sample(),
            groups: Vec::new(),
            windows: Vec::new(),
        };
        let (t, left_out) = template_of(&w, "Rack");
        assert_eq!(left_out, 1, "the unsaved destination is left out");
        assert_eq!(t.tabs.len(), 1, "a tab with nothing left is dropped");
        assert_eq!(t.active, 0);
        let tab = &t.tabs[0];
        assert_eq!(tab.title.as_deref(), Some("core"), "the user's title stays");
        assert_eq!(tab.layout, SplitLayout::Grid);
        assert_eq!(tab.focused, 0);
        assert_eq!(
            tab.panes[2],
            SavedPane::local(None),
            "no folder in a template"
        );
        assert_eq!(tab.panes[0].session.as_deref(), Some("s-1"));
    }

    /// Discussion #473 (Fable TAB_HISTORY_473_R1 M1 to M3): only a file with a history name asks for the newer format,
    /// templates and copies leave the names out, and nothing but such a name survives reading.
    #[test]
    fn a_history_name_stays_with_its_own_workspace() {
        let id = "0123456789abcdef0123456789abcdef";
        let d = dir();
        let path = d.join("workspaces.toml");
        let mut ws = Workspaces::load(&path).unwrap();
        let mut tab = SavedTab {
            panes: vec![SavedPane::local(None), SavedPane::session("s1", "a", None)],
            ..SavedTab::default()
        };
        let plain = ws.create("Plain", vec![tab.clone()], 0).unwrap();
        ws.save().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("version = 1\n"), "{text}");
        for p in &mut tab.panes {
            p.history = Some(id.into());
        }
        let w = ws.create("Own", vec![tab], 0).unwrap();
        let copy = ws.duplicate(&w).unwrap();
        ws.save_template(&w, "T").unwrap();
        ws.save().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("version = 2\n"), "{text}");
        assert_eq!(text.matches(id).count(), 2, "only in its own workspace");
        let read = Workspaces::load(&path).unwrap();
        assert!(read.read_only().is_none());
        let names = |w: &str| -> Vec<Option<String>> {
            let w = read.get(w).unwrap();
            w.tabs[0].panes.iter().map(|p| p.history.clone()).collect()
        };
        assert_eq!(names(&w), [Some(id.to_string()), Some(id.to_string())]);
        assert_eq!(names(&copy), [None, None]);
        assert_eq!(names(&plain), [None, None]);

        for bad in [
            "../../.bashrc",
            "0123",
            &id.to_uppercase(),
            &format!("{id}0"),
        ] {
            std::fs::write(&path, text.replace(id, bad)).unwrap();
            let read = Workspaces::load(&path).unwrap();
            let w = read.get(&w).unwrap();
            assert!(w.tabs[0].panes.iter().all(|p| p.history.is_none()), "{bad}");
        }
        // A newer file's names are read as well (they are in use).
        std::fs::write(&path, text.replace("version = 2", "version = 9")).unwrap();
        let read = Workspaces::load(&path).unwrap();
        assert!(read.read_only().is_some());
        assert_eq!(
            read.get(&w).unwrap().tabs[0].panes[0].history.as_deref(),
            Some(id)
        );

        let last = d.join("last-session.toml");
        save_last(&last, ws.get(&plain).unwrap()).unwrap();
        assert!(
            std::fs::read_to_string(&last)
                .unwrap()
                .contains("version = 1\n")
        );
        save_last(&last, ws.get(&w).unwrap()).unwrap();
        assert!(
            std::fs::read_to_string(&last)
                .unwrap()
                .contains("version = 2\n")
        );
        let back = load_last(&last).unwrap().unwrap();
        assert_eq!(back.tabs[0].panes[1].history.as_deref(), Some(id));
        std::fs::remove_dir_all(d).unwrap();
    }

    /// APP-126: pins and groups come back, only a file with one of them asks for format 3, and what makes no sense is
    /// left out.
    #[test]
    fn windows_are_kept_with_their_tabs() {
        let d = dir();
        let path = d.join("last-session.toml");
        let tab = |id: &str, window| SavedTab {
            panes: vec![SavedPane::session(id, id, None)],
            window,
            ..SavedTab::default()
        };
        let place = SavedPlace {
            x: -1200,
            y: 40,
            width: 900,
            height: 600,
            mode: WindowMode::Maximized,
            display: Some("d-1".into()),
        };
        let w = SavedWorkspace {
            active: 1,
            tabs: vec![
                tab("a", None),
                tab("b", None),
                tab("c", Some(0)),
                tab("d", Some(1)),
                tab("e", Some(1)),
            ],
            windows: vec![
                SavedWindow {
                    active: 2,
                    place: Some(place.clone()),
                },
                SavedWindow {
                    active: 4,
                    place: None,
                },
            ],
            ..SavedWorkspace::default()
        };
        save_last(&path, &w).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("version = 4\n"), "{text}");
        assert_eq!(load_last(&path).unwrap().as_ref(), Some(&w));
        // Without a second window the file stays one that older versions read.
        assert_eq!(version_for([&SavedWorkspace::default()]), 1);

        // Tabs taken out: what was shown stays shown, a window without tabs goes.
        let mut some = w.clone();
        some.retain_tabs(|t| {
            !matches!(
                t.panes[0].session.as_deref(),
                Some("a") | Some("c") | Some("e")
            )
        });
        assert_eq!((some.tabs.len(), some.active), (2, 0));
        assert_eq!(some.tabs[1].window, Some(0));
        assert_eq!(
            some.windows,
            [SavedWindow {
                active: 1,
                place: None
            }]
        );
        let mut none = w.clone();
        none.retain_tabs(|_| false);
        assert!(none.tabs.is_empty() && none.windows.is_empty());

        // A window that isn't in the file: the main one.
        std::fs::write(&path, text.replace("window = 1", "window = 7")).unwrap();
        let read = load_last(&path).unwrap().unwrap();
        assert_eq!(read.tabs[3].window, None);
        assert_eq!(read.tabs[2].window, Some(0));
        // A newer file: read, its places unknown.
        std::fs::write(&path, text.replace("version = 4", "version = 9")).unwrap();
        let read = load_last(&path).unwrap().unwrap();
        assert_eq!(read.windows.len(), 2);
        assert!(read.windows.iter().all(|w| w.place.is_none()));
    }

    #[test]
    fn pins_and_groups_are_kept() {
        let d = dir();
        let path = d.join("workspaces.toml");
        let tab = |id: &str| SavedTab {
            panes: vec![SavedPane::session(id, id, None)],
            ..SavedTab::default()
        };
        let w = SavedWorkspace {
            tabs: vec![
                SavedTab {
                    pinned: true,
                    ..tab("a")
                },
                SavedTab {
                    group: Some(0),
                    ..tab("b")
                },
                tab("c"),
            ],
            groups: vec![SavedGroup {
                name: "Core".into(),
                colour: "green".into(),
                folded: true,
            }],
            ..SavedWorkspace::default()
        };
        let mut ws = Workspaces::load(&path).unwrap();
        ws.create("Plain", vec![tab("a")], 0).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("version = 1\n"), "{text}");
        assert!(!text.contains("pinned") && !text.contains("group"));
        let id = ws.create_from("Grouped", w.clone()).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("version = 3\n"), "{text}");
        let same = |got: &SavedWorkspace| {
            assert_eq!((&got.tabs, &got.groups), (&w.tabs, &w.groups));
        };
        same(Workspaces::load(&path).unwrap().get(&id).unwrap());
        // A copy, a template and an explicit Save keep them.
        let copy = ws.duplicate(&id).unwrap();
        same(ws.get(&copy).unwrap());
        same(&template_of(&w, "T").0);
        ws.replace(&copy, w.clone()).unwrap();
        same(ws.get(&copy).unwrap());
        // A newer file's are read too.
        std::fs::write(&path, text.replace("version = 3", "version = 9")).unwrap();
        let read = Workspaces::load(&path).unwrap();
        assert!(read.read_only().is_some());
        same(read.get(&id).unwrap());
        // The last session as well.
        let last = d.join("last-session.toml");
        save_last(&last, &w).unwrap();
        same(&load_last(&last).unwrap().unwrap());

        let mut bad = w.clone();
        bad.tabs[0].group = Some(0);
        bad.tabs[2].group = Some(7);
        bad.groups[0].name = format!("a\u{202E}{}", "x".repeat(90));
        sanitize(&mut bad);
        assert_eq!(bad.tabs[0].group, None, "a pinned tab is in no group");
        assert_eq!(bad.tabs[2].group, None, "there is no such group");
        assert!(!bad.groups[0].name.contains('\u{202E}'));
        assert!(bad.groups[0].name.chars().count() <= MAX_GROUP_NAME);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_newer_file_is_shown_read_only_and_never_written() {
        let d = dir();
        let p = d.join("workspaces.toml");
        let text = "version = 9\n\n[[workspace]]\nid = \"w-1\"\nname = \"Future\"\nwall = \"left\"\n\n[[workspace.tab]]\nlayout = \"spiral\"\n\n[[workspace.tab.pane]]\nkind = \"session\"\nsession = \"s-1\"\ncolour = \"red\"\n\n[[workspace.tab.pane]]\nkind = \"hologram\"\n";
        std::fs::write(&p, text).unwrap();
        let mut ws = Workspaces::load(&p).unwrap();
        assert!(ws.read_only().is_some());
        let w = &ws.workspaces()[0];
        assert_eq!(w.name, "Future");
        assert_eq!(
            w.tabs[0].layout,
            SplitLayout::Columns,
            "unknown layout shown as columns"
        );
        assert_eq!(
            w.tabs[0].panes.len(),
            1,
            "an unknown pane kind is left out of the view"
        );
        assert!(matches!(
            ws.create("New", Vec::new(), 0),
            Err(Error::ReadOnly(_))
        ));
        assert!(matches!(ws.delete("w-1"), Err(Error::ReadOnly(_))));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), text, "untouched");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn an_unknown_key_in_the_current_version_is_damage_not_dropped() {
        let d = dir();
        let p = d.join("workspaces.toml");
        let text = "version = 1\n\n[[workspace]]\nid = \"w-1\"\nname = \"A\"\nsurprise = true\n";
        std::fs::write(&p, text).unwrap();
        assert!(matches!(Workspaces::load(&p), Err(Error::Parse(..))));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), text);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn over_a_cap_opens_read_only_without_truncating() {
        let d = dir();
        let p = d.join("workspaces.toml");
        let mut text = String::from("version = 1\n\n[[workspace]]\nid = \"w-1\"\nname = \"Big\"\n");
        for _ in 0..(MAX_TABS + 1) {
            text.push_str("\n[[workspace.tab]]\n[[workspace.tab.pane]]\nkind = \"local\"\n");
        }
        std::fs::write(&p, &text).unwrap();
        let mut ws = Workspaces::load(&p).unwrap();
        assert!(ws.read_only().is_some());
        assert_eq!(ws.workspaces()[0].tabs.len(), MAX_TABS + 1, "not truncated");
        assert!(ws.save().is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), text);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn hostile_values_are_cleaned_on_load() {
        let d = dir();
        let p = d.join("workspaces.toml");
        let text = "version = 1\n\n[[workspace]]\nid = \"w-1\"\nname = \"A\\u202Eb\"\nactive = 7\n\n[[workspace.tab]]\ntitle = \"t\\u0007x\"\nfocused = 5\n\n[[workspace.tab.pane]]\nkind = \"ssh\"\naddress = \"-oProxyCommand=evil\"\n\n[[workspace.tab.pane]]\nkind = \"ssh\"\naddress = \"a b@c\"\n";
        std::fs::write(&p, text).unwrap();
        let ws = Workspaces::load(&p).unwrap();
        let w = &ws.workspaces()[0];
        assert_eq!(w.name, "Ab");
        assert_eq!(w.active, 0);
        assert_eq!(w.tabs[0].title.as_deref(), Some("tx"));
        assert_eq!(w.tabs[0].focused, 0);
        assert!(w.tabs[0].panes.iter().all(|p| p.address.is_none()));
        assert_eq!(
            w.tabs[0].panes.len(),
            2,
            "kept as placeholders, never dropped"
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn dangling_session_ids_survive_load_and_save() {
        let d = dir();
        let p = d.join("workspaces.toml");
        let mut ws = Workspaces::load(&p).unwrap();
        let id = ws
            .create(
                "A",
                vec![SavedTab {
                    panes: vec![SavedPane::session("s-gone", "old-router", None)],
                    ..SavedTab::default()
                }],
                0,
            )
            .unwrap();
        let mut again = Workspaces::load(&p).unwrap();
        again.rename(&id, "B").unwrap();
        let w = Workspaces::load(&p).unwrap();
        assert_eq!(w.get(&id).unwrap().session_ids(), ["s-gone"]);
        assert!(
            !std::fs::read_to_string(&p).unwrap().contains("10.0."),
            "no address stored for a session"
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn last_session_lives_in_its_own_file_and_goes_away_when_asked() {
        let d = dir();
        let p = d.join("last-session.toml");
        assert_eq!(load_last(&p).unwrap(), None);
        let w = SavedWorkspace {
            tabs: sample(),
            active: 1,
            ..SavedWorkspace::default()
        };
        save_last(&p, &w).unwrap();
        assert_eq!(load_last(&p).unwrap().unwrap().tabs, sample());
        save_last(&p, &w).unwrap();
        assert!(p.with_extension("toml.bak").exists());
        delete_last(&p).unwrap();
        assert!(!p.exists() && !p.with_extension("toml.bak").exists());
        assert_eq!(load_last(&p).unwrap(), None);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn prod_is_one_test() {
        let _g = crate::env_labels::test_lock();
        for v in [
            "prod",
            "PROD",
            "production",
            " Production ",
            "prd",
            "PRD",
            "live",
            " Live ",
        ] {
            assert!(crate::is_prod_env(v), "{v}");
        }
        for v in ["staging", "", "preprod", "prod2", "lived", "qa"] {
            assert!(!crate::is_prod_env(v), "{v}");
        }
        let mut e = crate::entry("a", "h", None, None);
        assert!(!e.is_prod());
        e.environment = Some("production".into());
        assert!(e.is_prod());
    }

    /// APP-111 review M2: production typed in any UI language is PROD for every gate, in every UI language (the
    /// language does not matter here at all: this crate cannot see it). Any case, with or without accents,
    /// precomposed or decomposed.
    #[test]
    fn prod_in_the_ui_languages_is_prod() {
        let _g = crate::env_labels::test_lock();
        for v in [
            "Produktion",
            "PRODUKTIV",
            "producción",
            "PRODUCCIÓN",
            "produccion",
            "produc\u{0063}io\u{0301}n",
            "produção",
            "PRODUÇÃO",
            "producao",
            "produc\u{0327}a\u{0303}o",
            "прод",
            "ПРОД",
            " Прод ",
            "продакшн",
            "Продакшен",
            "продуктив",
            "боевой",
            "БОЕВОЙ",
            "бойовий",
            "生产",
            "生产环境",
            "线上",
        ] {
            assert!(crate::is_prod_env(v), "{v}");
            assert!(crate::is_prod_alias(v), "{v}");
        }
        for v in [
            "продукт",
            "продажи",
            "pro",
            "producciones",
            "生",
            "线下",
            "тест",
            "staging",
            "prodution",
        ] {
            assert!(!crate::is_prod_env(v), "{v}");
        }
    }

    /// F-SEC-1: two MyXterm windows saving workspaces lose nothing, and a clash is refused, not overwritten.
    #[test]
    fn two_windows_merge_and_a_clash_is_refused() {
        let d = dir();
        let p = d.join("workspaces.toml");
        let mut a = Workspaces::load(&p).unwrap();
        let shared = a.create("Shared", sample(), 0).unwrap();
        let mut b = Workspaces::load(&p).unwrap();
        a.create("From A", sample(), 0).unwrap();
        b.create("From B", sample(), 0).unwrap();
        let disk = Workspaces::load(&p).unwrap();
        for n in ["Shared", "From A", "From B"] {
            assert!(disk.by_name(n).is_some(), "{n} lost");
        }
        a.rename(&shared, "Renamed in A").unwrap();
        let e = b.rename(&shared, "Renamed in B").unwrap_err();
        assert!(e.to_string().contains("another MyXterm window"), "{e}");
        assert_eq!(
            b.get(&shared).unwrap().name,
            "Renamed in A",
            "b shows a's version now"
        );
        let disk = Workspaces::load(&p).unwrap();
        assert_eq!(disk.get(&shared).unwrap().name, "Renamed in A");
    }
}
