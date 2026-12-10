//! Small persisted app preferences (`settings.toml` next to `sessions.toml`). No secrets ever.
//!
//! - Written atomically and durably, 0600, previous version kept as `.bak` (`myxterm_paths::store`, F-SEC-1).
//! - A second MyXterm window never silently undoes this one's preferences: a save writes only the keys this window
//!   changed since it read the file, on top of what is on disk now; every other key (including ones a newer MyXterm
//!   wrote that this build doesn't know) keeps the value on disk.
//! - A damaged file (not TOML) is never overwritten (F-SEC-2): it is kept as `settings.toml.damaged-<time>`, the
//!   previous version (`settings.toml.bak`) is loaded if it reads, else the defaults, and a banner that stays until
//!   dismissed says so, naming session logging (which a reset turns off). A missing file beside a backup loads the
//!   backup. A file that is TOML but holds a value this build can't read keeps every key it can read.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// User's theme choice. `System` follows the OS light/dark appearance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ThemeChoice {
    #[default]
    System,
    Dark,
    Light,
    HighContrast,
    Darcula,
}

/// Which program opens RDP sessions left on "As in Settings".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum RdpClient {
    /// A MyXterm tab (the bundled RDP engine). Without the engine the system app opens instead.
    #[default]
    Builtin,
    /// The system's RDP app (Windows App, mstsc, Remmina, FreeRDP). Without one, a MyXterm tab opens instead.
    System,
}

/// "Option as Meta" (S14.02): which Option (Alt) key sends ESC + key in a terminal instead of its composed character
/// (Option+B: ESC b, not ∫). Off by default: Option then types the layout's characters (@, €, [ on many layouts).
/// Left and Right are macOS only (the app can tell the sides apart there); elsewhere the setting is Off or Both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum OptionAsMeta {
    #[default]
    Off,
    Left,
    Right,
    Both,
}

/// Middle-click paste (TERM-124). Right-click copy/paste is always enabled; this setting controls middle click.
/// Legacy RightClick/Both values are retained so existing settings files still deserialize.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum MousePaste {
    #[default]
    Off,
    RightClick,
    MiddleClick,
    Both,
}

impl MousePaste {
    pub const ALL: [MousePaste; 4] = [
        MousePaste::Off,
        MousePaste::RightClick,
        MousePaste::MiddleClick,
        MousePaste::Both,
    ];

