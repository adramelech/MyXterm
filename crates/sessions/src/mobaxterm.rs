//! Read-only MobaXterm session import (SESS-007): `.mxtsessions` / `.moba` exports and the `[Bookmarks]` /
//! `[Bookmarks_N]` sections of `MobaXterm.ini` (same format). One-way: MyXterm never writes MobaXterm files.
//!
//! Format (undocumented by the vendor; verified against MobaXterm's own `ServersListToMxtSessions.sh` and the
//! community write-up at <https://gist.github.com/Ruzgfpegk/ab597838e4abbe8de30d7224afd062ea>):
//! - INI text in the computer's own Windows code page (newer builds may write UTF-8) with CRLF line endings; see
//!   [`crate::code_page`].
//! - Each `[Bookmarks]` / `[Bookmarks_N]` section is one folder: `SubRep=` holds the folder path with `\` between
//!   levels (empty = top level), `ImgNum=` the folder icon. Every other key is a session:
//!   `Name=<flags>#<icon>#<type>%<field1>%<field2>…#<terminal settings>#<start mode>#<comments>#<tab colour>`.
//! - The session type is the first `%` field of the third `#` group: 0 SSH, 1 Telnet, 4 RDP, 5 VNC, 7 SFTP,
//!   11 browser (2 Rsh, 3 XDMCP, 6 FTP, 8 serial, 9 file, 10 shell, 12 Mosh, 13 S3, 14 WSL per third-party importers).
//! - Serial fields (measured with MobaXterm 26.7): 1 is -1 for "Choose at session start", 2 speed + 1000000, 3 data
//!   bits - 5, 4 stop bits - 1, 5 parity (none, odd, even, mark), 6 flow control (none, Xon/Xoff, RTS/CTS, DSR/DTR),
//!   8 the port with its description.
//! - Telnet fields (measured with MobaXterm 26.7): 1 host, 2 port, 3 user; 11 to 13 proxy type, host and port.
//! - SSH fields: 1 host, 2 port, 3 user (empty or `<default>` = MobaXterm's default login), 7 command at login,
//!   8/9/10 gateway hosts/ports/users (`__PIPE__`-separated), 14 private key, 19 proxy type.
//! - Escapes inside fields: `__PIPE__` `|`, `__DIEZE__` `#`, `__PERCENT__` `%`, `__PTVIRG__` `;`, `__DBLQUO__` `"`.
//!
//! Security (REG-025, untrusted input): never panics; lines over [`MAX_LINE_BYTES`] are ignored; hosts and users are
//! validated (no empty values, control characters, or leading `-` that ssh would read as an option). Passwords are
//! not read here: MobaXterm keeps them encrypted in other sections (`[Passwords]`, `[Credentials]`), see
//! [`crate::moba_saved`]. Nothing in this crate decrypts anything (ENGINEERING_RULES §5).

use crate::{Entry, Flow, Kind, Origin, Parity, SerialOptions};
use std::collections::{BTreeMap, HashSet};

/// Lines longer than this are ignored (reported in [`MobaImport::skipped`] when inside a bookmarks section).
pub const MAX_LINE_BYTES: usize = 8 * 1024;
/// Session lines read from one file; the rest are reported as one skipped item.
pub const MAX_SESSIONS: usize = 100_000;
const MAX_HOST_LEN: usize = 255;
const MAX_USER_LEN: usize = 255;
const MAX_DISPLAY_NAME: usize = 80;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MobaImport {
    pub entries: Vec<Entry>,
    /// Sessions not imported (other protocols, malformed or hostile lines), shown in the import summary.
    pub skipped: Vec<Skipped>,
    /// MobaXterm settings seen on imported sessions but not applied, with counts (never silently dropped).
    pub unsupported_fields: Vec<String>,
    /// SSH and RDP sessions that name a stored credential: (entry id, credential name). See [`crate::moba_saved`].
    pub refs: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    /// Session name as shown to the user (control characters replaced, truncated).
    pub name: String,
    /// Session type ("SSH", "Telnet", "RDP", …) or "malformed".
    pub kind: String,
    pub reason: String,
}

impl Skipped {
    /// Whether something about this very session kept it out, and [`Self::reason`] says what. Otherwise MyXterm imports
    /// no session of its type.
    pub fn is_for_itself(&self) -> bool {
        matches!(
            self.kind.as_str(),
            "SSH" | "Telnet" | "Serial" | "RDP" | "VNC" | "Web" | "malformed" | "limit"
        )
    }
}

/// Text of an imported file: UTF-8, or the likeliest Windows code page ([`crate::code_page::read`]).
pub fn decode_bytes(bytes: &[u8]) -> String {
    crate::code_page::read(bytes, None, crate::code_page::system()).0
}

/// Reverses MobaXterm's field escapes in one left-to-right pass (decoded text is never re-scanned).
pub fn decode_escapes(s: &str) -> String {
    const ESCAPES: [(&str, char); 5] = [
        ("__PIPE__", '|'),
        ("__DIEZE__", '#'),
        ("__PERCENT__", '%'),
        ("__PTVIRG__", ';'),
        ("__DBLQUO__", '"'),
    ];
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    'outer: while let Some(c) = rest.chars().next() {
        if c == '_' {
            for (token, ch) in ESCAPES {
                if let Some(after) = rest.strip_prefix(token) {
                    out.push(ch);
                    rest = after;
                    continue 'outer;
                }
            }
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// Parses the text of a `.mxtsessions` / `.moba` file or `MobaXterm.ini`. Only bookmarks sections are read. Private
/// keys are reported, not taken over: see [`parse_with_keys`].
pub fn parse(text: &str) -> MobaImport {
    parse_with_keys(text, &|_| None)
}

/// [`parse`], asking `key` for the file behind each private-key path as MobaXterm wrote it (`_CurrentDrive_:\…`,
/// `_ProfileDir_\…`). `None` = not usable on this computer: the import then reports it.
pub fn parse_with_keys(text: &str, key: &dyn Fn(&str) -> Option<String>) -> MobaImport {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut p = Parser {
        out: MobaImport::default(),
        ids: HashSet::new(),
        unsupported: BTreeMap::new(),
        seen: 0,
        limit_reported: false,
        key,
    };
    let mut section: Option<Section<'_>> = None;
    for (idx, raw) in text.lines().enumerate() {
        let lineno = idx + 1;
        if raw.len() > MAX_LINE_BYTES {
            if section.is_some() && p.admit() {
                let name = raw.split('=').next().unwrap_or("");
                p.skip(
                    name,
                    "malformed",
                    format!("line {lineno} is longer than 8 KiB and was ignored"),
                );
            }
            continue;
        }
        let line = raw.trim();
        if line.is_empty() || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') {
            if let Some(s) = section.take() {
                p.flush(s);
            }
            section = line
                .strip_prefix('[')
                .and_then(|l| l.strip_suffix(']'))
                .filter(|h| is_bookmarks_header(h.trim()))
                .map(|_| Section::default());
            continue;
        }
        let Some(sec) = section.as_mut() else {
            continue; // not a bookmarks section (e.g. [Passwords]): never read
        };
        let Some((key, value)) = line.split_once('=') else {
            if p.admit() {
                p.skip(
                    line,
                    "malformed",
                    format!("line {lineno} is not `name=value`"),
                );
            }
            continue;
        };
        let key = key.trim();
        if key.eq_ignore_ascii_case("SubRep") {
            sec.subrep.get_or_insert(value.trim());
        } else if !key.eq_ignore_ascii_case("ImgNum") && p.admit() {
            sec.sessions.push((lineno, key, value));
        }
    }
    if let Some(s) = section.take() {
        p.flush(s);
    }
    p.finish()
}

fn is_bookmarks_header(h: &str) -> bool {
    let Some(prefix) = h.get(..9) else {
        return false;
    };
    if !prefix.eq_ignore_ascii_case("Bookmarks") {
        return false;
    }
    match &h[9..] {
        "" => true,
        rest => rest
            .strip_prefix('_')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())),
    }
}

