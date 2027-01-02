//! Files over the RDP clipboard (docs/design/RDP_CLIPBOARD.md §5, review RDP_CLIPBOARD_R1): the app side.
//!
//! The helper only moves metadata and bytes; everything that touches the local disk is here, and every value from
//! the helper is treated like server bytes (R1: "the app treats every helper event as it would server bytes").
//!
//! - **Saving remote files** ([`Download`]): remote names are cleaned by the app itself ([`clean_name`], R1 B9);
//!   each file is written to a new hidden `.part` file created exclusively, then given its final name with a
//!   no-replace link ([`finish_part`], R1 B8: never overwrites, never races another writer), marked as downloaded
//!   content ([`mark_downloaded`], R1 B10), and deleted on any failure. Byte counts are checked against the
//!   advertised size; nothing larger than advertised is written.
//! - **Offering local files** ([`Offer`]): regular files only (no folders, no symlinks), opened once when offered
//!   and read through that handle afterwards, with size and modification time re-checked on every read (R1 B11).

use myxterm_l10n::{tr, trn};
use myxterm_rdp::proto::{
    LocalFile, MAX_CHUNK, MAX_FILE_NAME, MAX_OFFER_FILES, RemoteFile, ServeRefusal,
};
#[cfg(target_os = "macos")]
use myxterm_spawn_lock::RunElsewhere as _;
#[cfg(not(target_os = "macos"))]
use myxterm_spawn_lock::SpawnAlone as _;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The piece size asked for when saving remote files (R1 Q3: smaller pieces keep input and frames flowing).
pub const FETCH_CHUNK: u32 = 256 * 1024;

/// How long a file offer stays on the remote clipboard (R1 B5: offers don't linger).
pub const OFFER_LIFETIME: Duration = Duration::from_secs(10 * 60);

/// A copy to the remote that started and then got no request for this long has stopped: said so, never silent.
pub const SEND_STALL: Duration = Duration::from_secs(45);

/// Windows device names that open a device instead of a file (also checked after trimming, R1 B9).
const DEVICE_NAMES: [&str; 24] = [
    "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "COM1", "COM2", "COM3", "COM4", "COM5",
    "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8",
    "LPT9",
];

/// A remote file name made safe to create in a chosen folder, or why it can't be. Rejected, never silently renamed
/// (R1 B9): the user is told which files were skipped.
pub fn clean_name(raw: &str) -> Result<String, &'static str> {
    if raw.contains(['/', '\\']) {
        return Err(tr!("contains a path"));
    }
    if raw.chars().any(|c| {
        c.is_control()
            || matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|')
            // Bidirectional and invisible format characters can disguise an extension ("txt.exe" shown as "exe.txt").
            || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
    }) {
        return Err(tr!("contains characters that aren't allowed in file names"));
    }
    let name = raw.trim_end_matches([' ', '.']).trim_start();
    if name.is_empty() || name == "." || name == ".." {
        return Err(tr!("has no usable name"));
    }
    if name.starts_with('.') {
        return Err(tr!("is a hidden file"));
    }
    if name.len() > MAX_FILE_NAME {
        return Err(tr!("name is too long"));
    }
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    if DEVICE_NAMES.iter().any(|d| stem.eq_ignore_ascii_case(d)) {
        return Err(tr!("is a reserved device name"));
    }
    Ok(name.to_string())
}

/// `name`, then `name (1).ext`, `name (2).ext`… for the n-th attempt.
pub fn candidate(name: &str, n: u32) -> String {
    if n == 0 {
        return name.to_string();
    }
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{stem} ({n}).{ext}"),
        _ => format!("{name} ({n})"),
    }
}

/// A random hex string for `.part` names (the standard library's hasher is seeded randomly per process).
fn random_hex() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
    );
    h.write_u32(std::process::id());
    format!("{:016x}", h.finish())
}

