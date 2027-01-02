//! Edit a remote file in a local text editor, safe save (SFTP-006, issue #270; review SFTP_EDIT_R1): the desktop
//! half. The engine (`myxterm_files::Files::download_edit` / `upload_edit`) copies and checks; this module keeps the
//! copies and knows when one changed.
//!
//! - **Private folder** (R1 B3, M9): `<edit dir>/<random 128-bit hex>/f/<name>` with a manifest `edit.json` beside
//!   `f/` and a `lock` file a running MyXterm holds locked for as long as it tracks the copy. Folders are created 0700
//!   and files 0600 at creation (Unix), the file itself exclusively by the engine. The edit dir must be a real
//!   folder owned by this user: a link or someone else's folder is refused. It is excluded from Time Machine
//!   (macOS) and from content indexing (Windows), and its name ends in `.noindex` (Spotlight).
//! - **Clean or dirty** is decided by the SHA-256 of the copy against the baseline (what the server has, as last
//!   downloaded or uploaded), never by a timer: a clean copy is deleted when tracking stops, at close and at the next
//!   start; a dirty one (or one that can't be read) is only ever deleted by an explicit Discard.
//! - **Change detection** has no polling and no file watcher (R1 Q3, S10): tracked copies are looked at when the
//!   window becomes active, when the Files panel takes the keyboard, on "Check now" and before a close or quit. A
//!   missing copy means "look again later" (an editor in the middle of a save-by-rename, S1); only a changed SHA-256
//!   asks (S2).
//!
//! Logs and errors name a copy "edit #n", never its contents or path (S9).

use myxterm_files::{EditBaseline, EditQuestionKind};
use myxterm_l10n::tr;
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

/// At most this many files tracked per connection (S8; bounded like the other queues).
pub(crate) const MAX_TRACKED: usize = 20;
/// The manifest beside `f/`.
pub(crate) const MANIFEST: &str = "edit.json";
/// Held locked by the MyXterm that tracks the copy: a start-up sweep of another running MyXterm never touches it.
const LOCK: &str = "lock";
/// The copy lives in this sub-folder, so a remote file named `edit.json` or `lock` can't collide.
const FILES: &str = "f";

// ---------- The "Edit with" setting ----------

static EDIT_WITH: Mutex<String> = Mutex::new(String::new());
static OWN_EDITOR: AtomicBool = AtomicBool::new(false);

/// Settings › Files › Edit files in: F4 opens the user's own editor, not a tab (SFTP-111).
pub(crate) fn set_own_editor(on: bool) {
    OWN_EDITOR.store(on, Ordering::Relaxed);
}

pub(crate) fn own_editor() -> bool {
    OWN_EDITOR.load(Ordering::Relaxed)
}

/// Settings › Files › Edit with: a command (empty = the system's text editor).
pub(crate) fn set_edit_with(command: &str) {
    *EDIT_WITH.lock().unwrap_or_else(|e| e.into_inner()) = command.trim().to_string();
}

pub(crate) fn edit_with() -> String {
    EDIT_WITH.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// At most this many editors by file type (issue #437).
pub(crate) const MAX_EDIT_RULES: usize = 16;

/// An editor for some file types: the types as typed ("yaml, .yml, Dockerfile") and the command, checked and run like
/// "Edit with".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct EditRule {
    pub types: String,
    pub command: String,
}

static EDIT_RULES: Mutex<Vec<EditRule>> = Mutex::new(Vec::new());

/// The rules as settings.toml keeps them: "yaml, yml = code --wait". A line without `=` names no editor and is left
/// out.
pub(crate) fn set_edit_rules(lines: &[String]) {
    let rules = lines
        .iter()
        .filter_map(|l| {
            let (types, command) = l.split_once('=')?;
            Some(EditRule {
                types: types.trim().into(),
                command: command.trim().into(),
            })
        })
        .take(MAX_EDIT_RULES)
        .collect();
    *EDIT_RULES.lock().unwrap_or_else(|e| e.into_inner()) = rules;
}

/// One rule as settings.toml keeps it. `None`: nothing typed yet.
pub(crate) fn edit_rule_line(types: &str, command: &str) -> Option<String> {
    let types = types.replace('=', " ");
    let (types, command) = (types.trim(), command.trim());
    (!types.is_empty() || !command.is_empty()).then(|| format!("{types} = {command}"))
}

pub(crate) fn edit_rules() -> Vec<EditRule> {
    EDIT_RULES.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub(crate) fn edit_rule_lines() -> Vec<String> {
    edit_rules()
        .iter()
        .filter_map(|r| edit_rule_line(&r.types, &r.command))
        .collect()
}

/// The "Edit with" command for a file: of the rule that names its type, else the one for all files.
pub(crate) fn editor_for(name: &str) -> String {
    pick_editor(&edit_rules(), name).unwrap_or_else(edit_with)
}

/// The command of the rule that fits `name` most closely: "tar.gz" before "gz", the whole name ("Dockerfile", ".env")
/// before both. Case doesn't matter; "yml", ".yml" and "*.yml" mean the same. A rule without a command doesn't count.
fn pick_editor(rules: &[EditRule], name: &str) -> Option<String> {
    let name = name.to_lowercase();
    let mut best: Option<(usize, &str)> = None;
    for r in rules.iter().filter(|r| !r.command.is_empty()) {
        for t in r
            .types
            .split([',', ';', ' '])
            .map(|t| t.trim().trim_start_matches('*').to_lowercase())
        {
            let ext = t.trim_start_matches('.');
            let fits =
                !ext.is_empty() && (name == t || name == ext || name.ends_with(&format!(".{ext}")));
            if fits && best.is_none_or(|(n, _)| ext.len() > n) {
                best = Some((ext.len(), &r.command));
            }
        }
    }
    best.map(|(_, c)| c.to_string())
}

// ---------- Names ----------

/// Names that usually hold secrets (S4): a note says an unencrypted copy stays on this computer.
pub(crate) fn looks_secret(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.starts_with("id_")
        || n.ends_with(".pem")
        || n.ends_with(".key")
        || n == ".env"
        || n.starts_with(".env.")
        || n == "shadow"
        || n == "gshadow"
}

/// The local copy's name: the remote name with its extension kept (editors pick syntax by it), made valid on every
/// file system (Windows' forbidden characters and reserved names, control characters, trailing dots and spaces) and
/// at most 120 characters. Cosmetic only: uploads go to the remote path kept in the baseline (R1 B2).
pub(crate) fn local_name(remote_name: &str) -> String {
    let mut s: String = remote_name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    while s.ends_with('.') || s.ends_with(' ') {
        s.pop();
    }
    if s.is_empty() || s == "." || s == ".." {
        s = "file".into();
    }
    if myxterm_files::windows_device_name(&s) {
        s.insert(0, '_');
    }
    const MAX: usize = 120;
    if s.chars().count() > MAX {
        let ext: String = match s.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() && ext.chars().count() <= 16 => format!(".{ext}"),
            _ => String::new(),
        };
        let keep = MAX - ext.chars().count();
        s = s.chars().take(keep).collect::<String>() + &ext;
    }
    s
}

