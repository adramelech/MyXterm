//! Read-only PuTTY session import (SESS-006), from both places PuTTY keeps sessions:
//! - Unix: one file per session in `~/.putty/sessions/` (or `$XDG_CONFIG_HOME/putty/sessions/`), named after the
//!   escaped session name, holding `Key=Value` lines ([`parse_unix_dir`], [`parse_unix_session`]).
//! - Windows: a registry export (`.reg`, UTF-16LE with BOM from regedit 5, or `REGEDIT4` ANSI) of
//!   `HKEY_CURRENT_USER\Software\SimonTatham\PuTTY\Sessions\<escaped name>` ([`parse_reg`]).
//!
//! Format: session names are escaped by PuTTY's `mungestr` (space, `\`, `*`, `?`, `%`, control and non-ASCII bytes
//! and a leading `.` become `%XX`); values are the same names in both layouts (`HostName`, `PortNumber`, `UserName`,
//! `Protocol`, `PublicKeyFile`, `Compression`, `X11Forward`, `AgentFwd`, `PingIntervalSecs`, `RemoteCommand`,
//! `ProxyMethod`, `ProxyHost`, …). Numbers are decimal in the Unix files and `dword:` hex in `.reg` files. PuTTY has no
//! folders; a `Folder/Name` or `Folder\Name` session name is mapped to a folder. A missing `Protocol` means SSH
//! (PuTTY's default).
//!
//! Security (REG-025, untrusted input): never panics; files over [`MAX_FILE_BYTES`] are rejected, lines over
//! [`MAX_LINE_BYTES`] and values over [`MAX_FIELD_BYTES`] are ignored; at most [`MAX_SESSIONS`] sessions are read.
//! Hosts and users are validated like the MobaXterm importer (no control characters, no leading `-`). A session
//! whose host, port, user or protocol appears twice with different values is skipped rather than guessed.
//! PuTTY stores no passwords; nothing here decrypts anything (ENGINEERING_RULES §5). Proxy settings are reported, not
//! applied. Key paths are kept (`.ppk` works as it is); Windows key paths seen on another OS are flagged
//! for re-linking (REG-023).
//!
//! This module also holds the result type and helpers shared with [`crate::securecrt`].

pub use crate::mobaxterm::Skipped;
use crate::mobaxterm::decode_bytes;
use crate::{Entry, Flow, Kind, Origin, Parity, SerialOptions, SshOptions};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Largest file read by any importer here (a `.reg` export, an XML export).
pub const MAX_FILE_BYTES: usize = 16 * 1024 * 1024;
/// Largest single per-session file (`~/.putty/sessions/*`, SecureCRT `*.ini`).
pub const MAX_SESSION_FILE_BYTES: usize = 1024 * 1024;
/// Sessions read from one import; the rest are reported as one skipped item.
pub const MAX_SESSIONS: usize = 100_000;
/// Lines longer than this are ignored.
pub const MAX_LINE_BYTES: usize = 8 * 1024;
/// Values longer than this are ignored (a session whose host/port/user/protocol is too long is skipped).
pub const MAX_FIELD_BYTES: usize = 4 * 1024;
pub(crate) const MAX_NAME_LEN: usize = 255;
pub(crate) const MAX_FOLDER_DEPTH: usize = 32;
const MAX_HOST_LEN: usize = 255;
const MAX_USER_LEN: usize = 255;
const MAX_DISPLAY_NAME: usize = 80;

/// Result of one import (PuTTY or SecureCRT). Nothing is written anywhere; the caller previews and then stores
/// `entries` with [`crate::Store::import`] (stable ids make re-import idempotent).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Import {
    pub entries: Vec<Entry>,
    /// Sessions not imported (other protocols, malformed or hostile values), shown in the import summary.
    pub skipped: Vec<Skipped>,
    /// Settings seen on imported sessions but not applied (or applied with a caveat), with session counts.
    pub unsupported_fields: Vec<String>,
    /// (entry id, key name): sessions whose SSH key is in the other program's key store (Xshell).
    pub stored_keys: Vec<(String, String)>,
    /// How many of them have the key's passphrase saved in the source. It was never read or decoded.
    pub key_passphrases: usize,
    /// Sessions that had a saved (encrypted) password in the source. The passwords were never read or decoded.
    pub saved_passwords: usize,
}

#[derive(Debug)]
pub enum ImportError {
    Io(PathBuf, std::io::Error),
    /// The input is larger than the stated limit (bytes).
    TooLarge(usize),
    /// The whole input is unusable (not a registry export, broken XML, a DOCTYPE, …).
    Malformed(String),
}

impl std::fmt::Display for ImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ImportError::Io(p, e) => write!(f, "{}: {e}", p.display()),
            ImportError::TooLarge(n) => {
                write!(f, "the file is larger than {} MiB", n / (1024 * 1024))
            }
            ImportError::Malformed(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for ImportError {}

// ---------------------------------------------------------------------------------------------------------------
// Public PuTTY API
// ---------------------------------------------------------------------------------------------------------------

/// Where PuTTY on Linux/macOS keeps sessions, in PuTTY's order of preference: `$XDG_CONFIG_HOME/putty/sessions`
/// (default `~/.config/putty/sessions`) and `~/.putty/sessions`. Only existing directories are returned.
pub fn unix_session_dirs() -> Vec<PathBuf> {
    let home = myxterm_paths::home_dir();
    let xdg = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|h| h.join(".config")));
    [
        xdg.map(|x| x.join("putty/sessions")),
        home.map(|h| h.join(".putty/sessions")),
    ]
    .into_iter()
    .flatten()
    .filter(|d| d.is_dir())
    .collect()
}

/// [`Skipped::kind`] of a file or folder that couldn't be read; its reason is the system's own.
pub const UNREADABLE: &str = "unreadable";

/// Reads every session file in a PuTTY Unix sessions directory (not recursive; symlinks and non-files are skipped).
/// Files are read in name order so results are deterministic.
pub fn parse_unix_dir(dir: &Path) -> Result<Import, ImportError> {
    let rd = std::fs::read_dir(dir).map_err(|e| ImportError::Io(dir.to_path_buf(), e))?;
    let mut names: Vec<std::ffi::OsString> = Vec::new();
    for ent in rd {
        let ent = ent.map_err(|e| ImportError::Io(dir.to_path_buf(), e))?;
        if names.len() > MAX_SESSIONS {
            break;
        }
        names.push(ent.file_name());
    }
    names.sort();
    let mut b = Builder::default();
    for os in names {
        let path = dir.join(&os);
        let Some(fname) = os.to_str() else {
            if b.admit() {
                b.skip(
                    &os.to_string_lossy(),
                    "malformed",
                    "file name is not valid UTF-8".into(),
                );
            }
            continue;
        };
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) => {
                if b.admit() {
                    b.unreadable(&[], &unescape_name(fname), &e);
                }
                continue;
            }
        };
        if !meta.is_file() || fname.starts_with('.') {
            // Symlinks, directories, devices and hidden files are not sessions (PuTTY escapes a leading '.').
            continue;
        }
        if !b.admit() {
            break;
        }
        match read_bounded(&path, MAX_SESSION_FILE_BYTES) {
            Ok(Some(bytes)) => unix_session(&mut b, fname, &decode_text(&bytes)),
            Ok(None) => b.skip(
                &unescape_name(fname),
                "malformed",
                "session file is larger than 1 MiB and was ignored".into(),
            ),
            Err(e) => b.unreadable(&[], &unescape_name(fname), &e),
        }
    }
    Ok(b.finish())
}

