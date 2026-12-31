//! Read-only import from Devolutions Remote Desktop Manager: the JSON file of File > Export.
//!
//! Format: Devolutions' own page "JSON import strategies and file format" (docs.devolutions.net/rdm, read 2026-12-31): `{
//! "Connections": [ { "ConnectionType", "Name", "Group", "Url" or "Host", "Description", "ID", "Credentials": { "UserName",
//! "Domain", "Password" }, "CredentialConnectionID" } ] }`, `Group` with `\` between the levels as in its PowerShell module.
//! The page names two types only, `RDPConfigured` and `Credential`, and says that there is no list of the others. Where the
//! others keep port and key isn't known, so they are reported by their type and never guessed.
//!
//! Security (REG-025, untrusted input): limits and checks as in [`crate::putty`]; the JSON parser bounds its nesting.
//! Passwords are only counted.

use crate::Kind;
use crate::putty::{Builder, Found, MAX_FIELD_BYTES, MAX_FILE_BYTES, checked, decode_text};
pub use crate::putty::{Import, ImportError, Skipped};
use crate::putty::{display_name, shown_name};
use serde_json::Value;

/// What tells the file from other JSON exports.
pub(crate) const MARK: &str = "\"ConnectionType\"";

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    (v.get(key).and_then(Value::as_str)).map_or("", str::trim)
}

/// Parses an export in the JSON format.
pub fn parse(bytes: &[u8]) -> Result<Import, ImportError> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(ImportError::TooLarge(MAX_FILE_BYTES));
    }
    let bad = |why: &str| {
        ImportError::Malformed(format!(
            "not a JSON export of Remote Desktop Manager: {why}"
        ))
    };
    let root: Value = serde_json::from_str(&decode_text(bytes)).map_err(|e| bad(&e.to_string()))?;
    let entries = root.get("Connections").and_then(Value::as_array).ok_or_else(|| {
        bad("it has no list of connections. If it was exported with a master key, export it without one")
    })?;
    let mut b = Builder::default();
    for v in entries {
        if !b.admit() {
            break;
        }
        entry(&mut b, v);
    }
    Ok(b.finish())
}