pub(crate) fn random_hex() -> io::Result<String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

fn is_copy_dir_name(name: &str) -> bool {
    name.len() == 32
        && name
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

// ---------- The private folder ----------

fn private_dir_builder() -> std::fs::DirBuilder {
    #[allow(unused_mut)]
    let mut b = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b
}

fn private_file(path: &Path) -> io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path)
}

/// Makes sure `root` (the edit dir) is a real folder, private to this user: created 0700 (and excluded from backups
/// and indexing) when missing; a link, or anything that isn't a folder, is refused (R1 M9).
pub(crate) fn prepare_root(root: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(root) {
        Ok(m) if m.file_type().is_symlink() => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            tr!(
                "the folder for edited copies is a link; MyXterm doesn't follow it (remove the link and try again)"
            ),
        )),
        Ok(m) if !m.is_dir() => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            tr!("the folder for edited copies is a file; remove it and try again"),
        )),
        Ok(_m) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if _m.permissions().mode() & 0o077 != 0 {
                    std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700))?;
                }
            }
            Ok(())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if let Some(parent) = root.parent() {
                std::fs::create_dir_all(parent)?;
            }
            private_dir_builder().create(root)?;
            exclude_from_backups(root);
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// macOS: `tmutil addexclusion` (the sticky attribute, no admin needed). Windows: `attrib +I` (not content indexed;
/// new files inherit it). Off the UI thread; a failure only leaves the folder in backups, so it is ignored.
pub(crate) fn exclude_from_backups(root: &Path) {
    if crate::edition::STORE {
        let _ = root;
        return;
    }
    #[cfg(any(target_os = "macos", windows))]
    {
        let root = root.to_path_buf();
        std::thread::spawn(move || {
            use myxterm_spawn_lock::SpawnAlone as _;
            use std::process::{Command, Stdio};
            #[cfg(target_os = "macos")]
            let mut cmd = {
                let mut c = Command::new("/usr/bin/tmutil");
                c.arg("addexclusion").arg(&root);
                c
            };
            #[cfg(windows)]
            let mut cmd = {
                let mut c = Command::new("attrib.exe");
                c.arg("+I").arg(&root);
                std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // CREATE_NO_WINDOW
                c
            };
            let _ = cmd
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn_alone()
                .and_then(|mut c| c.wait());
        });
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = root;
}

/// One copy's private folder: `<root>/<random>/` with `f/<name>`, `edit.json` and the held `lock`.
#[derive(Debug)]
pub(crate) struct CopyDir {
    dir: PathBuf,
    file: PathBuf,
    lock: Option<std::fs::File>,
}

impl CopyDir {
    /// Creates a new random folder under `root` for a copy of `remote_name`. The copy itself is not created here
    /// (the engine creates it exclusively). Refused when `root` isn't owned by this user (Unix).
    pub(crate) fn create(root: &Path, remote_name: &str) -> io::Result<CopyDir> {
        prepare_root(root)?;
        let dir = root.join(random_hex()?);
        private_dir_builder().create(&dir)?;
        #[cfg(unix)]
        {
            // The new folder is ours: the root must be too (a folder someone else made, or a shared one, is refused).
            use std::os::unix::fs::MetadataExt;
            let mine = std::fs::symlink_metadata(&dir)?.uid();
            if std::fs::symlink_metadata(root)?.uid() != mine {
                let _ = std::fs::remove_dir(&dir);
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    tr!(
                        "the folder for edited copies belongs to another user; MyXterm doesn't use it"
                    ),
                ));
            }
        }
        let made = (|| {
            private_dir_builder().create(dir.join(FILES))?;
            let lock = private_file(&dir.join(LOCK))?;
            // A running MyXterm's copy is never swept by another one's start (std file locks: flock / LockFileEx).
            let _ = lock.try_lock();
            Ok::<_, io::Error>(lock)
        })();
        match made {
            Ok(lock) => Ok(CopyDir {
                file: dir.join(FILES).join(local_name(remote_name)),
                dir,
                lock: Some(lock),
            }),
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                Err(e)
            }
        }
    }

    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    pub(crate) fn file(&self) -> &Path {
        &self.file
    }

    /// Writes the manifest (0600; replaced by rename, so a crash leaves the old one or the new one).
    pub(crate) fn save_manifest(&self, m: &Manifest) -> io::Result<()> {
        let tmp = self.dir.join(format!("{MANIFEST}.new"));
        let _ = std::fs::remove_file(&tmp);
        let mut f = private_file(&tmp)?;
        let text = serde_json::to_vec_pretty(m).map_err(io::Error::other)?;
        f.write_all(&text)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, self.dir.join(MANIFEST))
    }

    /// Deletes the whole folder (the copy, the manifest and whatever an editor left beside it: swap and backup files).
    pub(crate) fn remove(mut self) -> io::Result<()> {
        // Windows can't delete an open file.
        drop(self.lock.take());
        std::fs::remove_dir_all(&self.dir)
    }
}

// ---------- Manifest ----------

/// What is known about a copy, beside it on disk (R1 B3): enough to tell clean from dirty after a crash, and to say
/// where it came from. Never secrets; the file's contents are not in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Manifest {
    pub version: u32,
    /// `user@host[:port]` as the session names it.
    pub host: String,
    /// The connection's host-key fingerprint. The Files connection doesn't expose it yet, so the identity is the
    /// session (`session`, `host`, `user`) and the name the server reports for itself (`server_name`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// The canonical remote path (after links), or the requested one until the download finished.
    pub remote_path: String,
    /// The copy's file name in `f/`.
    pub name: String,
    /// What the server has, as last downloaded or uploaded; `None` until the download finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<StoredBaseline>,
    /// SHA-256 of the bytes downloaded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub downloaded_sha256: Option<String>,
    /// `downloading`, `open` or `uploaded`.
    pub state: String,
}

/// [`EditBaseline`], as stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StoredBaseline {
    pub path: String,
    pub size: u64,
    pub mtime: Option<u32>,
    pub sha256: String,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    pub permissions: Option<u32>,
}