/// Parses one PuTTY Unix session file. `file_name` is the escaped name as stored on disk (e.g. `my%20server`).
pub fn parse_unix_session(file_name: &str, text: &str) -> Import {
    let mut b = Builder::default();
    if b.admit() {
        unix_session(&mut b, file_name, text);
    }
    b.finish()
}

/// Parses a Windows registry export of PuTTY sessions (UTF-16 with BOM, UTF-8 or ANSI). Only keys under
/// `…\Software\SimonTatham\PuTTY\Sessions\` are read; everything else (host keys, other software) is ignored.
pub fn parse_reg(bytes: &[u8]) -> Result<Import, ImportError> {
    parse_reg_keys(bytes, REG_MARK, |b, name, fields| {
        putty_session(b, name, fields, true)
    })
}

const REG_MARK: &str = "\\software\\simontatham\\putty\\sessions\\";

/// The sessions under the registry key `mark` (lower case, below HKCU) of an export.
pub(crate) fn parse_reg_keys(
    bytes: &[u8],
    mark: &str,
    read: fn(&mut Builder, &str, &Fields),
) -> Result<Import, ImportError> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(ImportError::TooLarge(MAX_FILE_BYTES));
    }
    let text = decode_text(bytes);
    let mut lines = text.lines().peekable();
    let header = loop {
        match lines.next() {
            Some(l) if l.trim().is_empty() => continue,
            other => break other.map(str::trim),
        }
    };
    if !header.is_some_and(|h| {
        h.eq_ignore_ascii_case("Windows Registry Editor Version 5.00")
            || h.eq_ignore_ascii_case("REGEDIT4")
    }) {
        return Err(ImportError::Malformed(
            "not a Windows registry export (the first line must be \"Windows Registry Editor Version 5.00\")"
                .into(),
        ));
    }

    // Session name (escaped, in first-seen order) → its values. Repeated sections merge, as regedit does.
    let mut order: Vec<String> = Vec::new();
    let mut sessions: BTreeMap<String, Fields> = BTreeMap::new();
    let mut overflow = false;
    let mut current: Option<String> = None;
    while let Some(raw) = lines.next() {
        // A value whose line ends in `\` continues on the next line (hex data): consume the continuation.
        let continued = raw.trim_end().ends_with('\\') && !raw.trim_start().starts_with('[');
        if raw.len() > MAX_LINE_BYTES {
            skip_continuations(&mut lines, continued);
            continue;
        }
        let line = raw.trim();
        if line.is_empty() || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') {
            current = reg_session_key(line, mark).map(str::to_string);
            if let Some(name) = &current
                && !sessions.contains_key(name)
            {
                if sessions.len() >= MAX_SESSIONS {
                    overflow = true;
                    current = None;
                    continue;
                }
                order.push(name.clone());
                sessions.insert(name.clone(), Fields::default());
            }
            continue;
        }
        let Some(name) = &current else {
            skip_continuations(&mut lines, continued);
            continue;
        };
        let Some((key, value)) = reg_value(line) else {
            skip_continuations(&mut lines, continued);
            continue;
        };
        if let Some(f) = sessions.get_mut(name) {
            match value {
                RegValue::Str(s) => f.insert(&key, &s),
                RegValue::Dword(n) => f.insert(&key, &n.to_string()),
                RegValue::Other => skip_continuations(&mut lines, continued),
            }
        }
    }

    let mut b = Builder::default();
    for name in order {
        if !b.admit() {
            break;
        }
        if let Some(fields) = sessions.remove(&name) {
            read(&mut b, &name, &fields);
        }
    }
    if overflow && !b.limit_reported {
        b.seen = MAX_SESSIONS;
        b.admit();
    }
    Ok(b.finish())
}

// ---------------------------------------------------------------------------------------------------------------
// PuTTY internals
// ---------------------------------------------------------------------------------------------------------------

pub(crate) fn skip_continuations<'a, I: Iterator<Item = &'a str>>(
    lines: &mut std::iter::Peekable<I>,
    mut continued: bool,
) {
    let mut guard = 0usize;
    while continued && guard < 1_000_000 {
        guard += 1;
        match lines.next() {
            Some(next) => continued = next.trim_end().ends_with('\\'),
            None => break,
        }
    }
}

/// `[HKEY_CURRENT_USER\Software\SimonTatham\PuTTY\Sessions\<name>]` → `<name>` (still escaped). Deletion headers
/// (`[-HKEY…]`), the `Sessions` key itself and sub-keys of a session return `None`.
fn reg_session_key<'a>(line: &'a str, mark: &str) -> Option<&'a str> {
    let inner = line.strip_prefix('[')?.strip_suffix(']')?;
    if inner.starts_with('-') {
        return None;
    }
    let lower = inner.to_ascii_lowercase();
    let at = lower.find(mark)?;
    // Only HKEY_CURRENT_USER or HKEY_USERS\<sid> roots.
    let root = &lower[..at];
    if !(root == "hkey_current_user" || root.starts_with("hkey_users\\")) {
        return None;
    }
    let name = &inner[at + mark.len()..];
    (!name.is_empty() && !name.contains('\\')).then_some(name)
}

pub(crate) enum RegValue {
    Str(String),
    Dword(u32),
    Other,
}

/// `"Name"="value"` / `"Name"=dword:0000001f` / `"Name"=hex…`. The default value (`@=`) and deletions are ignored.
pub(crate) fn reg_value(line: &str) -> Option<(String, RegValue)> {
    let rest = line.strip_prefix('"')?;
    let (name, rest) = reg_quoted(rest)?;
    let value = rest.trim_start().strip_prefix('=')?.trim_start();
    if let Some(s) = value.strip_prefix('"') {
        let (s, tail) = reg_quoted(s)?;
        if !tail.trim().is_empty() {
            return None;
        }
        return Some((name, RegValue::Str(s)));
    }
    if let Some(hex) = value.get(..6).filter(|p| p.eq_ignore_ascii_case("dword:")) {
        let digits = value[hex.len()..].trim();
        if digits.is_empty() || digits.len() > 8 {
            return None;
        }
        return u32::from_str_radix(digits, 16)
            .ok()
            .map(|n| (name, RegValue::Dword(n)));
    }
    if value
        .get(..3)
        .is_some_and(|p| p.eq_ignore_ascii_case("hex"))
    {
        return Some((name, RegValue::Other));
    }
    None
}

