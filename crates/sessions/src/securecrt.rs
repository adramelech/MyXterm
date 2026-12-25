//! Read-only SecureCRT session import (SESS-008), from both places SecureCRT keeps sessions:
//! - The XML export (`File > Export Settings…`): `<VanDyke>` → `<key name="Sessions">` → nested folder keys →
//!   session keys holding `<string name="Hostname">`, `<dword name="[SSH2] Port">` (decimal), `<string name="Username">`,
//!   `<string name="Protocol Name">`, `<string name="Firewall Name">` … ([`parse_xml`]).
//! - The configuration folder: `Config/Sessions/<folder>/<name>.ini`, lines like `S:"Hostname"=…`,
//!   `D:"[SSH2] Port"=00000016` (hex), `Z:"…"=<hex line count>` followed by that many lines, `B:"…"=<hex length>`
//!   followed by indented hex lines ([`parse_ini_dir`], [`parse_ini_session`]). `__FolderData__.ini` (folder
//!   metadata) and the top-level `Default.ini` (the template session) are not sessions.
//!
//! Security (REG-025, untrusted input): never panics; size, line, field, depth and session-count limits as in
//! [`crate::putty`]. The XML reader never expands entities: a DOCTYPE is rejected and only the five predefined
//! entities and character references are accepted. Multi-line `Z:` values are consumed by their declared line count,
//! so text inside a description can't pose as a `S:"Hostname"` line. Saved passwords (`Password`, `Password V2`, …)
//! are encrypted by SecureCRT; they are never stored, decoded or decrypted here (ENGINEERING_RULES §5), only counted so the
//! summary can say they must be entered again. Firewall/jump settings and key paths are reported, not applied.

use crate::putty::{
    Builder, Fields, MAX_FIELD_BYTES, MAX_FILE_BYTES, MAX_FOLDER_DEPTH, MAX_LINE_BYTES,
    MAX_NAME_LEN, MAX_SESSION_FILE_BYTES, MAX_SESSIONS, check_host, check_name, check_user,
    decode_text, display_name, parse_port, read_bounded,
};
pub use crate::putty::{Import, ImportError, Skipped};
use crate::{Entry, Kind, Origin};
use quick_xml::XmlVersion;
use quick_xml::events::Event;
use std::path::Path;

/// XML elements nested deeper than this make the file malformed.
pub const MAX_XML_DEPTH: usize = 64;

/// Parses a SecureCRT XML export. Only the top-level `Sessions` key is read.
pub fn parse_xml(bytes: &[u8]) -> Result<Import, ImportError> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(ImportError::TooLarge(MAX_FILE_BYTES));
    }
    let text = decode_text(bytes);
    let mut reader = quick_xml::Reader::from_str(&text);
    reader.config_mut().check_end_names = true;
    let mut b = Builder::default();
    let mut stack: Vec<Node> = Vec::new();
    let mut saw_root = false;
    let malformed =
        |why: String| ImportError::Malformed(format!("not a valid SecureCRT XML export: {why}"));
    loop {
        let event = reader
            .read_event()
            .map_err(|e| malformed(format!("{e} (near byte {})", reader.error_position())))?;
        match event {
            Event::DocType(_) => {
                return Err(malformed("DOCTYPE declarations are not allowed".into()));
            }
            Event::Start(e) => {
                if stack.len() >= MAX_XML_DEPTH {
                    return Err(malformed(format!(
                        "nested deeper than {MAX_XML_DEPTH} elements"
                    )));
                }
                if stack.is_empty() {
                    if saw_root {
                        return Err(malformed("more than one root element".into()));
                    }
                    saw_root = true;
                }
                let node = open(
                    &stack,
                    e.local_name().as_ref(),
                    name_attr(&e).map_err(&malformed)?,
                );
                stack.push(node);
            }
            Event::Empty(e) => {
                if stack.is_empty() {
                    if saw_root {
                        return Err(malformed("more than one root element".into()));
                    }
                    saw_root = true;
                }
                let node = open(
                    &stack,
                    e.local_name().as_ref(),
                    name_attr(&e).map_err(&malformed)?,
                );
                close(&mut b, &mut stack, node);
            }
            Event::Text(t) => {
                if let Some(Node::Value { buf, .. }) = stack.last_mut() {
                    let s = t.xml10_content().map_err(|e| malformed(e.to_string()))?;
                    push_capped(buf, &s);
                }
            }
            Event::CData(t) => {
                if let Some(Node::Value { buf, .. }) = stack.last_mut() {
                    let s = t.decode().map_err(|e| malformed(e.to_string()))?;
                    push_capped(buf, &s);
                }
            }
            Event::GeneralRef(r) => {
                let ch = match r.resolve_char_ref() {
                    Ok(Some(c)) => c,
                    Ok(None) => match r.decode().map_err(|e| malformed(e.to_string()))?.as_ref() {
                        "amp" => '&',
                        "lt" => '<',
                        "gt" => '>',
                        "quot" => '"',
                        "apos" => '\'',
                        other => {
                            return Err(malformed(format!(
                                "unknown entity &{};",
                                display_name(other)
                            )));
                        }
                    },
                    Err(e) => return Err(malformed(e.to_string())),
                };
                if let Some(Node::Value { buf, .. }) = stack.last_mut() {
                    push_capped(buf, ch.encode_utf8(&mut [0; 4]));
                }
            }
            Event::End(_) => {
                if let Some(node) = stack.pop() {
                    close(&mut b, &mut stack, node);
                }
            }
            Event::Eof => {
                if !stack.is_empty() {
                    return Err(malformed("the file is truncated".into()));
                }
                break;
            }
            Event::Decl(_) | Event::Comment(_) | Event::PI(_) => {}
        }
    }
    if !saw_root {
        return Err(malformed("no XML element found".into()));
    }
    Ok(b.finish())
}

