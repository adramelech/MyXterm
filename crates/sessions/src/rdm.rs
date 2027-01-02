//! Read-only import from Devolutions Remote Desktop Manager: the JSON file of File > Export.
//!
//! Format: Devolutions' own page "JSON import strategies and file format" (docs.devolutions.net/rdm, read 2026-12-31): `{
//! "Connections": [ { "ConnectionType", "Name", "Group", "Url" or "Host", "Description", "ID", "Credentials": { "UserName",
//! "Domain", "Password" }, "CredentialConnectionID" } ] }`, `Group` with `\` between the levels as in its PowerShell module.
//! The page names two types only, `RDPConfigured` and `Credential`, and says that there is no list of the others. Where the
//! others keep port and key isn't known, so they are reported by their type and never guessed.
//!
//! **Never tried on a real export**, and the page is about files that the program reads, not those it writes. So what isn't
//! understood is named (types and names of fields, never values), for a report: [`not_understood`].
//!
//! Security (REG-025, untrusted input): limits and checks as in [`crate::putty`]; the JSON parser bounds its nesting.
//! Passwords are only counted.

use crate::Kind;
use crate::putty::{Builder, Found, MAX_FIELD_BYTES, MAX_FILE_BYTES, checked, decode_text};
pub use crate::putty::{Import, ImportError, Skipped};
use crate::putty::{display_name, parse_port, shown_name};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

/// What tells the file from other JSON exports.
pub(crate) const MARK: &str = "\"ConnectionType\"";

/// The fields of an entry that are read or known to say nothing.
const KNOWN: &[&str] = &[
    "ConnectionType",
    "Name",
    "Group",
    "Url",
    "Host",
    "Port",
    "Description",
    "ID",
    "Credentials",
    "CredentialConnectionID",
    "RDP",
];
/// The same one level below, in `Credentials` and `RDP`.
const KNOWN_INSIDE: &[&str] = &["UserName", "Domain", "Password", "Port"];
const UNKNOWN_FIELDS: &str = "fields MyXterm doesn't know: ";
/// Names of types and of fields that are shown.
const MAX_NAMES: usize = 20;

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
    let mut unknown = BTreeSet::new();
    for v in entries {
        if !b.admit() {
            break;
        }
        entry(&mut b, v, &mut unknown);
    }
    let mut out = b.finish();
    // In front: the summary shows only the first few.
    if !unknown.is_empty() {
        let line = format!("{UNKNOWN_FIELDS}{}", first_names(unknown.into_iter()));
        out.unsupported_fields.insert(0, line);
    }
    if out.saved_passwords > 0 {
        let line = "the export file still holds passwords (delete it when you are done)";
        out.unsupported_fields.insert(0, line.into());
    }
    Ok(out)
}

fn first_names(names: impl ExactSizeIterator<Item = String>) -> String {
    let more = names.len().saturating_sub(MAX_NAMES);
    let shown: Vec<String> = names.take(MAX_NAMES).collect();
    let shown = shown.join(", ");
    match more {
        0 => shown,
        n => format!("{shown} and {n} more"),
    }
}

/// What an import should be reported with: the types of entries that were left out, how many of each, and the names of
/// unknown fields. No name of an entry and no value.
pub fn not_understood(skipped: &[Skipped], unsupported: &[String]) -> Option<String> {
    let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
    for s in skipped {
        *kinds.entry(&s.kind).or_default() += 1;
    }
    let mut parts = Vec::new();
    if !kinds.is_empty() {
        let kinds = kinds.into_iter().map(|(k, n)| format!("{k} ({n})"));
        parts.push(first_names(kinds));
    }
    parts.extend(
        (unsupported.iter())
            .find(|u| u.starts_with(UNKNOWN_FIELDS))
            .cloned(),
    );
    (!parts.is_empty()).then(|| parts.join("; "))
}

/// The entry itself and what lies one level below, with the name in front.
fn levels(v: &Value) -> impl Iterator<Item = (&str, &Map<String, Value>)> {
    let top = v.as_object();
    let below = top.into_iter().flatten();
    let below = below.filter_map(|(k, v)| Some((k.as_str(), v.as_object()?)));
    top.map(|m| ("", m)).into_iter().chain(below)
}

/// Which field holds it isn't known for sure, and one too many does no harm.
fn holds_password(v: &Value) -> bool {
    let is = |(k, v): (&String, &Value)| {
        k.to_ascii_lowercase().contains("password")
            && v.as_str().is_some_and(|t| !t.trim().is_empty())
    };
    levels(v).any(|(_, m)| m.iter().any(is))
}