#[derive(Default)]
struct Section<'a> {
    subrep: Option<&'a str>,
    sessions: Vec<(usize, &'a str, &'a str)>,
}

struct Parser<'k> {
    out: MobaImport,
    ids: HashSet<String>,
    unsupported: BTreeMap<&'static str, usize>,
    seen: usize,
    limit_reported: bool,
    key: &'k dyn Fn(&str) -> Option<String>,
}

impl Parser<'_> {
    /// Counts one session-ish line against [`MAX_SESSIONS`]; false once the cap is reached.
    fn admit(&mut self) -> bool {
        if self.seen < MAX_SESSIONS {
            self.seen += 1;
            return true;
        }
        if !self.limit_reported {
            self.limit_reported = true;
            self.skip(
                "(remaining sessions)",
                "limit",
                format!("the file has more than {MAX_SESSIONS} sessions; the rest were not read"),
            );
        }
        false
    }

    fn skip(&mut self, name: &str, kind: &str, reason: String) {
        self.out.skipped.push(Skipped {
            name: display_name(name),
            kind: kind.to_string(),
            reason,
        });
    }

    fn flush(&mut self, sec: Section<'_>) {
        let folder = match parse_folder(sec.subrep.unwrap_or("")) {
            Ok(f) => f,
            Err(reason) => {
                for (_, key, _) in sec.sessions {
                    self.skip(key, "malformed", reason.to_string());
                }
                return;
            }
        };
        for (lineno, key, value) in sec.sessions {
            self.session(lineno, key, value, &folder);
        }
    }

    fn session(&mut self, lineno: usize, key: &str, value: &str, folder: &[String]) {
        let name = decode_escapes(key.trim());
        if name.is_empty() {
            return self.skip(
                key,
                "malformed",
                format!("line {lineno}: session has no name"),
            );
        }
        if name.chars().any(char::is_control) {
            return self.skip(
                key,
                "malformed",
                format!("line {lineno}: session name contains control characters"),
            );
        }
        let groups: Vec<&str> = value.split('#').collect();
        let fields: Vec<&str> = match groups.as_slice() {
            [_, icon, first, ..] if icon.trim().parse::<u32>().is_ok() => {
                first.split('%').collect()
            }
            _ => {
                return self.skip(
                    key,
                    "malformed",
                    format!("line {lineno}: not a MobaXterm session line"),
                );
            }
        };
        let Ok(kind) = fields[0].trim().parse::<u32>() else {
            return self.skip(
                key,
                "malformed",
                format!("line {lineno}: session type is missing or not a number"),
            );
        };
        // Terminal settings, field 22 (measured): the macro that runs when the session starts.
        let macro_name = (groups.get(3)).and_then(|g| g.split('%').nth(22));
        if matches!(kind, 0 | 1 | 8)
            && !matches!(macro_name.map(str::trim), None | Some("" | "<none>"))
        {
            *self
                .unsupported
                .entry("macro at session start")
                .or_default() += 1;
        }
        match kind {
            0 => {}
            1 => return self.telnet(key, name, &fields, &groups, folder),
            4 => return self.desktop(key, name, Kind::Rdp, &fields, &groups, folder),
            5 => return self.desktop(key, name, Kind::Vnc, &fields, &groups, folder),
            8 => return self.serial(key, name, &fields, &groups, folder),
            _ => {
                let (label, reason) = other_kind(kind);
                return self.skip(key, &label, reason);
            }
        }
        let field = |i: usize| decode_escapes(fields.get(i).map_or("", |f| f.trim()));

        let user_field = field(3);
        let (host, user) = match login_in_host(field(1), optional_user(&user_field)) {
            Ok(split) => split,
            Err(why) => return self.skip(key, "SSH", format!("host {why}")),
        };
        if let Err(why) = check_host(&host) {
            return self.skip(key, "SSH", format!("host {why}"));
        }
        let credential = credential_name(&user_field).filter(|c| !c.is_empty());
        if let Some(u) = &user
            && let Err(why) = check_user(u)
        {
            return self.skip(key, "SSH", format!("user name {why}"));
        }
        let port = match parse_port(&field(2)) {
            Ok(p) => p,
            Err(why) => return self.skip(key, "SSH", why),
        };
        // Importing without a configured gateway would reach the host by another network path: skip instead.
        let jump = match gateway_chain(&field(8), &field(9), &field(10)) {
            Ok(j) => j,
            Err(why) => return self.skip(key, "SSH", why),
        };

        let id = stable_id(folder, &name);
        if !self.ids.insert(id.clone()) {
            return self.skip(
                key,
                "SSH",
                "another session with this name is in the same folder (the first one was imported)"
                    .into(),
            );
        }

        if let Some(c) = credential {
            self.out.refs.push((id.clone(), c.to_string()));
            *self
                .unsupported
                .entry("stored credential password ([name] in the user field became Username name: check it)")
                .or_default() += 1;
        }
        if !field(7).is_empty() {
            *self
                .unsupported
                .entry("command executed at login")
                .or_default() += 1;
        }
        let identity_file = Some(field(14))
            .filter(|k| !k.is_empty() && !k.starts_with('-') && !k.chars().any(char::is_control))
            .and_then(|k| (self.key)(&k));
        if !field(14).is_empty() && identity_file.is_none() {
            *self
                .unsupported
                .entry("private key path (choose the key again in MyXterm)")
                .or_default() += 1;
        }
        if field(15).chars().any(|c| c != '|') {
            *self
                .unsupported
                .entry("SSH gateway private keys")
                .or_default() += 1;
        }
        if !matches!(field(19).as_str(), "" | "0") {
            *self.unsupported.entry("proxy settings").or_default() += 1;
        }

        let notes = comments(&groups);

        self.out.entries.push(Entry {
            id,
            name,
            folder: folder.to_vec(),
            host,
            user,
            port,
            jump,
            identity_file,
            environment: None,
            notes,
            origin: Origin::Saved,
            ..Entry::default()
        });
    }

    /// Telnet (type 1). Fields 4, 6, 8 and 9 are empty on a plain session (7 may hold the gateway port's default, 22).
    /// What fills them isn't known for sure (an SSH gateway, a command at login), and without it the session could reach
    /// another host: skipped then.
    fn telnet(
        &mut self,
        key: &str,
        name: String,
        fields: &[&str],
        groups: &[&str],
        folder: &[String],
    ) {
        let field = |i: usize| decode_escapes(fields.get(i).map_or("", |f| f.trim()));
        let host = field(1);
        if let Err(why) = check_host(&host) {
            return self.skip(key, "Telnet", format!("host {why}"));
        }
        let port = match parse_port(&field(2)) {
            Ok(p) => p,
            Err(why) => return self.skip(key, "Telnet", why),
        };
        if [4, 6, 8, 9]
            .iter()
            .any(|&i| !field(i).replace('|', "").trim().is_empty())
        {
            return self.skip(
                key,
                "Telnet",
                "uses a command at login or an SSH gateway; add it in MyXterm by hand".into(),
            );
        }
        let id = stable_id(folder, &name);
        if !self.ids.insert(id.clone()) {
            return self.skip(
                key,
                "Telnet",
                "another session with this name is in the same folder (the first one was imported)"
                    .into(),
            );
        }
        if optional_user(&field(3)).is_some() {
            *self
                .unsupported
                .entry("Telnet user name (type it at the device's prompt)")
                .or_default() += 1;
        }
        if !matches!(field(11).as_str(), "" | "0") {
            *self.unsupported.entry("proxy settings").or_default() += 1;
        }
        self.out.entries.push(Entry {
            id,
            name,
            folder: folder.to_vec(),
            host,
            port,
            notes: comments(groups),
            kind: Kind::Telnet,
            origin: Origin::Saved,
            ..Entry::default()
        });
    }

    /// RDP (type 4) and VNC (type 5) sessions (BUG-097). Fields per the format write-up in the module docs:
    /// RDP 1 host, 2 port, 3 user, 4 admin console, 12 remote command, 13/14/15 SSH gateways, 20 RDP gateway;
    /// VNC 1 host, 2 port, 4 view only, 5/6/7 SSH gateways, 13 proxy type.
    fn desktop(
        &mut self,
        key: &str,
        name: String,
        kind: Kind,
        fields: &[&str],
        groups: &[&str],
        folder: &[String],
    ) {
        let label = kind.name();
        let field = |i: usize| decode_escapes(fields.get(i).map_or("", |f| f.trim()));
        let host = field(1);
        if let Err(why) = check_host(&host) {
            return self.skip(key, label, format!("host {why}"));
        }
        let port = match parse_port(&field(2)) {
            Ok(p) => p,
            Err(why) => return self.skip(key, label, why),
        };
        let user = if kind == Kind::Rdp {
            optional_user(&field(3))
        } else {
            None
        };
        if let Some(u) = &user
            && let Err(why) = check_user(u)
        {
            return self.skip(key, label, format!("user name {why}"));
        }
        // A gateway would reach the host by another network path; importing without it could connect somewhere
        // else, so skip, as for SSH sessions whose gateway can't be carried over.
        // Only RDP and VNC reach here; every kind is named so a new one never falls through (review M10).
        let (gw_hosts, rdp_gateway) = match kind {
            Kind::Rdp => (field(13), field(20)),
            Kind::Vnc
            | Kind::Ssh
            | Kind::Local
            | Kind::Serial
            | Kind::Telnet
            | Kind::Rlogin
            | Kind::Mosh
            | Kind::Web
            | Kind::Ftp
            | Kind::S3 => (field(5), String::new()),
        };
        if !gw_hosts.replace('|', "").trim().is_empty() {
            return self.skip(
                key,
                label,
                "goes through an SSH gateway; add it in MyXterm with \"Tunnel through\" a saved SSH session".into(),
            );
        }
        if !rdp_gateway.is_empty() {
            return self.skip(
                key,
                label,
                "goes through an RD Gateway, which MyXterm doesn't support yet".into(),
            );
        }

        let id = stable_id(folder, &name);
        if !self.ids.insert(id.clone()) {
            return self.skip(
                key,
                label,
                "another session with this name is in the same folder (the first one was imported)"
                    .into(),
            );
        }
        match kind {
            Kind::Rdp => {
                if let Some(c) = credential_name(&field(3)).filter(|c| !c.is_empty()) {
                    self.out.refs.push((id.clone(), c.to_string()));
                }
                if field(4) == "-1" {
                    *self.unsupported.entry("RDP admin console").or_default() += 1;
                }
                if !field(12).is_empty() {
                    *self.unsupported.entry("RDP remote command").or_default() += 1;
                }
            }
            Kind::Vnc
            | Kind::Ssh
            | Kind::Local
            | Kind::Serial
            | Kind::Telnet
            | Kind::Rlogin
            | Kind::Mosh
            | Kind::Web
            | Kind::Ftp
            | Kind::S3 => {
                if field(4) == "-1" {
                    *self.unsupported.entry("VNC view only").or_default() += 1;
                }
                if !matches!(field(13).as_str(), "" | "0") {
                    *self.unsupported.entry("proxy settings").or_default() += 1;
                }
            }
        }

        self.out.entries.push(Entry {
            id,
            name,
            folder: folder.to_vec(),
            host,
            user,
            port,
            notes: comments(groups),
            kind,
            origin: Origin::Saved,
            ..Entry::default()
        });
    }

    fn serial(
        &mut self,
        key: &str,
        name: String,
        fields: &[&str],
        groups: &[&str],
        folder: &[String],
    ) {
        let serial = match serial_options(fields) {
            Ok(s) => s,
            Err(why) => return self.skip(key, "Serial", why),
        };
        let id = stable_id(folder, &name);
        if !self.ids.insert(id.clone()) {
            return self.skip(
                key,
                "Serial",
                "another session with this name is in the same folder (the first one was imported)"
                    .into(),
            );
        }
        self.out.entries.push(Entry {
            id,
            name,
            folder: folder.to_vec(),
            notes: comments(groups),
            kind: Kind::Serial,
            serial,
            origin: Origin::Saved,
            ..Entry::default()
        });
    }

    fn finish(mut self) -> MobaImport {
        self.out.unsupported_fields = self
            .unsupported
            .iter()
            .map(|(what, n)| {
                let s = if *n == 1 { "" } else { "s" };
                format!("{what} ({n} session{s}, not imported)")
            })
            .collect();
        self.out
    }
}