/// Reads a `.reg` quoted string body (after the opening quote): `\\` → `\`, `\"` → `"`. Returns the string and the
/// text after the closing quote.
fn reg_quoted(s: &str) -> Option<(String, &str)> {
    let mut out = String::new();
    let mut chars = s.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Some((out, &s[i + 1..])),
            '\\' => match chars.next() {
                Some((_, n)) => out.push(n),
                None => return None,
            },
            _ => out.push(c),
        }
    }
    None
}

fn unix_session(b: &mut Builder, file_name: &str, text: &str) {
    if text.len() > MAX_FILE_BYTES {
        return b.skip(
            &unescape_name(file_name),
            "malformed",
            "session file is too large".into(),
        );
    }
    let mut fields = Fields::default();
    for raw in text.lines() {
        if raw.len() > MAX_LINE_BYTES {
            continue;
        }
        if let Some((k, v)) = raw.split_once('=') {
            fields.insert(k.trim(), v);
        }
    }
    putty_session(b, file_name, &fields, false);
}

/// PuTTY's `unmungestr`: `%XX` → byte; the bytes are UTF-8 when valid, otherwise read by [`crate::code_page`] (PuTTY on
/// Windows writes the ANSI code page). Malformed escapes stay literal.
pub fn unescape_name(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = s.get(i + 1..i + 3)
            && let Ok(v) = u8::from_str_radix(hex, 16)
            && hex.bytes().all(|c| c.is_ascii_hexdigit())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    decode_bytes(&out)
}

/// `Folder/Sub/Name` or `Folder\Sub\Name` → (["Folder","Sub"], "Name"). Empty components are dropped; a name that
/// is nothing but separators stays as it is, at the top level.
fn split_folder(full: &str) -> (Vec<String>, String) {
    let mut parts: Vec<String> = full
        .split(['/', '\\'])
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect();
    match parts.pop() {
        Some(last) if parts.len() <= MAX_FOLDER_DEPTH => (parts, last),
        _ => (Vec::new(), full.trim().to_string()),
    }
}

fn putty_protocol(p: &str) -> Result<Kind, (String, String)> {
    let label = match p.to_ascii_lowercase().as_str() {
        "" | "ssh" => return Ok(Kind::Ssh),
        "telnet" => return Ok(Kind::Telnet),
        "serial" => return Ok(Kind::Serial),
        "rlogin" => return Ok(Kind::Rlogin),
        "raw" => "Raw",
        "supdup" => "SUPDUP",
        "ssh-connection" => "Bare ssh-connection",
        _ => {
            return Err((
                "unknown".into(),
                format!("unknown PuTTY protocol {:?}", display_name(p)),
            ));
        }
    };
    Err((
        label.into(),
        format!(
            "{label} sessions are not imported by this build; only SSH, Telnet and serial sessions are"
        ),
    ))
}

/// A serial session. The numbers are PuTTY's own (`putty.h`, `settings.c`), and so are the defaults of missing values.
fn serial_options(f: &Fields) -> Result<SerialOptions, String> {
    let num = |k: &str, default: u32| match f.get(k).map(str::trim) {
        None | Some("") => Ok(default),
        Some(v) => (v.parse::<u32>()).map_err(|_| format!("{k} is not a number")),
    };
    let port = f.get("serialline").unwrap_or("").trim().to_string();
    if port.starts_with('-') || port.chars().any(|c| c.is_control() || c == '\u{FFFD}') {
        return Err("the serial port's name has control characters or starts with '-'".into());
    }
    let baud = num("serialspeed", 9600)?;
    if baud == 0 {
        return Err("the serial speed is 0".into());
    }
    Ok(SerialOptions {
        port,
        baud,
        data_bits: match num("serialdatabits", 8)? {
            n @ 5..=8 => n as u8,
            n => return Err(format!("{n} data bits can't be set in MyXterm")),
        },
        stop_bits: match num("serialstophalfbits", 2)? {
            2 => 1,
            4 => 2,
            _ => return Err("1.5 stop bits can't be set in MyXterm".into()),
        },
        parity: match num("serialparity", 0)? {
            0 => Parity::None,
            1 => Parity::Odd,
            2 => Parity::Even,
            _ => return Err("mark and space parity can't be set in MyXterm".into()),
        },
        flow: match num("serialflowcontrol", 1)? {
            0 => Flow::None,
            1 => Flow::XonXoff,
            2 => Flow::RtsCts,
            _ => return Err("DSR/DTR flow control can't be set in MyXterm".into()),
        },
        break_ms: None,
        lines_off: false,
    })
}