/// Creates a new, exclusive, hidden `.part` file in `dir` (never opens an existing one).
pub fn create_part(dir: &Path) -> std::io::Result<(File, PathBuf)> {
    for _ in 0..8 {
        let path = dir.join(format!(".myxterm-{}.part", random_hex()));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(f) => return Ok((f, path)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other(tr!(
        "couldn't create a temporary file"
    )))
}

/// Gives a finished `.part` file its final name without replacing anything: a hard link fails if the name exists
/// (so a file created meanwhile is never overwritten), then the `.part` name is removed. Returns the final path.
pub fn finish_part(part: &Path, dir: &Path, name: &str) -> std::io::Result<PathBuf> {
    for n in 0..1000 {
        let target = dir.join(candidate(name, n));
        match std::fs::hard_link(part, &target) {
            Ok(()) => {
                let _ = std::fs::remove_file(part);
                return Ok(target);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other(tr!("too many files with this name")))
}

/// Marks a saved file as downloaded content, as a browser would (R1 B10): the macOS quarantine attribute, the
/// Windows Zone.Identifier stream. Linux has no equivalent. Best effort: a failure doesn't fail the save.
pub fn mark_downloaded(path: &Path) {
    // macOS marks every file a sandboxed app writes by itself, and refuses the app's own mark.
    if crate::edition::STORE {
        return;
    }
    #[cfg(target_os = "macos")]
    {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        // 0081: downloaded, not yet opened. Structured arguments only, no shell.
        let _ = std::process::Command::new("/usr/bin/xattr")
            .arg("-w")
            .arg("com.apple.quarantine")
            .arg(format!("0081;{secs:08x};MyXterm;"))
            .arg(path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status_elsewhere();
    }
    #[cfg(windows)]
    {
        let mut ads = path.as_os_str().to_owned();
        ads.push(":Zone.Identifier");
        // l10n: not-ui the Zone.Identifier stream's own text
        let _ = std::fs::write(PathBuf::from(ads), "[ZoneTransfer]\r\nZoneId=3\r\n");
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = path;
}

/// Remote files copied with ⌘C/Ctrl+C in the tab are downloaded for the local clipboard only up to this total;
/// larger copies use "Save remote files…" (the download is the user's own act, but still bounded).
pub const AUTO_COPY_MAX_BYTES: u64 = 256 << 20;
/// ... and only up to this many files (RDP_CLIPBOARD_R2 B2). Larger copies need a click ("Copy to clipboard").
pub const AUTO_COPY_MAX_FILES: usize = 200;
/// The most a "Copy to clipboard" click may stage.
pub const CLICK_COPY_MAX_BYTES: u64 = 2 << 30;
/// Marker file in every staging folder: only folders carrying it are ever deleted (RDP_CLIPBOARD_R2 B4).
const STAGING_MARKER: &str = ".myxterm-staging";

/// Where files copied from a remote wait to be pasted locally: `<cache>/rdp-clipboard`, private to the user.
pub fn staging_root() -> Option<PathBuf> {
    staging_root_of("rdp-clipboard")
}

/// The staging root `name` in the cache folder (tests: in the temporary folder).
pub fn staging_root_of(name: &str) -> Option<PathBuf> {
    let cache = match cfg!(test) {
        true => Some(std::env::temp_dir().join("myxterm-test-cache")),
        false => myxterm_paths::cache_dir(),
    };
    cache.map(|c| c.join(name))
}

/// Whether `p` is a staged copy (so a paste back into the remote never re-offers what came from it).
pub fn is_staged(p: &Path) -> bool {
    staging_root().is_some_and(|r| p.starts_with(r))
}

/// The staging root, created if missing and checked: a real folder (never a symlink or junction), owned by the
/// same user as the cache folder. `None` when that can't be ensured: staging is then refused (R2 B4).
fn checked_root() -> std::io::Result<PathBuf> {
    checked_root_of("rdp-clipboard")
}

/// The same for the staging root `name` in the cache folder.
fn checked_root_of(name: &str) -> std::io::Result<PathBuf> {
    let root =
        staging_root_of(name).ok_or_else(|| std::io::Error::other(tr!("no cache folder")))?;
    let cache = root.parent().map(Path::to_path_buf).unwrap_or_default();
    std::fs::create_dir_all(&cache)?;
    match std::fs::create_dir(&root) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let meta = std::fs::symlink_metadata(&root)?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(std::io::Error::other(tr!(
            "the staging folder isn't a plain folder"
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if meta.uid() != std::fs::metadata(&cache)?.uid() {
            return Err(std::io::Error::other(tr!(
                "the staging folder belongs to another user"
            )));
        }
        let _ = std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700));
    }
    Ok(root)
}

/// Removes staged copies: only 16-hex-digit folders that carry the marker, never following links (R2 B4/B5).
/// Run at start, at every new copy, and when a copy is cancelled or fails.
pub fn sweep_staging() {
    if let Ok(root) = checked_root() {
        sweep_dir(&root, Duration::ZERO);
    }
}

/// [`sweep_staging`] for the staging root `name`: only what is at least `kept` old.
pub fn sweep_staging_in(name: &str, kept: Duration) {
    if let Ok(root) = checked_root_of(name) {
        sweep_dir(&root, kept);
    }
}

/// The sweep of one staging root (separate for tests).
fn sweep_dir(root: &Path, kept: Duration) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name();
        let ours = name
            .to_str()
            .is_some_and(|n| n.len() == 16 && n.bytes().all(|b| b.is_ascii_hexdigit()));
        let plain_dir = e.file_type().is_ok_and(|t| t.is_dir() && !t.is_symlink());
        let marker = e.path().join(STAGING_MARKER);
        let old = kept.is_zero()
            || (std::fs::metadata(&marker).and_then(|m| m.modified()))
                .is_ok_and(|t| t.elapsed().is_ok_and(|age| age >= kept));
        if ours && plain_dir && old && marker.is_file() {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// Removes one staged copy (cancel, failure), with the same checks as [`sweep_staging`].
pub fn remove_staged(dir: &Path) {
    remove_staged_in("rdp-clipboard", dir);
}

/// The same for a folder of the staging root `name`.
pub fn remove_staged_in(name: &str, dir: &Path) {
    let Some(root) = staging_root_of(name) else {
        return;
    };
    let plain_dir =
        std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink());
    if dir.parent() == Some(root.as_path()) && plain_dir && dir.join(STAGING_MARKER).is_file() {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// A fresh private folder for one copy. Earlier copies are removed (only one copy is ever on the clipboard).
pub fn new_staging_dir() -> std::io::Result<PathBuf> {
    sweep_staging();
    staging_dir_in("rdp-clipboard")
}

/// A fresh private folder in the staging root `name`.
pub fn staging_dir_in(name: &str) -> std::io::Result<PathBuf> {
    let root = checked_root_of(name)?;
    let dir = root.join(random_hex());
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut b = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(&dir)?;
    std::fs::File::create(dir.join(STAGING_MARKER))?;
    Ok(dir)
}

/// Puts files on the OS clipboard as files (Finder, Explorer and Files can paste them). GPUI writes text only, so
/// the OS's own tool does it, with the paths as plain arguments or a list file, never through a shell.
pub fn put_files_on_clipboard(paths: &[PathBuf]) -> Result<(), String> {
    if paths.is_empty() {
        return Err(tr!("no files").into());
    }
    #[cfg(all(target_os = "macos", feature = "mac-app-store"))]
    return myxterm_mac_sandbox::files_to_clipboard(paths);
    #[cfg(all(target_os = "macos", not(feature = "mac-app-store")))]
    {
        // A JS array bridged with `$()`: an NSMutableArray built in JXA put only its first URL on the pasteboard
        // (seen live with two files, 2026-11-29). The item count is checked so a short write is an error.
        // l10n: not-ui the script handed to osascript
        const SCRIPT: &str = "function run(argv) { ObjC.import('AppKit'); \
            var pb = $.NSPasteboard.generalPasteboard; pb.clearContents; \
            var a = []; \
            for (var i = 0; i < argv.length; i++) { a.push($.NSURL.fileURLWithPath(argv[i])); } \
            return pb.writeObjects($(a)) && pb.pasteboardItems.count == argv.length ? 'ok' : 'failed'; }";
        let out = std::process::Command::new("/usr/bin/osascript")
            .args(["-l", "JavaScript", "-e", SCRIPT])
            .args(paths)
            .stdin(std::process::Stdio::null())
            .output_elsewhere()
            .map_err(|e| e.to_string())?;
        if String::from_utf8_lossy(&out.stdout).trim() == "ok" {
            Ok(())
        } else {
            Err(tr!("macOS refused the clipboard update").into())
        }
    }
    #[cfg(windows)]
    {
        // The list goes in a file beside the copies; the script names it through an environment variable.
        let list = paths[0]
            .parent()
            .ok_or(tr!(ctx = "downloads", "no folder"))?
            .join(".clipboard-list.txt");
        let text: String = paths
            .iter()
            .map(|p| format!("{}\r\n", p.display()))
            .collect();
        std::fs::write(&list, text).map_err(|e| e.to_string())?;
        // The system copy by its full path, never one found through the search path or the program's own folder
        // (removable media in portable mode), and without a console window (R2 B6).
        let home = crate::platform::system32()
            .ok_or(tr!("no Windows system folder"))?
            .join("WindowsPowerShell")
            .join("v1.0");
        let mut cmd = std::process::Command::new(home.join("powershell.exe"));
        std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // CREATE_NO_WINDOW
        // Modules only from PowerShell's own folder (Set-Clipboard is in Microsoft.PowerShell.Management there),
        // never from an inherited search path (RDP_LAND_R1 C-2).
        cmd.env("PSModulePath", home.join("Modules"));
        let status = cmd
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Set-Clipboard -LiteralPath (Get-Content -LiteralPath $env:MYXTERM_CLIP_LIST -Encoding UTF8)",
            ])
            .env("MYXTERM_CLIP_LIST", &list)
            .stdin(std::process::Stdio::null())
            .spawn_alone()
            .and_then(|mut c| c.wait())
            .map_err(|e| e.to_string());
        let _ = std::fs::remove_file(&list);
        match status? {
            s if s.success() => Ok(()),
            _ => Err(tr!("Windows refused the clipboard update").into()),
        }
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        // GNOME Files / Nautilus format; KDE and others read text/uri-list. Best effort (not verified).
        let uris: Vec<String> = paths.iter().map(|p| file_uri(p)).collect();
        let body = format!("copy\n{}", uris.join("\n"));
        let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
        let mut cmd = if wayland {
            let mut c = std::process::Command::new("wl-copy");
            c.args(["--type", "x-special/gnome-copied-files"]);
            c
        } else {
            let mut c = std::process::Command::new("xclip");
            c.args([
                "-selection",
                "clipboard",
                "-t",
                "x-special/gnome-copied-files",
            ]);
            c
        };
        let mut child = cmd
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn_alone()
            .map_err(|_| {
                tr!("needs wl-copy (Wayland) or xclip (X11) to put files on the clipboard")
                    .to_string()
            })?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(body.as_bytes())
                .map_err(|e| e.to_string())?;
        }
        // wl-copy and xclip fork a server for the clipboard and exit; their own exit status is the answer.
        match child.wait() {
            Ok(st) if st.success() => Ok(()),
            _ => Err(tr!("the clipboard tool failed").into()),
        }
    }
}

/// `file://` URI with percent-encoding (Linux clipboard formats).
#[cfg(not(any(target_os = "macos", windows)))]
fn file_uri(p: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut out = String::from("file://");
    for &b in p.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// One remote file to save.
#[derive(Debug, Clone)]
pub struct Planned {
    pub index: u32,
    pub name: String,
    pub size: u64,
}

/// What [`plan`] did with a remote list: the files to save and the ones skipped, with the reason.
#[derive(Debug, Default)]
pub struct Plan {
    pub files: Vec<Planned>,
    pub skipped: Vec<(String, &'static str)>,
}

/// Picks the remote entries that can be saved in this version: regular files with a known size and a clean name.
pub fn plan(files: &[RemoteFile]) -> Plan {
    let mut p = Plan::default();
    for f in files {
        let reason = if f.dir {
            Some(tr!("folders aren't copied yet"))
        } else if f.nested {
            Some(tr!("is inside a folder"))
        } else if f.size.is_none() {
            Some(tr!("size unknown"))
        } else {
            None
        };
        if let Some(r) = reason {
            p.skipped.push((f.name.clone(), r));
            continue;
        }
        match clean_name(&f.name) {
            Ok(name) => p.files.push(Planned {
                index: f.index,
                name,
                size: f.size.unwrap_or(0),
            }),
            Err(r) => p.skipped.push((f.name.clone(), r)),
        }
    }
    p
}

/// The size of all of `files` together: the true total, never a wrapped one. The sizes are the remote's own words
/// (any 64-bit number): two files of 2^63 bytes are "more than anything", not 0 (BUG-069).
pub fn total_size(files: &[Planned]) -> u64 {
    files.iter().fold(0u64, |t, f| t.saturating_add(f.size))
}

/// What a copy of the remote's files to the local clipboard does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardCopy {
    /// Within the limits: download into the staging folder.
    Start,
    /// More than an automatic copy takes ([`AUTO_COPY_MAX_BYTES`], [`AUTO_COPY_MAX_FILES`]): only on a click.
    NeedsClick,
    /// More than the clipboard takes at all ([`CLICK_COPY_MAX_BYTES`]): "Save remote files…" instead.
    TooLarge,
}

/// The gate for staging remote files for the local clipboard. `clicked`: the user pressed "Copy to clipboard"
/// (otherwise the copy follows a ⌘C/Ctrl+C in the tab). Every file and the true total are held to the limit: no
/// set of sizes the remote can name gets more than [`CLICK_COPY_MAX_BYTES`] staged, or more than
/// [`AUTO_COPY_MAX_BYTES`] without a click.
pub fn clipboard_copy(files: &[Planned], clicked: bool) -> ClipboardCopy {
    let total = total_size(files);
    if total > CLICK_COPY_MAX_BYTES || files.iter().any(|f| f.size > CLICK_COPY_MAX_BYTES) {
        return ClipboardCopy::TooLarge;
    }
    let automatic = total <= AUTO_COPY_MAX_BYTES && files.len() <= AUTO_COPY_MAX_FILES;
    if clicked || automatic {
        ClipboardCopy::Start
    } else {
        ClipboardCopy::NeedsClick
    }
}

/// Saving a remote file list into a folder, one piece at a time. Moved to a background task for each write and
/// back (the UI thread never touches the disk).
#[derive(Debug)]
pub struct Download {
    pub list: u32,
    pub dir: PathBuf,
    pub files: Vec<Planned>,
    pub skipped: Vec<(String, &'static str)>,
    /// Index into `files` of the file being written.
    pub current: usize,
    pub offset: u64,
    part: Option<(File, PathBuf)>,
    pub saved: Vec<PathBuf>,
    pub failed: Vec<(String, String)>,
    pub total: u64,
    pub done: u64,
    /// The most this download writes in all (the clipboard's staging folder), whatever sizes the remote named.
    limit: Option<u64>,
    /// Bytes written so far, over all files.
    written: u64,
}

/// What to do after a write.
#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    /// Ask for this piece: (remote index, offset, length).
    Fetch(u32, u64, u32),
    Finished,
}

impl Download {
    pub fn new(list: u32, dir: PathBuf, plan: Plan) -> Download {
        let total = total_size(&plan.files);
        Download {
            list,
            dir,
            files: plan.files,
            skipped: plan.skipped,
            current: 0,
            offset: 0,
            part: None,
            saved: Vec::new(),
            failed: Vec::new(),
            total,
            done: 0,
            limit: None,
            written: 0,
        }
    }

    /// The same download, writing at most `limit` bytes in all: the backstop under [`clipboard_copy`], counted on
    /// the bytes that really arrive, not on the sizes the remote named.
    pub fn limited(mut self, limit: u64) -> Download {
        self.limit = Some(limit);
        self
    }

    /// The next piece to ask for (opening the next file's `.part` when needed), finishing empty files on the way.
    pub fn next(&mut self) -> Next {
        while let Some(f) = self.files.get(self.current).cloned() {
            if self.part.is_none() {
                match create_part(&self.dir) {
                    Ok(p) => self.part = Some(p),
                    Err(e) => {
                        self.fail_current(e.to_string());
                        continue;
                    }
                }
            }
            if self.offset >= f.size {
                self.complete_current();
                continue;
            }
            let len = (f.size - self.offset).min(u64::from(FETCH_CHUNK)) as u32;
            return Next::Fetch(f.index, self.offset, len);
        }
        Next::Finished
    }

    /// Writes one piece. More bytes than asked, or past the advertised size, fail the file (R1 B4, size is advisory
    /// only as an upper bound); an empty piece before the end means the remote's file was shorter.
    pub fn write(&mut self, data: &[u8], asked: u32) {
        let Some(f) = self.files.get(self.current).cloned() else {
            return;
        };
        let len = data.len() as u64;
        let past_size = self.offset.checked_add(len).is_none_or(|end| end > f.size);
        if data.len() > asked as usize || past_size {
            return self.fail_current(tr!("the remote sent more than the file's size").into());
        }
        if data.is_empty() {
            return self.fail_current(tr!("the remote file ended early").into());
        }
        if self
            .limit
            .is_some_and(|limit| self.written.saturating_add(len) > limit)
        {
            return self.fail_current(tr!("it is more than the clipboard takes").into());
        }
        let Some((file, _)) = self.part.as_mut() else {
            return;
        };
        if let Err(e) = file.write_all(data) {
            return self.fail_current(e.to_string());
        }
        // `offset + len <= f.size` was checked above; the totals are for the progress line and the limit.
        self.offset += len;
        self.done = self.done.saturating_add(len);
        self.written = self.written.saturating_add(len);
    }

    /// The remote refused or lost the current file.
    pub fn chunk_failed(&mut self) {
        self.fail_current(tr!("the remote didn't send it (its clipboard may have changed)").into());
    }

    /// Stops: the unfinished `.part` file is removed.
    pub fn cancel(&mut self) {
        self.drop_part();
        self.current = self.files.len();
    }

    fn complete_current(&mut self) {
        let Some(f) = self.files.get(self.current).cloned() else {
            return;
        };
        if let Some((file, part)) = self.part.take() {
            let result = file
                .sync_all()
                .and_then(|()| finish_part(&part, &self.dir, &f.name));
            drop(file);
            match result {
                Ok(path) => {
                    mark_downloaded(&path);
                    self.saved.push(path);
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&part);
                    self.failed.push((f.name.clone(), e.to_string()));
                }
            }
        }
        self.current += 1;
        self.offset = 0;
    }

    fn fail_current(&mut self, why: String) {
        if let Some(f) = self.files.get(self.current) {
            self.failed.push((f.name.clone(), why));
            self.done = self.done.saturating_add(f.size.saturating_sub(self.offset));
        }
        self.drop_part();
        self.current += 1;
        self.offset = 0;
    }

    fn drop_part(&mut self) {
        if let Some((file, part)) = self.part.take() {
            drop(file);
            let _ = std::fs::remove_file(part);
        }
    }
}

impl Drop for Download {
    fn drop(&mut self) {
        self.drop_part();
    }
}

/// One local file on offer: opened once, read through this handle only.
#[derive(Debug)]
pub struct OfferedFile {
    file: File,
    pub name: String,
    pub size: u64,
    mtime: Option<SystemTime>,
}

/// Local files on the remote clipboard.
#[derive(Debug)]
pub struct Offer {
    pub generation: u32,
    pub files: Vec<OfferedFile>,
    pub since: std::time::Instant,
    /// How far the remote has read each file.
    pub sending: Sending,
}

/// How much of each offered file the remote has read (the byte ranges served, merged), for the progress notice and
/// to know whether a copy is under way (RC1: a 16 MB copy showed nothing, neither progress nor failure).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sending {
    names: Vec<String>,
    sizes: Vec<u64>,
    /// Per file: the ranges served, sorted, disjoint, at most [`MAX_RANGES`].
    served: Vec<Vec<(u64, u64)>>,
}

/// Ranges kept per file; past that the two closest are joined (a progress figure, never a correctness one).
const MAX_RANGES: usize = 64;

impl Sending {
    pub fn new(files: &[OfferedFile]) -> Sending {
        Sending::of(files.iter().map(|f| (f.name.clone(), f.size)))
    }

    /// From (name, size) pairs, in offer order.
    pub fn of(files: impl IntoIterator<Item = (String, u64)>) -> Sending {
        let (names, sizes): (Vec<String>, Vec<u64>) = files.into_iter().unzip();
        let served = vec![Vec::new(); sizes.len()];
        Sending {
            names,
            sizes,
            served,
        }
    }

    /// Bytes of file `i` served.
    fn done(&self, i: usize) -> u64 {
        self.served[i].iter().map(|(a, b)| b - a).sum()
    }

    /// A piece `offset..offset + len` of file `index` was sent.
    pub fn served(&mut self, index: u32, offset: u64, len: u32) {
        let i = index as usize;
        let (Some(ranges), Some(size)) = (self.served.get_mut(i), self.sizes.get(i)) else {
            return;
        };
        let (mut a, mut b) = (
            offset.min(*size),
            offset.saturating_add(u64::from(len)).min(*size),
        );
        if a >= b {
            return;
        }
        // Merge with every range it touches or overlaps.
        ranges.retain(|&(x, y)| {
            if y < a || x > b {
                true
            } else {
                a = a.min(x);
                b = b.max(y);
                false
            }
        });
        let at = ranges.partition_point(|&(x, _)| x < a);
        ranges.insert(at, (a, b));
        if ranges.len() > MAX_RANGES {
            let k = (1..ranges.len())
                .min_by_key(|k| ranges[*k].0 - ranges[*k - 1].1)
                .unwrap_or(1);
            ranges[k - 1].1 = ranges[k].1;
            ranges.remove(k);
        }
    }

    /// The name of file `index` (for messages).
    pub fn name(&self, index: u32) -> &str {
        self.names
            .get(index as usize)
            .map_or_else(|| tr!("a file"), String::as_str)
    }

    /// The files the remote has started reading.
    fn started(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.sizes.len()).filter(|i| !self.served[*i].is_empty())
    }

    /// Some file was read in part, not to its end: a copy is under way.
    pub fn in_progress(&self) -> bool {
        self.started().any(|i| self.done(i) < self.sizes[i])
    }

    /// Bytes read so far and in all, over the files the remote has started reading.
    pub fn totals(&self) -> (u64, u64) {
        self.started().fold((0u64, 0u64), |(d, t), i| {
            (
                d.saturating_add(self.done(i)),
                t.saturating_add(self.sizes[i]),
            )
        })
    }

    /// "Copying a.zip to the remote: 4.0 MB of 16 MB" / "Copied a.zip to the remote (16 MB)", over the files the remote
    /// has started reading; `None` before it reads anything.
    pub fn text(&self) -> Option<String> {
        let started: Vec<usize> = self.started().collect();
        if started.is_empty() {
            return None;
        }
        let (done, total) = self.totals();
        let (done, total) = (
            crate::file_list::human_size(done),
            crate::file_list::human_size(total),
        );
        let progress = self.in_progress();
        Some(match (started.as_slice(), progress) {
            ([i], true) => tr!(
                "Copying “{name}” to the remote: {done} of {total}…",
                name = self.names[*i],
                done = done,
                total = total
            ),
            ([i], false) => tr!(
                "Copied “{name}” to the remote ({total}).",
                name = self.names[*i],
                total = total
            ),
            (many, true) => trn!(
                n = many.len(),
                one = "Copying {n} file to the remote: {done} of {total}…",
                other = "Copying {n} files to the remote: {done} of {total}…",
                done = done,
                total = total
            ),
            (many, false) => trn!(
                n = many.len(),
                one = "Copied {n} file to the remote ({total}).",
                other = "Copied {n} files to the remote ({total}).",
                total = total
            ),
        })
    }

    /// The copy stopped without an error from either side: the remote stopped asking.
    pub fn stalled_text(&self) -> String {
        let (done, total) = self.totals();
        tr!(
            "The copy to the remote stopped at {done} of {total}: the remote stopped asking for data. Paste again on the remote to retry.",
            done = crate::file_list::human_size(done),
            total = crate::file_list::human_size(total)
        )
    }
}

/// Why a file didn't reach the remote, in words, for the helper's refusal `why` of file `name` (`None`: a file of an
/// offer that is gone, name unknown).
pub fn refusal_text(why: ServeRefusal, name: Option<&str>) -> String {
    match (why, name) {
        (ServeRefusal::NotOffered, Some(name)) => tr!(
            "“{name}” didn't reach the remote: it was no longer on the remote clipboard when the remote asked for it. Copy it again.",
            name = name
        ),
        (ServeRefusal::NotOffered, None) => tr!(
            "A file didn't reach the remote: it was no longer on the remote clipboard when the remote asked for it. Copy it again."
        )
        .into(),
        (ServeRefusal::OutOfRange, _) => {
            tr!("The remote asked for a file that wasn't offered; nothing was sent.").to_string()
        }
        (ServeRefusal::TooManyRequests, Some(name)) => tr!(
            "“{name}” didn't reach the remote: it asked for more pieces at once than MyXterm serves. Paste again on the remote.",
            name = name
        ),
        (ServeRefusal::TooManyRequests, None) => tr!(
            "A file didn't reach the remote: it asked for more pieces at once than MyXterm serves. Paste again on the remote."
        )
        .into(),
        (ServeRefusal::TimedOut, Some(name)) => tr!(
            "“{name}” didn't reach the remote: reading it on this computer took longer than 30 seconds.",
            name = name
        ),
        (ServeRefusal::TimedOut, None) => tr!(
            "A file didn't reach the remote: reading it on this computer took longer than 30 seconds."
        )
        .into(),
    }
}

/// The local read for file `name` failed (it changed or vanished since it was offered, or the offer expired).
pub fn read_failed_text(name: &str, expired: bool) -> String {
    if expired {
        tr!(
            "“{name}” didn't reach the remote: files stay on the remote clipboard for {minutes} minutes. Copy it again.",
            name = name,
            minutes = OFFER_LIFETIME.as_secs() / 60
        )
    } else {
        tr!(
            "“{name}” didn't reach the remote: it changed or couldn't be read on this computer after it was copied. Copy it again.",
            name = name
        )
    }
}

/// Opens local paths for an offer: regular files only, never through a symlink (the path's own metadata, not
/// followed, must be a regular file and match the opened handle). Returns the files and the names skipped, with why.
pub fn open_for_offer(paths: &[PathBuf]) -> (Vec<OfferedFile>, Vec<(String, &'static str)>) {
    let mut files = Vec::new();
    let mut skipped = Vec::new();
    for p in paths {
        let shown = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| p.display().to_string());
        if files.len() >= MAX_OFFER_FILES {
            skipped.push((shown, tr!("more than 1000 files at once")));
            continue;
        }
        match open_one(p) {
            Ok(f) => files.push(f),
            Err(why) => skipped.push((shown, why)),
        }
    }
    (files, skipped)
}

fn open_one(p: &Path) -> Result<OfferedFile, &'static str> {
    let meta = std::fs::symlink_metadata(p).map_err(|_| tr!("can't be read"))?;
    if meta.file_type().is_symlink() {
        return Err(tr!("is a link"));
    }
    if meta.is_dir() {
        return Err(tr!("folders aren't copied yet"));
    }
    if !meta.is_file() {
        return Err(tr!("isn't a regular file"));
    }
    let name = p
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or(tr!("name isn't valid text"))?
        .to_string();
    if name.is_empty()
        || name.len() > MAX_FILE_NAME
        || name.encode_utf16().count() > 259
        || name.contains(':')
    {
        return Err(tr!("name can't be used on the remote"));
    }
    let file = File::open(p).map_err(|_| tr!("can't be opened"))?;
    let opened = file.metadata().map_err(|_| tr!("can't be read"))?;
    if !same_file(&meta, &opened) {
        return Err(tr!("changed while being opened"));
    }
    Ok(OfferedFile {
        file,
        name,
        size: opened.len(),
        mtime: opened.modified().ok(),
    })
}

#[cfg(unix)]
fn same_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino() && b.is_file()
}

