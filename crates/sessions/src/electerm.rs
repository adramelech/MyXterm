//! Read-only electerm import from an exported bookmarks file (JSON).
//!
//! Format: electerm's own source (github.com/electerm/electerm: `src/client/common/parse-bookmark-import.js`,
//! `bookmark-export-filter.js`, `bookmark-group-tree.js`, `src/app/common/bookmark-zod-schemas.js`): a list of
//! bookmarks, or `{ bookmarks, bookmarkGroups }` where a group names its bookmarks (`bookmarkIds`) and sub-groups
//! (`bookmarkGroupIds`). A bookmark without `type` and with a host is SSH.
//!
//! Security (REG-025, untrusted input): limits and checks as in [`crate::putty`]; the JSON parser bounds its
//! nesting; groups are followed with a limit. Passwords and key contents are never taken; commands, proxies and
//! tunnels are reported.

use crate::putty::{
    Builder, Found, MAX_FIELD_BYTES, MAX_FILE_BYTES, MAX_FOLDER_DEPTH, checked, decode_text,
    display_name, shown_name,
};
pub use crate::putty::{Import, ImportError, Skipped};
use crate::{Flow, Kind, Origin, Parity, SerialOptions};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    (v.get(key).and_then(Value::as_str)).map_or("", str::trim)
}

fn number(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::String(s)) => s.trim().to_string(),
        _ => String::new(),
    }
}

fn set(v: &Value, key: &str) -> bool {
    match v.get(key) {
        None | Some(Value::Null | Value::Bool(false)) => false,
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(_) => true,
    }
}

fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    (v.get(key).and_then(Value::as_array)).map_or(&[], Vec::as_slice)
}

/// Parses a bookmarks export.
pub fn parse(bytes: &[u8]) -> Result<Import, ImportError> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(ImportError::TooLarge(MAX_FILE_BYTES));
    }
    let bad = |why: &str| ImportError::Malformed(format!("not an electerm bookmarks file: {why}"));
    let root: Value = serde_json::from_str(&decode_text(bytes)).map_err(|e| bad(&e.to_string()))?;
    let (bookmarks, groups) = match &root {
        Value::Array(a) => (a.as_slice(), &[] as &[Value]),
        v => (list(v, "bookmarks"), list(v, "bookmarkGroups")),
    };
    let known = |v: &Value| ["host", "path", "url"].iter().any(|k| v.get(k).is_some());
    if !bookmarks.iter().any(known) {
        return Err(bad("it has no bookmarks"));
    }
    // The group that holds each bookmark, and each group's parent.
    let by_id: HashMap<&str, &Value> = groups.iter().map(|g| (text(g, "id"), g)).collect();
    let mut holder = HashMap::new();
    let mut parent = HashMap::new();
    for g in groups {
        for id in list(g, "bookmarkIds").iter().filter_map(Value::as_str) {
            holder.entry(id).or_insert_with(|| text(g, "id"));
        }
        for id in list(g, "bookmarkGroupIds").iter().filter_map(Value::as_str) {
            parent.entry(id).or_insert_with(|| text(g, "id"));
        }
    }
    let mut b = Builder::default();
    for v in bookmarks {
        if !b.admit() {
            break;
        }
        let mut group = holder.get(text(v, "id")).copied();
        let mut seen = HashSet::new();
        let mut folder = Vec::new();
        // `default` is electerm's own top level.
        while let Some(id) = group.filter(|i| *i != "default") {
            if !seen.insert(id) || folder.len() >= MAX_FOLDER_DEPTH {
                break;
            }
            let title = by_id.get(id).map_or("", |g| text(g, "title"));
            if !title.is_empty() {
                folder.push(title.to_string());
            }
            group = parent.get(id).copied();
        }
        folder.reverse();
        bookmark(&mut b, v, &folder);
    }
    Ok(b.finish())
}

