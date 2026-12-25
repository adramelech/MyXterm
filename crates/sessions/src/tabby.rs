//! Read-only Tabby import from `config.yaml`: SSH and Telnet profiles, their groups and jump hosts.
//!
//! Format: Tabby's own source (github.com/Eugeny/tabby: `tabby-core/src/api/profileProvider.ts`,
//! `services/config.service.ts`, `tabby-ssh/src/api/interfaces.ts`, `tabby-ssh/src/profiles.ts`,
//! `tabby-telnet/src/profiles.ts`): `profiles:` with `id`, `type`, `name`, `group` (an id in `groups:`, a plain name
//! in old files) and `options`; `jumpHost` is another profile's id; with "Encrypt config file" the whole
//! configuration is in `vault` and `encrypted: true`.
//!
//! Security (REG-025, untrusted input): limits and checks as in [`crate::putty`]; [`crate::yaml`] never expands an
//! alias; groups and jump hosts are followed with a limit. Passwords are only counted; scripts and proxy commands
//! are reported, never taken.

use crate::Kind;
use crate::putty::{
    Builder, Found, MAX_FIELD_BYTES, MAX_FILE_BYTES, MAX_FOLDER_DEPTH, checked, decode_text,
    display_name, shown_name,
};
pub use crate::putty::{Import, ImportError, Skipped};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

const ENCRYPTED: &str = "this Tabby configuration is encrypted: in Tabby, turn off \"Encrypt config file\" under Settings > Vault, then import config.yaml again";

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
        Some(Value::Object(o)) => !o.is_empty(),
        Some(_) => true,
    }
}

/// Parses `config.yaml`.
pub fn parse(bytes: &[u8]) -> Result<Import, ImportError> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(ImportError::TooLarge(MAX_FILE_BYTES));
    }
    let bad = |why: &str| ImportError::Malformed(format!("not a Tabby config.yaml: {why}"));
    let doc = crate::yaml::parse(&decode_text(bytes)).map_err(|w| bad(&w))?;
    let root = &doc.value;
    if root.get("encrypted") == Some(&Value::Bool(true)) {
        return Err(ImportError::Malformed(ENCRYPTED.into()));
    }
    let Some(profiles) = root.get("profiles").and_then(Value::as_array) else {
        return Err(bad("it has no profiles"));
    };
    let groups: HashMap<&str, &Value> = (root.get("groups").and_then(Value::as_array))
        .into_iter()
        .flatten()
        .map(|g| (text(g, "id"), g))
        .filter(|g| !g.0.is_empty())
        .collect();
    let by_id: HashMap<&str, &Value> = profiles
        .iter()
        .map(|p| (text(p, "id"), p))
        .filter(|p| !p.0.is_empty())
        .collect();
    let mut b = Builder::default();
    let defaults = root
        .get("profileDefaults")
        .is_some_and(|d| set(d, "ssh") || set(d, "telnet"))
        || groups.values().any(|g| set(g, "defaults"));
    for p in profiles {
        if !b.admit() {
            break;
        }
        profile(&mut b, p, &groups, &by_id, defaults);
    }
    if doc.aliases > 0 {
        b.unsupported("values written as YAML aliases were not read");
    }
    Ok(b.finish())
}

fn folders(p: &Value, groups: &HashMap<&str, &Value>) -> Vec<String> {
    let mut id = text(p, "group");
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    while !id.is_empty() && seen.insert(id) && out.len() < MAX_FOLDER_DEPTH {
        let Some(g) = groups.get(id) else {
            // Old files name the group itself.
            out.push(id.to_string());
            break;
        };
        out.push(text(g, "name").to_string());
        id = text(g, "parentGroupId");
    }
    out.retain(|n| !n.is_empty());
    out.reverse();
    out
}

/// The hops before `p`, outermost first. `None`: one of them can't be used.
fn jump(p: &Value, by_id: &HashMap<&str, &Value>) -> Option<Vec<String>> {
    let mut hops = Vec::new();
    let mut seen = HashSet::new();
    let mut id = text(p.get("options")?, "jumpHost");
    while !id.is_empty() {
        if !seen.insert(id) || hops.len() >= crate::hops::MAX_HOPS {
            return None;
        }
        let o = by_id.get(id)?.get("options")?;
        let port = crate::putty::parse_port(&number(o, "port")).ok()?;
        hops.push(crate::hops::hop(text(o, "user"), text(o, "host"), port)?);
        if set(o, "proxyCommand") || set(o, "socksProxyHost") || set(o, "httpProxyHost") {
            return None;
        }
        id = text(o, "jumpHost");
    }
    hops.reverse();
    Some(hops)
}