/// Names of fields that this import knows nothing about. A name that doesn't look like one could be a value.
fn unknown_fields(v: &Value, unknown: &mut BTreeSet<String>) {
    for (at, m) in levels(v) {
        let known = match at {
            "" => KNOWN,
            "RDP" | "Credentials" => KNOWN_INSIDE,
            _ => continue,
        };
        for k in m.keys() {
            let like_a_name = k.len() <= 40 && k.bytes().all(|b| b.is_ascii_alphabetic());
            if like_a_name && !known.contains(&k.as_str()) && unknown.len() < 500 {
                unknown.insert(match at {
                    "" => k.clone(),
                    _ => format!("{at}.{k}"),
                });
            }
        }
    }
}

/// A port in a field of its own, as the text that [`checked`] reads. Nothing and 0 are "the usual one".
fn own_port(v: &Value) -> Option<String> {
    let port = (v.get("Port")).or_else(|| v.get("RDP")?.get("Port"))?;
    let port = match port {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.trim().to_string(),
        Value::Null => return None,
        // Skipped with a reason, instead of saved for another port.
        _ => "?".into(),
    };
    (!port.is_empty() && port != "0").then_some(port)
}

/// `host:port`, as the address field takes it; a bare IPv6 address has more than one colon. `None`: something else follows
/// an address in brackets.
fn host_and_port(address: &str) -> Option<(&str, &str)> {
    if let Some((h, rest)) = address.strip_prefix('[').and_then(|a| a.split_once(']')) {
        return match rest.strip_prefix(':') {
            Some(p) => Some((h, p)),
            None => rest.is_empty().then_some((h, "")),
        };
    }
    Some(match address.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') => (h, p),
        _ => (address, ""),
    })
}