/// The line settings of a serial session. Anything not measured is refused: a console at the wrong settings shows
/// garbage, or sends it.
fn serial_options(fields: &[&str]) -> Result<SerialOptions, String> {
    let num = |i: usize| -> Result<u32, String> {
        (fields.get(i).map_or("", |f| f.trim()).parse())
            .map_err(|_| "its serial settings can't be read".to_string())
    };
    const SHIFT: u32 = 1_000_000;
    let baud = match num(2)? {
        // Written without the shift by older versions, per other importers.
        n if n < SHIFT => n,
        n => n - SHIFT,
    };
    if baud == 0 {
        return Err("the serial speed is 0".into());
    }
    let port = if fields.get(1).map(|f| f.trim()) == Some("-1") {
        String::new() // "Choose at session start"
    } else {
        // `COM1  (Communications Port (COM1))`
        let text = decode_escapes(fields.get(8).map_or("", |f| f.trim()));
        let port = text.split_whitespace().next().unwrap_or("").to_string();
        if port.starts_with('-') || port.chars().any(|c| c.is_control() || c == '\u{FFFD}') {
            return Err("the serial port's name has control characters or starts with '-'".into());
        }
        port
    };
    Ok(SerialOptions {
        port,
        baud,
        data_bits: match num(3)? {
            n @ 0..=3 => n as u8 + 5,
            _ => return Err("its serial settings can't be read".into()),
        },
        stop_bits: match num(4)? {
            0 => 1,
            1 => 2,
            _ => return Err("1.5 stop bits can't be set in MyXterm".into()),
        },
        parity: match num(5)? {
            0 => Parity::None,
            1 => Parity::Odd,
            2 => Parity::Even,
            _ => return Err("mark and space parity can't be set in MyXterm".into()),
        },
        flow: match num(6)? {
            0 => Flow::None,
            1 => Flow::XonXoff,
            2 => Flow::RtsCts,
            _ => return Err("DSR/DTR flow control can't be set in MyXterm".into()),
        },
        break_ms: None,
        lines_off: false,
    })
}