impl From<&EditBaseline> for StoredBaseline {
    fn from(b: &EditBaseline) -> Self {
        StoredBaseline {
            path: b.path.clone(),
            size: b.size,
            mtime: b.mtime,
            sha256: b.sha256.clone(),
            uid: b.uid,
            gid: b.gid,
            permissions: b.permissions,
        }
    }
}

impl From<&StoredBaseline> for EditBaseline {
    fn from(b: &StoredBaseline) -> Self {
        EditBaseline {
            path: b.path.clone(),
            size: b.size,
            mtime: b.mtime,
            sha256: b.sha256.clone(),
            uid: b.uid,
            gid: b.gid,
            permissions: b.permissions,
        }
    }
}

pub(crate) fn read_manifest(dir: &Path) -> Option<Manifest> {
    let mut text = Vec::new();
    std::fs::File::open(dir.join(MANIFEST))
        .ok()?
        .take(64 * 1024)
        .read_to_end(&mut text)
        .ok()?;
    serde_json::from_slice(&text).ok()
}

// ---------- Looking at a copy ----------

/// A copy's size and modification time: when they are as last seen, the SHA-256 isn't read again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
}

pub(crate) fn stamp(path: &Path) -> io::Result<Stamp> {
    let m = std::fs::metadata(path)?;
    Ok(Stamp {
        len: m.len(),
        modified: m.modified().ok(),
    })
}

/// SHA-256 (lowercase hex) of a local file.
pub(crate) fn sha256_file(path: &Path) -> io::Result<String> {
    use sha2::Digest;
    let mut f = std::fs::File::open(path)?;
    let mut h = sha2::Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match f.read(&mut buf)? {
            0 => break,
            n => h.update(&buf[..n]),
        }
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// One look at a copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Look {
    /// Not there right now (an editor mid-save, S1): look again later.
    Missing,
    /// Same size and time as at the last look.
    Unchanged,
    Read {
        stamp: Stamp,
        sha256: String,
        size: u64,
    },
    /// Couldn't be read (permissions changed …): nothing is decided.
    Unreadable,
}

/// Looks at `file`; reads its SHA-256 only when its size or time differ from `last`.
pub(crate) fn look(file: &Path, last: Option<Stamp>) -> Look {
    let st = match stamp(file) {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Look::Missing,
        Err(_) => return Look::Unreadable,
    };
    if last == Some(st) {
        return Look::Unchanged;
    }
    match sha256_file(file) {
        Ok(sha256) => Look::Read {
            stamp: st,
            sha256,
            size: st.len,
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => Look::Missing,
        Err(_) => Look::Unreadable,
    }
}

// ---------- Leftovers from an earlier run ----------

/// A copy folder found at start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Found {
    /// The copy equals its baseline and nothing else is beside it: deleted.
    Clean,
    /// Nothing in `f/` (a crash before the download): deleted.
    Empty,
    /// Changed, unreadable, without a manifest, or with editor files beside it: kept and listed (B3).
    Dirty,
    /// A running MyXterm holds it: not touched.
    InUse,
}

fn entries(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|rd| rd.flatten().map(|e| e.path()).collect())
        .unwrap_or_default()
}

pub(crate) fn classify(dir: &Path) -> Found {
    if let Ok(f) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(dir.join(LOCK))
        && matches!(f.try_lock(), Err(std::fs::TryLockError::WouldBlock))
    {
        return Found::InUse;
    }
    let inside = entries(&dir.join(FILES));
    if inside.is_empty() {
        return Found::Empty;
    }
    let Some(m) = read_manifest(dir) else {
        return Found::Dirty;
    };
    let Some(base) = &m.baseline else {
        return Found::Dirty;
    };
    let file = dir.join(FILES).join(&m.name);
    let only_the_copy = inside.len() == 1 && inside[0] == file;
    match sha256_file(&file) {
        Ok(h) if only_the_copy && h == base.sha256 => Found::Clean,
        _ => Found::Dirty,
    }
}

/// A dirty copy from an earlier run, listed once in the Files area (M8): no re-attach, no upload from there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Leftover {
    pub dir: PathBuf,
}

/// At start: deletes clean and empty copy folders under `root`, returns the dirty ones (never deleted here). Only
/// folders named like ours (32 hex digits) are looked at.
pub(crate) fn sweep(root: &Path) -> Vec<Leftover> {
    let Ok(m) = std::fs::symlink_metadata(root) else {
        return Vec::new();
    };
    if !m.is_dir() {
        return Vec::new();
    }
    let mut kept = Vec::new();
    for dir in entries(root) {
        let named = dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(is_copy_dir_name);
        if !named || !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
            continue;
        }
        match classify(&dir) {
            Found::Clean | Found::Empty => {
                let _ = std::fs::remove_dir_all(&dir);
            }
            Found::Dirty => kept.push(Leftover { dir }),
            Found::InUse => {}
        }
    }
    kept
}

/// At start: every copy of a file opened as root (SFTP-101) goes, changed or not, unless a running MyXterm holds it.
/// Nothing from there is ever listed or kept: it may be `shadow`.
pub(crate) fn sweep_root_files(root: &Path) {
    if !std::fs::symlink_metadata(root).is_ok_and(|m| m.is_dir()) {
        return;
    }
    for dir in entries(root) {
        let named = (dir.file_name().and_then(|n| n.to_str())).is_some_and(is_copy_dir_name);
        if named
            && std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir())
            && classify(&dir) != Found::InUse
            && let Err(e) = std::fs::remove_dir_all(&dir)
        {
            eprintln!(
                "myxterm: a copy of a file opened as root couldn't be deleted ({})", // l10n: not-ui log text
                e.kind()
            );
        }
    }
}

static LEFTOVERS: Mutex<Vec<Leftover>> = Mutex::new(Vec::new());

/// Where saves of files on this computer note what they would leave behind ([`myxterm_files::sweep_local`]).
pub(crate) fn saving_notes() -> Option<PathBuf> {
    match cfg!(test) {
        true => None,
        false => myxterm_paths::edit_dir().map(|d| d.join("saving")),
    }
}

/// Runs the start-up sweep (off the UI thread) and remembers what it kept for the Files area's one notice.
pub(crate) fn sweep_at_start() {
    if let Some(root) = myxterm_paths::edit_dir() {
        let kept = sweep(&root);
        *LEFTOVERS.lock().unwrap_or_else(|e| e.into_inner()) = kept;
    }
    if let Some(notes) = saving_notes() {
        myxterm_files::sweep_local(&notes);
    }
    if let Some(root) = myxterm_paths::admin_edit_dir() {
        sweep_root_files(&root);
    }
}