    /// Whether this choice pastes on a right click (`right`) or on a middle click (`!right`).
    pub fn pastes_on(self, right: bool) -> bool {
        match self {
            MousePaste::Off => false,
            MousePaste::RightClick => right,
            MousePaste::MiddleClick => !right,
            MousePaste::Both => true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    /// Window position, size, and maximize state from the last normal close.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_geometry: Option<WindowGeometry>,
    /// Sessions sidebar width in logical pixels; constrained to the shipped width through twice that width.
    #[serde(default = "default_sidebar_width")]
    pub sidebar_width: u16,
    /// SFTP dock width in logical pixels; constrained to the shipped width through twice that width.
    #[serde(default = "default_files_width")]
    pub files_width: u16,
    #[serde(default)]
    pub theme: ThemeChoice,
    /// The command bar is a layout row (pinned) or hidden until asked for (unpinned). Pinned on first run.
    #[serde(default = "yes")]
    pub command_bar_pinned: bool,
    /// Words beside the command bar's icons.
    #[serde(default = "yes")]
    pub command_bar_labels: bool,
    /// Ids of the sessions opened most recently, newest first (at most [`RECENT_MAX`]). Ids only, no secrets.
    #[serde(default)]
    pub recent: Vec<String>,
    /// SSH tabs open the Files dock by themselves once SFTP is up on their connection (MobaXterm behaviour). Devices
    /// without SFTP (switches, routers) keep it closed and quiet.
    #[serde(default = "yes")]
    pub files_auto_open: bool,
    /// Ids of the saved sessions whose server had SFTP the last time it answered (at most
    /// `files_auto::SEEN_MAX`): their tabs open with the Files column already in place, so it never appears
    /// under a running program. Ids only, no host names, no secrets.
    #[serde(default)]
    pub files_seen: Vec<String>,
    /// Keyword highlighting of terminal output (TERM-015): errors, warnings, state changes, quiet timestamps.
    #[serde(default = "yes")]
    pub highlight_output: bool,
    /// The Rich profile (ENV_COLOUR_R1 §4.2): also addresses, interface names, URLs and generic success words.
    #[serde(default)]
    pub highlight_rich: bool,
    /// Session logging (TERM-014), the `[logging]` table.
    #[serde(default)]
    pub logging: LogSettings,
    /// Sessions-tree folders the user collapsed (paths). View state is per user and machine, never in
    /// `sessions.toml` (SESSION_TREE_R1 §1.1). `None` until the user first collapses or expands a folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collapsed_folders: Option<Vec<Vec<String>>>,
    /// "Lock arrangement" (SESSION_TREE_R1 §2.3): no drag, cut/paste, rename or delete in the Sessions tree.
    #[serde(default)]
    pub lock_arrangement: bool,
    /// "RDP client" (PROTO-003): MyXterm's own RDP tab (default) or the system's RDP app. A session's own "Open in"
    /// choice wins over this. The older `rdp_in_tab` switch (default off) is no longer read.
    #[serde(default)]
    pub rdp_client: RdpClient,
    /// "Copy on select" (TERM-124, PuTTY style): text selected with the mouse in a terminal goes to the clipboard
    /// when the button is released. Off by default.
    #[serde(default)]
    pub copy_on_select: bool,
    /// Middle-click paste (TERM-124). Right-click copy/paste is always active.
    #[serde(default)]
    pub mouse_paste: MousePaste,
    /// Ask Bash Readline to clear paste highlighting. Keeps the original `plain_paste` settings key.
    #[serde(default)]
    pub plain_paste: bool,
    /// "Clipboard in RDP tabs" (docs/design/RDP_CLIPBOARD.md §6). Off: the clipboard channel isn't registered.
    #[serde(default = "yes")]
    pub rdp_clipboard: bool,
    /// Workspaces (WS-001): reopen the tabs of the last run as cold tabs (nothing connects). Off by default; turning it
    /// off deletes `last-session.toml`.
    #[serde(default)]
    pub restore_last_session: bool,
    /// "Option as Meta" (macOS) / "Alt as Meta" (Windows, Linux) in terminals. Off by default.
    #[serde(default)]
    pub option_as_meta: OptionAsMeta,
    /// Restored and bulk-opened cold tabs that are eligible (no PROD, no startup command, saved sessions only) connect
    /// by themselves, a few at a time. Off by default; PROD never connects by itself.
    #[serde(default)]
    pub connect_restored: bool,
    /// "Open all" / "Open selected" (SESS-102) open cold tabs instead of connecting. Off by default.
    #[serde(default)]
    pub open_many_cold: bool,
    /// Ask before quitting while sessions or background work are active. On by default.
    #[serde(default = "yes")]
    pub confirm_quit: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowGeometry {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub maximized: bool,
}

impl WindowGeometry {
    pub fn valid(self) -> bool {
        (-100_000..=100_000).contains(&self.x)
            && (-100_000..=100_000).contains(&self.y)
            && (480..=10_000).contains(&self.width)
            && (300..=10_000).contains(&self.height)
    }
}

pub const SIDEBAR_WIDTH_MIN: u16 = 260;
pub const SIDEBAR_WIDTH_MAX: u16 = SIDEBAR_WIDTH_MIN * 2;
pub const FILES_WIDTH_MIN: u16 = 380;
pub const FILES_WIDTH_MAX: u16 = FILES_WIDTH_MIN * 2;

fn default_sidebar_width() -> u16 {
    SIDEBAR_WIDTH_MIN
}

fn default_files_width() -> u16 {
    FILES_WIDTH_MIN
}

/// Session log format (see `myxterm_sessionlog::Format`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum LogFormat {
    #[default]
    Plain,
    Raw,
}

/// Per-line timestamps in plain logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum LogStamps {
    #[default]
    Off,
    Local,
    Utc,
}

/// Rotation sizes offered in Settings, in MB (0 = never rotate).
pub const LOG_ROTATE_MB: [u32; 4] = [0, 10, 100, 1000];

/// Session logging preferences. Off by default; nothing here is a secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LogSettings {
    /// Every new terminal pane starts logging (Pane → Start or stop logging works either way).
    pub enabled: bool,
    /// Log folder; empty = `<data dir>/logs`. `~/` means the home folder.
    pub folder: String,
    pub template: String,
    pub format: LogFormat,
    pub timestamps: LogStamps,
    /// Start a new file after this many MB (0 = never).
    pub rotate_mb: u32,
    /// While logging is failed, nothing typed reaches the session until the user retries or stops logging.
    pub lock_input: bool,
    /// When the expanded file name exists: a new numbered file (default) or append (TERM-014, PuTTY parity).
    pub if_exists: myxterm_sessions::LogIfExists,
    /// Plain logs: header and footer lines (session, host, start and end time). On by default, so a new-file log is
    /// framed like an appended one (BUG-050); always on for appended logs. Stored as `header_footer`: the old key
    /// `header` holds the old default (`false`, saved in every settings file) that nobody chose, so it is ignored.
    #[serde(rename = "header_footer")]
    pub header: bool,
    /// A saved session's own folder inside the log folder (`[session.log] folder`, relative). Never saved here.
    #[serde(skip)]
    pub sub_folder: Option<String>,
    /// Continue this file (a reconnect of an appending pane). Never saved here.
    #[serde(skip)]
    pub resume: Option<PathBuf>,
}

impl Default for LogSettings {
    fn default() -> Self {
        LogSettings {
            enabled: false,
            folder: String::new(),
            template: myxterm_sessionlog::DEFAULT_TEMPLATE.to_string(),
            format: LogFormat::Plain,
            timestamps: LogStamps::Off,
            rotate_mb: 0,
            lock_input: false,
            if_exists: myxterm_sessions::LogIfExists::New,
            header: true,
            sub_folder: None,
            resume: None,
        }
    }
}

/// Where logs go when the folder setting is empty: `<data dir>/logs`, or `data/logs` beside a portable executable.
pub fn default_log_folder() -> Option<PathBuf> {
    myxterm_paths::logs_dir()
}

impl LogSettings {
    /// The log folder: [`LogSettings::base_root`], and inside it a saved session's own relative folder, if any.
    /// The home folder itself is never a log folder (a session file must not aim logs at `~`; review R1 M1).
    pub fn root(&self) -> Result<PathBuf, String> {
        let mut root = self.base_root()?;
        if let Some(sub) = &self.sub_folder {
            for piece in sub.split(['/', '\\']) {
                let p = myxterm_sessionlog::sanitize_piece(
                    piece.trim(),
                    myxterm_sessionlog::Os::CURRENT,
                );
                if !p.is_empty() && p != "." && p != ".." {
                    root.push(p);
                }
            }
        }
        if crate::platform::home_dir().is_some_and(|h| h == root) {
            return Err(
                "The log folder can't be the home folder itself: choose a folder inside it.".into(),
            );
        }
        Ok(root)
    }