/// The session's comment (sixth `#` group), control characters blanked; `None` when empty.
fn comments(groups: &[&str]) -> Option<String> {
    groups
        .get(5)
        .map(|c| {
            decode_escapes(c.trim())
                .chars()
                .map(|ch| if ch.is_control() { ' ' } else { ch })
                .collect::<String>()
                .trim()
                .to_string()
        })
        .filter(|c| !c.is_empty())
}

fn other_kind(kind: u32) -> (String, String) {
    let label = match kind {
        2 => "Rsh",
        3 => "XDMCP",
        4 => "RDP",
        5 => "VNC",
        6 => "FTP",
        7 => "SFTP",
        8 => "Serial",
        9 => "File",
        10 => "Shell",
        11 => "Browser",
        12 => "Mosh",
        13 => "AWS S3",
        14 => "WSL",
        _ => {
            return (
                "unknown".into(),
                format!("unknown MobaXterm session type {kind}"),
            );
        }
    };
    let reason = match kind {
        6 | 7 => format!(
            "standalone {label} sessions are not imported by this build; only SSH, Telnet, serial, RDP and VNC sessions are"
        ),
        10 | 14 => "local shell sessions are not imported; open a local tab instead".to_string(),
        _ => format!("{label} sessions are not supported by this build"),
    };
    (label.to_string(), reason)
}

/// `SubRep` → folder components; `\` separates levels, empty components are dropped.
fn parse_folder(subrep: &str) -> Result<Vec<String>, &'static str> {
    let parts: Vec<String> = subrep
        .split('\\')
        .map(|p| decode_escapes(p.trim()))
        .filter(|p| !p.is_empty())
        .collect();
    if parts.iter().any(|p| p.chars().any(char::is_control)) {
        return Err("folder path (SubRep) contains control characters");
    }
    Ok(parts)
}

fn check_host(host: &str) -> Result<(), &'static str> {
    if host.is_empty() {
        Err("is empty")
    } else if host.len() > MAX_HOST_LEN {
        Err("is too long")
    } else if host.starts_with('-') {
        Err("starts with '-' (ssh would read it as an option)")
    } else if host.chars().any(|c| c.is_control() || c.is_whitespace()) {
        Err("contains control characters or spaces")
    } else if host.contains(['@', ',']) {
        Err("contains '@' or ','")
    } else {
        Ok(())
    }
}

/// MobaXterm takes `user@host` in the host field of an SSH bookmark (issue #538): such a login becomes the user name.
/// Nothing is guessed: two different users, or more than one `@`, leave the bookmark out.
fn login_in_host(
    host: String,
    user: Option<String>,
) -> Result<(String, Option<String>), &'static str> {
    let Some((login, rest)) = host.split_once('@') else {
        return Ok((host, user));
    };
    if rest.contains('@') {
        return Err("contains more than one '@'");
    }
    if login.trim().is_empty() {
        return Err("has no user name before the '@'");
    }
    if user.is_some_and(|u| u != login) {
        return Err("names another user than the user name field");
    }
    Ok((rest.to_string(), Some(login.to_string())))
}

/// Whether an SSH or RDP session may have this user name.
pub fn usable_user(user: &str) -> bool {
    !user.trim().is_empty() && check_user(user).is_ok()
}

fn check_user(user: &str) -> Result<(), &'static str> {
    if user.len() > MAX_USER_LEN {
        Err("is too long")
    } else if user.starts_with('-') {
        Err("starts with '-' (ssh would read it as an option)")
    } else if user.chars().any(char::is_control) {
        Err("contains control characters")
    } else {
        Ok(())
    }
}

/// Empty and `<default>` mean MobaXterm's global default login, which isn't part of the export. `[name]` is a
/// reference to MobaXterm's stored credential `name` (its user name and password are in `[Credentials]`, never
/// read): the name is taken as the user name, the usual case, and the import summary asks to check it (BUG-100).
/// Keeping `[name]` would send a user name with brackets; leaving it empty would silently sign in as the local
/// account instead.
fn optional_user(u: &str) -> Option<String> {
    let u = credential_name(u).unwrap_or(u);
    (!u.is_empty() && !u.eq_ignore_ascii_case("<default>")).then(|| u.to_string())
}

/// The credential name in a `[name]` user field.
fn credential_name(u: &str) -> Option<&str> {
    u.strip_prefix('[')?.strip_suffix(']').map(str::trim)
}