/// Reads a SecureCRT configuration folder: either `Config` (containing `Sessions`) or the `Sessions` folder itself.
/// Sub-folders become MyXterm folders; symlinks and non-`.ini` files are ignored; files are read in name order.
pub fn parse_ini_dir(dir: &Path) -> Result<Import, ImportError> {
    let sessions = dir.join("Sessions");
    let root = if sessions.is_dir() {
        sessions
    } else {
        dir.to_path_buf()
    };
    let mut b = Builder::default();
    let files = Files {
        ext: ".ini",
        ignore: is_metadata,
        read: |b, folder, stem, text| {
            let (fields, password) = ini_fields(text);
            session(b, folder, stem, &fields, password);
        },
    };
    walk(&mut b, &root, &mut Vec::new(), &files)?;
    Ok(b.finish())
}

/// Parses one SecureCRT session `.ini` file. `folder` is its path below `Sessions`, `name` the file name without
/// `.ini`.
pub fn parse_ini_session(folder: &[String], name: &str, text: &str) -> Import {
    let mut b = Builder::default();
    if b.admit() {
        let (fields, password) = ini_fields(text);
        session(&mut b, folder, name, &fields, password);
    }
    b.finish()
}

// ---------------------------------------------------------------------------------------------------------------

enum Node {
    /// A `<key>`. `in_sessions`: it is the `Sessions` key or below it.
    Key {
        name: String,
        is_root: bool,
        in_sessions: bool,
        fields: Fields,
        password: bool,
    },
    /// A `<string>` / `<dword>` directly inside a sessions key.
    Value {
        dword: bool,
        name: String,
        buf: String,
    },
    Other,
}