    /// The folder the setting names (`~/` expanded; must be a full path) or the default under the data folder.
    pub fn base_root(&self) -> Result<PathBuf, String> {
        let f = self.folder.trim();
        if f.is_empty() {
            if myxterm_paths::ensure_writable().is_err() {
                return Err(
                    "The portable data folder is read-only, so logs can't be written there: choose a log folder in Settings."
                        .into(),
                );
            }
            return default_log_folder()
                .ok_or_else(|| "No home folder: choose a log folder in Settings.".to_string());
        }
        let p = match f.strip_prefix("~/").or_else(|| f.strip_prefix("~\\")) {
            Some(rest) => crate::platform::home_dir()
                .ok_or_else(|| "No home folder to expand ~ in the log folder.".to_string())?
                .join(rest),
            None => PathBuf::from(f),
        };
        if !p.is_absolute() {
            return Err("The log folder must be a full path (or start with ~/).".into());
        }
        Ok(p)
    }

    /// The logger configuration for a pane (the input lock is the pane session's own).
    pub fn config(
        &self,
        input_lock: Option<myxterm_terminal::InputLock>,
    ) -> Result<myxterm_sessionlog::Config, String> {
        myxterm_sessionlog::validate(&self.template).map_err(|e| {
            format!("Can't start logging: the file name template is invalid ({e}).")
        })?;
        Ok(myxterm_sessionlog::Config {
            root: self
                .root()
                .map_err(|e| format!("Can't start logging: {e}"))?,
            template: self.template.clone(),
            format: match self.format {
                LogFormat::Plain => myxterm_sessionlog::Format::Plain,
                LogFormat::Raw => myxterm_sessionlog::Format::Raw,
            },
            timestamps: match self.timestamps {
                LogStamps::Off => myxterm_sessionlog::Timestamps::Off,
                LogStamps::Local => myxterm_sessionlog::Timestamps::Local,
                LogStamps::Utc => myxterm_sessionlog::Timestamps::Utc,
            },
            rotate_bytes: (self.rotate_mb > 0).then(|| u64::from(self.rotate_mb) * 1_000_000),
            input_lock: if self.lock_input { input_lock } else { None },
            if_exists: match self.if_exists {
                myxterm_sessions::LogIfExists::New => myxterm_sessionlog::IfExists::New,
                myxterm_sessions::LogIfExists::Append => myxterm_sessionlog::IfExists::Append,
            },
            header: self.header,
            resume: self.resume.clone(),
        })
    }
}

/// Whether this run may write session logs: demo mode never does.
pub fn logging_allowed() -> Result<(), &'static str> {
    if std::env::var_os("MYXTERM_DEMO").is_some() {
        Err("Demo mode never writes session logs.")
    } else {
        Ok(())
    }
}

/// How many recent sessions the Hosts page shows.
pub const RECENT_MAX: usize = 6;

/// `id` becomes the newest recent session (deduplicated, capped).
pub fn push_recent(list: &mut Vec<String>, id: &str) {
    list.retain(|x| x != id);
    list.insert(0, id.to_string());
    list.truncate(RECENT_MAX);
}

fn yes() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            window_geometry: None,
            sidebar_width: default_sidebar_width(),
            files_width: default_files_width(),
            theme: ThemeChoice::default(),
            command_bar_pinned: true,
            command_bar_labels: true,
            files_auto_open: true,
            files_seen: Vec::new(),
            highlight_output: true,
            highlight_rich: false,
            recent: Vec::new(),
            logging: LogSettings::default(),
            collapsed_folders: None,
            lock_arrangement: false,
            rdp_client: RdpClient::Builtin,
            copy_on_select: false,
            mouse_paste: MousePaste::Off,
            plain_paste: false,
            rdp_clipboard: true,
            restore_last_session: false,
            option_as_meta: OptionAsMeta::Off,
            connect_restored: false,
            open_many_cold: false,
            confirm_quit: true,
        }
    }
}

fn path() -> Option<PathBuf> {
    if std::env::var_os("MYXTERM_DEMO").is_some() {
        return None; // demo mode never persists preferences
    }
    myxterm_sessions::data_dir().map(|d| d.join("settings.toml"))
}

/// `settings.toml` as this process last read or wrote it.
pub struct SettingsFile {
    path: PathBuf,
    /// The file on disk as last read or written here, and its keys (some may be ones this build doesn't know).
    disk: myxterm_paths::store::Fingerprint,
    disk_table: toml::Table,
    /// What this window's preferences were when last read or written: a key whose value is still this one was not
    /// changed here, so a save leaves the value on disk alone.
    base: toml::Table,
    /// Saving is off (the file couldn't be read or set aside): never overwrite what we couldn't keep.
    blocked: bool,
}

fn to_table(s: &Settings) -> toml::Table {
    toml::Table::try_from(s).unwrap_or_default()
}