fn parse_port(p: &str) -> Result<Option<u16>, String> {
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

/// MobaXterm's parallel gateway lists → an OpenSSH `ProxyJump` chain (`user@host:port,…`).
fn gateway_chain(hosts: &str, ports: &str, users: &str) -> Result<Option<String>, String> {
    if hosts.is_empty() {
        return Ok(None);
    }
    let ports: Vec<&str> = ports.split('|').collect();
    let users: Vec<&str> = users.split('|').collect();
    let mut hops = Vec::new();
    for (i, host) in hosts.split('|').map(str::trim).enumerate() {
        check_host(host).map_err(|why| format!("SSH gateway host {why}"))?;
        let mut hop = String::new();
        if let Some(u) = optional_user(users.get(i).map_or("", |u| u.trim())) {
            check_user(&u).map_err(|why| format!("SSH gateway user name {why}"))?;
            if u.contains([',', '@']) {
                return Err("SSH gateway user name contains ',' or '@'".into());
            }
            hop.push_str(&u);
            hop.push('@');
        }
        hop.push_str(host);
        if let Some(port) = parse_port(ports.get(i).map_or("", |p| p.trim()))
            .map_err(|why| format!("SSH gateway {why}"))?
            .filter(|p| *p != 22)
        {
            hop.push_str(&format!(":{port}"));
        }
        hops.push(hop);
    }
    Ok(Some(hops.join(",")))
}

/// `moba:` + 64-bit FNV-1a of folder path and name: identical across imports, so re-importing finds duplicates.
fn stable_id(folder: &[String], name: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |bytes: &[u8]| {
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    for part in folder {
        eat(part.as_bytes());
        eat(&[0x1f]); // unit separator: ["a","b"] and ["a\\b"] can't collide
    }
    eat(&[0x1e]);
    eat(name.as_bytes());
    format!("moba:{h:016x}")
}

/// Safe for the import summary: control characters replaced, at most [`MAX_DISPLAY_NAME`] chars.
fn display_name(s: &str) -> String {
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

    /// A realistic SSH line as MobaXterm 23.x writes it (synthetic host / user).
    fn ssh_line(name: &str, host: &str, port: &str, user: &str) -> String {
        format!(
            "{name}= #109#0%{host}%{port}%{user}%%-1%-1%%%%%0%0%0%%%-1%0%0%0%%1080%%0%0%1%%0%%%%0%-1%-1%0\
             #MobaFont%10%0%0%-1%15%236,236,236%30,30,30%180,180,192%0%-1%0%%xterm%-1%0%_Std_Colors_0_%80%24%0%1%-1%\
             <none>%%0%0%-1%-1#0# #-1"
        )
    }

    fn reason_for<'a>(imp: &'a MobaImport, name: &str) -> &'a str {
        imp.skipped
            .iter()
            .find(|s| s.name == name)
            .map(|s| s.reason.as_str())
            .unwrap_or_else(|| panic!("{name} not skipped: {:?}", imp.skipped))
    }

    #[test]
    fn empty_input_and_non_bookmark_text() {
        assert_eq!(parse(""), MobaImport::default());
        assert_eq!(parse("\r\n\r\n"), MobaImport::default());
        let ini =
            "[Misc]\r\nSessionTab=1\r\n[Passwords]\r\nssh22:ops@192.0.2.5=QmFzZTY0Q2lwaGVy\r\n";
        assert_eq!(parse(ini), MobaImport::default());
    }

    #[test]
    fn ssh_session_in_folder_with_crlf() {
        let text = format!(
            "[Bookmarks]\r\nSubRep=\r\nImgNum=42\r\n{}\r\n\r\n[Bookmarks_1]\r\nSubRep=DC-East\r\nImgNum=41\r\n{}\r\n",
            ssh_line("edge", "192.0.2.10", "22", "admin"),
            ssh_line("fw 01", "fw01.example.net", "2222", "<default>"),
        );
        let imp = parse(&text);
        assert!(imp.skipped.is_empty(), "{:?}", imp.skipped);
        assert_eq!(imp.entries.len(), 2);
        let edge = &imp.entries[0];
        assert_eq!(edge.name, "edge");
        assert!(edge.folder.is_empty());
        assert_eq!(
            (edge.host.as_str(), edge.user.as_deref(), edge.port),
            ("192.0.2.10", Some("admin"), Some(22))
        );
        assert_eq!(edge.origin, Origin::Saved);
        assert_eq!(edge.environment, None);
        assert_eq!(edge.jump, None);
        assert!(edge.id.starts_with("moba:"));
        let fw = &imp.entries[1];
        assert_eq!(fw.name, "fw 01");
        assert_eq!(fw.folder, vec!["DC-East"]);
        assert_eq!(fw.user, None, "<default> is MobaXterm's default login");
        assert_eq!(fw.label(), "fw01.example.net:2222");
        assert!(imp.unsupported_fields.is_empty());
    }

    #[test]
    fn nested_folders_split_on_backslash() {
        let text = format!(
            "[Bookmarks_3]\nSubRep=Lab\\Core\\\\Edge \\\nImgNum=41\n{}\n",
            ssh_line("r1", "192.0.2.1", "", "")
        );
        let imp = parse(&text);
        assert_eq!(imp.entries[0].folder, vec!["Lab", "Core", "Edge"]);
        assert_eq!(imp.entries[0].port, None);
        assert_eq!(imp.entries[0].user, None);
    }

    #[test]
    fn subrep_after_sessions_still_applies_to_the_section() {
        let text = format!(
            "[Bookmarks_1]\n{}\nSubRep=Late\n",
            ssh_line("a", "192.0.2.2", "22", "")
        );
        assert_eq!(parse(&text).entries[0].folder, vec!["Late"]);
    }

    #[test]
    fn rdp_and_vnc_sessions_are_imported() {
        // RDP as MobaXterm 23.x writes it (synthetic host / user), with a comment in the sixth group.
        let text = "[Bookmarks_1]\nSubRep=Windows\nImgNum=41\n\
            ts= #91#4%192.0.2.30%3390%CORP__PIPE__x%0%0%0%0%-1%0%0%-1%%%%%0%0%%-1%%-1%-1%0%-1%0%-1%0%0%0%0%\
            #MobaFont%10%0%0%-1%15%236,236,236%30,30,30%180,180,192%0%-1%0%%xterm%-1%0%_Std_Colors_0_%80%24%0%1%-1%\
            <none>%%0%0%-1%-1#0# terminal server#-1\n\
            plain= #91#4%rdp.example.net%%<default>%-1\n\
            vnc= #128#5%192.0.2.31%%-1%-1%%%%%-1%0%0%%2%proxy.example.net\n";
        let imp = parse(text);
        assert!(imp.skipped.is_empty(), "{:?}", imp.skipped);
        assert_eq!(imp.entries.len(), 3);
        let ts = &imp.entries[0];
        assert_eq!(ts.kind, Kind::Rdp);
        assert_eq!(
            (ts.host.as_str(), ts.port, ts.user.as_deref()),
            ("192.0.2.30", Some(3390), Some("CORP|x"))
        );
        assert_eq!(ts.folder, vec!["Windows"]);
        assert_eq!(ts.notes.as_deref(), Some("terminal server"));
        assert!(ts.id.starts_with("moba:"));
        let plain = &imp.entries[1];
        assert_eq!(
            (plain.kind, plain.port, plain.user.as_deref()),
            (Kind::Rdp, None, None)
        );
        let vnc = &imp.entries[2];
        assert_eq!(
            (vnc.kind, vnc.host.as_str(), vnc.port, vnc.user.as_deref()),
            (Kind::Vnc, "192.0.2.31", None, None)
        );
        assert_eq!(
            imp.unsupported_fields,
            vec![
                "RDP admin console (1 session, not imported)",
                "VNC view only (1 session, not imported)",
                "proxy settings (1 session, not imported)",
            ]
        );
    }

    #[test]
    fn rdp_and_vnc_through_a_gateway_are_skipped() {
        let text = "[Bookmarks]\n\
            viassh= #91#4%192.0.2.40%3389%%0%0%0%0%-1%0%0%-1%%jump.example.net%22%ops\n\
            viagw= #91#4%192.0.2.41%3389%%0%0%0%0%-1%0%0%-1%%%%%0%0%%-1%rdgw.example.net\n\
            vncssh= #128#5%192.0.2.42%5900%-1%0%jump.example.net%22%ops\n\
            badhost= #91#4%-oProxyCommand=x%3389\n";
        let imp = parse(text);
        assert!(imp.entries.is_empty(), "{:?}", imp.entries);
        assert!(reason_for(&imp, "viassh").contains("SSH gateway"));
        assert!(reason_for(&imp, "viagw").contains("RD Gateway"));
        assert!(reason_for(&imp, "vncssh").contains("SSH gateway"));
        assert!(reason_for(&imp, "badhost").starts_with("host"));
    }

    #[test]
    fn non_ssh_types_are_skipped_with_reasons() {
        let text = "[Bookmarks]\nSubRep=\n\
            tn= #98#1%192.0.2.20%23%%%0%%22%%%0\n\
            rdp= #91#4%192.0.2.21%3389%%0%-1%-1%-1%-1%0%0%-1\n\
            vnc= #128#5%192.0.2.22%5900%-1\n\
            ser= #131#8%-2%115200%3%0%0%1%2%COM1\n\
            files= #140#7%192.0.2.23%22%ops\n\
            sh= #97#10%0%%\n\
            wat= #1#99%x\n";
        let imp = parse(text);
        assert_eq!(
            imp.entries.len(),
            4,
            "Telnet, RDP, VNC and serial are imported"
        );
        let kinds: Vec<&str> = imp.skipped.iter().map(|s| s.kind.as_str()).collect();
        assert_eq!(kinds, vec!["SFTP", "Shell", "unknown"]);
        assert!(reason_for(&imp, "wat").contains("99"));
        assert!(!imp.skipped.iter().any(Skipped::is_for_itself));
    }

    /// Lines as MobaXterm 26.7 wrote them, the settings as its window showed them.
    #[test]
    fn serial_sessions_keep_their_line_settings() {
        let one = |fields: &str| {
            let tail =
                "#MobaFont%10%0%0%-1%15%236,236,236%30,30,30%180,180,192%0%-1%0%%xterm%-1#0# #-1";
            let imp = parse(&format!(
                "[Bookmarks]\r\nSubRep=\r\ncon= #131#8%{fields}{tail}\r\n"
            ));
            match imp.entries.as_slice() {
                [e] => {
                    assert_eq!((e.kind, e.host.as_str()), (Kind::Serial, ""));
                    let s = &e.serial;
                    Ok((
                        s.port.clone(),
                        s.baud,
                        s.data_bits,
                        s.stop_bits,
                        s.parity,
                        s.flow,
                    ))
                }
                _ => Err(reason_for(&imp, "con").to_string()),
            }
        };
        use Flow::{RtsCts, XonXoff};
        use Parity as P;
        let is = |port: &str, baud, data, stop, parity, flow| {
            Ok((port.to_string(), baud, data, stop, parity, flow))
        };
        let com1 = "COM1 (Communications Port (COM1))";
        assert_eq!(
            one(&format!("-2%1009600%3%0%0%0%2%{com1}")),
            is("COM1", 9600, 8, 1, P::None, Flow::None)
        );
        assert_eq!(
            one("-2%1115200%3%0%0%1%2%COM3"),
            is("COM3", 115200, 8, 1, P::None, XonXoff)
        );
        assert_eq!(
            one("-2%1019200%2%0%2%2%2%COM3"),
            is("COM3", 19200, 7, 1, P::Even, RtsCts)
        );
        assert_eq!(
            one("-2%1001200%3%1%1%1%2%COM10"),
            is("COM10", 1200, 8, 2, P::Odd, XonXoff)
        );
        assert_eq!(
            one("-1%1009600%3%0%0%1%2%Choose at session start"),
            is("", 9600, 8, 1, P::None, XonXoff)
        );
        // DSR/DTR and mark parity: said, not replaced by something else.
        assert!(
            one("0%1004800%2%1%0%3%2%COM1")
                .unwrap_err()
                .contains("DSR/DTR")
        );
        assert!(
            one("0%1921600%3%0%3%1%2%COM1")
                .unwrap_err()
                .contains("mark")
        );
        for bad in [
            "",
            "0",
            "0%1000000%3%0%0%0%2%COM1",
            "0%x%3%0%0%0%2%COM1",
            "0%1009600%9%0%0%0%2%COM1",
            "0%1009600%3%0%0%0%2%-x",
        ] {
            assert!(one(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_macro_at_the_start_is_reported() {
        let line = |name: &str| {
            format!(
                "[Bookmarks]\nsw= #98#1%telnet.example%23%%%2%%%%%0%0%%1080%%%0%-1%0#MobaFont%10%0%0%-1%15%236,236,236%\
                 30,30,30%180,180,192%0%-1%0%%xterm%-1%0%_Std_Colors_0_%80%24%0%1%-1%{name}%12:2:0:echo%0%0%-1%0%#0# #-1\n"
            )
        };
        let imp = parse(&line("<custom macro>"));
        assert_eq!(imp.entries.len(), 1, "{:?}", imp.skipped);
        assert!(
            imp.unsupported_fields
                .iter()
                .any(|f| f.starts_with("macro at session start (1"))
        );
        assert!(parse(&line("<none>")).unsupported_fields.is_empty());
    }

    /// Lines as MobaXterm 26.7 wrote them (hosts invented).
    #[test]
    fn telnet_sessions_and_key_paths_of_a_current_version() {
        let telnet = |rest: &str| {
            format!(
                "[Bookmarks]\nsw= #98#1%telnet.example%2323%ops%%2%{rest}%0%0%%1080%%%0%-1%0#MobaFont%10#0# #-1\n"
            )
        };
        let imp = parse(&telnet("%%%"));
        let e = &imp.entries[0];
        assert_eq!(
            (e.kind, e.host.as_str(), e.port, e.user.as_deref()),
            (Kind::Telnet, "telnet.example", Some(2323), None)
        );
        assert_eq!(imp.unsupported_fields.len(), 1, "the user name is reported");
        let other = parse(&telnet("%bastion.example%22%ops"));
        assert!(other.entries.is_empty(), "never without its gateway");

        let key = "[Bookmarks]\nk= #109#0%ssh-key.example%22%ops%%-1%0%%%%%0%-1%0%_CurrentDrive_:\\keys\\id%%-1%-1%0%0%%1080%%0#x#0# #-1\n";
        let asked = std::cell::RefCell::new(Vec::new());
        let imp = parse_with_keys(key, &|raw| {
            asked.borrow_mut().push(raw.to_string());
            Some("C:\\keys\\id".into())
        });
        assert_eq!(asked.into_inner(), ["_CurrentDrive_:\\keys\\id"]);
        assert_eq!(
            imp.entries[0].identity_file.as_deref(),
            Some("C:\\keys\\id")
        );
        assert!(imp.unsupported_fields.is_empty());
        let imp = parse(key);
        assert_eq!(imp.entries[0].identity_file, None);
        assert_eq!(imp.unsupported_fields.len(), 1);
    }

    #[test]
    fn escapes_are_decoded_once() {
        assert_eq!(
            decode_escapes("a__PIPE__b__DIEZE__c__PERCENT__d__PTVIRG__e__DBLQUO__f"),
            "a|b#c%d;e\"f"
        );
        // Decoded output is not re-scanned; partial tokens stay literal.
        assert_eq!(decode_escapes("__PIPE__PIPE__"), "|PIPE__");
        assert_eq!(decode_escapes("___PIPE__"), "_|");
        assert_eq!(decode_escapes("__PIPE"), "__PIPE");
        assert_eq!(decode_escapes("é__DIEZE__ü"), "é#ü");

        let line = "db= #109#0%192.0.2.30%22%ops%%-1%-1%%%%%0%0%0%%%-1%0%0%0%%1080%%0%0%1%#MobaFont#0#rack __DIEZE__4 __PTVIRG__ row 2#-1";
        let imp = parse(&format!("[Bookmarks]\nSubRep=Ops__PIPE__Lab\n{line}\n"));
        let e = &imp.entries[0];
        assert_eq!(e.notes.as_deref(), Some("rack #4 ; row 2"));
        assert_eq!(e.folder, vec!["Ops|Lab"]);
    }

    #[test]
    fn gateways_become_a_proxy_jump_chain() {
        let line = "inner= #109#0%192.0.2.40%22%ops%%-1%-1%%bastion.example.net__PIPE__192.0.2.1%22__PIPE__2200%jump__PIPE__%0%0%0%%%-1%0%0%0%%1080%%0%0%1%#MobaFont#0# #-1";
        let imp = parse(&format!("[Bookmarks]\n{line}\n"));
        assert_eq!(
            imp.entries[0].jump.as_deref(),
            Some("jump@bastion.example.net,192.0.2.1:2200")
        );

        let bad = "inner= #109#0%192.0.2.40%22%ops%%-1%-1%%-oProxyCommand=x%22%%0#x#0# #-1";
        let imp = parse(&format!("[Bookmarks]\n{bad}\n"));
        assert!(
            imp.entries.is_empty(),
            "never drop a gateway and connect directly"
        );
        assert!(reason_for(&imp, "inner").contains("gateway host"));
    }

    #[test]
    fn a_stored_credential_reference_becomes_its_name_and_is_reported() {
        // BUG-100: MobaXterm writes `[admin]` when a session uses its stored credential "admin".
        let text = format!(
            "[Bookmarks]\r\nSubRep=\r\nImgNum=42\r\n{}\r\n{}\r\n{}\r\n",
            ssh_line("logserver", "192.0.2.88", "22", "[admin]"),
            ssh_line("fw", "192.0.2.1", "22", "[ ops ]"),
            ssh_line("odd", "192.0.2.2", "22", "[]"),
        );
        let imp = parse(&text);
        assert!(imp.skipped.is_empty(), "{:?}", imp.skipped);
        let users: Vec<_> = imp.entries.iter().map(|e| e.user.as_deref()).collect();
        assert_eq!(users, [Some("admin"), Some("ops"), None]);
        assert_eq!(
            imp.unsupported_fields,
            [
                "stored credential password ([name] in the user field became Username name: check it) (2 sessions, not imported)"
            ]
        );
        assert_eq!(optional_user("[x]"), Some("x".into()));
        assert_eq!(optional_user("[<default>]"), None);
        assert_eq!(optional_user("a[b]"), Some("a[b]".into()));
    }

    #[test]
    fn unsupported_fields_are_reported_with_counts() {
        let key = "k1= #109#0%192.0.2.50%22%ops%%-1%-1%ls __PTVIRG__ id%%%%0%0%0%_CurrentDrive_:\\keys\\a.ppk%%-1%0%0%2%socks.example.net%1080%%0#x#0# #-1";
        let key2 =
            "k2= #109#0%192.0.2.51%22%ops%%-1%-1%%%%%0%0%0%D:\\b.ppk%%-1%0%0%0%%1080%%0#x#0# #-1";
        let imp = parse(&format!("[Bookmarks]\n{key}\n{key2}\n"));
        assert_eq!(imp.entries.len(), 2);
        assert_eq!(imp.entries[0].identity_file, None);
        assert_eq!(
            imp.unsupported_fields,
            vec![
                "command executed at login (1 session, not imported)",
                "private key path (choose the key again in MyXterm) (2 sessions, not imported)",
                "proxy settings (1 session, not imported)",
            ]
        );
    }

    #[test]
    fn malformed_lines_are_skipped_not_fatal() {
        let text = "[Bookmarks]\nSubRep=\n\
            just some text\n\
            plain=value without hashes\n\
            badicon= #x#0%192.0.2.1%22%\n\
            notype= #109#ssh%192.0.2.1%22%\n\
            nohost= #109#0%%22%ops\n\
            bigport= #109#0%192.0.2.1%70000%ops\n\
            wordport= #109#0%192.0.2.1%ssh%ops\n\
            zeroport= #109#0%192.0.2.1%0%ops\n\
            = #109#0%192.0.2.1%22%ops\n";
        let imp = parse(text);
        assert!(imp.entries.is_empty());
        assert_eq!(imp.skipped.len(), 9, "{:#?}", imp.skipped);
        assert!(reason_for(&imp, "nohost").contains("empty"));
        assert!(reason_for(&imp, "bigport").contains("port"));
        assert!(reason_for(&imp, "plain").contains("not a MobaXterm session line"));
    }

    /// Issue #538: the login may stand in the host field.
    #[test]
    fn a_login_in_the_host_field_becomes_the_user() {
        let text = "[Bookmarks_1]\n\
            SubRep=SSH\n\
            ImgNum=41\n\
            Inline=#109#0%alice@192.0.2.10%2222%%0%0%0\n\
            Separate=#109#0%192.0.2.11%2222%alice%0%0%0\n\
            Default=#109#0%alice@192.0.2.12%22%<default>%0%0%0\n\
            Same=#109#0%alice@192.0.2.13%22%alice%0%0%0\n\
            Other=#109#0%alice@192.0.2.14%22%bob%0%0%0\n\
            Stored=#109#0%alice@192.0.2.15%22%[lab]%0%0%0\n\
            Two=#109#0%alice@corp@192.0.2.16%22%%0%0%0\n\
            NoUser=#109#0%@192.0.2.17%22%%0%0%0\n\
            NoHost=#109#0%alice@%22%%0%0%0\n\
            Option=#109#0%-oProxyCommand=calc@192.0.2.18%22%%0%0%0\n\
            OptionHost=#109#0%alice@-oProxyCommand=calc%22%%0%0%0\n";
        let imp = parse(text);
        let got: Vec<_> = (imp.entries.iter())
            .map(|e| (e.name.as_str(), e.host.as_str(), e.user.as_deref(), e.port))
            .collect();
        assert_eq!(
            got,
            [
                ("Inline", "192.0.2.10", Some("alice"), Some(2222)),
                ("Separate", "192.0.2.11", Some("alice"), Some(2222)),
                ("Default", "192.0.2.12", Some("alice"), Some(22)),
                ("Same", "192.0.2.13", Some("alice"), Some(22)),
            ]
        );
        assert!(imp.entries.iter().all(|e| e.folder == ["SSH"]));
        assert!(reason_for(&imp, "Other").contains("another user"));
        assert!(reason_for(&imp, "Stored").contains("another user"));
        assert!(reason_for(&imp, "Two").contains("more than one"));
        assert!(reason_for(&imp, "NoUser").contains("no user name"));
        assert!(reason_for(&imp, "NoHost").contains("empty"));
        assert!(imp.skipped.iter().all(Skipped::is_for_itself));
        assert!(reason_for(&imp, "Option").contains("'-'"));
        assert!(reason_for(&imp, "OptionHost").contains("'-'"));
    }

    #[test]
    fn hostile_values_are_rejected() {
        let text = "[Bookmarks]\n\
            esc= #109#0%192.0.2.1\x1b[31m%22%ops\n\
            opt= #109#0%-oProxyCommand=calc%22%ops\n\
            optuser= #109#0%192.0.2.1%22%-oProxyCommand=calc\n\
            at= #109#0%root@evil@192.0.2.1%22%\n\
            spc= #109#0%192.0.2.1 -p 1%22%\n\
            ctluser= #109#0%192.0.2.1%22%op\x07s\n\
            ctl\x01name= #109#0%192.0.2.1%22%ops\n";
        let imp = parse(text);
        assert!(imp.entries.is_empty(), "{:?}", imp.entries);
        assert_eq!(imp.skipped.len(), 7);
        assert!(reason_for(&imp, "opt").contains("'-'"));
        assert!(reason_for(&imp, "optuser").contains("'-'"));
        assert!(reason_for(&imp, "at").contains("'@'"));
        // Names shown in the summary never carry raw control characters.
        assert!(
            imp.skipped
                .iter()
                .all(|s| !s.name.chars().any(char::is_control))
        );
        assert!(imp.skipped.iter().any(|s| s.name == "ctl\u{FFFD}name"));
    }

    #[test]
    fn overlong_lines_are_ignored() {
        let long = format!("huge= #109#0%{}%22%ops", "a".repeat(MAX_LINE_BYTES));
        let text = format!(
            "[Bookmarks]\n{long}\n{}\n[Misc]\n{long}\n",
            ssh_line("ok", "192.0.2.60", "22", "ops")
        );
        let imp = parse(&text);
        assert_eq!(imp.entries.len(), 1);
        assert_eq!(imp.entries[0].name, "ok");
        assert_eq!(
            imp.skipped.len(),
            1,
            "the line outside bookmarks isn't reported"
        );
        assert!(imp.skipped[0].reason.contains("8 KiB"));
        // An overlong name is truncated for display.
        let huge_name = format!("{}= #109#0%192.0.2.1%22%", "n".repeat(MAX_LINE_BYTES));
        let imp = parse(&format!("[Bookmarks]\n{huge_name}\n"));
        assert_eq!(imp.skipped[0].name.chars().count(), MAX_DISPLAY_NAME + 1);
    }

    #[test]
    fn control_chars_in_folder_skip_its_sessions() {
        let text = format!(
            "[Bookmarks_1]\nSubRep=Lab\x1b]0;x\x07\n{}\n",
            ssh_line("r", "192.0.2.1", "22", "")
        );
        let imp = parse(&text);
        assert!(imp.entries.is_empty());
        assert!(reason_for(&imp, "r").contains("SubRep"));
    }

    #[test]
    fn same_name_in_different_folders_gets_different_stable_ids() {
        let text = format!(
            "[Bookmarks_1]\nSubRep=A\n{a}\n[Bookmarks_2]\nSubRep=B\n{a}\n[Bookmarks_3]\nSubRep=A\\B\n{a}\n\
             [Bookmarks_4]\nSubRep=A\n{dup}\n",
            a = ssh_line("sw1", "192.0.2.70", "22", ""),
            dup = ssh_line("sw1", "192.0.2.71", "22", ""),
        );
        let imp = parse(&text);
        assert_eq!(imp.entries.len(), 3);
        let ids: HashSet<&str> = imp.entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids.len(), 3);
        // A second `sw1` in folder A (written by hand or by a broken tool) is not imported twice.
        assert_eq!(imp.skipped.len(), 1);
        assert_eq!(imp.entries[0].host, "192.0.2.70");
        // Re-importing yields the same ids.
        let again = parse(&text);
        let ids2: Vec<&str> = again.entries.iter().map(|e| e.id.as_str()).collect();
        let ids1: Vec<&str> = imp.entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids1, ids2);
        assert_eq!(stable_id(&["A".into()], "sw1"), imp.entries[0].id);
        assert_ne!(
            stable_id(&["A".into(), "B".into()], "x"),
            stable_id(&["A\\B".into()], "x")
        );
        assert_ne!(
            stable_id(&["A".into()], "Bx"),
            stable_id(&["AB".into()], "x")
        );
    }

    #[test]
    fn section_headers_are_matched_exactly() {
        assert!(is_bookmarks_header("Bookmarks"));
        assert!(is_bookmarks_header("bookmarks_12"));
        assert!(!is_bookmarks_header("Bookmarks_"));
        assert!(!is_bookmarks_header("Bookmarks_1a"));
        assert!(!is_bookmarks_header("BookmarksX"));
        assert!(!is_bookmarks_header("Bookm"));
        assert!(!is_bookmarks_header("Bookmarké"));
        let text = format!("[BookmarksX]\n{}\n", ssh_line("a", "192.0.2.1", "22", ""));
        assert!(parse(&text).entries.is_empty());
    }

    #[test]
    fn decodes_windows_1252_and_utf8() {
        assert_eq!(decode_bytes(b"caf\xe9 \x80 \x99"), "café € ™");
        assert_eq!(decode_bytes("café".as_bytes()), "café");
        assert_eq!(decode_bytes(b"\xEF\xBB\xBF[Bookmarks]"), "[Bookmarks]");
        assert_eq!(decode_bytes(b"\x81"), "\u{81}");
        let mut bytes = b"[Bookmarks]\r\nSubRep=R\xe9seau\r\n".to_vec();
        bytes.extend_from_slice(ssh_line("cafe", "192.0.2.80", "22", "").as_bytes());
        // Not valid UTF-8 (the folder byte is CP1252), so the whole file decodes as CP1252.
        let imp = parse(&decode_bytes(&bytes));
        assert_eq!(imp.entries[0].folder, vec!["Réseau"]);
        assert_eq!(imp.entries[0].name, "cafe");
        // A BOM left in already-decoded text is ignored too.
        let imp = parse(&format!(
            "\u{feff}[Bookmarks]\n{}\n",
            ssh_line("b", "192.0.2.81", "22", "")
        ));
        assert_eq!(imp.entries.len(), 1);
    }

    #[test]
    fn session_cap_is_enforced() {
        let mut text = String::from("[Bookmarks]\n");
        for i in 0..=MAX_SESSIONS {
            text.push_str(&format!("s{i}= #109#0%192.0.2.1%22%\n"));
        }
        let imp = parse(&text);
        assert_eq!(imp.entries.len(), MAX_SESSIONS);
        assert_eq!(imp.skipped.len(), 1);
        assert_eq!(imp.skipped[0].kind, "limit");
    }

    #[test]
    fn arbitrary_input_never_panics() {
        // Deterministic pseudo-random token soup (xorshift), REG-025.
        const TOKENS: [&str; 18] = [
            "[Bookmarks]",
            "[Bookmarks_1]",
            "SubRep=",
            "\\",
            "=",
            "#",
            "%",
            "\r\n",
            "\n",
            "109",
            "0",
            "-",
            " ",
            "__PIPE__",
            "__DIE",
            "é",
            "\u{1b}",
            "192.0.2.1",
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
            let imp = parse(&s);
            for e in &imp.entries {
                assert!(check_host(&e.host).is_ok());
                assert!(e.user.as_deref().is_none_or(|u| check_user(u).is_ok()));
            }
            let bytes: Vec<u8> = s.bytes().map(|b| b ^ (x as u8 & 0x80)).collect();
            let _ = parse(&decode_bytes(&bytes));
        }
    }
}