fn bookmark(b: &mut Builder, v: &Value, folder: &[String]) {
    let kind_of = match text(v, "type") {
        "" if set(v, "host") => "ssh",
        "" if set(v, "path") => "serial",
        "" if set(v, "url") => "web",
        "" => "local",
        t => t,
    };
    let name = ["title", "host", "path", "url"]
        .iter()
        .map(|k| text(v, k))
        .find(|s| !s.is_empty())
        .unwrap_or("");
    let shown = shown_name(folder, name);
    let kind = match kind_of {
        "ssh" => Kind::Ssh,
        "telnet" => Kind::Telnet,
        "rdp" => Kind::Rdp,
        "vnc" => Kind::Vnc,
        "serial" => Kind::Serial,
        "web" => Kind::Web,
        other => {
            let why = "MyXterm doesn't import this kind of bookmark";
            return b.skip(&shown, &display_name(other), why.into());
        }
    };
    if ["title", "host", "username", "path", "url", "privateKeyPath"]
        .iter()
        .any(|k| text(v, k).len() > MAX_FIELD_BYTES)
    {
        return b.skip(&shown, "malformed", "a value is longer than 4 KiB".into());
    }
    let id = match text(v, "id") {
        "" => format!("electerm:{shown}"),
        i => format!("electerm:{}", display_name(i)),
    };
    let port = number(v, "port");
    let web = if kind == Kind::Web {
        match crate::web::parse_url(text(v, "url")) {
            Ok(w) => Some(w),
            Err(_) => return b.skip(&shown, "Web", "the web address can't be used".into()),
        }
    } else {
        None
    };
    let e = if kind == Kind::Serial {
        serial(b, v, folder, name, id)
    } else {
        let found = Found {
            id,
            folder,
            name,
            kind,
            host: web.as_ref().map_or(text(v, "host"), |w| w.host.as_str()),
            user: text(v, "username"),
            port: if web.is_some() { "" } else { &port },
        };
        checked(b, found)
    };
    let Some(mut e) = e else {
        return;
    };
    if web.is_some() {
        e.web.url = text(v, "url").to_string();
    }
    let notes = text(v, "description");
    if !notes.is_empty() && !notes.chars().any(|c| c.is_control() && c != '\n') {
        e.notes = Some(notes.to_string());
    }
    if set(v, "password") || set(v, "passphrase") {
        b.saved_password();
    }
    if set(v, "privateKey") || set(v, "certificate") {
        b.unsupported(
            "private keys kept inside the file were not imported (choose a key file in MyXterm)",
        );
    }
    if kind == Kind::Ssh {
        let key = text(v, "privateKeyPath");
        if !key.is_empty() && !key.starts_with('-') && !key.chars().any(char::is_control) {
            e.identity_file = Some(key.to_string());
        }
        e.ssh.x11 = v.get("x11") == Some(&Value::Bool(true));
        e.ssh.agent_forwarding = v.get("agentForward") == Some(&Value::Bool(true));
        let hops = list(v, "connectionHoppings");
        let chain: Option<Vec<String>> = hops
            .iter()
            .map(|h| {
                let port = crate::putty::parse_port(&number(h, "port")).ok()?;
                crate::hops::hop(text(h, "username"), text(h, "host"), port)
            })
            .collect();
        match chain {
            Some(c) if !c.is_empty() && c.len() <= crate::hops::MAX_HOPS => {
                e.jump = Some(c.join(","));
                if hops
                    .iter()
                    .any(|h| set(h, "password") || set(h, "privateKey"))
                {
                    b.unsupported("sign-in of the jump hosts was not imported");
                }
            }
            Some(c) if c.is_empty() => {}
            _ => b.unsupported(
                "proxy or jump host was not imported (set it in MyXterm before you connect)",
            ),
        }
    }
    if set(v, "proxy") {
        b.unsupported("proxy settings were not imported (add a proxy to the session in MyXterm)");
    }
    if set(v, "sshTunnels") {
        b.unsupported("port forwardings were not imported");
    }
    if ["runScripts", "quickCommands", "loginScripts", "setEnv"]
        .iter()
        .any(|k| set(v, k))
    {
        b.unsupported("programs and commands of the connection were not imported");
    }
    b.push(e);
}