/// Every key of `disk` that this build can read; the keys it can't, as `key` or `table.key`.
fn lenient(disk: &toml::Table) -> (Settings, Vec<String>) {
    let mut good = toml::Table::new();
    let mut bad = Vec::new();
    let ok = |t: &toml::Table| t.clone().try_into::<Settings>().is_ok();
    for (k, v) in disk {
        let mut try_it = good.clone();
        try_it.insert(k.clone(), v.clone());
        if ok(&try_it) {
            good = try_it;
            continue;
        }
        // A table (`[logging]`): keep each of its keys that reads.
        if let toml::Value::Table(sub) = v {
            let mut kept = toml::Table::new();
            for (sk, sv) in sub {
                let mut t = kept.clone();
                t.insert(sk.clone(), sv.clone());
                let mut try_it = good.clone();
                try_it.insert(k.clone(), toml::Value::Table(t.clone()));
                if ok(&try_it) {
                    kept = t;
                } else {
                    bad.push(format!("{k}.{sk}"));
                }
            }
            good.insert(k.clone(), toml::Value::Table(kept));
        } else {
            bad.push(k.clone());
        }
    }
    (good.try_into().unwrap_or_default(), bad)
}

/// Three-way merge of preference tables: theirs (on disk now), with every key ours changed since `base` set to
/// ours. Tables merge key by key.
fn merge_tables(base: &toml::Table, ours: &toml::Table, theirs: &toml::Table) -> toml::Table {
    let mut out = theirs.clone();
    // Cleared here (an `Option` set back to `None` serialises as nothing): cleared there too, unless changed there.
    for (k, bv) in base {
        if !ours.contains_key(k) && theirs.get(k) == Some(bv) {
            out.remove(k);
        }
    }
    for (k, ov) in ours {
        let bv = base.get(k);
        if bv == Some(ov) {
            continue; // not changed here: the disk's value stays
        }
        match (ov, bv, theirs.get(k)) {
            (toml::Value::Table(o), Some(toml::Value::Table(b)), Some(toml::Value::Table(t))) => {
                out.insert(k.clone(), toml::Value::Table(merge_tables(b, o, t)));
            }
            _ => {
                out.insert(k.clone(), ov.clone());
            }
        }
    }
    out
}

const HEADER: &str = "# MyXterm preferences\n\n";

fn parse_table(bytes: &[u8]) -> Result<toml::Table, String> {
    std::str::from_utf8(bytes)
        .map_err(|e| e.to_string())
        .and_then(|t| t.parse::<toml::Table>().map_err(|e| e.to_string()))
}

/// "Some preferences couldn't be read…", naming session logging when one of its keys is among them.
fn unreadable_notice(name: &str, bad: &[String]) -> String {
    let logging = if bad
        .iter()
        .any(|k| k == "logging" || k.starts_with("logging."))
    {
        " Session logging settings are among them: check Settings → Logging."
    } else {
        ""
    };
    format!(
        "Some preferences in {name} couldn't be read and use their defaults here: {}. The file keeps them.{logging}",
        bad.join(", ")
    )
}

/// `<file>.<what>-<local time>`, with `-2`, `-3`… if that name is taken.
fn free_name(path: &std::path::Path, what: &str) -> PathBuf {
    let stem = format!(
        "{}.{what}-{}",
        path.file_name().unwrap_or_default().to_string_lossy(),
        jiff::ZonedDateTime::now().strftime("%Y%m%d-%H%M%S")
    );
    let mut p = path.with_file_name(&stem);
    let mut n = 2;
    while std::fs::symlink_metadata(&p).is_ok() {
        p = path.with_file_name(format!("{stem}-{n}"));
        n += 1;
    }
    p
}

impl SettingsFile {
    /// Reads `path`. Returns the preferences and, when something went wrong, a notice for a lasting banner.
    pub fn open(path: PathBuf) -> (SettingsFile, Settings, Option<String>) {
        let mut f = SettingsFile {
            path,
            disk: myxterm_paths::store::Fingerprint::MISSING,
            disk_table: toml::Table::new(),
            base: toml::Table::new(),
            blocked: false,
        };
        let name = f.path.display().to_string();
        let bytes = match myxterm_paths::store::read(&f.path) {
            Ok(b) => b,
            Err(e) => {
                f.blocked = true;
                let s = Settings::default();
                return (
                    f,
                    s,
                    Some(format!(
                        "Preferences couldn't be read ({name}: {e}). MyXterm started with defaults and won't save preferences in this run, so the file stays as it is. Session logging is off unless a session turns it on."
                    )),
                );
            }
        };
        f.disk = myxterm_paths::store::Fingerprint::of(bytes.as_deref());
        let bak = myxterm_paths::store::backup_path(&f.path);
        let Some(bytes) = bytes else {
            // Missing beside a backup (an interrupted save on a stick without atomic rename): the backup.
            if let Some((s, notice)) = f.load_backup(&bak) {
                return (
                    f,
                    s,
                    Some(format!(
                        "{name} was missing; preferences were restored from {}{notice}. Check Settings, including session logging.",
                        bak.display()
                    )),
                );
            }
            let s = Settings::default();
            f.base = to_table(&s);
            return (f, s, None);
        };
        match parse_table(&bytes) {
            Ok(t) => {
                let (s, bad) = lenient(&t);
                f.base = to_table(&s);
                f.disk_table = t;
                let notice = (!bad.is_empty()).then(|| unreadable_notice(&name, &bad));
                (f, s, notice)
            }
            Err(why) => {
                let aside = free_name(&f.path, "damaged");
                if let Err(e) = std::fs::rename(&f.path, &aside) {
                    f.blocked = true;
                    let s = Settings::default();
                    return (
                        f,
                        s,
                        Some(format!(
                            "Preferences were damaged ({why}) and couldn't be set aside ({e}). MyXterm started with defaults and won't save preferences in this run: session logging is off unless a session turns it on."
                        )),
                    );
                }
                f.disk = myxterm_paths::store::Fingerprint::MISSING;
                if let Some((s, notice)) = f.load_backup(&bak) {
                    return (
                        f,
                        s,
                        Some(format!(
                            "Preferences were damaged ({why}) and were kept as {}. The previous version ({}) was loaded instead{notice}: check Settings, including session logging.",
                            aside.display(),
                            bak.display()
                        )),
                    );
                }
                let s = Settings::default();
                f.base = to_table(&s);
                (
                    f,
                    s,
                    Some(format!(
                        "Preferences were damaged ({why}) and were kept as {}. MyXterm started with default preferences: session logging is off until you turn it on again in Settings → Logging.",
                        aside.display()
                    )),
                )
            }
        }
    }