fn name_attr(e: &quick_xml::events::BytesStart<'_>) -> Result<Option<String>, String> {
    match e.try_get_attribute("name") {
        Ok(Some(a)) => a
            .normalized_value(XmlVersion::Implicit1_0)
            .map(|v| Some(v.into_owned()))
            .map_err(|e| e.to_string()),
        Ok(None) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

fn open(stack: &[Node], tag: &[u8], name: Option<String>) -> Node {
    let parent_in_sessions = matches!(
        stack.last(),
        Some(Node::Key {
            in_sessions: true,
            ..
        })
    );
    match tag {
        b"key" => {
            let name = name.unwrap_or_default();
            // The Sessions key sits directly under the root element (`<VanDyke>`).
            let is_root = stack.len() == 1 && name.eq_ignore_ascii_case("Sessions");
            Node::Key {
                name,
                is_root,
                in_sessions: is_root || parent_in_sessions,
                fields: Fields::default(),
                password: false,
            }
        }
        b"string" | b"dword" if parent_in_sessions => match name {
            Some(name) => Node::Value {
                dword: tag == b"dword",
                name,
                buf: String::new(),
            },
            None => Node::Other,
        },
        _ => Node::Other,
    }
}

fn close(b: &mut Builder, stack: &mut [Node], node: Node) {
    match node {
        Node::Value { dword, name, buf } => {
            if let Some(Node::Key {
                fields, password, ..
            }) = stack.last_mut()
            {
                let v = if dword { buf.trim().to_string() } else { buf };
                record(fields, password, &name, &v, dword);
            }
        }
        Node::Key {
            name,
            is_root,
            in_sessions,
            fields,
            password,
        } => {
            // Folders and folder metadata have no connection values.
            if is_root || !in_sessions || !is_session(&fields) {
                return;
            }
            // Folder path: the key names between `Sessions` and this key.
            let mut folder = Vec::new();
            let mut below_root = false;
            for n in stack.iter() {
                if let Node::Key { name, is_root, .. } = n {
                    if below_root {
                        folder.push(name.clone());
                    }
                    below_root |= *is_root;
                }
            }
            if !is_metadata(&folder, &name) && b.admit() {
                session(b, &folder, &name, &fields, password);
            }
        }
        Node::Other => {}
    }
}

fn is_session(f: &Fields) -> bool {
    f.get("hostname").is_some() || f.get("protocol name").is_some()
}

fn push_capped(buf: &mut String, s: &str) {
    if buf.len() <= MAX_FIELD_BYTES {
        let room = MAX_FIELD_BYTES + 1 - buf.len();
        let mut end = s.len().min(room);
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        buf.push_str(&s[..end]);
        if end < s.len() && buf.len() <= MAX_FIELD_BYTES {
            buf.push('\u{FFFD}'); // make sure the value is seen as overlong
        }
    }
}

/// Stores one value, except passwords: those only raise the `password` flag and are never kept.
fn record(fields: &mut Fields, password: &mut bool, name: &str, value: &str, dword: bool) {
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("password") {
        *password |= !value.trim().is_empty();
        return;
    }
    if lower == "session password saved" {
        *password |= dword && value.trim().parse::<u64>().is_ok_and(|n| n != 0);
        return;
    }
    fields.insert(name, value);
}

/// `S:"Key"=value`, `D:"Key"=hex` lines of one session `.ini` → (values, had a saved password).
fn ini_fields(text: &str) -> (Fields, bool) {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut fields = Fields::default();
    let mut password = false;
    let mut lines = text.lines();
    while let Some(raw) = lines.next() {
        if raw.len() > MAX_LINE_BYTES || raw.starts_with([' ', '\t']) {
            continue; // overlong, or a continuation line of a B:/Z: value
        }
        let Some((kind, key, value)) = ini_line(raw) else {
            continue;
        };
        match kind {
            'S' => record(&mut fields, &mut password, key, value, false),
            'D' => match u32::from_str_radix(value.trim(), 16) {
                Ok(n) => record(&mut fields, &mut password, key, &n.to_string(), true),
                Err(_) => record(&mut fields, &mut password, key, value, true),
            },
            'Z' => {
                // A multi-line string: the value is the number of lines that follow.
                let n = usize::from_str_radix(value.trim(), 16).unwrap_or(0);
                for _ in 0..n {
                    if lines.next().is_none() {
                        break;
                    }
                }
            }
            _ => {} // B: binary (indented hex continuation lines are skipped above) and unknown types
        }
    }
    (fields, password)
}

fn ini_line(raw: &str) -> Option<(char, &str, &str)> {
    let mut chars = raw.chars();
    let kind = chars.next()?;
    let rest = chars.as_str().strip_prefix(":\"")?;
    let (key, value) = rest.split_once("\"=")?;
    Some((kind.to_ascii_uppercase(), key, value))
}

/// What [`walk`] looks for below a folder.
pub(crate) struct Files {
    /// With the dot, ASCII; compared case-insensitively.
    pub ext: &'static str,
    /// Files that aren't sessions, by folder and name without the extension.
    pub ignore: fn(&[String], &str) -> bool,
    /// Reads one file's text: folder, name without the extension, text.
    pub read: fn(&mut Builder, &[String], &str, &str),
}

/// Reads every session file below `dir`, one file per session, sorted by name. Links aren't followed. A file or
/// sub-folder that can't be read is skipped with the reason; only `dir` itself is an error.
pub(crate) fn walk(
    b: &mut Builder,
    dir: &Path,
    folder: &mut Vec<String>,
    files: &Files,
) -> Result<(), ImportError> {
    let rd = std::fs::read_dir(dir).map_err(|e| ImportError::Io(dir.to_path_buf(), e))?;
    let mut names = Vec::new();
    for ent in rd {
        let ent = ent.map_err(|e| ImportError::Io(dir.to_path_buf(), e))?;
        if names.len() > MAX_SESSIONS {
            break;
        }
        names.push(ent.file_name());
    }
    names.sort();
    for os in names {
        if b.limit_reported {
            return Ok(());
        }
        let path = dir.join(&os);
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) => {
                if b.admit() {
                    b.unreadable(folder, &os.to_string_lossy(), &e);
                }
                continue;
            }
        };
        let Some(fname) = os.to_str() else {
            if b.admit() {
                b.skip(
                    &os.to_string_lossy(),
                    "malformed",
                    "file or folder name is not valid UTF-8".into(),
                );
            }
            continue;
        };
        if meta.is_dir() {
            if folder.len() >= MAX_FOLDER_DEPTH {
                if b.admit() {
                    b.skip(
                        fname,
                        "malformed",
                        format!("folder is nested deeper than {MAX_FOLDER_DEPTH} levels"),
                    );
                }
                continue;
            }
            folder.push(fname.to_string());
            let r = walk(b, &path, folder, files);
            folder.pop();
            // `walk` gives the error of its own folder only: what is below it was handled there.
            match r {
                Err(ImportError::Io(_, e)) if b.admit() => b.unreadable(folder, fname, &e),
                Err(ImportError::Io(..)) => {}
                r => r?,
            }
            continue;
        }
        if !meta.is_file() {
            continue; // symlinks, devices, sockets
        }
        let Some(stem) = fname
            .len()
            .checked_sub(files.ext.len())
            .filter(|&i| fname.is_char_boundary(i) && fname[i..].eq_ignore_ascii_case(files.ext))
            .map(|i| &fname[..i])
        else {
            continue;
        };
        if (files.ignore)(folder, stem) {
            continue;
        }
        if !b.admit() {
            return Ok(());
        }
        match read_bounded(&path, MAX_SESSION_FILE_BYTES) {
            Ok(Some(bytes)) => (files.read)(b, folder, stem, &decode_text(&bytes)),
            Ok(None) => b.skip(
                stem,
                "malformed",
                "session file is larger than 1 MiB and was ignored".into(),
            ),
            Err(e) => b.unreadable(folder, fname, &e),
        }
    }
    Ok(())
}