pub(crate) fn putty_session(b: &mut Builder, escaped_name: &str, f: &Fields, from_registry: bool) {
    let full = unescape_name(escaped_name.trim());
    if full == "Default Settings" {
        return; // PuTTY's template, not a session
    }
    let (folder, name) = split_folder(&full);
    if let Err(why) = check_name(&full) {
        return b.skip(&full, "malformed", format!("session name {why}"));
    }
    if let Some(bad) = f.unusable(&["hostname", "portnumber", "username", "protocol"]) {
        return b.skip(&full, "SSH", bad);
    }
    let kind = match putty_protocol(f.get("protocol").unwrap_or("").trim()) {
        Ok(k) => k,
        Err((label, reason)) => return b.skip(&full, &label, reason),
    };
    const TWICE: &str = "another session has the same name (the first one was imported)";
    let id = format!("putty:{full}");
    if kind == Kind::Serial {
        let serial = match serial_options(f) {
            Ok(s) => s,
            Err(why) => return b.skip(&full, kind.name(), why),
        };
        if !b.claim(&id) {
            return b.skip(&full, kind.name(), TWICE.into());
        }
        return b.push(Entry {
            id,
            name,
            folder,
            kind,
            serial,
            origin: Origin::Saved,
            ..Entry::default()
        });
    }

    let mut host = f.get("hostname").unwrap_or("").trim().to_string();
    let mut user = f
        .get("username")
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .map(str::to_string);
    // PuTTY accepts `user@host` in the host box.
    if let Some((u, h)) = host.rsplit_once('@') {
        let (u, h) = (u.to_string(), h.to_string());
        match &user {
            Some(existing) if *existing != u => {
                return b.skip(
                    &full,
                    kind.name(),
                    "host name contains a user that differs from the user name".into(),
                );
            }
            _ => {}
        }
        if !u.is_empty() {
            user = Some(u);
        }
        host = h;
    }
    if let Err(why) = check_host(&host) {
        return b.skip(&full, kind.name(), format!("host {why}"));
    }
    if let Some(u) = &user
        && let Err(why) = check_user(u)
    {
        return b.skip(&full, kind.name(), format!("user name {why}"));
    }
    let port = match parse_port(f.get("portnumber").unwrap_or("").trim()) {
        Ok(p) => p,
        Err(why) => return b.skip(&full, kind.name(), why),
    };

    if !b.claim(&id) {
        return b.skip(&full, kind.name(), TWICE.into());
    }
    let proxy = ["proxymethod", "proxytype"]
        .iter()
        .any(|k| (f.get(k).and_then(|m| m.trim().parse::<u32>().ok())).unwrap_or(0) != 0);
    if proxy {
        b.unsupported("proxy settings were not imported (add a proxy to the session in MyXterm)");
    }
    if kind == Kind::Rlogin {
        // A name that can't be sent comes over as it is; opening such a session says why.
        let local = (f.get("localusername").map(|u| u.trim().to_owned())).filter(|u| !u.is_empty());
        return b.push(Entry {
            id,
            name,
            folder,
            host,
            port,
            user,
            kind,
            rlogin: crate::rlogin::RloginOptions {
                local_user: local,
                ..Default::default()
            },
            origin: Origin::Saved,
            ..Entry::default()
        });
    }
    if kind == Kind::Telnet {
        if user.is_some() {
            b.unsupported("Telnet user name was not imported (type it at the device's prompt)");
        }
        return b.push(Entry {
            id,
            name,
            folder,
            host,
            port,
            kind,
            origin: Origin::Saved,
            ..Entry::default()
        });
    }

    let flag = |k: &str| {
        f.get(k)
            .and_then(|v| v.trim().parse::<u32>().ok())
            .unwrap_or(0)
            != 0
    };
    let mut ssh = SshOptions {
        compression: flag("compression"),
        x11: flag("x11forward"),
        agent_forwarding: flag("agentfwd"),
        ..SshOptions::default()
    };
    // PuTTY: PingIntervalSecs, defaulting to the older PingInterval (minutes) × 60. 0 = off.
    let ping = match f.get("pingintervalsecs") {
        Some(s) => s.trim().parse::<u32>().ok(),
        None => f
            .get("pinginterval")
            .and_then(|m| m.trim().parse::<u32>().ok())
            .map(|m| m.saturating_mul(60)),
    };
    ssh.keepalive_secs = ping.filter(|s| *s > 0);
    if let Some(cmd) = f
        .get("remotecommand")
        .map(str::trim)
        .filter(|c| !c.is_empty())
    {
        if cmd.chars().any(char::is_control) {
            b.unsupported("remote command with control characters (not imported)");
        } else {
            ssh.remote_command = Some(cmd.to_string());
        }
    }

    let mut identity_file = None;
    if let Some(key) = f
        .get("publickeyfile")
        .map(str::trim)
        .filter(|k| !k.is_empty())
    {
        if key.chars().any(char::is_control) || key.starts_with('-') {
            b.unsupported(
                "private key path with control characters or a leading '-' (not imported)",
            );
        } else {
            if from_registry && !cfg!(windows) && looks_like_windows_path(key) {
                b.unsupported("Windows key path: re-link the key on this computer");
            }
            identity_file = Some(key.to_string());
        }
    }
    if f.get("portforwardings")
        .is_some_and(|p| !p.trim().is_empty())
    {
        b.unsupported("port forwardings were not imported");
    }

    b.push(Entry {
        id,
        name,
        folder,
        host,
        user,
        port,
        identity_file,
        kind,
        ssh,
        origin: Origin::Saved,
        ..Entry::default()
    });
}

pub(crate) fn looks_like_windows_path(p: &str) -> bool {
    let b = p.as_bytes();
    p.starts_with("\\\\")
        || (b.len() >= 3
            && b[0].is_ascii_alphabetic()
            && b[1] == b':'
            && (b[2] == b'\\' || b[2] == b'/'))
}

// ---------------------------------------------------------------------------------------------------------------
// Shared with securecrt.rs, xshell.rs and windterm.rs
// ---------------------------------------------------------------------------------------------------------------

/// Decodes an import file: UTF-16LE/BE with BOM (regedit), UTF-16LE without BOM (detected by zero high bytes),
/// UTF-8 (BOM dropped), otherwise a Windows code page ([`crate::code_page`]). Invalid UTF-16 becomes U+FFFD, which host validation rejects.
pub fn decode_text(bytes: &[u8]) -> String {
    let utf16 = |rest: &[u8], le: bool| -> String {
        let units = rest.as_chunks::<2>().0.iter().map(|&c| {
            if le {
                u16::from_le_bytes(c)
            } else {
                u16::from_be_bytes(c)
            }
        });
        char::decode_utf16(units)
            .map(|r| r.unwrap_or('\u{FFFD}'))
            .collect()
    };
    if let Some(rest) = bytes.strip_prefix(b"\xFF\xFE") {
        return utf16(rest, true);
    }
    if let Some(rest) = bytes.strip_prefix(b"\xFE\xFF") {
        return utf16(rest, false);
    }
    if bytes.len() >= 4 && bytes[1] == 0 && bytes[3] == 0 && bytes[0] != 0 && bytes[2] != 0 {
        return utf16(bytes, true);
    }
    decode_bytes(bytes)
}

/// Reads at most `limit` bytes; `Ok(None)` when the file is larger.
pub(crate) fn read_bounded(path: &Path, limit: usize) -> std::io::Result<Option<Vec<u8>>> {
    let file = std::fs::File::open(path)?;
    let mut buf = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut buf)?;
    Ok((buf.len() <= limit).then_some(buf))
}

/// One session's values, keys compared case-insensitively. Overlong values are dropped (and remembered); a key
/// that appears again with a different value is remembered as a conflict.
#[derive(Debug, Default)]
pub(crate) struct Fields {
    map: BTreeMap<String, String>,
    conflicts: BTreeSet<String>,
    too_long: BTreeSet<String>,
}

impl Fields {
    pub(crate) fn insert(&mut self, key: &str, value: &str) {
        let key = key.to_ascii_lowercase();
        if value.len() > MAX_FIELD_BYTES {
            self.too_long.insert(key);
            return;
        }
        match self.map.get(&key) {
            Some(old) if old != value => {
                self.conflicts.insert(key);
            }
            Some(_) => {}
            None => {
                if self.map.len() < 4096 {
                    self.map.insert(key, value.to_string());
                }
            }
        }
    }

    pub(crate) fn get(&self, key: &str) -> Option<&str> {
        self.map.get(key).map(String::as_str)
    }

    /// A reason to skip the session when one of the `critical` (lower-case) keys is ambiguous or overlong.
    pub(crate) fn unusable(&self, critical: &[&str]) -> Option<String> {
        for k in critical {
            if self.conflicts.contains(*k) {
                return Some(format!("{k} appears twice with different values"));
            }
            if self.too_long.contains(*k) {
                return Some(format!("{k} is longer than 4 KiB"));
            }
        }
        None
    }
}

/// Accumulates one import: session cap, id de-duplication, skip list and unsupported-setting counts.
#[derive(Default)]
pub(crate) struct Builder {
    out: Import,
    ids: HashSet<String>,
    unsupported: BTreeMap<&'static str, usize>,
    pub(crate) seen: usize,
    pub(crate) limit_reported: bool,
}

impl Builder {
    /// Counts one session against [`MAX_SESSIONS`]; false once the cap is reached (reported once).
    pub(crate) fn admit(&mut self) -> bool {
        if self.seen < MAX_SESSIONS {
            self.seen += 1;
            return true;
        }
        if !self.limit_reported {
            self.limit_reported = true;
            self.skip(
                "(remaining sessions)",
                "limit",
                format!("more than {MAX_SESSIONS} sessions; the rest were not read"),
            );
        }
        false
    }