pub(crate) fn leftover_count() -> usize {
    LEFTOVERS.lock().unwrap_or_else(|e| e.into_inner()).len()
}

/// The notice was answered ("Show in folder" leaves the copies; this forgets the notice).
pub(crate) fn forget_leftovers() {
    LEFTOVERS.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// "Discard": deletes the listed copies (not one a running MyXterm holds). Returns how many couldn't be deleted.
pub(crate) fn discard_leftovers() -> usize {
    let list = std::mem::take(&mut *LEFTOVERS.lock().unwrap_or_else(|e| e.into_inner()));
    list.iter()
        .filter(|l| classify(&l.dir) == Found::InUse || std::fs::remove_dir_all(&l.dir).is_err())
        .count()
}

// ---------- Tracked copies (one table per connection) ----------

/// A tracked copy's state, always shown as text (S6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EditState {
    Opening,
    /// The copy is what the server has.
    Clean,
    /// Saved in the editor, not uploaded.
    Changed,
    Uploading,
    /// Uploaded: the verification label.
    Uploaded(String),
    /// The upload stopped to ask (the card says why).
    Asking,
    /// Not uploaded: why. The copy is kept.
    Failed(String),
}

impl EditState {
    pub(crate) fn text(&self) -> String {
        match self {
            EditState::Opening => tr!(ctx = "edit state", "copying from the server…").into(),
            EditState::Clean => tr!(ctx = "edit state", "not changed").into(),
            EditState::Changed => tr!(ctx = "edit state", "changed, not uploaded").into(),
            EditState::Uploading => tr!(ctx = "edit state", "uploading…").into(),
            EditState::Uploaded(check) => tr!("uploaded · {check}", check = check),
            EditState::Asking => tr!(ctx = "edit state", "waiting for your answer").into(),
            EditState::Failed(why) => tr!("not uploaded: {why}", why = why),
        }
    }
}

/// The "saved in your editor: upload?" card (M5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SaveAsk {
    pub sha256: String,
    /// The server's size (baseline) and the copy's size now.
    pub old: u64,
    pub new: u64,
}

/// An engine question waiting for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EditAsk {
    pub id: u64,
    pub kind: EditQuestionKind,
    pub path: String,
    pub detail: String,
}

/// Where the copy came from: uploads go only through the same connection, to the same server (R1 M7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Origin {
    /// `user@host[:port]`.
    pub host: String,
    /// The name the server reported for itself, when it did.
    pub server_name: Option<String>,
}

#[derive(Debug)]
pub(crate) struct Tracked {
    /// "edit #n" in logs.
    pub key: u64,
    copy: CopyDir,
    /// The remote file's name (display).
    pub name: String,
    /// The remote path: as requested, then the canonical one once copied.
    pub remote: String,
    pub baseline: Option<EditBaseline>,
    pub origin: Origin,
    pub state: EditState,
    /// The engine transfer in flight (download, upload, or a parked question).
    pub transfer: Option<u64>,
    pub question: Option<EditAsk>,
    pub save: Option<SaveAsk>,
    /// "Discard your changes to …?" is up.
    pub discard_ask: bool,
    /// SHA-256 and size of the copy at the last look.
    pub local: Option<(String, u64)>,
    stamp: Option<Stamp>,
    /// "Not now" (or Keep) for this version of the copy: no card again until it changes.
    dismissed: Option<String>,
    /// Upload requests made for this copy.
    pub uploads: u32,
}

/// What a view draws of a tracked copy (a snapshot: views render without holding the connection).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TrackedView {
    pub key: u64,
    pub name: String,
    /// The canonical remote path (or the requested one while copying).
    pub path: String,
    /// The server's size as last copied or uploaded.
    pub base_size: Option<u64>,
    pub state: EditState,
    pub question: Option<EditAsk>,
    pub save: Option<SaveAsk>,
    pub discard_ask: bool,
    pub file: PathBuf,
}

impl Tracked {
    pub(crate) fn view(&self) -> TrackedView {
        TrackedView {
            key: self.key,
            name: self.name.clone(),
            path: self
                .baseline
                .as_ref()
                .map_or_else(|| self.remote.clone(), |b| b.path.clone()),
            base_size: self.baseline.as_ref().map(|b| b.size),
            state: self.state.clone(),
            question: self.question.clone(),
            save: self.save.clone(),
            discard_ask: self.discard_ask,
            file: self.copy.file().to_path_buf(),
        }
    }

    pub(crate) fn file(&self) -> &Path {
        self.copy.file()
    }

    pub(crate) fn dir(&self) -> &Path {
        self.copy.dir()
    }

    /// The copy differs from what the server has (or can't be told: then it counts as changed).
    pub(crate) fn dirty(&self) -> bool {
        match (&self.baseline, &self.local) {
            (None, _) => false,
            (Some(b), Some((sha, _))) => *sha != b.sha256,
            (Some(_), None) => true,
        }
    }

    fn manifest(&self, state: &str) -> Manifest {
        let user = self
            .origin
            .host
            .rsplit_once('@')
            .map(|(u, _)| u.to_string());
        Manifest {
            version: 1,
            host: self.origin.host.clone(),
            fingerprint: None,
            server_name: self.origin.server_name.clone(),
            session: None,
            user,
            remote_path: self.remote.clone(),
            name: self
                .copy
                .file()
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            baseline: self.baseline.as_ref().map(StoredBaseline::from),
            downloaded_sha256: None,
            state: state.into(),
        }
    }

    /// Writes the manifest; a failure is logged as "edit #n" (the copy stays usable).
    pub(crate) fn save_manifest(&self, state: &str, downloaded: Option<&str>) {
        let mut m = self.manifest(state);
        m.downloaded_sha256 = downloaded.map(str::to_string);
        if let Some(prev) = read_manifest(self.copy.dir()) {
            m.downloaded_sha256 = m.downloaded_sha256.or(prev.downloaded_sha256);
        }
        if let Err(e) = self.copy.save_manifest(&m) {
            eprintln!(
                "myxterm: edit #{}: couldn't write its manifest ({})", // l10n: not-ui log text
                self.key,
                e.kind()
            );
        }
    }