    /// The preferences in the backup, if it reads; the main file is treated as missing (its keys come from there).
    fn load_backup(&mut self, bak: &std::path::Path) -> Option<(Settings, String)> {
        let t = parse_table(&std::fs::read(bak).ok()?).ok()?;
        let (s, bad) = lenient(&t);
        self.base = to_table(&s);
        self.disk_table = t;
        let note = if bad.is_empty() {
            String::new()
        } else {
            format!(" ({} unreadable there)", bad.join(", "))
        };
        Some((s, note))
    }

    /// Writes `s`: the keys changed here since the last read or write, on top of the file as it is now.
    pub fn save(&mut self, s: &Settings) -> std::io::Result<()> {
        if self.blocked {
            return Ok(()); // the lasting banner says why
        }
        let ours = toml::Table::try_from(s).map_err(std::io::Error::other)?;
        let path = self.path.clone();
        let mut written = None;
        let disk = myxterm_paths::store::save_checked(&self.path, self.disk, true, |on_disk| {
            use myxterm_paths::store::OnDisk;
            let table = match on_disk {
                // Keys this window didn't change keep the disk's value, including keys this build doesn't know.
                OnDisk::Unchanged => merge_tables(&self.base, &ours, &self.disk_table),
                OnDisk::Changed(Some(b)) => {
                    let theirs = parse_table(&b).map_err(|e| {
                        std::io::Error::other(format!(
                            "{} was changed by another program and can't be read ({e}); it was left as it is",
                            path.display()
                        ))
                    })?;
                    merge_tables(&self.base, &ours, &theirs)
                }
                // The file went away meanwhile: all of this window's preferences (never only the changed keys, or
                // logging would read as off next time), plus the keys this build doesn't know.
                OnDisk::Changed(None) => {
                    let mut t = ours.clone();
                    for (k, v) in &self.disk_table {
                        t.entry(k.clone()).or_insert_with(|| v.clone());
                    }
                    t
                }
            };
            let text = toml::to_string_pretty(&table).map_err(std::io::Error::other)?;
            written = Some(table);
            Ok::<_, std::io::Error>(format!("{HEADER}{text}").into_bytes())
        })?;
        self.disk = disk;
        self.disk_table = written.unwrap_or_default();
        self.base = ours;
        Ok(())
    }
}

static FILE: std::sync::Mutex<Option<SettingsFile>> = std::sync::Mutex::new(None);

/// Loads the preferences at start-up (once). The notice, if any, goes into a banner that stays until dismissed.
pub fn load() -> (Settings, Option<String>) {
    let Some(p) = path() else {
        return (Settings::default(), None);
    };
    let (f, s, notice) = SettingsFile::open(p);
    *FILE.lock().unwrap_or_else(|e| e.into_inner()) = Some(f);
    (s, notice)
}

/// The theme saved on disk (read only, for "follow system" re-checks). Defaults on any problem.
pub fn saved_theme() -> ThemeChoice {
    path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| t.parse::<toml::Table>().ok())
        .map(|t| lenient(&t).0.theme)
        .unwrap_or_default()
}

/// Window geometry is needed before GPUI creates the main window. Read only the preferences file here; the full
/// settings load still happens once the Workspace is constructed.
pub fn startup_window_geometry() -> Option<WindowGeometry> {
    let path = path()?;
    let bytes = std::fs::read(path).ok()?;
    let table = parse_table(&bytes).ok()?;
    lenient(&table)
        .0
        .window_geometry
        .filter(|geometry| geometry.valid())
}