    pub(crate) fn skip(&mut self, name: &str, kind: &str, reason: String) {
        self.out.skipped.push(Skipped {
            name: display_name(name),
            kind: kind.to_string(),
            reason,
        });
    }

    /// A file or folder below the chosen one can't be read: it is listed with the reason, and the import goes on.
    /// Like [`Self::skip`], after [`Self::admit`].
    pub(crate) fn unreadable(&mut self, folder: &[String], name: &str, e: &std::io::Error) {
        if e.kind() == std::io::ErrorKind::NotFound {
            return; // gone since the folder was listed
        }
        let mut path = folder.join("/");
        if !path.is_empty() {
            path.push('/');
        }
        self.skip(&format!("{path}{name}"), UNREADABLE, e.to_string());
    }

    pub(crate) fn skipped_len(&self) -> usize {
        self.out.skipped.len()
    }

    /// Gives what was skipped since `before` this name (a line number, for a table).
    pub(crate) fn name_last_skipped(&mut self, before: usize, name: &str) {
        for s in self.out.skipped.iter_mut().skip(before) {
            s.name = display_name(name);
        }
    }

    pub(crate) fn unsupported(&mut self, what: &'static str) {
        *self.unsupported.entry(what).or_default() += 1;
    }

    pub(crate) fn stored_key(&mut self, id: &str, name: &str, passphrase: bool) {
        self.out.stored_keys.push((id.into(), name.into()));
        self.out.key_passphrases += usize::from(passphrase);
    }

    pub(crate) fn saved_password(&mut self) {
        self.out.saved_passwords += 1;
    }

    /// True if `id` is new in this import.
    pub(crate) fn claim(&mut self, id: &str) -> bool {
        self.ids.insert(id.to_string())
    }

    pub(crate) fn entries_len(&self) -> usize {
        self.out.entries.len()
    }

    pub(crate) fn last_entry(&mut self) -> Option<&mut Entry> {
        self.out.entries.last_mut()
    }

    pub(crate) fn push(&mut self, e: Entry) {
        self.out.entries.push(e);
    }

    pub(crate) fn finish(mut self) -> Import {
        let mut list: Vec<String> = self
            .unsupported
            .iter()
            .map(|(what, n)| {
                let s = if *n == 1 { "" } else { "s" };
                format!("{what} ({n} session{s})")
            })
            .collect();
        if self.out.saved_passwords > 0 {
            let n = self.out.saved_passwords;
            let s = if n == 1 { "" } else { "s" };
            list.push(format!(
                "saved passwords were not imported (enter them again in MyXterm's credentials) ({n} session{s})"
            ));
        }
        self.out.unsupported_fields = list;
        self.out
    }
}

/// One session as another program names it, before any check.
pub(crate) struct Found<'a> {
    pub id: String,
    pub folder: &'a [String],
    pub name: &'a str,
    pub kind: Kind,
    /// May be `user@host`.
    pub host: &'a str,
    pub user: &'a str,
    pub port: &'a str,
}

/// The session as an [`Entry`], or `None` after its reason went to the skip list. A Telnet user name is reported:
/// MyXterm's Telnet has none of its own.
pub(crate) fn checked(b: &mut Builder, s: Found) -> Option<Entry> {
    let shown = shown_name(s.folder, s.name);
    if let Err(why) = check_name(s.name) {
        b.skip(&shown, "malformed", format!("session name {why}"));
        return None;
    }
    if s.folder.len() > MAX_FOLDER_DEPTH || s.folder.iter().any(|p| check_name(p).is_err()) {
        let why = "folder path is too deep, too long, or contains control characters";
        b.skip(&shown, "malformed", why.into());
        return None;
    }
    let (in_host, host) = match s.host.trim().rsplit_once('@') {
        Some((u, h)) => (u, h),
        None => ("", s.host.trim()),
    };
    let user = s.user.trim();
    let bad = if !in_host.is_empty() && !user.is_empty() && in_host != user {
        Some("host name contains a user that differs from the user name".to_string())
    } else if let Err(why) = check_host(host) {
        Some(format!("host {why}"))
    } else {
        let user = if user.is_empty() { in_host } else { user };
        (check_user(user).err()).map(|why| format!("user name {why}"))
    };
    if let Some(why) = bad {
        b.skip(&shown, s.kind.name(), why);
        return None;
    }
    let port = match parse_port(s.port.trim()) {
        Ok(p) => p,
        Err(why) => {
            b.skip(&shown, s.kind.name(), why);
            return None;
        }
    };
    if !b.claim(&s.id) {
        let why =
            "another session with this name is in the same folder (the first one was imported)";
        b.skip(&shown, s.kind.name(), why.into());
        return None;
    }
    let user = if user.is_empty() { in_host } else { user };
    let telnet = s.kind == Kind::Telnet;
    if telnet && !user.is_empty() {
        b.unsupported("Telnet user name was not imported (type it at the device's prompt)");
    }
    Some(Entry {
        id: s.id,
        name: s.name.to_string(),
        folder: s.folder.to_vec(),
        host: host.to_string(),
        user: (!telnet && !user.is_empty()).then(|| user.to_string()),
        port,
        kind: s.kind,
        origin: Origin::Saved,
        ..Entry::default()
    })
}

/// `folder/sub/name`, for the skip list and for ids.
pub(crate) fn shown_name(folder: &[String], name: &str) -> String {
    let mut s = String::new();
    for part in folder {
        s.push_str(part);
        s.push('/');
    }
    s + name
}

pub(crate) fn check_name(name: &str) -> Result<(), &'static str> {
    if name.trim().is_empty() {
        Err("is empty")
    } else if name.len() > MAX_NAME_LEN {
        Err("is too long")
    } else if name.chars().any(|c| c.is_control() || c == '\u{FFFD}') {
        Err("contains control characters or undecodable bytes")
    } else {
        Ok(())
    }
}

pub(crate) fn check_host(host: &str) -> Result<(), &'static str> {
    if host.is_empty() {
        Err("is empty")
    } else if host.len() > MAX_HOST_LEN {
        Err("is too long")
    } else if host.starts_with('-') {
        Err("starts with '-' (ssh would read it as an option)")
    } else if host
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '\u{FFFD}')
    {
        Err("contains control characters or spaces")
    } else if host.contains(['@', ',']) {
        Err("contains '@' or ','")
    } else {
        Ok(())
    }
}

pub(crate) fn check_user(user: &str) -> Result<(), &'static str> {
    if user.len() > MAX_USER_LEN {
        Err("is too long")
    } else if user.starts_with('-') {
        Err("starts with '-' (ssh would read it as an option)")
    } else if user.chars().any(|c| c.is_control() || c == '\u{FFFD}') {
        Err("contains control characters")
    } else {
        Ok(())
    }
}

/// Decimal port; empty = not set.
pub(crate) fn parse_port(p: &str) -> Result<Option<u16>, String> {
    if p.is_empty() {
        return Ok(None);
    }
    match p.parse::<u16>() {
        Ok(n) if n > 0 => Ok(Some(n)),
        _ => Err(format!(
            "port {:?} is not a valid TCP port",
            display_name(p)
        )),
    }
}