fn entry(b: &mut Builder, v: &Value) {
    let folder: Vec<String> = (text(v, "Group").split('\\').map(str::trim))
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect();
    let name = text(v, "Name");
    let shown = shown_name(&folder, name);
    let login = v.get("Credentials").unwrap_or(&Value::Null);
    if !text(login, "Password").is_empty() {
        b.saved_password();
    }
    match text(v, "ConnectionType") {
        "RDPConfigured" => {}
        // The folder itself; its entries name it.
        "Group" => return,
        "Credential" => {
            return b
                .unsupported("saved logins were not imported (add them on the Credentials page)");
        }
        "" => return b.skip(&shown, "malformed", "the entry has no type".into()),
        other => {
            let why = "MyXterm imports only RDP entries from Remote Desktop Manager";
            return b.skip(&shown, &display_name(other), why.into());
        }
    }
    let address = [text(v, "Host"), text(v, "Url")]
        .into_iter()
        .find(|a| !a.is_empty())
        .unwrap_or("");
    let (user, domain) = (text(login, "UserName"), text(login, "Domain"));
    if [name, address, user, domain, text(v, "Group")]
        .iter()
        .any(|s| s.len() > MAX_FIELD_BYTES)
    {
        return b.skip(&shown, "malformed", "a value is longer than 4 KiB".into());
    }
    // `host:port`, as the address field takes it; a bare IPv6 address has more than one colon.
    let (host, port) = match address.rsplit_once(':') {
        Some((h, p)) if h.starts_with('[') || !h.contains(':') => {
            (h.trim_start_matches('[').trim_end_matches(']'), p)
        }
        _ => (address.trim_start_matches('[').trim_end_matches(']'), ""),
    };
    let user = if domain.is_empty() || user.is_empty() || user.contains(['@', '\\']) {
        user.to_string()
    } else {
        format!("{domain}\\{user}")
    };
    let id = match text(v, "ID") {
        "" => format!("rdm:{shown}"),
        i => format!("rdm:{}", display_name(i)),
    };
    let found = Found {
        id,
        folder: &folder,
        name: if name.is_empty() { host } else { name },
        kind: Kind::Rdp,
        host,
        user: &user,
        port,
    };
    let Some(mut e) = checked(b, found) else {
        return;
    };
    let notes = text(v, "Description");
    if !notes.is_empty() && !notes.chars().any(|c| c.is_control() && c != '\n') {
        e.notes = Some(notes.to_string());
    }
    if !text(v, "CredentialConnectionID").is_empty() {
        b.unsupported("the saved login of the entry was not imported (choose one in MyXterm)");
    }
    b.push(e);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import_tests::never_panics;

    const FILE: &str = r#"{ "Connections": [
  { "ConnectionType": "Group", "Name": "Lab" },
  { "ConnectionType": "Credential", "Name": "ops", "ID": "k1",
    "Credentials": { "UserName": "ops", "Domain": "LAB", "Password": "SECRET1" } },
  { "ConnectionType": "RDPConfigured", "Name": "dc", "Group": "Lab\\Windows", "ID": "a1", "Url": "dc.lab.example:3390",
    "Description": "a note", "RDP": {},
    "Credentials": { "UserName": "admin", "Domain": "LAB", "Password": "SECRET2" } },
  { "ConnectionType": "RDPConfigured", "Name": "app", "Host": "192.0.2.7", "CredentialConnectionID": "k1" },
  { "ConnectionType": "RDPConfigured", "Name": "six", "Url": "2001:db8::7" },
  { "ConnectionType": "RDPConfigured", "Name": "six with port", "Url": "[2001:db8::7]:3391" },
  { "ConnectionType": "SSHShell", "Name": "sw", "Group": "Lab", "Host": "192.0.2.8" },
  { "ConnectionType": "RDPConfigured", "Name": "bad", "Url": "$HOST$ -x" },
  { "Name": "nothing" }
] }"#;

    #[test]
    fn rdp_entries_with_their_folders_and_everything_else_by_its_name() {
        let imp = parse(FILE.as_bytes()).expect("import");
        let at = |n: &str| imp.entries.iter().find(|e| e.name == n).expect(n);
        assert_eq!(imp.entries.len(), 4, "{imp:?}");
        assert!(imp.entries.iter().all(|e| e.kind == Kind::Rdp));
        let dc = at("dc");
        assert_eq!(dc.folder, ["Lab", "Windows"]);
        assert_eq!((dc.host.as_str(), dc.port), ("dc.lab.example", Some(3390)));
        assert_eq!(dc.user.as_deref(), Some("LAB\\admin"));
        assert_eq!(
            (dc.id.as_str(), dc.notes.as_deref()),
            ("rdm:a1", Some("a note"))
        );
        assert_eq!(
            (at("app").host.as_str(), at("app").port),
            ("192.0.2.7", None)
        );
        assert_eq!(
            (at("six").host.as_str(), at("six").port),
            ("2001:db8::7", None)
        );
        let six = at("six with port");
        assert_eq!((six.host.as_str(), six.port), ("2001:db8::7", Some(3391)));
        assert_eq!(imp.saved_passwords, 2);
        let kinds: Vec<_> = imp.skipped.iter().map(|s| s.kind.as_str()).collect();
        assert_eq!(kinds, ["SSHShell", "RDP", "malformed"], "{imp:?}");
        assert_eq!(imp.unsupported_fields.len(), 3, "{imp:?}");
        assert!(!format!("{imp:?}").contains("SECRET"), "{imp:?}");
    }

    #[test]
    fn a_file_that_is_no_open_export_says_what_to_do() {
        for text in ["{}", "[]", r#"{"Data":"AAAA"}"#] {
            let why = parse(text.as_bytes()).expect_err(text).to_string();
            assert!(why.contains("master key"), "{why}");
        }
        assert!(parse(b"{").is_err());
    }

    #[test]
    fn hostile_files() {
        let deep = "[".repeat(100_000);
        assert!(parse(deep.as_bytes()).is_err());
        never_panics(FILE.as_bytes(), |b| drop(parse(b)));
    }
}