fn entry(b: &mut Builder, v: &Value, unknown: &mut BTreeSet<String>) {
    let folder: Vec<String> = (text(v, "Group").split('\\').map(str::trim))
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect();
    let name = text(v, "Name");
    let shown = shown_name(&folder, name);
    let login = v.get("Credentials").unwrap_or(&Value::Null);
    let rdp = v.get("RDP").unwrap_or(&Value::Null);
    if holds_password(v) {
        b.saved_password();
    }
    let kind = match v.get("ConnectionType") {
        Some(Value::Number(n)) => format!("type {n}"),
        _ => text(v, "ConnectionType").to_string(),
    };
    match kind.as_str() {
        "RDPConfigured" => {}
        // No type that can be read, but settings that only such an entry has.
        _ if text(v, "ConnectionType").is_empty() && rdp.is_object() => {}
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
    unknown_fields(v, unknown);
    let of = |key| match text(login, key) {
        "" => text(rdp, key),
        t => t,
    };
    let (user, domain) = (of("UserName"), of("Domain"));
    if [name, address, user, domain, text(v, "Group")]
        .iter()
        .any(|s| s.len() > MAX_FIELD_BYTES)
    {
        return b.skip(&shown, "malformed", "a value is longer than 4 KiB".into());
    }
    let Some((host, port)) = host_and_port(address) else {
        let why = "the address can't be read";
        return b.skip(&shown, Kind::Rdp.name(), why.into());
    };
    let own = own_port(v);
    let port = match port {
        "" => own.as_deref().unwrap_or(""),
        p => p,
    };
    if let Some(own) = &own
        && parse_port(own) != parse_port(port)
    {
        let why = "the entry names two different ports";
        return b.skip(&shown, Kind::Rdp.name(), why.into());
    }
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
    let notes = text(v, "Description").replace("\r\n", "\n");
    if notes.len() > MAX_FIELD_BYTES
        || (notes.chars()).any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        b.unsupported("the description was not imported (too long or not plain text)");
    } else if !notes.is_empty() {
        e.notes = Some(notes);
    }
    let setting = |k: &String| !KNOWN_INSIDE.contains(&k.as_str());
    if rdp.as_object().is_some_and(|m| m.keys().any(setting)) {
        b.unsupported("RDP settings (gateway, screen, programs) were not imported");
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
        assert_eq!(imp.unsupported_fields.len(), 4, "{imp:?}");
        assert!(imp.unsupported_fields[0].contains("still holds passwords"));
        assert!(!format!("{imp:?}").contains("SECRET"), "{imp:?}");
    }

    fn one(fields: &str) -> Import {
        let t = format!(
            r#"{{ "Connections": [ {{ "ConnectionType": "RDPConfigured", "Name": "a", {fields} }} ] }}"#
        );
        parse(t.as_bytes()).expect(&t)
    }

    /// Review R1 M1.
    #[test]
    fn a_description_keeps_its_lines_and_has_a_limit() {
        let host = r#""Host": "192.0.2.7""#;
        let imp = one(&format!(r#"{host}, "Description": "one\r\ntwo\n\tthree""#));
        assert_eq!(imp.entries[0].notes.as_deref(), Some("one\ntwo\n\tthree"));
        assert!(imp.unsupported_fields.is_empty(), "{imp:?}");
        for bad in ["x".repeat(MAX_FIELD_BYTES + 1), "a\\u001b[2J".into()] {
            let imp = one(&format!(r#"{host}, "Description": "{bad}""#));
            assert_eq!(imp.entries[0].notes, None);
            let said = &imp.unsupported_fields[0];
            assert!(said.contains("description was not imported"), "{said}");
        }
    }

    /// Review R1 S1: another port can be another computer.
    #[test]
    fn a_port_in_a_field_of_its_own_is_never_lost() {
        let port = |fields: &str| one(fields).entries.first().map(|e| e.port);
        for (fields, is) in [
            (r#""Host": "h", "Port": 3390"#, Some(Some(3390))),
            (
                r#""Host": "h", "RDP": { "Port": "3391" }"#,
                Some(Some(3391)),
            ),
            (r#""Host": "h:3392", "Port": 3392"#, Some(Some(3392))),
            (r#""Host": "h", "Port": 0"#, Some(None)),
            (r#""Host": "h", "Port": null"#, Some(None)),
            (r#""Host": "h:3392", "Port": 3390"#, None),
            (r#""Host": "h", "Port": 70000"#, None),
            (r#""Host": "h", "Port": [1]"#, None),
        ] {
            assert_eq!(port(fields), is, "{fields}");
        }
        assert_eq!(one(r#""Host": "h", "Port": 70000"#).skipped.len(), 1);
    }

    #[test]
    fn an_address_in_brackets() {
        for (a, host, port) in [
            ("[2001:db8::7]", "2001:db8::7", None),
            ("[2001:db8::7]:3391", "2001:db8::7", Some(3391)),
        ] {
            let imp = one(&format!(r#""Url": "{a}""#));
            assert_eq!(
                (imp.entries[0].host.as_str(), imp.entries[0].port),
                (host, port)
            );
        }
        assert!(one(r#""Url": "[2001:db8::7]x""#).entries.is_empty());
    }

    /// Review R1 M2, S2, S3, S4, S6: real files may look otherwise.
    #[test]
    fn what_isnt_understood_is_named_without_names_and_values() {
        let imp = parse(
            br#"{ "Connections": [
  { "ConnectionType": 1, "Name": "numbered", "Host": "192.0.2.1", "Port": 3390, "Color": "SECRET1",
    "RDP": { "UserName": "ann", "Domain": "LAB", "SafePassword": "SECRET2", "GatewayHost": "SECRET3" } },
  { "ConnectionType": 77, "Name": "PRIVATE" },
  { "ConnectionType": "SSHShell", "Name": "PRIVATE", "RDP": {} },
  { "ConnectionType": "SSHShell", "Name": "PRIVATE", "Password": "SECRET4" },
  { "ConnectionType": "RDPConfigured", "Name": "b", "Host": "h", "SECRET 5": "", "Color": 2 }
] }"#,
        )
        .expect("import");
        assert_eq!(imp.entries.len(), 2, "{imp:?}");
        assert_eq!(imp.entries[0].user.as_deref(), Some("LAB\\ann"));
        assert_eq!(imp.entries[0].port, Some(3390));
        assert_eq!(imp.saved_passwords, 2);
        let all = imp.unsupported_fields.join("\n");
        assert!(all.contains("RDP settings"), "{all}");
        let report = not_understood(&imp.skipped, &imp.unsupported_fields).expect("something");
        assert_eq!(
            report,
            "SSHShell (2), type 77 (1); fields MyXterm doesn't know: Color, RDP.GatewayHost, RDP.SafePassword"
        );
        let shown = format!("{:?} {report}", imp.unsupported_fields);
        assert!(
            !shown.contains("SECRET") && !shown.contains("PRIVATE"),
            "{shown}"
        );

        let all_known = one(r#""Host": "h""#);
        assert_eq!(
            not_understood(&all_known.skipped, &all_known.unsupported_fields),
            None
        );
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