#[cfg(not(unix))]
fn same_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    a.len() == b.len() && a.modified().ok() == b.modified().ok() && b.is_file()
}

impl Offer {
    /// What crosses the pipe: names, sizes, modification times.
    pub fn listing(&self) -> Vec<LocalFile> {
        self.files
            .iter()
            .map(|f| LocalFile {
                name: f.name.clone(),
                size: f.size,
                mtime: f
                    .mtime
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0),
            })
            .collect()
    }

    /// A handle to read `index` from, after checking the request against what was offered (R1 B11).
    pub fn reader(&self, generation: u32, index: u32, offset: u64, len: u32) -> Option<Reader> {
        if generation != self.generation || len as usize > MAX_CHUNK {
            return None;
        }
        let f = self.files.get(index as usize)?;
        if offset.checked_add(u64::from(len))? > f.size {
            return None;
        }
        Some(Reader {
            file: f.file.try_clone().ok()?,
            size: f.size,
            mtime: f.mtime,
            offset,
            len,
        })
    }
}

/// One read, done on a background task.
#[derive(Debug)]
pub struct Reader {
    file: File,
    size: u64,
    mtime: Option<SystemTime>,
    offset: u64,
    len: u32,
}

impl Reader {
    /// Exactly `len` bytes at `offset`, or `None` if the file changed since it was offered (size or modification
    /// time) or the read falls short.
    pub fn read(mut self) -> Option<Vec<u8>> {
        let meta = self.file.metadata().ok()?;
        if meta.len() != self.size || meta.modified().ok() != self.mtime {
            return None;
        }
        self.file.seek(SeekFrom::Start(self.offset)).ok()?;
        let mut buf = vec![0u8; self.len as usize];
        self.file.read_exact(&mut buf).ok()?;
        Some(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("myxterm-rdpfiles-{tag}-{}", random_hex()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn the_sweep_removes_only_marked_staging_folders_and_never_follows_links() {
        let root = tmp("sweep");
        let keep_outside = tmp("sweep-outside");
        std::fs::write(keep_outside.join("precious.txt"), b"x").unwrap();
        let ours = root.join("0123456789abcdef");
        std::fs::create_dir(&ours).unwrap();
        std::fs::write(ours.join(STAGING_MARKER), b"").unwrap();
        std::fs::write(ours.join("copied.bin"), b"x").unwrap();
        let unmarked = root.join("fedcba9876543210");
        std::fs::create_dir(&unmarked).unwrap();
        let other = root.join("not-ours");
        std::fs::create_dir(&other).unwrap();
        std::fs::write(other.join(STAGING_MARKER), b"").unwrap();
        #[cfg(unix)]
        {
            std::fs::write(keep_outside.join(STAGING_MARKER), b"").unwrap();
            std::os::unix::fs::symlink(&keep_outside, root.join("aaaaaaaaaaaaaaaa")).unwrap();
        }
        sweep_dir(&root, Duration::ZERO);
        assert!(!ours.exists());
        assert!(unmarked.exists() && other.exists());
        assert!(
            keep_outside.join("precious.txt").exists(),
            "a link's target is never touched"
        );
        std::fs::remove_dir_all(root).unwrap();
        std::fs::remove_dir_all(keep_outside).unwrap();
    }

    #[test]
    fn remote_names_are_cleaned_or_refused_never_renamed() {
        assert_eq!(clean_name("report.pdf").unwrap(), "report.pdf");
        assert_eq!(clean_name("notes. . ").unwrap(), "notes");
        for bad in [
            "../x",
            "a/b",
            "a\\b",
            "C:x",
            "",
            ".",
            "..",
            ".bashrc",
            "con",
            "CON.txt",
            "Lpt9.log",
            "conin$",
            "nul .txt",
            "a\u{202E}gpj.exe",
            "a\u{0007}b",
            "what?",
            "x\u{FEFF}",
        ] {
            assert!(clean_name(bad).is_err(), "{bad:?}");
        }
        assert!(clean_name(&"a".repeat(MAX_FILE_NAME + 1)).is_err());
        assert!(
            clean_name("console.log").is_ok(),
            "only the exact device names"
        );
    }

    #[test]
    fn collisions_get_numbered_names_and_nothing_is_overwritten() {
        assert_eq!(candidate("a.txt", 2), "a (2).txt");
        assert_eq!(candidate("Makefile", 1), "Makefile (1)");
        assert_eq!(candidate(".x", 1), ".x (1)");
        let dir = tmp("finish");
        std::fs::write(dir.join("a.txt"), b"keep me").unwrap();
        let (mut f, part) = create_part(&dir).unwrap();
        f.write_all(b"new").unwrap();
        drop(f);
        let out = finish_part(&part, &dir, "a.txt").unwrap();
        assert_eq!(out, dir.join("a (1).txt"));
        assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"keep me");
        assert_eq!(std::fs::read(&out).unwrap(), b"new");
        assert!(!part.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn rf(index: u32, name: &str, size: Option<u64>) -> RemoteFile {
        RemoteFile {
            index,
            name: name.into(),
            size,
            dir: false,
            nested: false,
        }
    }

    #[test]
    fn a_download_writes_pieces_checks_sizes_and_leaves_no_part_files() {
        let dir = tmp("dl");
        let mut folder = rf(3, "logs", None);
        folder.dir = true;
        let p = plan(&[
            rf(0, "a.txt", Some(5)),
            rf(1, "empty", Some(0)),
            folder,
            rf(4, "nul", Some(1)),
            rf(5, "big", Some(4)),
        ]);
        assert_eq!(p.skipped.len(), 2);
        let mut d = Download::new(7, dir.clone(), p);
        assert_eq!(d.next(), Next::Fetch(0, 0, 5));
        d.write(b"hel", 5);
        assert_eq!(d.next(), Next::Fetch(0, 3, 2));
        d.write(b"lo", 2);
        // a.txt done, the empty file finishes without a fetch, then "big".
        assert_eq!(d.next(), Next::Fetch(5, 0, 4));
        d.write(b"12345", 4); // more than asked: the file fails
        assert_eq!(d.next(), Next::Finished);
        assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"hello");
        assert_eq!(std::fs::read(dir.join("empty")).unwrap(), b"");
        assert_eq!(d.saved.len(), 2);
        assert_eq!(d.failed.len(), 1);
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".part"))
            .collect();
        assert!(leftovers.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn planned(sizes: &[u64]) -> Vec<Planned> {
        sizes
            .iter()
            .enumerate()
            .map(|(i, size)| Planned {
                index: i as u32,
                name: format!("f{i}"),
                size: *size,
            })
            .collect()
    }

    /// BUG-069: the sizes are the remote's own words. Sums that pass 2^64 used to wrap in release builds (two files
    /// of 2^63 bytes "totalled" 0), which passed both limits and started an automatic download with no end.
    #[test]
    fn sizes_near_u64_max_never_wrap_past_the_clipboard_limits() {
        const HALF: u64 = 1 << 63;
        let wrapping: [&[u64]; 6] = [
            &[HALF, HALF],                 // wrapped to 0
            &[u64::MAX, 1],                // wrapped to 0
            &[u64::MAX, u64::MAX],         // wrapped to u64::MAX - 1
            &[u64::MAX, 2, 5],             // wrapped to 6
            &[HALF, HALF, 100],            // wrapped to 100
            &[u64::MAX - 10, 10, 1, 4096], // wrapped to 4096
        ];
        for sizes in wrapping {
            let files = planned(sizes);
            assert_eq!(total_size(&files), u64::MAX, "{sizes:?}");
            for clicked in [false, true] {
                assert_eq!(
                    clipboard_copy(&files, clicked),
                    ClipboardCopy::TooLarge,
                    "{sizes:?} clicked={clicked}"
                );
            }
            // The progress total doesn't wrap either.
            let d = Download::new(
                1,
                PathBuf::new(),
                Plan {
                    files,
                    skipped: Vec::new(),
                },
            );
            assert_eq!(d.total, u64::MAX, "{sizes:?}");
        }
        // One file alone, at and around every limit: (size, after a copy in the tab, after a click).
        use ClipboardCopy::{NeedsClick, Start, TooLarge};
        for (size, auto, click) in [
            (0, Start, Start),
            (AUTO_COPY_MAX_BYTES, Start, Start),
            (AUTO_COPY_MAX_BYTES + 1, NeedsClick, Start),
            (CLICK_COPY_MAX_BYTES, NeedsClick, Start),
            (CLICK_COPY_MAX_BYTES + 1, TooLarge, TooLarge),
            (u64::MAX, TooLarge, TooLarge),
        ] {
            let files = planned(&[size]);
            assert_eq!(clipboard_copy(&files, false), auto, "{size}");
            assert_eq!(clipboard_copy(&files, true), click, "{size}");
        }
        // The total counts, not only each file; and many small files need a click.
        let files = planned(&[CLICK_COPY_MAX_BYTES / 2, CLICK_COPY_MAX_BYTES / 2, 1]);
        assert_eq!(clipboard_copy(&files, true), TooLarge);
        let files = planned(&vec![1; AUTO_COPY_MAX_FILES + 1]);
        assert_eq!(clipboard_copy(&files, false), NeedsClick);
        assert_eq!(clipboard_copy(&files, true), Start);
    }

    /// The backstop under the gate: a clipboard download stops writing at its limit, counted on the bytes that
    /// arrive, and a piece that would pass the end of a file of almost 2^64 bytes is refused without wrapping.
    #[test]
    fn a_limited_download_never_writes_past_its_limit() {
        let dir = tmp("limit");
        let p = Plan {
            files: planned(&[u64::MAX, 6, 3]),
            skipped: Vec::new(),
        };
        let mut d = Download::new(1, dir.clone(), p).limited(8);
        assert_eq!(d.next(), Next::Fetch(0, 0, FETCH_CHUNK));
        d.write(b"12345", FETCH_CHUNK);
        assert_eq!(d.next(), Next::Fetch(0, 5, FETCH_CHUNK));
        d.write(b"6789", FETCH_CHUNK); // 9 > 8: the file fails, its part file goes
        assert_eq!(d.failed.len(), 1);
        assert_eq!(d.done, u64::MAX, "the failed file's rest counts as done");
        assert_eq!(d.next(), Next::Fetch(1, 0, 6));
        d.write(b"abc", 6); // 5 + 3 = 8: exactly the limit
        assert_eq!(d.next(), Next::Fetch(1, 3, 3));
        d.write(b"def", 3); // past it
        assert_eq!(d.next(), Next::Fetch(2, 0, 3));
        d.write(b"x", 3);
        assert_eq!(d.next(), Next::Finished);
        assert_eq!(d.failed.len(), 3);
        assert!(d.saved.is_empty());
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            0,
            "nothing staged"
        );
        std::fs::remove_dir_all(dir).unwrap();

        // Without wrapping at the end of the number line: an offset near u64::MAX plus a piece.
        let dir = tmp("limit-end");
        let mut d = Download::new(
            1,
            dir.clone(),
            Plan {
                files: planned(&[u64::MAX]),
                skipped: Vec::new(),
            },
        );
        assert!(matches!(d.next(), Next::Fetch(0, 0, _)));
        d.offset = u64::MAX - 2;
        d.write(b"12345", FETCH_CHUNK);
        assert_eq!(d.failed.len(), 1, "5 bytes from MAX - 2 pass the size");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_cancelled_or_short_download_removes_its_part_file() {
        let dir = tmp("cancel");
        let mut d = Download::new(
            1,
            dir.clone(),
            plan(&[rf(0, "a.bin", Some(10)), rf(1, "b.bin", Some(10))]),
        );
        assert!(matches!(d.next(), Next::Fetch(..)));
        d.write(b"12", 10);
        d.write(b"", 8); // the remote ended early
        assert!(matches!(d.next(), Next::Fetch(1, 0, 10)));
        d.cancel();
        assert_eq!(d.next(), Next::Finished);
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            0,
            "no part files, nothing saved"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn offers_take_regular_files_only_and_reads_are_checked() {
        let dir = tmp("offer");
        let a = dir.join("a.txt");
        std::fs::write(&a, b"0123456789").unwrap();
        std::fs::create_dir(dir.join("sub")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&a, dir.join("link")).unwrap();
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut paths = vec![a.clone(), dir.join("sub"), dir.join("missing")];
        #[cfg(unix)]
        paths.push(dir.join("link"));
        let (files, skipped) = open_for_offer(&paths);
        assert_eq!(files.len(), 1);
        assert_eq!(skipped.len(), paths.len() - 1);
        let sending = Sending::new(&files);
        let offer = Offer {
            generation: 3,
            files,
            since: std::time::Instant::now(),
            sending,
        };
        assert_eq!(offer.listing()[0].size, 10);
        assert_eq!(offer.reader(3, 0, 2, 4).unwrap().read().unwrap(), b"2345");
        assert!(offer.reader(2, 0, 0, 1).is_none(), "another generation");
        assert!(offer.reader(3, 1, 0, 1).is_none(), "no such index");
        assert!(offer.reader(3, 0, 8, 4).is_none(), "past the end");
        // The file changed after the offer: refused.
        std::fs::write(&a, b"0123456789abc").unwrap();
        assert!(offer.reader(3, 0, 0, 4).unwrap().read().is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// RC1: a 16,873,216-byte copy to the remote showed nothing at all. Progress at several sizes, served in the
    /// pieces the helper hands out (at most MAX_CHUNK), out of order and repeated; done only at the last byte.
    #[test]
    fn a_copy_to_the_remote_shows_progress_and_its_end_at_every_size() {
        for size in [
            31u64,
            4096,
            MAX_CHUNK as u64,
            MAX_CHUNK as u64 + 1,
            16_873_216,
        ] {
            let mut s = Sending::of([("rc1.zip".to_string(), size)]);
            assert_eq!(s.text(), None, "nothing read yet: no notice");
            assert!(!s.in_progress());
            let piece = MAX_CHUNK as u64;
            let mut offsets: Vec<u64> = (0..size.div_ceil(piece)).map(|i| i * piece).collect();
            // The last piece first (a server may ask out of order), then the rest, one of them twice.
            offsets.rotate_right(1);
            offsets.push(0);
            for (k, at) in offsets.iter().enumerate() {
                let len = (size - at).min(piece) as u32;
                s.served(0, *at, len);
                let text = s.text().expect("a notice once reading started");
                let last = k + 1 >= offsets.len() - 1;
                if last {
                    assert!(!s.in_progress(), "{size}: done");
                    assert!(
                        text.starts_with("Copied \u{201c}rc1.zip\u{201d} to the remote"),
                        "{text}"
                    );
                } else if size > piece {
                    assert!(s.in_progress(), "{size} at {at}");
                    assert!(
                        text.starts_with("Copying \u{201c}rc1.zip\u{201d} to the remote: "),
                        "{text}"
                    );
                }
            }
            assert_eq!(s.totals(), (size, size));
        }
        // Pieces count once, never past the end; a piece of an unknown file is ignored.
        let mut s = Sending::of([("a".to_string(), 10), ("b".to_string(), 16_873_216)]);
        s.served(1, 0, MAX_CHUNK as u32);
        s.served(1, 0, 10);
        s.served(0, 5, 100);
        s.served(9, 0, 1);
        // Bytes 5..10 of `a` (clamped to its end) and the first MiB of `b`, counted once.
        assert_eq!(s.totals(), (5 + MAX_CHUNK as u64, 10 + 16_873_216));
        assert!(s.in_progress());
        assert_eq!(
            s.text().unwrap(),
            "Copying 2 files to the remote: 1.0 MB of 16 MB\u{2026}"
        );
        assert_eq!(
            s.stalled_text(),
            "The copy to the remote stopped at 1.0 MB of 16 MB: the remote stopped asking for data. Paste again on the remote to retry."
        );
        assert_eq!(s.name(1), "b");
        assert_eq!(s.name(7), "a file");
    }

    /// Every way a copy to the remote can fail has its own words, naming the file when it is known.
    #[test]
    fn each_failure_of_a_copy_to_the_remote_says_why() {
        let all = [
            ServeRefusal::NotOffered,
            ServeRefusal::OutOfRange,
            ServeRefusal::TooManyRequests,
            ServeRefusal::TimedOut,
        ];
        let texts: Vec<String> = all
            .iter()
            .map(|w| refusal_text(*w, Some("rc1.zip")))
            .collect();
        for (i, t) in texts.iter().enumerate() {
            for u in &texts[i + 1..] {
                assert_ne!(t, u);
            }
        }
        assert!(texts[0].starts_with("\u{201c}rc1.zip\u{201d} didn't reach the remote"));
        assert!(refusal_text(ServeRefusal::TimedOut, None).starts_with("A file didn't reach"));
        assert!(read_failed_text("rc1.zip", true).contains("10 minutes"));
        assert!(read_failed_text("rc1.zip", false).contains("changed or couldn't be read"));
    }
}