    /// Applies a look: a new version of the copy raises the save card unless it equals the server's or was
    /// dismissed (S2: only a changed SHA-256 asks).
    pub(crate) fn apply(&mut self, look: Look) {
        let Look::Read {
            stamp,
            sha256,
            size,
        } = look
        else {
            return; // Missing: look again later (S1); Unchanged / Unreadable: nothing new
        };
        self.stamp = Some(stamp);
        self.local = Some((sha256.clone(), size));
        let Some(base) = &self.baseline else { return };
        if matches!(self.state, EditState::Uploading | EditState::Asking) {
            return;
        }
        if sha256 == base.sha256 {
            self.save = None;
            if self.state == EditState::Changed {
                self.state = EditState::Clean;
            }
            return;
        }
        if !matches!(self.state, EditState::Failed(_)) {
            self.state = EditState::Changed;
        }
        if self.dismissed.as_deref() != Some(sha256.as_str()) && !self.discard_ask {
            self.save = Some(SaveAsk {
                sha256,
                old: base.size,
                new: size,
            });
        }
    }

    /// Looks now, on this thread (before a close or quit, or when tracking stops).
    pub(crate) fn look_now(&mut self) {
        let l = look(self.copy.file(), None);
        self.apply(l);
    }

    /// The engine's copy arrived: it is what the server has.
    pub(crate) fn downloaded(&mut self, baseline: EditBaseline) {
        self.remote = baseline.path.clone();
        self.local = Some((baseline.sha256.clone(), baseline.size));
        self.stamp = stamp(self.copy.file()).ok();
        self.state = EditState::Clean;
        let sha = baseline.sha256.clone();
        self.baseline = Some(baseline);
        self.save_manifest("open", Some(&sha));
    }

    /// Our upload replaced the server's file: the new baseline is what we wrote (R1 M3). The copy is looked at again
    /// (a save during the upload asks again).
    pub(crate) fn uploaded(&mut self, baseline: EditBaseline, check: String) {
        self.baseline = Some(baseline);
        self.state = EditState::Uploaded(check);
        self.question = None;
        self.save = None;
        self.dismissed = None;
        self.stamp = None;
        self.save_manifest("uploaded", None);
    }

    /// "Not now": the card goes and stays away until the copy changes again.
    pub(crate) fn not_now(&mut self) {
        self.dismissed = self
            .save
            .take()
            .map(|s| s.sha256)
            .or_else(|| self.local.as_ref().map(|(sha, _)| sha.clone()));
    }

    pub(crate) fn forget_stamp(&mut self) {
        self.stamp = None;
    }
}

/// Every copy tracked on one connection, oldest first (bounded by [`MAX_TRACKED`]).
#[derive(Debug, Default)]
pub(crate) struct EditTable {
    pub items: Vec<Tracked>,
    next: u64,
    /// Where new copy folders go (tests use a temporary one).
    root: Option<PathBuf>,
    /// Copies of files opened as root (SFTP-101): in a folder of their own, and none of them is kept at the end.
    as_root: bool,
    /// Those that couldn't be deleted (an editor holds them): tried again, and named until they are gone.
    stuck: Vec<Stuck>,
}

/// A copy of a file opened as root that couldn't be deleted.
#[derive(Debug)]
struct Stuck {
    name: String,
    dir: PathBuf,
}

/// Why a file can't be opened for editing now.
pub(crate) fn too_many(n: usize) -> Option<String> {
    (n >= MAX_TRACKED).then(|| {
        tr!(
            "{max} files are being edited on this connection; stop tracking one first",
            max = MAX_TRACKED
        )
    })
}

impl EditTable {
    #[cfg(test)]
    pub(crate) fn with_root(root: PathBuf) -> EditTable {
        EditTable {
            items: Vec::new(),
            next: 0,
            root: Some(root),
            as_root: false,
            stuck: Vec::new(),
        }
    }

    /// The copies of files opened as root.
    pub(crate) fn of_root_files() -> EditTable {
        let mut t = EditTable::default();
        t.as_root = true;
        t
    }

    #[cfg(test)]
    pub(crate) fn root_files_in(root: PathBuf) -> EditTable {
        let mut t = EditTable::of_root_files();
        t.root = Some(root);
        t
    }

    #[cfg(test)]
    pub(crate) fn test_root(&self) -> Option<PathBuf> {
        self.root.clone()
    }

    /// The names of the copies that couldn't be deleted yet.
    pub(crate) fn stuck(&self) -> Vec<String> {
        self.stuck.iter().map(|s| s.name.clone()).collect()
    }

    /// Tries again to delete them.
    pub(crate) fn delete_stuck(&mut self) {
        self.stuck
            .retain(|s| std::fs::remove_dir_all(&s.dir).is_err() && s.dir.exists());
    }

    /// Files as root ended: a copy that equals the server's file goes at once; a changed one waits for its person.
    pub(crate) fn drop_unchanged(&mut self) {
        self.dirty_now();
        let keys: Vec<u64> = (self.items.iter())
            .filter(|t| !t.dirty())
            .map(|t| t.key)
            .collect();
        for k in keys {
            self.remove(k);
        }
    }

