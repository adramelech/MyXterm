//! Read-only WindTerm session import (SESS-134) from `user.sessions`
//! (`.wind/profiles/default.v10/terminal/user.sessions`).
//!
//! The file is a JSON list of flat objects. Names measured in four files that WindTerm wrote: `session.protocol` (`SSH`,
//! `Shell`, …), `session.target` (`host` or `user@host`), `session.port` (a number, missing for the default),
//! `session.label` (may be empty), `session.group`, `session.uuid`, `session.autoLogin` (encrypted sign-in). `>` as the
//! separator of nested groups and the names of the other protocols come from other importers, not from a measured file.
//! Local shells depend on programs and folders of the old computer and are skipped.
//!
//! Security (REG-025, untrusted input): limits and checks as in [`crate::putty`]; the JSON parser bounds its nesting. The
//! encrypted sign-in is only counted.

use crate::Kind;
use crate::putty::{
    Builder, Found, MAX_FIELD_BYTES, MAX_FILE_BYTES, checked, decode_text, display_name, shown_name,
};
pub use crate::putty::{Import, ImportError, Skipped};
use serde_json::{Map, Value};

/// Parses the text of `user.sessions`.
pub fn parse(bytes: &[u8]) -> Result<Import, ImportError> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(ImportError::TooLarge(MAX_FILE_BYTES));
    }
    let malformed =
        |why: String| ImportError::Malformed(format!("not a WindTerm user.sessions file: {why}"));
    let list: Vec<Value> =
        serde_json::from_str(&decode_text(bytes)).map_err(|e| malformed(e.to_string()))?;
    let known =
        |v: &Value| v.get("session.protocol").is_some() || v.get("session.target").is_some();
    if !list.is_empty() && !list.iter().any(known) {
        return Err(malformed("it has no sessions".into()));
    }
    let mut b = Builder::default();
    for v in &list {
        if !b.admit() {
            break;
        }
        match v {
            Value::Object(o) => session(&mut b, o),
            _ => b.skip("(entry)", "malformed", "not a session".into()),
        }
    }
    Ok(b.finish())
}