/// Writes `settings.toml` (see the module notes). A read-only portable folder saves nothing (the startup banner says so).
pub fn save(s: &Settings) -> std::io::Result<()> {
    if myxterm_paths::ensure_writable().is_err() {
        return Ok(());
    }
    let mut g = FILE.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_none() {
        let Some(p) = path() else { return Ok(()) };
        *g = Some(SettingsFile::open(p).0);
    }
    g.as_mut().map_or(Ok(()), |f| f.save(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_choice_round_trips_and_defaults_to_system() {
        let s: Settings = toml::from_str("").expect("empty");
        assert_eq!(s.theme, ThemeChoice::System);
        let s: Settings = toml::from_str("theme = \"high-contrast\"").expect("hc");
        assert_eq!(s.theme, ThemeChoice::HighContrast);
        let back = toml::to_string(&s).expect("ser");
        assert!(back.contains("high-contrast"));
        let s: Settings = toml::from_str("theme = \"darcula\"").expect("Darcula");
        assert_eq!(s.theme, ThemeChoice::Darcula);
        assert!(
            toml::to_string(&s)
                .expect("ser")
                .contains("theme = \"darcula\"")
        );
    }

    #[test]
    fn window_geometry_and_sidebar_width_round_trip_and_old_settings_get_safe_defaults() {
        let old: Settings = toml::from_str("theme = \"dark\"").expect("old settings");
        assert_eq!(old.window_geometry, None);
        assert_eq!(old.sidebar_width, SIDEBAR_WIDTH_MIN);
        assert_eq!(old.files_width, FILES_WIDTH_MIN);
        assert!(old.confirm_quit);

        let mut settings = Settings::default();
        settings.window_geometry = Some(WindowGeometry {
            x: -120,
            y: 80,
            width: 1440,
            height: 900,
            maximized: true,
        });
        settings.sidebar_width = SIDEBAR_WIDTH_MAX;
        settings.files_width = FILES_WIDTH_MAX;
        let encoded = toml::to_string(&settings).expect("serialize");
        let decoded: Settings = toml::from_str(&encoded).expect("deserialize");
        assert_eq!(decoded.window_geometry, settings.window_geometry);
        assert_eq!(decoded.sidebar_width, SIDEBAR_WIDTH_MAX);
        assert_eq!(decoded.files_width, FILES_WIDTH_MAX);
        assert!(decoded.window_geometry.unwrap().valid());
        assert!(
            !WindowGeometry {
                width: 400,
                ..decoded.window_geometry.unwrap()
            }
            .valid()
        );
    }

    #[test]
    fn quit_confirmation_defaults_on_and_can_be_disabled_persistently() {
        let old: Settings = toml::from_str("theme = \"dark\"").expect("old settings");
        assert!(old.confirm_quit);
        let disabled = Settings {
            confirm_quit: false,
            ..Settings::default()
        };
        let decoded: Settings =
            toml::from_str(&toml::to_string(&disabled).expect("serialize")).expect("deserialize");
        assert!(!decoded.confirm_quit);
    }

    /// Discussion #89: RDP opens in the built-in client by default; a file from before the setting (with or without
    /// the old experimental switch) reads as built-in, and the choice round-trips.
    #[test]
    fn rdp_client_defaults_to_built_in_and_round_trips() {
        assert_eq!(Settings::default().rdp_client, RdpClient::Builtin);
        let s: Settings = toml::from_str("rdp_in_tab = false").expect("old file");
        assert_eq!(s.rdp_client, RdpClient::Builtin);
        let s: Settings = toml::from_str("rdp_client = \"system\"").expect("system");
        assert_eq!(s.rdp_client, RdpClient::System);
        let back = toml::to_string(&s).expect("ser");
        assert!(back.contains("rdp_client = \"system\""), "{back}");
        assert!(!back.contains("rdp_in_tab"));
    }

    /// Discussion #90: copy on select and mouse paste are opt-in on every OS and round-trip.
    #[test]
    fn copy_on_select_and_mouse_paste_are_off_by_default_and_round_trip() {
        let d = Settings::default();
        assert!(!d.copy_on_select);
        assert_eq!(d.mouse_paste, MousePaste::Off);
        let s: Settings = toml::from_str("theme = \"dark\"").expect("old file");
        assert!(!s.copy_on_select && s.mouse_paste == MousePaste::Off);
        let s: Settings =
            toml::from_str("copy_on_select = true\nmouse_paste = \"right-click\"").expect("on");
        assert!(s.copy_on_select);
        assert_eq!(s.mouse_paste, MousePaste::RightClick);
        let back = toml::to_string(&s).expect("ser");
        assert!(back.contains("mouse_paste = \"right-click\""), "{back}");
        // Which button pastes.
        assert!(!MousePaste::Off.pastes_on(true) && !MousePaste::Off.pastes_on(false));
        assert!(MousePaste::RightClick.pastes_on(true) && !MousePaste::RightClick.pastes_on(false));
        assert!(
            !MousePaste::MiddleClick.pastes_on(true) && MousePaste::MiddleClick.pastes_on(false)
        );
        assert!(MousePaste::Both.pastes_on(true) && MousePaste::Both.pastes_on(false));
    }

    #[test]
    fn recent_sessions_are_newest_first_unique_and_capped() {
        let mut r = Vec::new();
        for id in ["a", "b", "c", "a", "d", "e", "f", "g"] {
            push_recent(&mut r, id);
        }
        assert_eq!(r, ["g", "f", "e", "d", "a", "c"]);
        let s: Settings = toml::from_str("").expect("empty");
        assert!(s.recent.is_empty());
    }

    #[test]
    fn command_bar_is_pinned_with_labels_by_default_and_round_trips() {
        let s: Settings = toml::from_str("theme = \"dark\"").expect("old file");
        assert!(
            s.command_bar_pinned && s.command_bar_labels,
            "files from before the bar keep it visible"
        );
        assert_eq!(Settings::default(), toml::from_str("").expect("empty"));
        let off = Settings {
            command_bar_pinned: false,
            command_bar_labels: false,
            ..Settings::default()
        };
        let back: Settings = toml::from_str(&toml::to_string(&off).expect("ser")).expect("de");
        assert_eq!(back, off);
    }

    #[test]
    fn collapsed_folders_are_absent_until_used_and_round_trip() {
        let old: Settings = toml::from_str("theme = \"dark\"").expect("old file");
        assert_eq!(old.collapsed_folders, None);
        assert!(!toml::to_string(&old).expect("ser").contains("collapsed"));
        let s = Settings {
            collapsed_folders: Some(vec![
                vec!["DC-East".into()],
                vec!["DC-East".into(), "Firewalls".into()],
            ]),
            ..Settings::default()
        };
        let back: Settings = toml::from_str(&toml::to_string(&s).expect("ser")).expect("de");
        assert_eq!(back, s);
    }

    #[test]
    fn files_auto_open_is_on_by_default_and_round_trips() {
        let old: Settings =
            toml::from_str("theme = \"dark\"\ncommand_bar_pinned = false").expect("old file");
        assert!(
            old.files_auto_open,
            "files from before the setting open Files automatically"
        );
        assert!(Settings::default().files_auto_open);
        let off = Settings {
            files_auto_open: false,
            ..Settings::default()
        };
        let text = toml::to_string(&off).expect("ser");
        assert!(text.contains("files_auto_open = false"), "{text}");
        let back: Settings = toml::from_str(&text).expect("de");
        assert_eq!(back, off);
    }

    #[test]
    fn logging_is_off_by_default_and_round_trips() {
        let old: Settings = toml::from_str("theme = \"dark\"").expect("old file");
        assert!(
            !old.logging.enabled,
            "files from before logging never start logging"
        );
        assert_eq!(old.logging, LogSettings::default());
        assert_eq!(old.logging.template, myxterm_sessionlog::DEFAULT_TEMPLATE);
        let on = Settings {
            logging: LogSettings {
                enabled: true,
                folder: "~/MyXterm logs".into(),
                template: "{host}_{date}.log".into(),
                format: LogFormat::Raw,
                timestamps: LogStamps::Utc,
                rotate_mb: 100,
                lock_input: true,
                if_exists: myxterm_sessions::LogIfExists::Append,
                header: true,
                ..LogSettings::default()
            },
            ..Settings::default()
        };
        let text = toml::to_string(&on).expect("ser");
        assert!(text.contains("[logging]"), "{text}");
        let back: Settings = toml::from_str(&text).expect("de");
        assert_eq!(back, on);
        // A partial table keeps the defaults for the rest.
        let partial: Settings = toml::from_str("[logging]\nenabled = true").expect("partial");
        assert!(partial.logging.enabled);
        assert_eq!(
            partial.logging.template,
            myxterm_sessionlog::DEFAULT_TEMPLATE
        );
    }

    #[test]
    fn the_log_folder_is_a_full_path_and_the_config_follows_the_settings() {
        let mut l = LogSettings {
            folder: "relative/logs".into(),
            ..LogSettings::default()
        };
        assert!(l.root().is_err());
        if crate::platform::home_dir().is_some() {
            l.folder = "~/logs".into();
            assert!(l.root().expect("home").ends_with("logs"));
        }
        let abs = std::env::temp_dir().join("myxterm-logs");
        l.folder = abs.to_string_lossy().into_owned();
        assert_eq!(l.root().expect("abs"), abs);
        let lock = myxterm_terminal::InputLock::default();
        let c = l.config(Some(lock.clone())).expect("config");
        assert!(c.input_lock.is_none(), "lock only when asked for");
        assert_eq!(c.rotate_bytes, None);
        l.lock_input = true;
        l.rotate_mb = 10;
        l.format = LogFormat::Raw;
        let c = l.config(Some(lock)).expect("config");
        assert!(c.input_lock.is_some());
        assert_eq!(c.rotate_bytes, Some(10_000_000));
        assert_eq!(c.format, myxterm_sessionlog::Format::Raw);
        l.template = "{nope}".into();
        assert!(
            l.config(None)
                .expect_err("bad template")
                .contains("template")
        );
    }

    /// Plain logs are framed by a header and a footer line in every "if the file exists" mode, not only when
    /// appending (QA S9.01: a "New file with a number" log had neither). Files saved by earlier versions stored the
    /// old default (`header = false`, never shown as a choice anyone made) under the old key; that value is not
    /// carried over. A choice saved under the new key is kept.
    #[test]
    fn plain_logs_have_header_and_footer_lines_in_every_mode() {
        let abs = std::env::temp_dir().join("myxterm-logs");
        for if_exists in [
            myxterm_sessions::LogIfExists::New,
            myxterm_sessions::LogIfExists::Append,
        ] {
            let l = LogSettings {
                folder: abs.to_string_lossy().into_owned(),
                if_exists,
                ..LogSettings::default()
            };
            assert!(
                l.config(None).expect("config").writes_header(),
                "{if_exists:?}"
            );
        }
        let old: Settings =
            toml::from_str("[logging]\nenabled = true\nheader = false").expect("old file");
        assert!(old.logging.header, "the old default is not carried over");
        let off = Settings {
            logging: LogSettings {
                header: false,
                ..LogSettings::default()
            },
            ..Settings::default()
        };
        let text = toml::to_string(&off).expect("ser");
        let back: Settings = toml::from_str(&text).expect("de");
        assert!(!back.logging.header, "a choice made now is kept: {text}");
        // Raw logs stay byte-identical: no header there.
        let raw = LogSettings {
            folder: abs.to_string_lossy().into_owned(),
            format: LogFormat::Raw,
            ..LogSettings::default()
        };
        assert!(!raw.config(None).expect("config").writes_header());
    }

    /// A saved session's relative folder lands inside the log folder and can't climb out; the home folder itself is
    /// refused (SESSION_LOGGING_R1 M1).
    #[test]
    fn a_session_folder_stays_inside_the_log_folder() {
        let abs = std::env::temp_dir().join("myxterm-logs");
        let mut l = LogSettings {
            folder: abs.to_string_lossy().into_owned(),
            sub_folder: Some("../../DC-East/./Core/..".into()),
            ..LogSettings::default()
        };
        assert_eq!(l.root().expect("root"), abs.join("DC-East").join("Core"));
        if let Some(h) = crate::platform::home_dir() {
            l.folder = h.to_string_lossy().into_owned();
            l.sub_folder = None;
            assert!(l.root().is_err(), "the home folder itself");
            l.sub_folder = Some("logs".into());
            assert_eq!(l.root().expect("inside home"), h.join("logs"));
        }
    }

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "myxterm-settings-test-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).expect("mkdir");
        d
    }

    /// F-SEC-2: a damaged file is kept aside, never overwritten; the notice names logging; defaults are used.
    #[test]
    fn a_damaged_file_is_kept_and_reported_never_overwritten() {
        let d = dir("damaged");
        let p = d.join("settings.toml");
        let damaged = "theme = \"dark\"\n[logging\nenabled = true\n";
        std::fs::write(&p, damaged).expect("write");
        let (mut f, s, notice) = SettingsFile::open(p.clone());
        assert_eq!(s, Settings::default());
        let notice = notice.expect("a banner");
        assert!(
            notice.contains("damaged") && notice.contains("logging"),
            "{notice}"
        );
        let kept: Vec<_> = std::fs::read_dir(&d)
            .expect("ls")
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("settings.toml.damaged-")
            })
            .collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(
            std::fs::read_to_string(kept[0].path()).expect("read"),
            damaged
        );
        assert!(
            notice.contains(&kept[0].path().display().to_string()),
            "{notice}"
        );
        // Saving afterwards writes a fresh file and leaves the damaged copy alone.
        f.save(&s).expect("save");
        assert!(p.exists());
        assert_eq!(
            std::fs::read_to_string(kept[0].path()).expect("read"),
            damaged
        );
    }

    /// Group B R1 M1: a damaged file with a good backup loads the backup (logging stays on), still keeping the damaged
    /// copy; a missing file beside a backup loads the backup too. Group B R1 H2: a file that went away meanwhile is
    /// rewritten whole, never only the changed keys.
    #[test]
    fn the_backup_is_used_before_defaults_and_logging_survives() {
        let d = dir("backup");
        let p = d.join("settings.toml");
        let (mut f, mut s, _) = SettingsFile::open(p.clone());
        s.logging.enabled = true;
        f.save(&s).expect("first");
        s.theme = ThemeChoice::Dark;
        f.save(&s).expect("second: the first is now the backup");
        std::fs::write(&p, "not = [toml").expect("damage");
        let (_, loaded, notice) = SettingsFile::open(p.clone());
        let notice = notice.expect("notice");
        assert!(
            notice.contains("settings.toml.bak") && notice.contains("logging"),
            "{notice}"
        );
        assert!(loaded.logging.enabled, "the backup's logging setting");
        // Missing main file beside the backup.
        let (mut g, mut s2, notice) = SettingsFile::open(p.clone());
        assert!(notice.expect("notice").contains("missing"));
        assert!(s2.logging.enabled);
        // The file disappears while running; the next save writes everything, logging included.
        g.save(&s2).expect("save");
        std::fs::remove_file(&p).expect("rm");
        s2.highlight_rich = true;
        g.save(&s2).expect("save after the file went away");
        let (_, again, _) = SettingsFile::open(p);
        assert!(again.logging.enabled && again.highlight_rich);
    }

    /// A value this build can't read (a newer MyXterm's theme) costs that key only, never logging; the file keeps it.
    #[test]
    fn an_unreadable_value_costs_only_that_key() {
        let d = dir("lenient");
        let p = d.join("settings.toml");
        std::fs::write(
            &p,
            "theme = \"solarized\"\nfuture-key = 3\n[logging]\nenabled = true\nformat = \"xml\"\nrotate_mb = 10\n",
        )
        .expect("write");
        let (mut f, mut s, notice) = SettingsFile::open(p.clone());
        let notice = notice.expect("a notice");
        assert!(
            notice.contains("theme") && notice.contains("logging.format"),
            "{notice}"
        );
        assert!(s.logging.enabled, "logging stays on");
        assert_eq!(s.logging.rotate_mb, 10);
        assert_eq!(s.theme, ThemeChoice::System);
        s.files_auto_open = false;
        f.save(&s).expect("save");
        let text = std::fs::read_to_string(&p).expect("read");
        assert!(
            text.contains("solarized") && text.contains("future-key") && text.contains("xml"),
            "{text}"
        );
        assert!(text.contains("files_auto_open = false"), "{text}");
    }

    /// F-SEC-1: two windows changing different preferences keep both; the same one: the last change wins.
    #[test]
    fn two_windows_keep_each_others_changes() {
        let d = dir("two-windows");
        let p = d.join("settings.toml");
        let (mut a, mut sa, _) = SettingsFile::open(p.clone());
        a.save(&sa).expect("first save");
        let (mut b, mut sb, _) = SettingsFile::open(p.clone());
        sa.logging.enabled = true;
        sa.logging.rotate_mb = 100;
        a.save(&sa).expect("a turns logging on");
        sb.theme = ThemeChoice::Dark;
        b.save(&sb).expect("b changes the theme");
        let (_, disk, notice) = SettingsFile::open(p.clone());
        assert!(notice.is_none());
        assert!(disk.logging.enabled, "b's save turned a's logging off");
        assert_eq!(disk.logging.rotate_mb, 100);
        assert_eq!(disk.theme, ThemeChoice::Dark);
        // b changes another logging key: a's keys in the same table stay.
        sb.logging.lock_input = true;
        b.save(&sb).expect("b");
        let (_, disk, _) = SettingsFile::open(p);
        assert!(disk.logging.enabled && disk.logging.lock_input);
        assert_eq!(disk.logging.rotate_mb, 100);
    }
}