fn serial(
    b: &mut Builder,
    v: &Value,
    folder: &[String],
    name: &str,
    id: String,
) -> Option<crate::Entry> {
    let shown = shown_name(folder, name);
    let n = |k: &str, default: u32| match number(v, k).as_str() {
        "" => Some(default),
        s => s.parse::<u32>().ok(),
    };
    let port = text(v, "path");
    let parity = match text(v, "parity") {
        "" | "none" => Some(Parity::None),
        "odd" => Some(Parity::Odd),
        "even" => Some(Parity::Even),
        _ => None,
    };
    let fine = crate::putty::check_name(name).is_ok()
        && folder.iter().all(|f| crate::putty::check_name(f).is_ok())
        && !port.is_empty()
        && !port.starts_with('-')
        && !port.chars().any(char::is_control);
    let line = (|| {
        Some(SerialOptions {
            port: port.to_string(),
            baud: n("baudRate", 9600).filter(|b| *b > 0)?,
            data_bits: n("dataBits", 8).filter(|d| (5..=8).contains(d))? as u8,
            stop_bits: n("stopBits", 1).filter(|s| (1..=2).contains(s))? as u8,
            parity: parity?,
            flow: if v.get("rtscts") == Some(&Value::Bool(true)) {
                Flow::RtsCts
            } else if v.get("xon") == Some(&Value::Bool(true)) {
                Flow::XonXoff
            } else {
                Flow::None
            },
            break_ms: None,
            lines_off: false,
        })
    })();
    let Some(serial) = line.filter(|_| fine) else {
        b.skip(&shown, "Serial", "the serial settings can't be used".into());
        return None;
    };
    if !b.claim(&id) {
        b.skip(&shown, "Serial", "two bookmarks have the same id".into());
        return None;
    }
    Some(crate::Entry {
        id,
        name: name.to_string(),
        folder: folder.to_vec(),
        kind: Kind::Serial,
        serial,
        origin: Origin::Saved,
        ..crate::Entry::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import_tests::never_panics;

    const FILE: &str = r#"{"bookmarks":[
 {"id":"b1","title":"web1","host":"192.0.2.30","port":22,"username":"root","password":"SECRET",
  "privateKey":"SECRETKEY","privateKeyPath":"/k","quickCommands":[{"name":"x","command":"SECRETCMD"}],
  "connectionHoppings":[{"host":"j.example.com","username":"ops","port":2222,"password":"SECRET2"}]},
 {"id":"b2","type":"rdp","title":"win","host":"192.0.2.31","username":"a"},
 {"id":"b3","type":"serial","title":"con","path":"/dev/ttyUSB0","baudRate":115200},
 {"id":"b4","type":"web","title":"ui","url":"https://ui.example.com/x"},
 {"id":"b5","type":"local","title":"sh"}],
 "bookmarkGroups":[{"id":"default","title":"default","bookmarkIds":["b2"],"bookmarkGroupIds":[]},
 {"id":"g1","title":"Prod","bookmarkIds":[],"bookmarkGroupIds":["g2"]},
 {"id":"g2","title":"Web","bookmarkIds":["b1"],"bookmarkGroupIds":["g1"]}]}"#;

    #[test]
    fn bookmarks_groups_and_hops() {
        let imp = parse(FILE.as_bytes()).expect("import");
        assert_eq!(imp.entries.len(), 4, "{imp:?}");
        let e = &imp.entries[0];
        assert_eq!(e.folder, ["Prod", "Web"]);
        assert_eq!(e.jump.as_deref(), Some("ops@j.example.com:2222"));
        assert_eq!(e.identity_file.as_deref(), Some("/k"));
        assert!(imp.entries[1].folder.is_empty());
        assert_eq!(imp.entries[2].serial.baud, 115_200);
        assert_eq!(imp.entries[3].web.url, "https://ui.example.com/x");
        assert_eq!((imp.skipped.len(), imp.saved_passwords), (1, 1));
        assert!(!format!("{imp:?}").contains("SECRET"), "{imp:?}");
        let bare = parse(br#"[{"title":"a","host":"h.example.com"}]"#).expect("a list");
        assert_eq!(bare.entries.len(), 1);
    }

    #[test]
    fn hostile_files() {
        for bad in ["", "{}", "[]", r#"[{"a":1}]"#, &"[".repeat(100_000)] {
            assert!(parse(bad.as_bytes()).is_err());
        }
        never_panics(FILE.as_bytes(), |b| drop(parse(b)));
    }
}