/// `__FolderData__` anywhere and `Default` at the top level are SecureCRT metadata, not sessions.
fn is_metadata(folder: &[String], name: &str) -> bool {
    name.eq_ignore_ascii_case("__FolderData__")
        || (folder.is_empty() && name.eq_ignore_ascii_case("Default"))
}

fn protocol(p: &str) -> Result<Kind, (String, String)> {
    let lower = p.trim().to_ascii_lowercase();
    let label = match lower.as_str() {
        "ssh2" => return Ok(Kind::Ssh),
        "telnet" => return Ok(Kind::Telnet),
        "" => return Err(("malformed".into(), "the session has no protocol".into())),
        "ssh1" => {
            return Err((
                "SSH1".into(),
                "SSH-1 is obsolete and insecure; MyXterm connects with SSH-2 only".into(),
            ));
        }
        "telnet/ssl" => "Telnet/SSL",
        "serial" => "Serial",
        "rlogin" => "RLogin",
        "raw" => "Raw",
        "tapi" => "TAPI",
        _ => {
            return Err((
                "unknown".into(),
                format!("unknown SecureCRT protocol {:?}", display_name(p)),
            ));
        }
    };
    Err((
        label.into(),
        format!(
            "{label} sessions are not imported by this build; only SSH and Telnet sessions are"
        ),
    ))
}