    fn root(&self) -> io::Result<PathBuf> {
        if let Some(r) = &self.root {
            return Ok(r.clone());
        }
        myxterm_paths::ensure_writable().map_err(io::Error::other)?;
        let dir = if self.as_root {
            myxterm_paths::admin_edit_dir()
        } else {
            myxterm_paths::edit_dir()
        };
        dir.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                tr!("this computer has no folder for MyXterm's data"),
            )
        })
    }

    /// Starts tracking a copy of `remote` (a new private folder; the engine fills it). `Err`: why not.
    pub(crate) fn start(
        &mut self,
        remote: &str,
        name: &str,
        origin: Origin,
    ) -> Result<&mut Tracked, String> {
        if let Some(why) = too_many(self.items.len()) {
            return Err(why);
        }
        let root = self.root().map_err(|e| e.to_string())?;
        let copy = CopyDir::create(&root, name)
            .map_err(|e| tr!("couldn't make a private folder for the copy: {e}", e = e))?;
        self.next += 1;
        let t = Tracked {
            key: self.next,
            copy,
            name: name.to_string(),
            remote: remote.to_string(),
            baseline: None,
            origin,
            state: EditState::Opening,
            transfer: None,
            question: None,
            save: None,
            discard_ask: false,
            local: None,
            stamp: None,
            dismissed: None,
            uploads: 0,
        };
        t.save_manifest("downloading", None);
        self.items.push(t);
        Ok(self.items.last_mut().expect("just pushed"))
    }

    pub(crate) fn get(&self, key: u64) -> Option<&Tracked> {
        self.items.iter().find(|t| t.key == key)
    }

    pub(crate) fn get_mut(&mut self, key: u64) -> Option<&mut Tracked> {
        self.items.iter_mut().find(|t| t.key == key)
    }

    pub(crate) fn by_transfer(&mut self, id: u64) -> Option<&mut Tracked> {
        self.items.iter_mut().find(|t| t.transfer == Some(id))
    }

    /// The copy of the remote file at `path` (as requested or canonical), if one is tracked.
    pub(crate) fn by_remote(&self, path: &str, except: Option<u64>) -> Option<&Tracked> {
        self.items.iter().find(|t| {
            Some(t.key) != except
                && (t.remote == path || t.baseline.as_ref().is_some_and(|b| b.path == path))
        })
    }

    /// Stops tracking `key` and deletes its folder (the caller decided it may go).
    pub(crate) fn remove(&mut self, key: u64) {
        if let Some(i) = self.items.iter().position(|t| t.key == key) {
            let t = self.items.remove(i);
            let k = t.key;
            let at = Stuck {
                name: t.name.clone(),
                dir: t.dir().to_path_buf(),
            };
            if let Err(e) = t.copy.remove() {
                if self.as_root && at.dir.exists() {
                    self.stuck.push(at);
                }
                eprintln!(
                    "myxterm: edit #{k}: couldn't delete the copy ({})", // l10n: not-ui log text
                    e.kind()
                );
            }
        }
    }

    /// What to look at: (key, copy, last stamp) of every downloaded copy.
    pub(crate) fn to_look(&self) -> Vec<(u64, PathBuf, Option<Stamp>)> {
        self.items
            .iter()
            .filter(|t| t.baseline.is_some())
            .map(|t| (t.key, t.file().to_path_buf(), t.stamp))
            .collect()
    }

    pub(crate) fn apply(&mut self, looks: Vec<(u64, Look)>) {
        for (key, l) in looks {
            if let Some(t) = self.get_mut(key) {
                t.apply(l);
            }
        }
    }

    /// Looks at every copy now and counts the dirty ones (before a close or quit).
    pub(crate) fn dirty_now(&mut self) -> usize {
        for t in &mut self.items {
            if t.baseline.is_some() {
                t.look_now();
            }
        }
        self.items.iter().filter(|t| t.dirty()).count()
    }

    /// Deletes every dirty copy (the close card's "Discard copies").
    pub(crate) fn discard_dirty(&mut self) {
        let keys: Vec<u64> = self
            .items
            .iter()
            .filter(|t| t.dirty())
            .map(|t| t.key)
            .collect();
        for k in keys {
            self.remove(k);
        }
    }

    /// The connection goes (close or quit): clean copies are deleted, dirty ones kept for the next start (B3).
    pub(crate) fn close_all(&mut self) {
        if self.as_root {
            // The card already asked about the changed ones. What can't be deleted stays in `stuck`, for its name.
            for key in self.items.iter().map(|t| t.key).collect::<Vec<_>>() {
                self.remove(key);
            }
            self.delete_stuck();
            return;
        }
        for t in &mut self.items {
            if t.baseline.is_some() {
                t.look_now();
            }
        }
        for t in std::mem::take(&mut self.items) {
            let gone = t.baseline.is_none() || !t.dirty();
            if gone {
                let _ = t.copy.remove();
            }
        }
    }
}