fn profile(
    b: &mut Builder,
    p: &Value,
    groups: &HashMap<&str, &Value>,
    by_id: &HashMap<&str, &Value>,
    defaults: bool,
) {
    let null = Value::Null;
    let o = p.get("options").unwrap_or(&null);
    let name = Some(text(p, "name"))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| text(o, "host"));
    let folder = folders(p, groups);
    let shown = shown_name(&folder, name);
    let kind = match text(p, "type") {
        "ssh" => Kind::Ssh,
        "telnet" => Kind::Telnet,
        other => {
            let kind = if other.is_empty() {
                "unknown".into()
            } else {
                display_name(other)
            };
            let why = "only SSH and Telnet profiles are imported from Tabby";
            return b.skip(&shown, &kind, why.into());
        }
    };
    if [name, text(o, "host"), text(o, "user")]
        .iter()
        .any(|s| s.len() > MAX_FIELD_BYTES)
    {
        return b.skip(&shown, "malformed", "a value is longer than 4 KiB".into());
    }
    let id = Some(text(p, "id"))
        .filter(|i| !i.is_empty() && i.len() <= MAX_FIELD_BYTES)
        .map_or_else(|| format!("tabby:{shown}"), |i| format!("tabby:{i}"));
    let port = number(o, "port");
    let found = Found {
        id,
        folder: &folder,
        name,
        kind,
        host: text(o, "host"),
        user: text(o, "user"),
        port: &port,
    };
    let Some(mut e) = checked(b, found) else {
        return;
    };
    if set(o, "password") {
        b.saved_password();
    }
    if defaults {
        b.unsupported("settings inherited from Tabby's profile or group defaults were not applied");
    }
    if kind == Kind::Ssh {
        e.ssh.agent_forwarding = o.get("agentForward") == Some(&Value::Bool(true));
        e.ssh.x11 = o.get("x11") == Some(&Value::Bool(true));
        match jump(p, by_id) {
            Some(hops) if !hops.is_empty() => e.jump = Some(hops.join(",")),
            Some(_) => {}
            None => b.unsupported(
                "proxy or jump host was not imported (set it in MyXterm before you connect)",
            ),
        }
        let keys = o.get("privateKeys").and_then(Value::as_array);
        for (i, key) in keys.into_iter().flatten().enumerate() {
            let path = (key.as_str())
                .and_then(|k| k.strip_prefix("file://"))
                .filter(|k| !k.starts_with('-') && !k.chars().any(char::is_control))
                .filter(|k| !k.is_empty() && k.len() <= MAX_FIELD_BYTES);
            match path {
                Some(k) if i == 0 => e.identity_file = Some(k.to_string()),
                _ => b.unsupported(
                    "private key path was not imported (choose the key again in MyXterm)",
                ),
            }
        }
    }
    if ["proxyCommand", "socksProxyHost", "httpProxyHost"]
        .iter()
        .any(|k| set(o, k))
    {
        b.unsupported("proxy settings were not imported (add a proxy to the session in MyXterm)");
    }
    if set(o, "scripts") {
        b.unsupported("programs and commands of the connection were not imported");
    }
    if set(o, "forwardedPorts") {
        b.unsupported("port forwardings were not imported");
    }
    b.push(e);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import_tests::never_panics;

    const FILE: &str = "version: 8
profiles:
  - type: ssh
    name: bastion
    group: g2
    options:
      host: bastion.example.com
      user: ops
      port: 2022
    id: ssh:custom:bastion:1
  - type: ssh
    name: db
    group: g2
    options:
      host: 192.0.2.20
      user: root
      password: SECRET
      privateKeys:
        - file:///home/u/.ssh/id_ed25519
      jumpHost: ssh:custom:bastion:1
      proxyCommand: nc SECRETCMD %h %p
      scripts:
        - expect: '$'
          send: SECRETSEND
      forwardedPorts: []
    id: ssh:custom:db:2
  - type: telnet
    name: old
    options:
      host: 192.0.2.21
    id: telnet:custom:old:3
  - type: local
    name: zsh
groups:
  - id: g1
    name: Work
  - id: g2
    name: Lab
    parentGroupId: g1
";

    #[test]
    fn profiles_groups_and_jump_hosts() {
        let imp = parse(FILE.as_bytes()).expect("import");
        assert_eq!(imp.entries.len(), 3, "{imp:?}");
        let db = &imp.entries[1];
        assert_eq!(db.folder, ["Work", "Lab"]);
        assert_eq!(db.jump.as_deref(), Some("ops@bastion.example.com:2022"));
        assert_eq!(db.identity_file.as_deref(), Some("/home/u/.ssh/id_ed25519"));
        assert_eq!(imp.saved_passwords, 1);
        assert_eq!(imp.entries[2].kind, Kind::Telnet);
        assert_eq!(imp.skipped[0].kind, "local");
        assert!(!format!("{imp:?}").contains("SECRET"), "{imp:?}");
    }

    #[test]
    fn encrypted_looped_and_hostile() {
        let why = parse(b"encrypted: true\nvault:\n  contents: AAAA\n")
            .expect_err("vault")
            .to_string();
        assert!(why.contains("Encrypt config file"), "{why}");
        let looped = "profiles:\n  - type: ssh\n    name: a\n    id: a\n    group: g\n    options:\n      host: h\n      jumpHost: a\ngroups:\n  - id: g\n    name: G\n    parentGroupId: g\n";
        let imp = parse(looped.as_bytes()).expect("import");
        assert_eq!(imp.entries[0].jump, None);
        assert_eq!(imp.entries[0].folder, ["G"]);
        assert!(parse(b"a: 1").is_err());
        never_panics(FILE.as_bytes(), |b| drop(parse(b)));
    }
}