/// Safe for the import summary: control characters replaced, at most 80 chars.
pub(crate) fn display_name(s: &str) -> String {
    let s = s.trim();
    let mut out: String = s
        .chars()
        .take(MAX_DISPLAY_NAME)
        .map(|c| if c.is_control() { '\u{FFFD}' } else { c })
        .collect();
    if s.chars().count() > MAX_DISPLAY_NAME {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("myxterm-putty-test-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).expect("mkdir");
        d
    }

    fn utf16le_with_bom(s: &str) -> Vec<u8> {
        let mut v = vec![0xFF, 0xFE];
        for u in s.encode_utf16() {
            v.extend_from_slice(&u.to_le_bytes());
        }
        v
    }

    fn reason_for<'a>(imp: &'a Import, name: &str) -> &'a str {
        imp.skipped
            .iter()
            .find(|s| s.name == name)
            .map(|s| s.reason.as_str())
            .unwrap_or_else(|| panic!("{name} not skipped: {:?}", imp.skipped))
    }

    /// Invented export in regedit's layout (CRLF, UTF-16LE + BOM, escaped names, dwords in hex).
    const REG: &str = "Windows Registry Editor Version 5.00\r\n\r\n\
        [HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions]\r\n\r\n\
        [HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions\\Default%20Settings]\r\n\
        \"HostName\"=\"\"\r\n\"PortNumber\"=dword:00000016\r\n\r\n\
        [HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions\\DC-East%5Ccore%20sw%201]\r\n\
        \"Present\"=dword:00000001\r\n\
        \"HostName\"=\"192.0.2.10\"\r\n\
        \"PortNumber\"=dword:00000916\r\n\
        \"UserName\"=\"netops\"\r\n\
        \"Protocol\"=\"ssh\"\r\n\
        \"PublicKeyFile\"=\"C:\\\\Users\\\\ops\\\\keys\\\\lab.ppk\"\r\n\
        \"Compression\"=dword:00000001\r\n\
        \"X11Forward\"=dword:00000000\r\n\
        \"AgentFwd\"=dword:00000001\r\n\
        \"PingIntervalSecs\"=dword:0000001e\r\n\
        \"RemoteCommand\"=\"sudo -i\"\r\n\
        \"ProxyMethod\"=dword:00000000\r\n\
        \"Colour0\"=\"187,187,187\"\r\n\
        \"Wordness0\"=hex:00,00,00,00,00,00,00,00,00,00,00,00,00,00,00,00,00,00,00,\\\r\n\
          00,00,00,00\r\n\r\n\
        [HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions\\Lab/bastion]\r\n\
        \"HostName\"=\"ops@bastion.example.com\"\r\n\
        \"PortNumber\"=dword:00000016\r\n\
        \"ProxyMethod\"=dword:00000002\r\n\
        \"ProxyHost\"=\"proxy.example.com\"\r\n\r\n\
        [HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions\\old%20switch]\r\n\
        \"HostName\"=\"198.51.100.7\"\r\n\
        \"Protocol\"=\"telnet\"\r\n\r\n\
        [HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions\\console]\r\n\
        \"Protocol\"=\"serial\"\r\n\r\n\
        [HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\SshHostKeys]\r\n\
        \"ssh-ed25519@22:192.0.2.10\"=\"0x1234\"\r\n";

    #[test]
    fn reg_export_utf16le_maps_fields() {
        let imp = parse_reg(&utf16le_with_bom(REG)).expect("parse");
        assert_eq!(imp.entries.len(), 4, "{:#?}", imp.skipped);
        let sw = &imp.entries[0];
        assert_eq!(sw.id, "putty:DC-East\\core sw 1");
        assert_eq!(sw.name, "core sw 1");
        assert_eq!(sw.folder, vec!["DC-East"]);
        assert_eq!(sw.host, "192.0.2.10");
        assert_eq!(sw.port, Some(2326));
        assert_eq!(sw.user.as_deref(), Some("netops"));
        assert_eq!(sw.kind, Kind::Ssh);
        assert_eq!(
            sw.identity_file.as_deref(),
            Some("C:\\Users\\ops\\keys\\lab.ppk")
        );
        assert!(sw.ssh.compression && sw.ssh.agent_forwarding && !sw.ssh.x11);
        assert_eq!(sw.ssh.keepalive_secs, Some(30));
        assert_eq!(sw.ssh.remote_command.as_deref(), Some("sudo -i"));
        assert_eq!(sw.credential, None);

        let bastion = &imp.entries[1];
        assert_eq!(bastion.folder, vec!["Lab"]);
        assert_eq!(bastion.name, "bastion");
        assert_eq!(bastion.host, "bastion.example.com");
        assert_eq!(
            bastion.user.as_deref(),
            Some("ops"),
            "user@host in HostName"
        );
        assert!(bastion.ssh.is_default());

        assert!(imp.skipped.is_empty(), "{:?}", imp.skipped);
        let telnet = &imp.entries[2];
        assert_eq!(
            (telnet.kind, telnet.host.as_str(), telnet.port),
            (Kind::Telnet, "198.51.100.7", None)
        );
        assert_eq!(imp.entries[3].kind, Kind::Serial);
        assert!(
            !imp.unsupported_fields
                .iter()
                .any(|u| u.contains("puttygen"))
        );
        assert!(
            imp.unsupported_fields.contains(
                &"proxy settings were not imported (add a proxy to the session in MyXterm) (1 session)"
                    .to_string()
            )
        );
        if !cfg!(windows) {
            assert!(
                imp.unsupported_fields
                    .iter()
                    .any(|u| u.starts_with("Windows key path"))
            );
        }
        assert_eq!(imp.saved_passwords, 0);
    }

    #[test]
    fn reg_export_utf8_and_regedit4_and_ids_are_stable() {
        let a = parse_reg(REG.as_bytes()).expect("utf8");
        let b = parse_reg(&utf16le_with_bom(REG)).expect("utf16");
        assert_eq!(a, b);
        let r4 = REG.replacen("Windows Registry Editor Version 5.00", "REGEDIT4", 1);
        assert_eq!(parse_reg(r4.as_bytes()).expect("r4").entries, a.entries);
        let again = parse_reg(REG.as_bytes()).expect("again");
        let ids: Vec<&str> = again.entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "putty:DC-East\\core sw 1",
                "putty:Lab/bastion",
                "putty:old switch",
                "putty:console"
            ]
        );
    }

    #[test]
    fn reg_rejects_non_registry_and_oversized_input() {
        assert!(matches!(parse_reg(b""), Err(ImportError::Malformed(_))));
        assert!(matches!(
            parse_reg(b"HostName=x"),
            Err(ImportError::Malformed(_))
        ));
        let big = vec![b' '; MAX_FILE_BYTES + 1];
        assert!(matches!(parse_reg(&big), Err(ImportError::TooLarge(_))));
    }

    #[test]
    fn reg_ignores_other_roots_subkeys_and_deletions() {
        let text = "REGEDIT4\n\
            [HKEY_LOCAL_MACHINE\\Software\\SimonTatham\\PuTTY\\Sessions\\hklm]\n\"HostName\"=\"192.0.2.1\"\n\
            [-HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions\\gone]\n\"HostName\"=\"192.0.2.2\"\n\
            [HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions\\a\\sub]\n\"HostName\"=\"192.0.2.3\"\n\
            [HKEY_USERS\\S-1-5-21-1\\Software\\SimonTatham\\PuTTY\\Sessions\\viasid]\n\"HostName\"=\"192.0.2.4\"\n";
        let imp = parse_reg(text.as_bytes()).expect("parse");
        assert_eq!(imp.entries.len(), 1);
        assert_eq!(imp.entries[0].name, "viasid");
    }

    #[test]
    fn conflicting_duplicate_host_is_skipped_not_guessed() {
        let text = "REGEDIT4\n\
            [HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions\\dup]\n\"HostName\"=\"192.0.2.1\"\n\
            [HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions\\dup]\n\"HostName\"=\"203.0.113.9\"\n\
            [HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions\\same]\n\"HostName\"=\"192.0.2.1\"\n\
            [HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions\\same]\n\"HostName\"=\"192.0.2.1\"\n";
        let imp = parse_reg(text.as_bytes()).expect("parse");
        assert_eq!(imp.entries.len(), 1);
        assert_eq!(imp.entries[0].name, "same");
        assert!(reason_for(&imp, "dup").contains("twice"));
    }

    #[test]
    fn hostile_values_are_rejected() {
        let s = |name: &str, body: &str| parse_unix_session(name, body);
        assert!(reason_for(&s("opt", "HostName=-oProxyCommand=calc\n"), "opt").contains("'-'"));
        assert!(reason_for(&s("u", "HostName=192.0.2.1\nUserName=-oX\n"), "u").contains("'-'"));
        assert!(reason_for(&s("esc", "HostName=192.0.2.1\x1b[31m\n"), "esc").contains("control"));
        assert!(reason_for(&s("sp", "HostName=192.0.2.1 -p 1\n"), "sp").contains("spaces"));
        assert!(reason_for(&s("empty", "UserName=ops\n"), "empty").contains("empty"));
        assert!(
            reason_for(&s("p", "HostName=192.0.2.1\nPortNumber=70000\n"), "p").contains("port")
        );
        assert!(reason_for(&s("p0", "HostName=192.0.2.1\nPortNumber=0\n"), "p0").contains("port"));
        let ctl = s("ctl%01name", "HostName=192.0.2.1\n");
        assert!(ctl.entries.is_empty());
        assert!(
            ctl.skipped
                .iter()
                .all(|k| !k.name.chars().any(char::is_control))
        );
        let long = s(
            "long",
            &format!("HostName={}\n", "a".repeat(MAX_FIELD_BYTES + 1)),
        );
        assert!(reason_for(&long, "long").contains("4 KiB"));
        let cmd = s("cmd", "HostName=192.0.2.1\nRemoteCommand=ls\x07\n");
        assert_eq!(cmd.entries.len(), 1);
        assert_eq!(cmd.entries[0].ssh.remote_command, None);
        let key = s(
            "key",
            "HostName=192.0.2.1\nPublicKeyFile=-oProxyCommand=x\n",
        );
        assert_eq!(key.entries[0].identity_file, None);
        let mixed = s("mix", "HostName=a@192.0.2.1\nUserName=b\n");
        assert!(reason_for(&mixed, "mix").contains("differs"));
    }

    #[test]
    fn telnet_and_serial_sessions_come_over() {
        let imp = parse_unix_session(
            "sw",
            "HostName=ops@192.0.2.1\nPortNumber=2323\nProtocol=telnet\nProxyMethod=2\n",
        );
        let e = &imp.entries[0];
        assert_eq!(
            (e.kind, e.host.as_str(), e.port, e.user.as_deref()),
            (Kind::Telnet, "192.0.2.1", Some(2323), None),
            "MyXterm's Telnet has no user name of its own"
        );
        assert_eq!(imp.unsupported_fields.len(), 2, "{imp:?}");
        let bad = parse_unix_session("sw", "HostName=-x\nProtocol=telnet\n");
        assert_eq!(bad.skipped[0].kind, "Telnet");

        let serial = |text: &str| parse_unix_session("con", &format!("Protocol=serial\n{text}"));
        let imp = serial(
            "SerialLine=COM3\nSerialSpeed=115200\nSerialDataBits=7\nSerialStopHalfbits=4\n\
             SerialParity=2\nSerialFlowControl=2\nHostName=ignored\n",
        );
        let e = &imp.entries[0];
        assert_eq!((e.kind, e.host.as_str()), (Kind::Serial, ""));
        assert_eq!(
            e.serial,
            SerialOptions {
                port: "COM3".into(),
                baud: 115_200,
                data_bits: 7,
                stop_bits: 2,
                parity: Parity::Even,
                flow: Flow::RtsCts,
                break_ms: None,
                lines_off: false,
            }
        );
        // PuTTY's own defaults when a value is missing.
        let e = &serial("").entries[0];
        assert_eq!((e.serial.baud, e.serial.flow), (9600, Flow::XonXoff));
        // A line that would differ from what the session says is not guessed.
        for bad in [
            "SerialParity=3\n",
            "SerialStopHalfbits=3\n",
            "SerialFlowControl=3\n",
            "SerialDataBits=9\n",
            "SerialSpeed=0\n",
            "SerialSpeed=fast\n",
            "SerialLine=-x\n",
        ] {
            let imp = serial(bad);
            assert!(imp.entries.is_empty(), "{bad}");
            assert_eq!(imp.skipped[0].kind, "Serial");
        }
    }

    #[test]
    fn non_ssh_protocols_are_skipped_with_labels() {
        for (proto, label) in [
            ("raw", "Raw"),
            ("supdup", "SUPDUP"),
            ("ssh-connection", "Bare ssh-connection"),
            ("gopher", "unknown"),
        ] {
            let imp = parse_unix_session("x", &format!("HostName=192.0.2.1\nProtocol={proto}\n"));
            assert!(imp.entries.is_empty());
            assert_eq!(imp.skipped[0].kind, label);
        }
        let ssh = parse_unix_session("x", "HostName=192.0.2.1\nProtocol=SSH\n");
        assert_eq!(ssh.entries.len(), 1);
    }

    /// PROTO-101: the names come along; what may not be sent is refused by the check that opens the session.
    #[test]
    fn an_rlogin_session_comes_over() {
        let imp = parse_unix_session(
            "old",
            "HostName=192.0.2.1\nProtocol=rlogin\nPortNumber=2513\nUserName=oper\nLocalUserName=ann\n",
        );
        let e = &imp.entries[0];
        assert_eq!((e.kind, e.port), (Kind::Rlogin, Some(2513)));
        assert_eq!(e.user.as_deref(), Some("oper"));
        assert_eq!(e.rlogin.local_user.as_deref(), Some("ann"));
        assert_eq!(e.rlogin.command, None);
        let none = parse_unix_session("old", "HostName=192.0.2.1\nProtocol=rlogin\n");
        assert_eq!(none.entries[0].user, None, "said when it opens");
    }

    #[test]
    fn unix_directory_layout() {
        let d = tmpdir("dir");
        let w = |n: &str, t: &str| std::fs::write(d.join(n), t).expect("write");
        w(
            "web%20front",
            "HostName=web.example.com\nPortNumber=2222\nUserName=deploy\nProtocol=ssh\nX11Forward=1\n\
             PingInterval=2\nPublicKeyFile=/home/ops/.ssh/id_ed25519\n",
        );
        w("Default%20Settings", "HostName=\nProtocol=ssh\n");
        w("Racks%2FA%2Fsw1", "HostName=203.0.113.4\n");
        w("ignored.swp", "HostName=192.0.2.99\n");
        std::fs::create_dir_all(d.join("subdir")).expect("subdir");
        #[cfg(unix)]
        std::os::unix::fs::symlink(d.join("web%20front"), d.join("link")).expect("symlink");
        w(".hidden.swp", "HostName=192.0.2.98\n");

        let imp = parse_unix_dir(&d).expect("dir");
        let names: Vec<&str> = imp.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["sw1", "ignored.swp", "web front"],
            "{:#?}",
            imp.skipped
        );
        let sw1 = &imp.entries[0];
        assert_eq!(sw1.folder, vec!["Racks", "A"]);
        assert_eq!(sw1.id, "putty:Racks/A/sw1");
        let web = &imp.entries[2];
        assert_eq!(web.label(), "deploy@web.example.com:2222");
        assert!(web.ssh.x11);
        assert_eq!(web.ssh.keepalive_secs, Some(120), "PingInterval is minutes");
        assert_eq!(
            web.identity_file.as_deref(),
            Some("/home/ops/.ssh/id_ed25519")
        );
        assert!(imp.unsupported_fields.is_empty());

        let again = parse_unix_dir(&d).expect("again");
        assert_eq!(again, imp, "re-import is identical (idempotent ids)");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn unix_dir_errors_and_oversized_files() {
        assert!(matches!(
            parse_unix_dir(Path::new("/nonexistent/myxterm/putty")),
            Err(ImportError::Io(..))
        ));
        let d = tmpdir("big");
        std::fs::write(d.join("big"), vec![b'a'; MAX_SESSION_FILE_BYTES + 1]).expect("write");
        let imp = parse_unix_dir(&d).expect("dir");
        assert!(imp.entries.is_empty());
        assert!(reason_for(&imp, "big").contains("1 MiB"));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// BUG-236.
    #[cfg(unix)]
    #[test]
    fn an_unreadable_file_is_listed_and_the_rest_come_in() {
        let d = tmpdir("locked");
        for n in ["a", "my%20lock", "z"] {
            std::fs::write(d.join(n), "HostName=192.0.2.1\n").expect("write");
        }
        if !crate::test_lock(&d.join("my%20lock")) {
            return; // root reads everything
        }
        let imp = parse_unix_dir(&d).expect("the folder itself is readable");
        assert_eq!(imp.entries.len(), 2);
        assert_eq!(imp.skipped[0].kind, UNREADABLE);
        assert!(reason_for(&imp, "my lock").contains("denied"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn names_are_unescaped_like_putty() {
        assert_eq!(unescape_name("a%20b%25c"), "a b%c");
        assert_eq!(unescape_name("%zz%2"), "%zz%2");
        assert_eq!(unescape_name("caf%C3%A9"), "café");
        assert_eq!(unescape_name("caf%E9"), "café", "ANSI fallback");
        assert_eq!(unescape_name("%+1"), "%+1");
        assert_eq!(
            split_folder("A\\B/c"),
            (vec!["A".into(), "B".into()], "c".into())
        );
        assert_eq!(split_folder("//"), (vec![], "//".into()));
    }

    #[test]
    fn decode_text_variants() {
        assert_eq!(decode_text(&utf16le_with_bom("héllo")), "héllo");
        let be: Vec<u8> = [0xFE, 0xFF]
            .into_iter()
            .chain("hi".encode_utf16().flat_map(u16::to_be_bytes))
            .collect();
        assert_eq!(decode_text(&be), "hi");
        let nobom: Vec<u8> = "REGEDIT4"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(decode_text(&nobom), "REGEDIT4");
        assert_eq!(decode_text(b"\xEF\xBB\xBFx"), "x");
        assert_eq!(
            decode_text(&[0xFF, 0xFE, 0x00, 0xD8]),
            "\u{FFFD}",
            "lone surrogate"
        );
        assert_eq!(
            decode_text(&[0xFF, 0xFE, 0x41]),
            "",
            "odd trailing byte dropped"
        );
    }

    #[test]
    fn session_cap_is_enforced() {
        let mut text = String::from("REGEDIT4\n");
        for i in 0..=MAX_SESSIONS {
            text.push_str(&format!(
                "[HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions\\s{i}]\n\"HostName\"=\"192.0.2.1\"\n"
            ));
        }
        let imp = parse_reg(text.as_bytes()).expect("parse");
        assert_eq!(imp.entries.len(), MAX_SESSIONS);
        assert_eq!(imp.skipped.len(), 1);
        assert_eq!(imp.skipped[0].kind, "limit");
    }

    #[test]
    fn truncated_and_garbage_input_never_panics() {
        let full = utf16le_with_bom(REG);
        for cut in 0..full.len() {
            let _ = parse_reg(&full[..cut]);
        }
        let utf8 = REG.as_bytes();
        for cut in 0..utf8.len() {
            let _ = parse_reg(&utf8[..cut]);
        }
        const TOKENS: [&str; 20] = [
            "Windows Registry Editor Version 5.00\r\n",
            "[HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions\\",
            "]",
            "\"HostName\"=",
            "\"PortNumber\"=dword:",
            "\"",
            "\\",
            "=",
            "%",
            "%2",
            "\r\n",
            "\n",
            "hex:00,\\",
            "ffffffff",
            "-",
            " ",
            "é",
            "\u{1b}",
            "192.0.2.1",
            "@",
        ];
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        for _ in 0..2_000 {
            let mut s = String::new();
            for _ in 0..64 {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                s.push_str(TOKENS[(x % TOKENS.len() as u64) as usize]);
            }
            for imp in [
                parse_reg(s.as_bytes()).ok(),
                Some(parse_unix_session(&s, &s)),
            ]
            .into_iter()
            .flatten()
            {
                for e in &imp.entries {
                    assert!(check_host(&e.host).is_ok());
                    assert!(e.user.as_deref().is_none_or(|u| check_user(u).is_ok()));
                }
            }
            let bytes: Vec<u8> = s.bytes().map(|b| b ^ (x as u8 & 0x81)).collect();
            let _ = parse_reg(&bytes);
            let _ = decode_text(&bytes);
        }
    }
}