impl Drop for EditTable {
    fn drop(&mut self) {
        self.close_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "myxterm-edit-test-{tag}-{}-{}",
            std::process::id(),
            random_hex().expect("random")
        ));
        std::fs::create_dir_all(&d).expect("mkdir");
        d
    }

    fn base(path: &str, data: &[u8]) -> EditBaseline {
        use sha2::Digest;
        EditBaseline {
            path: path.into(),
            size: data.len() as u64,
            mtime: Some(1_600_000_000),
            sha256: sha2::Sha256::digest(data)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect(),
            uid: Some(1000),
            gid: Some(1000),
            permissions: Some(0o100644),
        }
    }

    fn origin() -> Origin {
        Origin {
            host: "deploy@web.example.test".into(),
            server_name: Some("web".into()),
        }
    }

    /// Waits until nobody holds `dir`'s lock. A dropped copy releases it at once, but a PTY test running in parallel
    /// forks a child that holds every open descriptor of the test process (the lock's too) until it execs, so the
    /// lock can look held for a moment after the drop (seen under a full parallel run on macOS).
    fn released(dir: &Path) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while classify(dir) == Found::InUse {
            assert!(
                std::time::Instant::now() < deadline,
                "{} stays locked",
                dir.display()
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// A tracked copy as after a finished download of `data`.
    fn downloaded<'a>(t: &'a mut EditTable, remote: &str, data: &[u8]) -> &'a mut Tracked {
        let name = remote.rsplit('/').next().unwrap_or(remote).to_string();
        let tr = t.start(remote, &name, origin()).expect("start");
        std::fs::write(tr.file(), data).expect("write");
        tr.baseline = Some(base(remote, data));
        tr.state = EditState::Clean;
        tr.look_now();
        tr.save_manifest("open", Some(&base(remote, data).sha256));
        tr
    }

    /// SUDO_FILES_R1 M5: when the mode ends an unchanged copy goes with its folder, a changed one waits; nothing is left
    /// when the table goes; one that can't be deleted is named until it can.
    #[test]
    fn no_copy_of_a_file_opened_as_root_stays() {
        let root = tmp("as-root");
        let mut t = EditTable::root_files_in(root.clone());
        downloaded(&mut t, "/etc/shadow", b"root:x\n");
        let changed = downloaded(&mut t, "/etc/hosts", b"a\n")
            .file()
            .to_path_buf();
        std::fs::write(&changed, b"b\n").expect("write");
        t.drop_unchanged();
        assert_eq!(t.items.len(), 1, "the changed one waits");
        assert_eq!(std::fs::read_dir(&root).expect("root").count(), 1);
        assert!(changed.exists() && t.stuck().is_empty());
        t.close_all();
        assert_eq!(std::fs::read_dir(&root).expect("root").count(), 0);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let lock = |d: &Path, m| {
                std::fs::set_permissions(d, std::fs::Permissions::from_mode(m)).expect("chmod")
            };
            let held = downloaded(&mut t, "/etc/shadow", b"root:x\n")
                .file()
                .parent()
                .expect("dir")
                .to_path_buf();
            lock(&held, 0o500);
            t.drop_unchanged();
            assert_eq!(t.stuck(), ["shadow"], "said by its name, never as gone");
            t.delete_stuck();
            assert_eq!(t.stuck(), ["shadow"]);
            lock(&held, 0o700);
            t.delete_stuck();
            assert!(t.stuck().is_empty());
            assert_eq!(std::fs::read_dir(&root).expect("root").count(), 0);
        }
        drop(t);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A crash left copies of files opened as root: the next start deletes them, changed or not, except those a running
    /// MyXterm holds and what isn't ours.
    #[test]
    fn the_start_deletes_every_copy_of_a_file_opened_as_root() {
        let root = tmp("as-root-sweep");
        let mut t = EditTable::root_files_in(root.clone());
        let held = downloaded(&mut t, "/etc/hosts", b"a\n").dir().to_path_buf();
        for (name, manifest) in [("0".repeat(32), true), ("1".repeat(32), false)] {
            let d = root.join(name);
            std::fs::create_dir_all(d.join(FILES)).expect("mkdir");
            std::fs::write(d.join(FILES).join("shadow"), b"changed").expect("write");
            if manifest {
                std::fs::write(d.join(MANIFEST), b"{}").expect("write");
            }
        }
        std::fs::create_dir_all(root.join("mine")).expect("mkdir");
        sweep_root_files(&root);
        let mut left: Vec<PathBuf> = entries(&root);
        left.sort();
        let mut want = vec![held, root.join("mine")];
        want.sort();
        assert_eq!(left, want);
        drop(t);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Issue #437: the editor by file type, else the one for all files.
    #[test]
    fn a_file_opens_in_the_editor_of_its_type() {
        let rule = |types: &str, command: &str| EditRule {
            types: types.into(),
            command: command.into(),
        };
        let rules = [
            rule("yaml, .yml *.JSON", "code"),
            rule("gz", "a"),
            rule("tar.gz; Dockerfile", "b"),
            rule(".env", "c"),
            rule("txt", ""),
            rule(" , .", "never"),
        ];
        let pick = |name: &str| pick_editor(&rules, name);
        for name in ["site.yaml", "SITE.YML", "a.b.json"] {
            assert_eq!(pick(name).as_deref(), Some("code"), "{name}");
        }
        assert_eq!(pick("x.gz").as_deref(), Some("a"));
        assert_eq!(pick("x.tar.gz").as_deref(), Some("b"), "the closer one");
        assert_eq!(pick("Dockerfile").as_deref(), Some("b"));
        assert_eq!(pick(".env").as_deref(), Some("c"));
        for name in ["notes.txt", "yaml.bak", "myyaml", "README", "dot.", ""] {
            assert_eq!(pick(name), None, "{name}");
        }
        // As settings.toml keeps them; the command may hold a `=`.
        assert_eq!(
            edit_rule_line(" a=b ", " code --x=1 ").as_deref(),
            Some("a b = code --x=1")
        );
        assert_eq!(edit_rule_line(" ", ""), None);
        let lines = ["yaml = code --x=1".to_string(), "no command".into()];
        set_edit_rules(&lines);
        assert_eq!(edit_rule_lines(), lines[..1]);
        assert_eq!(editor_for("a.yaml"), "code --x=1");
        set_edit_rules(&[]);
        assert_eq!(editor_for("a.yaml"), edit_with());
    }

    #[test]
    fn local_names_keep_the_extension_and_are_valid_everywhere() {
        assert_eq!(local_name("nginx.conf"), "nginx.conf");
        assert_eq!(local_name("a:b.txt"), "a_b.txt");
        assert_eq!(local_name("aux.conf"), "_aux.conf");
        assert_eq!(local_name("COM1"), "_COM1");
        assert_eq!(local_name("CON .txt"), "_CON .txt");
        assert_eq!(local_name("COM¹.log"), "_COM¹.log");
        assert_eq!(local_name("conout$"), "_conout$");
        assert_eq!(local_name("com10.txt"), "com10.txt");
        assert_eq!(local_name("notes. "), "notes");
        assert_eq!(local_name(".."), "file");
        assert_eq!(local_name("x\u{1b}[31m.sh"), "x_[31m.sh");
        let long = format!("{}.yaml", "n".repeat(300));
        let short = local_name(&long);
        assert_eq!(short.chars().count(), 120);
        assert!(short.ends_with(".yaml"), "{short}");
    }

    #[test]
    fn secret_looking_names_get_the_note() {
        for n in [
            "id_rsa",
            "id_ed25519.pub",
            "server.pem",
            "tls.key",
            ".env",
            ".env.prod",
            "shadow",
        ] {
            assert!(looks_secret(n), "{n}");
        }
        for n in ["nginx.conf", "keys.txt", "environment", "shadowsocks.json"] {
            assert!(!looks_secret(n), "{n}");
        }
    }

    #[test]
    fn the_manifest_round_trips() {
        let root = tmp("manifest");
        let mut t = EditTable::with_root(root.clone());
        let tr = downloaded(&mut t, "/etc/nginx/nginx.conf", b"server {}\n");
        let m = read_manifest(tr.dir()).expect("manifest");
        assert_eq!(m.version, 1);
        assert_eq!(m.host, "deploy@web.example.test");
        assert_eq!(m.user.as_deref(), Some("deploy"));
        assert_eq!(m.server_name.as_deref(), Some("web"));
        assert_eq!(m.remote_path, "/etc/nginx/nginx.conf");
        assert_eq!(m.name, "nginx.conf");
        assert_eq!(m.state, "open");
        let b = m.baseline.clone().expect("baseline");
        assert_eq!(
            EditBaseline::from(&b),
            base("/etc/nginx/nginx.conf", b"server {}\n")
        );
        assert_eq!(m.downloaded_sha256.as_deref(), Some(b.sha256.as_str()));
        let text = std::fs::read_to_string(tr.dir().join(MANIFEST)).expect("read");
        assert!(!text.contains("server {}"), "never the contents: {text}");
        let again: Manifest = serde_json::from_str(&text).expect("parse");
        assert_eq!(again, m);
        drop(t);
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn folders_are_0700_and_files_0600_from_creation() {
        use std::os::unix::fs::PermissionsExt;
        let root = tmp("modes").join("edit.noindex");
        let mut t = EditTable::with_root(root.clone());
        let tr = downloaded(&mut t, "/srv/app.conf", b"x=1\n");
        let mode = |p: &Path| std::fs::metadata(p).expect("stat").permissions().mode() & 0o777;
        assert_eq!(mode(&root), 0o700, "the edit folder");
        assert_eq!(mode(tr.dir()), 0o700, "the copy's folder");
        assert_eq!(mode(&tr.dir().join(FILES)), 0o700);
        assert_eq!(mode(&tr.dir().join(MANIFEST)), 0o600);
        assert_eq!(mode(&tr.dir().join(LOCK)), 0o600);
        let name = tr
            .dir()
            .file_name()
            .and_then(|n| n.to_str())
            .expect("name")
            .to_string();
        assert!(is_copy_dir_name(&name), "128 random bits as hex: {name}");
        // A group- or world-readable edit folder is narrowed again.
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        prepare_root(&root).expect("prepare");
        assert_eq!(mode(&root), 0o700);
        drop(t);
        let _ = std::fs::remove_dir_all(root.parent().expect("parent"));
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_edit_folder_is_refused() {
        let base = tmp("link");
        let elsewhere = base.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).expect("mkdir");
        let root = base.join("edit.noindex");
        std::os::unix::fs::symlink(&elsewhere, &root).expect("link");
        let e = prepare_root(&root).expect_err("a link is refused");
        assert!(e.to_string().contains("is a link"), "{e}");
        let mut t = EditTable::with_root(root.clone());
        assert!(t.start("/etc/hosts", "hosts", origin()).is_err());
        assert_eq!(
            entries(&elsewhere).len(),
            0,
            "nothing was written through the link"
        );
        drop(t);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn only_a_changed_hash_asks_and_not_now_holds_until_it_changes_again() {
        let root = tmp("detect");
        let mut t = EditTable::with_root(root.clone());
        let tr = downloaded(&mut t, "/srv/app.conf", b"a=1\n");
        assert!(tr.save.is_none() && !tr.dirty());
        // Saved without changes (a new time, same bytes): no card (S2).
        std::fs::write(tr.file(), b"a=1\n").expect("write");
        tr.forget_stamp();
        tr.look_now();
        assert!(tr.save.is_none() && tr.state == EditState::Clean);
        // Missing mid-save: nothing decided (S1).
        let file = tr.file().to_path_buf();
        std::fs::remove_file(&file).expect("rm");
        tr.look_now();
        assert!(tr.save.is_none() && tr.state == EditState::Clean);
        std::fs::write(&file, b"a=2 more\n").expect("write");
        tr.look_now();
        let ask = tr.save.clone().expect("a card");
        assert_eq!((ask.old, ask.new), (4, 9));
        assert_eq!(tr.state, EditState::Changed);
        tr.not_now();
        assert!(tr.save.is_none());
        tr.look_now();
        assert!(tr.save.is_none(), "the same version doesn't ask again");
        std::fs::write(&file, b"").expect("write");
        tr.look_now();
        assert_eq!(
            tr.save.as_ref().map(|s| s.new),
            Some(0),
            "an empty save asks too"
        );
        drop(t);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn clean_copies_go_dirty_ones_stay_and_a_crash_keeps_the_dirty_one() {
        let root = tmp("cleanup");
        let mut t = EditTable::with_root(root.clone());
        let clean_dir = downloaded(&mut t, "/srv/clean.conf", b"same\n")
            .dir()
            .to_path_buf();
        let dirty = downloaded(&mut t, "/srv/dirty.conf", b"old\n");
        std::fs::write(dirty.file(), b"new\n").expect("write");
        let dirty_dir = dirty.dir().to_path_buf();
        assert_eq!(t.dirty_now(), 1);
        // A running MyXterm's copies are never touched by another one's start-up sweep.
        assert_eq!(classify(&clean_dir), Found::InUse);
        assert!(sweep(&root).is_empty());
        assert!(clean_dir.exists() && dirty_dir.exists());
        // A crash: the table goes without its close (the locks are released, nothing is deleted).
        drop(std::mem::take(&mut t.items));
        assert!(
            clean_dir.exists() && dirty_dir.exists(),
            "a crash deletes nothing"
        );
        released(&clean_dir);
        released(&dirty_dir);
        // The next start: the clean copy goes, the dirty one is kept and listed.
        let kept = sweep(&root);
        assert_eq!(
            kept,
            vec![Leftover {
                dir: dirty_dir.clone()
            }]
        );
        assert!(!clean_dir.exists());
        assert!(dirty_dir.join(FILES).join("dirty.conf").exists());
        // Every later start keeps it too: only an explicit Discard deletes it.
        assert_eq!(sweep(&root).len(), 1);
        // A copy with an editor's swap file beside it is kept even when the file itself is unchanged.
        let mut t2 = EditTable::with_root(root.clone());
        let swp_dir = {
            let tr = downloaded(&mut t2, "/srv/vim.conf", b"v\n");
            std::fs::write(tr.dir().join(FILES).join(".vim.conf.swp"), b"unsaved").expect("swp");
            tr.dir().to_path_buf()
        };
        t2.items.clear();
        released(&swp_dir);
        assert_eq!(classify(&swp_dir), Found::Dirty);
        // No manifest (a crash right after the folder was made, with a file in it): kept.
        std::fs::remove_file(swp_dir.join(MANIFEST)).expect("rm");
        assert_eq!(classify(&swp_dir), Found::Dirty);
        // Nothing in f/: deleted.
        std::fs::remove_dir_all(swp_dir.join(FILES)).expect("rm");
        std::fs::create_dir(swp_dir.join(FILES)).expect("mkdir");
        assert_eq!(classify(&swp_dir), Found::Empty);
        drop(t2);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn closing_deletes_clean_copies_and_keeps_dirty_ones() {
        let root = tmp("close");
        let mut t = EditTable::with_root(root.clone());
        let clean = downloaded(&mut t, "/srv/a.conf", b"a\n")
            .dir()
            .to_path_buf();
        let d = downloaded(&mut t, "/srv/b.conf", b"b\n");
        std::fs::write(d.file(), b"b changed\n").expect("write");
        let dirty = d.dir().to_path_buf();
        drop(t); // the connection goes
        assert!(!clean.exists(), "clean: deleted at once");
        assert!(dirty.exists(), "dirty: kept for the next start");
        // Discard (the close card's destructive choice) deletes the dirty ones.
        let mut t = EditTable::with_root(root.clone());
        let d = downloaded(&mut t, "/srv/c.conf", b"c\n");
        std::fs::write(d.file(), b"c changed\n").expect("write");
        let dir = d.dir().to_path_buf();
        assert_eq!(t.dirty_now(), 1);
        t.discard_dirty();
        assert!(!dir.exists() && t.items.is_empty());
        drop(t);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn at_most_twenty_files_per_connection() {
        let root = tmp("cap");
        let mut t = EditTable::with_root(root.clone());
        for i in 0..MAX_TRACKED {
            t.start(&format!("/srv/{i}"), &format!("{i}"), origin())
                .expect("start");
        }
        let e = t
            .start("/srv/one-more", "one-more", origin())
            .expect_err("capped");
        assert!(e.contains("stop tracking one first"), "{e}");
        drop(t);
        let _ = std::fs::remove_dir_all(root);
    }
}