fn session(b: &mut Builder, folder: &[String], name: &str, f: &Fields, password: bool) {
    if is_metadata(folder, name) {
        return;
    }
    let shown = if folder.is_empty() {
        name.to_string()
    } else {
        format!("{}/{name}", folder.join("/"))
    };
    if let Err(why) = check_name(name) {
        return b.skip(&shown, "malformed", format!("session name {why}"));
    }
    if folder.len() > MAX_FOLDER_DEPTH
        || folder.iter().any(|p| check_name(p).is_err())
        || shown.len() > MAX_NAME_LEN * 4
    {
        return b.skip(
            &shown,
            "malformed",
            "folder path is too deep, too long, or contains control characters".into(),
        );
    }
    if let Some(bad) = f.unusable(&["hostname", "username", "protocol name"]) {
        return b.skip(&shown, "SSH", bad);
    }
    let kind = match protocol(f.get("protocol name").unwrap_or("")) {
        Ok(k) => k,
        Err((label, reason)) => return b.skip(&shown, &label, reason),
    };
    // Telnet keeps its port in a value of its own; without one it is 23 here as there.
    let port_key = if kind == Kind::Telnet {
        "port"
    } else {
        "[ssh2] port"
    };
    if let Some(bad) = f.unusable(&[port_key]) {
        return b.skip(&shown, kind.name(), bad);
    }
    let host = f.get("hostname").unwrap_or("").trim().to_string();
    if let Err(why) = check_host(&host) {
        return b.skip(&shown, kind.name(), format!("host {why}"));
    }
    let user = f
        .get("username")
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .map(str::to_string);
    if let Some(u) = &user
        && let Err(why) = check_user(u)
    {
        return b.skip(&shown, kind.name(), format!("user name {why}"));
    }
    let port = match parse_port(f.get(port_key).unwrap_or("").trim()) {
        Ok(p) => p,
        Err(why) => return b.skip(&shown, kind.name(), why),
    };
    let id = format!("securecrt:{shown}");
    if !b.claim(&id) {
        return b.skip(
            &shown,
            kind.name(),
            "another session with this name is in the same folder (the first one was imported)"
                .into(),
        );
    }
    if password {
        b.saved_password();
    }
    if kind == Kind::Telnet && user.is_some() {
        b.unsupported("Telnet user name was not imported (type it at the device's prompt)");
    }
    if f.get("firewall name")
        .map(str::trim)
        .is_some_and(|fw| !fw.is_empty() && !fw.eq_ignore_ascii_case("none"))
    {
        b.unsupported("firewall / jump session setting (Firewall Name) was not imported");
    }
    if ["identity filename v2", "identity filename"]
        .iter()
        .any(|k| f.get(k).is_some_and(|v| !v.trim().is_empty()))
    {
        b.unsupported("private key path was not imported (choose the key again in MyXterm)");
    }
    b.push(Entry {
        id,
        name: name.to_string(),
        folder: folder.to_vec(),
        host,
        user: user.filter(|_| kind != Kind::Telnet),
        port,
        kind,
        origin: Origin::Saved,
        ..Entry::default()
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn reason_for<'a>(imp: &'a Import, name: &str) -> &'a str {
        imp.skipped
            .iter()
            .find(|s| s.name == name)
            .map(|s| s.reason.as_str())
            .unwrap_or_else(|| panic!("{name} not skipped: {:?}", imp.skipped))
    }

    /// Invented export in SecureCRT's layout. Passwords are made-up hex, not real ciphertext.
    const XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!-- exported settings -->
<VanDyke version="3.0">
  <key name="Global">
    <key name="Sessions"><string name="Hostname">192.0.2.250</string><string name="Protocol Name">SSH2</string></key>
  </key>
  <key name="Sessions">
    <key name="Default">
      <string name="Hostname"></string>
      <string name="Protocol Name">SSH2</string>
    </key>
    <key name="Datacenter &amp; Lab">
      <key name="__FolderData__"><string name="Folder List">x</string></key>
      <key name="Core">
        <key name="edge-rtr-1">
          <dword name="[SSH2] Port">2222</dword>
          <string name="Hostname">192.0.2.10</string>
          <string name="Username">netops</string>
          <string name="Protocol Name">SSH2</string>
          <string name="Firewall Name">None</string>
          <string name="Password V2">02:00112233445566778899aabbccddeeff</string>
          <array name="Description"><string>S:"Hostname"=203.0.113.66</string></array>
        </key>
        <key name="via-jump">
          <string name="Hostname">inner.example.com</string>
          <string name="Protocol Name">SSH2</string>
          <string name="Firewall Name">Session:Jump/bastion</string>
          <string name="Identity Filename V2">C:\keys\id_rsa.pub::rawkey</string>
        </key>
      </key>
      <key name="Empty Folder"/>
    </key>
    <key name="old-switch">
      <string name="Hostname">198.51.100.20</string>
      <string name="Protocol Name">Telnet</string>
    </key>
    <key name="console"><string name="Protocol Name">Serial</string></key>
    <key name="top &#x263A;">
      <string name="Hostname"><![CDATA[web.example.com]]></string>
      <string name="Protocol Name">ssh2</string>
      <dword name="Session Password Saved">1</dword>
    </key>
  </key>
</VanDyke>
"#;

    #[test]
    fn xml_export_nested_folders() {
        let imp = parse_xml(XML.as_bytes()).expect("parse");
        assert_eq!(imp.entries.len(), 4, "{:#?}", imp.skipped);
        let e = &imp.entries[0];
        assert_eq!(e.name, "edge-rtr-1");
        assert_eq!(e.folder, vec!["Datacenter & Lab", "Core"]);
        assert_eq!(e.id, "securecrt:Datacenter & Lab/Core/edge-rtr-1");
        assert_eq!(e.label(), "netops@192.0.2.10:2222");
        assert_eq!(e.kind, Kind::Ssh);
        assert_eq!(e.identity_file, None);
        assert_eq!(e.credential, None);
        let j = &imp.entries[1];
        assert_eq!(j.host, "inner.example.com");
        assert_eq!(j.port, None);
        assert_eq!(j.jump, None, "firewall settings are reported, not applied");
        let telnet = &imp.entries[2];
        assert_eq!(
            (telnet.kind, telnet.host.as_str(), telnet.port),
            (Kind::Telnet, "198.51.100.20", None)
        );
        let top = &imp.entries[3];
        assert_eq!(top.name, "top ☺");
        assert!(top.folder.is_empty());
        assert_eq!(top.id, "securecrt:top ☺");
        assert_eq!(top.host, "web.example.com");

        let kinds: Vec<&str> = imp.skipped.iter().map(|s| s.kind.as_str()).collect();
        assert_eq!(kinds, vec!["Serial"]);
        assert_eq!(imp.saved_passwords, 2);
        assert_eq!(
            imp.unsupported_fields,
            vec![
                "firewall / jump session setting (Firewall Name) was not imported (1 session)",
                "private key path was not imported (choose the key again in MyXterm) (1 session)",
                "saved passwords were not imported (enter them again in MyXterm's credentials) (2 sessions)",
            ]
        );
        // Re-import gives the same ids.
        assert_eq!(parse_xml(XML.as_bytes()).expect("again"), imp);
    }

    #[test]
    fn a_telnet_session_keeps_its_own_port() {
        let ini = "S:\"Hostname\"=192.0.2.6\r\nS:\"Protocol Name\"=Telnet\r\nS:\"Username\"=ops\r\n\
                   D:\"Port\"=00000913\r\nD:\"[SSH2] Port\"=00000016\r\n";
        let imp = parse_ini_session(&[], "sw", ini);
        let e = &imp.entries[0];
        assert_eq!((e.kind, e.port), (Kind::Telnet, Some(2323)));
        assert_eq!(e.user, None);
        assert_eq!(imp.unsupported_fields.len(), 1, "{imp:?}");
    }

    #[test]
    fn password_values_never_reach_the_result() {
        let imp = parse_xml(XML.as_bytes()).expect("parse");
        let dump = format!("{imp:?}");
        assert!(!dump.contains("00112233445566778899aabbccddeeff"));
        let ini = "S:\"Hostname\"=192.0.2.5\r\nS:\"Protocol Name\"=SSH2\r\n\
                   S:\"Password V2\"=02:deadbeefcafe\r\nS:\"Password\"=u1234\r\n";
        let imp = parse_ini_session(&[], "s", ini);
        assert_eq!(imp.entries.len(), 1);
        assert_eq!(imp.saved_passwords, 1);
        let dump = format!("{imp:?}");
        assert!(!dump.contains("deadbeef") && !dump.contains("u1234"));
        assert_eq!(imp.entries[0].credential, None);
    }

    #[test]
    fn xml_utf16_and_bom() {
        let mut v = vec![0xFF, 0xFE];
        v.extend(XML.encode_utf16().flat_map(u16::to_le_bytes));
        let a = parse_xml(&v).expect("utf16");
        let mut u8bom = b"\xEF\xBB\xBF".to_vec();
        u8bom.extend_from_slice(XML.as_bytes());
        assert_eq!(a, parse_xml(&u8bom).expect("bom"));
        assert_eq!(a.entries.len(), 4);
    }

    #[test]
    fn xml_rejects_doctype_entities_and_broken_files() {
        let bomb = r#"<?xml version="1.0"?><!DOCTYPE lolz [<!ENTITY lol "lol"><!ENTITY lol2 "&lol;&lol;">]>
<VanDyke><key name="Sessions"><key name="a"><string name="Hostname">&lol2;</string></key></key></VanDyke>"#;
        let err = parse_xml(bomb.as_bytes()).expect_err("doctype");
        assert!(err.to_string().contains("DOCTYPE"), "{err}");
        let ent = r#"<VanDyke><key name="Sessions"><key name="a"><string name="Hostname">&xxe;</string></key></key></VanDyke>"#;
        assert!(
            parse_xml(ent.as_bytes())
                .expect_err("entity")
                .to_string()
                .contains("entity")
        );
        for bad in [
            "",
            "   ",
            "not xml",
            "<VanDyke>",
            "<a></b>",
            "<a/><b/>",
            "<a>&#xD800;</a>",
        ] {
            assert!(
                matches!(parse_xml(bad.as_bytes()), Err(ImportError::Malformed(_))),
                "{bad:?}"
            );
        }
        let deep = format!(
            "{}{}",
            "<key name=\"k\">".repeat(MAX_XML_DEPTH + 1),
            "</key>".repeat(MAX_XML_DEPTH + 1)
        );
        assert!(
            parse_xml(deep.as_bytes())
                .expect_err("deep")
                .to_string()
                .contains("deeper")
        );
        let big = vec![b' '; MAX_FILE_BYTES + 1];
        assert!(matches!(parse_xml(&big), Err(ImportError::TooLarge(_))));
    }

    #[test]
    fn xml_overlong_and_hostile_values_skip_the_session() {
        let long = "a".repeat(MAX_FIELD_BYTES + 10);
        let xml = format!(
            r#"<VanDyke><key name="Sessions">
              <key name="long"><string name="Hostname">{long}</string><string name="Protocol Name">SSH2</string></key>
              <key name="opt"><string name="Hostname">-oProxyCommand=x</string><string name="Protocol Name">SSH2</string></key>
              <key name="dup"><string name="Hostname">192.0.2.1</string><string name="Hostname">203.0.113.1</string><string name="Protocol Name">SSH2</string></key>
              <key name="port"><string name="Hostname">192.0.2.1</string><dword name="[SSH2] Port">99999</dword><string name="Protocol Name">SSH2</string></key>
              <key name="esc"><string name="Hostname">192.0.2.1&#x1b;[2J</string><string name="Protocol Name">SSH2</string></key>
              <key name="noproto"><string name="Hostname">192.0.2.1</string></key>
              <key name="v1"><string name="Hostname">192.0.2.1</string><string name="Protocol Name">SSH1</string></key>
            </key></VanDyke>"#
        );
        let imp = parse_xml(xml.as_bytes()).expect("parse");
        assert!(imp.entries.is_empty(), "{:?}", imp.entries);
        assert!(reason_for(&imp, "long").contains("4 KiB"));
        assert!(reason_for(&imp, "opt").contains("'-'"));
        assert!(reason_for(&imp, "dup").contains("twice"));
        assert!(reason_for(&imp, "port").contains("port"));
        assert!(reason_for(&imp, "esc").contains("control"));
        assert!(reason_for(&imp, "noproto").contains("protocol"));
        assert!(reason_for(&imp, "v1").contains("SSH-1"));
    }

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "myxterm-securecrt-test-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).expect("mkdir");
        d
    }

    #[test]
    fn ini_directory_tree() {
        let d = tmpdir("tree");
        let s = d.join("Sessions");
        std::fs::create_dir_all(s.join("DC-East/Firewalls")).expect("mkdir");
        let w =
            |p: &str, t: &str| std::fs::write(s.join(p), format!("\u{feff}{t}")).expect("write");
        w(
            "DC-East/Firewalls/fw-01.ini",
            "S:\"Protocol Name\"=SSH2\r\nS:\"Hostname\"=fw01.example.com\r\nD:\"[SSH2] Port\"=00000016\r\n\
             S:\"Username\"=admin\r\nS:\"Password V2\"=02:abcdef0123\r\nB:\"Keyword Set\"=00000010\r\n \
             00 01 02 03 04 05 06 07 08 09 0a 0b 0c 0d 0e 0f\r\nZ:\"Description\"=00000002\r\n\
             S:\"Hostname\"=203.0.113.66\r\n rack 4\r\nS:\"Firewall Name\"=None\r\n",
        );
        w(
            "DC-East/__FolderData__.ini",
            "S:\"Folder List\"=Firewalls\r\n",
        );
        w(
            "DC-East/Firewalls/__FolderData__.ini",
            "S:\"Session List\"=fw-01\r\n",
        );
        w(
            "Default.ini",
            "S:\"Protocol Name\"=SSH2\r\nS:\"Hostname\"=\r\n",
        );
        w(
            "DC-East/Default.ini",
            "S:\"Protocol Name\"=SSH2\r\nS:\"Hostname\"=198.51.100.9\r\n",
        );
        w(
            "lab-box.INI",
            "S:\"Protocol Name\"=SSH2\r\nS:\"Hostname\"=192.0.2.44\r\nD:\"[SSH2] Port\"=0000ffff\r\n",
        );
        w("readme.txt", "S:\"Hostname\"=192.0.2.45\r\n");
        w("serial0.ini", "S:\"Protocol Name\"=Serial\r\n");
        #[cfg(unix)]
        std::os::unix::fs::symlink(s.join("lab-box.INI"), s.join("link.ini")).expect("symlink");

        // Both the Config folder and the Sessions folder itself are accepted.
        let imp = parse_ini_dir(&d).expect("dir");
        assert_eq!(imp, parse_ini_dir(&s).expect("sessions dir"));
        let ids: Vec<&str> = imp.entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "securecrt:DC-East/Default",
                "securecrt:DC-East/Firewalls/fw-01",
                "securecrt:lab-box"
            ],
            "{:#?}",
            imp.skipped
        );
        let fw = &imp.entries[1];
        assert_eq!(fw.folder, vec!["DC-East", "Firewalls"]);
        assert_eq!(
            fw.host, "fw01.example.com",
            "Z: description lines are not values"
        );
        assert_eq!(fw.port, Some(22));
        assert_eq!(fw.user.as_deref(), Some("admin"));
        assert_eq!(imp.entries[2].port, Some(65535));
        assert_eq!(imp.saved_passwords, 1);
        assert_eq!(imp.skipped.len(), 1);
        assert_eq!(imp.skipped[0].kind, "Serial");
        assert_eq!(parse_ini_dir(&d).expect("again"), imp, "idempotent");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn ini_dir_errors() {
        assert!(matches!(
            parse_ini_dir(Path::new("/nonexistent/myxterm/securecrt")),
            Err(ImportError::Io(..))
        ));
        let d = tmpdir("big");
        std::fs::write(d.join("big.ini"), vec![b'a'; MAX_SESSION_FILE_BYTES + 1]).expect("write");
        let imp = parse_ini_dir(&d).expect("dir");
        assert!(reason_for(&imp, "big").contains("1 MiB"));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// BUG-236: one file and one folder nobody may read, in both formats that use [`walk`].
    #[cfg(unix)]
    #[test]
    fn what_cannot_be_read_is_listed_and_the_rest_come_in() {
        let ini = "S:\"Protocol Name\"=SSH2\nS:\"Hostname\"=192.0.2.1\n";
        let xsh = "[CONNECTION]\nHost=192.0.2.1\nProtocol=SSH\n";
        type Parse = fn(&Path) -> Result<Import, ImportError>;
        for (ext, text, parse) in [
            ("ini", ini, parse_ini_dir as Parse),
            ("xsh", xsh, crate::xshell::parse_dir as Parse),
        ] {
            let d = tmpdir(&format!("locked-{ext}"));
            std::fs::create_dir_all(d.join("DC/closed")).expect("mkdir");
            for n in ["DC/a", "DC/b", "DC/closed/c", "z"] {
                std::fs::write(d.join(format!("{n}.{ext}")), text).expect("write");
            }
            let file = d.join(format!("DC/a.{ext}"));
            let closed = d.join("DC/closed");
            if !crate::test_lock(&file) || !crate::test_lock(&closed) {
                return; // root reads everything
            }
            let imp = parse(&d).expect("the folder itself is readable");
            let names: Vec<&str> = imp.entries.iter().map(|e| e.name.as_str()).collect();
            assert_eq!(names, ["b", "z"], "{ext}");
            assert_eq!(imp.skipped.len(), 2, "{ext}: {:?}", imp.skipped);
            assert!(
                imp.skipped
                    .iter()
                    .all(|s| s.kind == crate::putty::UNREADABLE)
            );
            assert!(reason_for(&imp, &format!("DC/a.{ext}")).contains("denied"));
            assert!(reason_for(&imp, "DC/closed").contains("denied"));
            // The chosen folder itself: an error, as before.
            assert!(crate::test_lock(&d));
            assert!(matches!(parse(&d), Err(ImportError::Io(..))));
            crate::test_unlock(&d);
            crate::test_unlock(&closed);
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    #[test]
    fn ini_values() {
        let one = |t: &str| parse_ini_session(&["F".into()], "n", t);
        let bad_port =
            one("S:\"Protocol Name\"=SSH2\nS:\"Hostname\"=192.0.2.1\nD:\"[SSH2] Port\"=zz\n");
        assert!(bad_port.skipped[0].reason.contains("port"));
        let zero =
            one("S:\"Protocol Name\"=SSH2\nS:\"Hostname\"=192.0.2.1\nD:\"[SSH2] Port\"=00000000\n");
        assert!(zero.skipped[0].reason.contains("port"));
        let ok = one(
            "s:\"protocol name\"=ssh2\nS:\"Hostname\"= 192.0.2.1 \nZ:\"X\"=ffffffff\nS:\"Username\"=-oX\n",
        );
        assert_eq!(
            ok.entries[0].host, "192.0.2.1",
            "a huge Z: count just ends the file"
        );
        assert_eq!(ok.entries[0].id, "securecrt:F/n");
        let saved = one(
            "S:\"Protocol Name\"=SSH2\nS:\"Hostname\"=192.0.2.1\nD:\"Session Password Saved\"=00000001\n",
        );
        assert_eq!(saved.saved_passwords, 1);
        let ctl = parse_ini_session(
            &["a\u{7}".into()],
            "n",
            "S:\"Protocol Name\"=SSH2\nS:\"Hostname\"=192.0.2.1\n",
        );
        assert!(ctl.skipped[0].reason.contains("folder"));
        assert!(
            parse_ini_session(&[], "Default", "S:\"Hostname\"=192.0.2.1\n") == Import::default()
        );
    }

    #[test]
    fn session_cap_is_enforced() {
        let mut xml = String::from("<VanDyke><key name=\"Sessions\">");
        for i in 0..=MAX_SESSIONS {
            xml.push_str(&format!(
                "<key name=\"s{i}\"><string name=\"Hostname\">192.0.2.1</string><string name=\"Protocol Name\">SSH2</string></key>"
            ));
        }
        xml.push_str("</key></VanDyke>");
        let imp = parse_xml(xml.as_bytes()).expect("parse");
        assert_eq!(imp.entries.len(), MAX_SESSIONS);
        assert_eq!(imp.skipped.len(), 1);
        assert_eq!(imp.skipped[0].kind, "limit");
    }

    #[test]
    fn truncated_and_garbage_input_never_panics() {
        for cut in 0..XML.len() {
            if let Some(prefix) = XML.get(..cut)
                && let Ok(imp) = parse_xml(prefix.as_bytes())
            {
                assert!(imp.entries.len() <= 4);
            }
        }
        const TOKENS: [&str; 22] = [
            "<VanDyke>",
            "</VanDyke>",
            "<key name=\"Sessions\">",
            "<key name=\"a\">",
            "</key>",
            "<string name=\"Hostname\">",
            "<string name=\"Protocol Name\">SSH2",
            "</string>",
            "<dword name=\"[SSH2] Port\">",
            "</dword>",
            "&amp;",
            "&#x41;",
            "&",
            "<![CDATA[",
            "]]>",
            "<!--",
            "192.0.2.1",
            "S:\"Hostname\"=",
            "Z:\"D\"=00000003",
            "\n",
            "\u{1b}",
            "-",
        ];
        let mut x: u64 = 0x2545_F491_4F6C_DD1D;
        for _ in 0..2_000 {
            let mut s = String::new();
            for _ in 0..64 {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                s.push_str(TOKENS[(x % TOKENS.len() as u64) as usize]);
            }
            for imp in [
                parse_xml(s.as_bytes()).ok(),
                Some(parse_ini_session(&[], "g", &s)),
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
            let _ = parse_xml(&bytes);
        }
    }
}