/// A string or number as text; empty when missing.
fn text(o: &Map<String, Value>, key: &str) -> String {
    match o.get(key) {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn session(b: &mut Builder, o: &Map<String, Value>) {
    let get = |k: &str| text(o, k);
    let target = get("session.target");
    let label = get("session.label");
    let name = if label.is_empty() { &target } else { &label };
    let groups = get("session.group");
    let folder: Vec<String> = (groups.split('>').map(str::trim))
        .filter(|g| !g.is_empty())
        .map(str::to_string)
        .collect();
    let shown = shown_name(&folder, name);
    if [&target, &label, &groups]
        .iter()
        .any(|s| s.len() > MAX_FIELD_BYTES)
    {
        return b.skip(&shown, "malformed", "a value is longer than 4 KiB".into());
    }
    let protocol = get("session.protocol");
    let kind = match protocol.to_ascii_lowercase().as_str() {
        "ssh" => Kind::Ssh,
        "telnet" => Kind::Telnet,
        "" => return b.skip(&shown, "malformed", "the session has no protocol".into()),
        "shell" => {
            let why =
                "a local shell of the other computer; MyXterm finds this computer's shells itself";
            return b.skip(&shown, "Shell", why.into());
        }
        _ => {
            let why = "only SSH and Telnet sessions are imported from WindTerm";
            return b.skip(&shown, &display_name(&protocol), why.into());
        }
    };
    // Two sessions may share group and name; the uuid tells them apart.
    let uuid = get("session.uuid");
    let id = if uuid.len() == 36 && uuid.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-') {
        format!("windterm:{uuid}")
    } else {
        format!("windterm:{shown}")
    };
    let port = get("session.port");
    let found = Found {
        id,
        folder: &folder,
        name,
        kind,
        host: &target,
        user: "",
        port: &port,
    };
    let Some(e) = checked(b, found) else {
        return;
    };
    if !get("session.autoLogin").is_empty() {
        b.saved_password();
    }
    let has = |what: &str| {
        o.iter().any(|(k, v)| {
            k.to_ascii_lowercase().contains(what)
                && !matches!(v, Value::Null | Value::Bool(false))
                && v.as_str().is_none_or(|s| !matches!(s.trim(), "" | "None"))
        })
    };
    if has("proxy") || has("jump") {
        b.unsupported("proxy or jump host was not imported (set it in MyXterm before you connect)");
    }
    if has("identity") {
        b.unsupported("private key path was not imported (choose the key again in MyXterm)");
    }
    if has("tunnel") || has("forward") {
        b.unsupported("port forwardings were not imported");
    }
    b.push(e);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Keys and value types as WindTerm writes them; the values are invented.
    const FILE: &str = r#"[
    { "process.workingDirectory" : "$(HomeDir)", "session.group" : "Shell sessions", "session.icon" : "session::square-cmd",
      "session.label" : "cmd", "session.protocol" : "Shell", "session.system" : "win",
      "session.target" : "C:/Windows/System32/cmd.exe", "session.uuid" : "11111111-1111-4111-8111-111111111111" },
    { "session.autoLogin" : "SECRETBLOB", "session.group" : "Lab>Core", "session.label" : "sw1", "session.port" : 2222,
      "session.protocol" : "SSH", "session.target" : "ops@192.0.2.7", "session.uuid" : "22222222-2222-4222-8222-222222222222" },
    { "session.label" : "", "session.port" : 22, "session.protocol" : "SSH", "session.target" : "192.0.2.8",
      "session.uuid" : "33333333-3333-4333-8333-333333333333", "ssh.verifyServerFingerprint" : false },
    { "session.label" : "old", "session.protocol" : "Telnet", "session.target" : "192.0.2.9" }
    ]"#;

    #[test]
    fn a_session_file_comes_over() {
        let imp = parse(FILE.as_bytes()).expect("import");
        assert_eq!(imp.entries.len(), 3, "{imp:?}");
        let e = &imp.entries[0];
        assert_eq!(e.id, "windterm:22222222-2222-4222-8222-222222222222");
        assert_eq!(e.folder, ["Lab", "Core"]);
        assert_eq!(
            (e.name.as_str(), e.host.as_str(), e.user.as_deref(), e.port),
            ("sw1", "192.0.2.7", Some("ops"), Some(2222))
        );
        assert_eq!(
            imp.entries[1].name, "192.0.2.8",
            "an empty label shows the host"
        );
        assert_eq!(imp.entries[2].kind, Kind::Telnet);
        assert_eq!(imp.entries[2].id, "windterm:old");
        assert_eq!(imp.saved_passwords, 1);
        assert_eq!(
            imp.unsupported_fields.len(),
            1,
            "only the password: {imp:?}"
        );
        assert!(!format!("{imp:?}").contains("SECRETBLOB"));
        assert_eq!(imp.skipped.len(), 1);
        assert_eq!(imp.skipped[0].kind, "Shell");
    }

    #[test]
    fn hostile_and_odd_files() {
        let one = |o: &str| parse(format!("[{{{o}}}]").as_bytes()).expect("a list");
        let ssh = r#""session.protocol":"SSH","session.label":"a","session.target""#;
        for bad in ["-oProxyCommand=x", "a b", "", "u@-x", "a,b", "a\u{1b}"] {
            let bad = serde_json::to_string(bad).expect("json");
            assert!(one(&format!("{ssh}:{bad}")).entries.is_empty(), "{bad}");
        }
        for port in ["0", "70000", "-1", "2.5"] {
            let imp = one(&format!(r#"{ssh}:"h","session.port":{port}"#));
            assert!(imp.entries.is_empty(), "{port}");
        }
        let more = r#""session.proxy":"None","session.proxyHost":"p.example","ssh.identityFilePath":"/k","ssh.tunnels":["x"]"#;
        let imp = one(&format!(r#"{ssh}:"h",{more}"#));
        assert_eq!(
            (imp.entries.len(), imp.unsupported_fields.len()),
            (1, 3),
            "{imp:?}"
        );
        assert!(parse(b"[]").expect("empty").entries.is_empty());
        for bad in ["", "{}", "[1", r#"[{"a":1}]"#, &"[".repeat(100_000)] {
            assert!(parse(bad.as_bytes()).is_err());
        }
        for cut in 0..FILE.len() {
            if let Some(part) = FILE.get(..cut) {
                assert!(parse(part.as_bytes()).is_err());
            }
        }
    }
}
