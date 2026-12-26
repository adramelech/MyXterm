//! Read-only import of a server group of Remote Desktop Connection Manager (`*.rdg`).
//!
//! Format, as RDCMan 2.2 to 3.x write it (Microsoft publishes no description): `<RDCMan><file>` holding nested
//! `<group>` and `<server>`; a name, a host and a comment in `<properties>` (2.2: a server has them directly);
//! `<logonCredentials>`, `<connectionSettings>` and `<gatewaySettings>` belong to the node or, with
//! `inherit="FromParent"` or when missing, to the group around it. Everything is element text.
//!
//! Security (REG-025, untrusted input): [`crate::xml`] and the limits of [`crate::putty`]. Passwords (DPAPI blobs) are
//! only counted. Start programs and drive redirection are reported, never taken.

use crate::Kind;
use crate::putty::{Builder, Fields, Found, checked, shown_name};
pub use crate::putty::{Import, ImportError, Skipped};
use crate::xml::{self, Tag};
use std::collections::HashMap;

const LOGIN: &str = "logoncredentials";
const CONNECTION: &str = "connectionsettings";
const GATEWAY: &str = "gatewaysettings";
const PROFILE: &str = "credentialsprofile";
/// Where a setting of a node may stand.
const SECTIONS: [&str; 6] = [
    "properties",
    LOGIN,
    CONNECTION,
    GATEWAY,
    "localresources",
    "credentialsprofiles",
];
/// Credentials profiles kept of one file.
const MAX_PROFILES: usize = 10_000;

/// A file, group or server that is still open.
struct Node {
    depth: usize,
    server: bool,
    fields: Fields,
}

impl Node {
    fn get(&self, key: &str) -> &str {
        self.fields.get(key).unwrap_or("").trim()
    }

    /// The node has settings of its own in this section.
    fn owns(&self, section: &str) -> bool {
        match self.get(&format!("{section}.inherit")) {
            "" => false,
            inherit => !inherit.eq_ignore_ascii_case("FromParent"),
        }
    }
}

/// Parses an `.rdg` file.
/// User and domain by the profile's name; `None`: two profiles of that name that differ.
type Profiles = HashMap<String, Option<(String, String)>>;

pub fn parse(bytes: &[u8]) -> Result<Import, ImportError> {
    let mut b = Builder::default();
    let mut path: Vec<String> = Vec::new();
    let mut nodes: Vec<Node> = Vec::new();
    let mut profile = Fields::default();
    let mut profiles = Profiles::new();
    xml::read(bytes, "RDCMan", |tag| {
        match tag {
            Tag::Open {
                depth,
                name,
                attributes,
            } => {
                let name = name.to_ascii_lowercase();
                if depth == 0 && name != "rdcman" {
                    return Err(ImportError::Malformed(
                        "not a Remote Desktop Connection Manager file (.rdg)".into(),
                    ));
                }
                let parent = nodes.last().map(|n| (n.depth, n.server));
                let node = match name.as_str() {
                    "file" => depth == 1,
                    "group" | "server" => {
                        parent.is_some_and(|(at, server)| at + 1 == depth && !server)
                    }
                    _ => false,
                };
                if node {
                    nodes.push(Node {
                        depth,
                        server: name == "server",
                        fields: Fields::default(),
                    });
                } else if name == PROFILE {
                    profile = Fields::default();
                } else if let Some(n) = nodes.last_mut()
                    && [LOGIN, CONNECTION, GATEWAY].contains(&name.as_str())
                {
                    let inherit = attributes.get("inherit").unwrap_or("None");
                    n.fields.insert(&format!("{name}.inherit"), inherit);
                } else if name == "profilename"
                    && path.last().is_some_and(|p| p == LOGIN)
                    && let Some(n) = nodes.last_mut()
                {
                    // "Global": one of RDCMan's own settings, not the file's of the same name.
                    let scope = attributes.get("scope").unwrap_or_default();
                    n.fields.insert("logoncredentials.scope", scope);
                }
                path.push(name);
            }
            Tag::Close { depth, text } => {
                let Some(name) = path.pop() else {
                    return Ok(());
                };
                if name == PROFILE {
                    let get = |k: &str| profile.get(k).unwrap_or("").trim().to_string();
                    let bad = profile.unusable(&["profilename", "username", "domain"]);
                    let (key, login) = (get("profilename"), (get("username"), get("domain")));
                    let login = bad.is_none().then_some(login);
                    if let Some(first) = profiles.get_mut(&key) {
                        if *first != login {
                            *first = None;
                        }
                    } else if profiles.len() < MAX_PROFILES {
                        profiles.insert(key, login);
                    }
                } else if path.last().is_some_and(|p| p == PROFILE) {
                    match name.as_str() {
                        "password" if !text.trim().is_empty() => b.saved_password(),
                        "profilename" | "username" | "domain" => profile.insert(&name, text),
                        _ => {}
                    }
                } else if nodes.last().is_some_and(|n| n.depth == depth) {
                    if nodes.last().is_some_and(|n| n.server) && b.admit() {
                        server(&mut b, &nodes, &profiles);
                    }
                    nodes.pop();
                } else if let Some(n) = nodes.last_mut() {
                    let between = &path[(n.depth + 1).min(path.len())..];
                    if !between.iter().all(|p| SECTIONS.contains(&p.as_str())) {
                        return Ok(());
                    }
                    let key = match between.last().map(String::as_str) {
                        None | Some("properties") => name,
                        Some(section) => format!("{section}.{name}"),
                    };
                    if key == "password" || key.ends_with(".password") {
                        if !text.trim().is_empty() {
                            b.saved_password();
                        }
                    } else {
                        n.fields.insert(&key, text);
                    }
                }
            }
        }
        Ok(())
    })?;
    Ok(b.finish())
}

/// The innermost node of `nodes` (a server); the ones before it are its file and groups.
fn server(b: &mut Builder, nodes: &[Node], profiles: &Profiles) {
    let Some((own, around)) = nodes.split_last() else {
        return;
    };
    let folder: Vec<String> = (around.iter())
        .map(|n| n.get("name").to_string())
        .filter(|n| !n.is_empty())
        .collect();
    let host = own.get("name");
    let name = match own.get("displayname") {
        "" => host,
        n => n,
    };
    let shown = shown_name(&folder, name);
    if let Some(bad) = own.fields.unusable(&["name", "displayname"]) {
        return b.skip(&shown, "malformed", bad);
    }
    if own
        .get("connectiontype")
        .eq_ignore_ascii_case("VirtualMachineConsoleConnect")
    {
        let why = "MyXterm has no such connection".into();
        return b.skip(&shown, "Hyper-V console", why);
    }
    let from = |section: &str| nodes.iter().rev().find(|n| n.owns(section));
    let (login, connection) = (from(LOGIN), from(CONNECTION));
    let critical = [
        "logoncredentials.username",
        "logoncredentials.domain",
        "logoncredentials.profilename",
        "logoncredentials.inherit",
        "connectionsettings.port",
        "connectionsettings.inherit",
    ];
    let bad = [login, connection].into_iter().flatten();
    if let Some(bad) = bad.filter_map(|n| n.fields.unusable(&critical)).next() {
        return b.skip(&shown, "malformed", bad);
    }
    let (mut user, mut domain) = ("", "");
    if let Some(n) = login {
        match n.get("logoncredentials.profilename") {
            "" | "Custom" => {
                user = n.get("logoncredentials.username");
                domain = n.get("logoncredentials.domain");
            }
            profile => match profiles.get(profile) {
                Some(Some((u, d))) if n.get("logoncredentials.scope") != "Global" => {
                    (user, domain) = (u, d)
                }
                _ => b.unsupported("a login kept in RDCMan's own settings was not imported"),
            },
        }
    }
    // "[server]" and "[display]" stand for the computer itself.
    let user = if user.is_empty() || user.contains(['\\', '@']) || domain.is_empty() {
        user.to_string()
    } else if domain.starts_with('[') {
        format!(".\\{user}")
    } else {
        format!("{domain}\\{user}")
    };
    let port = connection.map_or("", |n| n.get("connectionsettings.port"));
    let found = Found {
        id: format!("rdcman:{shown}|{host}"),
        folder: &folder,
        name,
        kind: Kind::Rdp,
        host,
        user: &user,
        port,
    };
    let Some(mut e) = checked(b, found) else {
        return;
    };
    let notes = own.get("comment");
    if !notes.is_empty() && !notes.chars().any(|c| c.is_control() && c != '\n') {
        e.notes = Some(notes.to_string());
    }
    let gateway = from(GATEWAY);
    if gateway.is_some_and(|n| {
        n.get("gatewaysettings.enabled")
            .eq_ignore_ascii_case("true")
    }) {
        let get = |k: &str| gateway.map_or("", |n| n.get(k));
        crate::gateway::import(
            b,
            &mut e,
            get("gatewaysettings.hostname"),
            get("gatewaysettings.username"),
            get("gatewaysettings.domain"),
        );
    }
    if connection.is_some_and(|n| !n.get("connectionsettings.startprogram").is_empty()) {
        b.unsupported("programs and commands of the connection were not imported");
    }
    b.push(e);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import_tests::never_panics;

    const FILE: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<RDCMan programVersion="2.93" schemaVersion="3">
  <file>
    <credentialsProfiles>
      <credentialsProfile inherit="None">
        <profileName scope="Local">ops</profileName><userName>ops1</userName><password>SECRETA</password>
        <domain>CORP</domain>
      </credentialsProfile>
    </credentialsProfiles>
    <properties><expanded>True</expanded><name>Lab</name></properties>
    <logonCredentials inherit="None">
      <profileName scope="Local">Custom</profileName><userName>admin</userName><password>SECRETB</password>
      <domain>LAB</domain>
    </logonCredentials>
    <connectionSettings inherit="None"><port>3390</port><startProgram /></connectionSettings>
    <group>
      <properties><expanded>False</expanded><name>R&amp;D</name></properties>
      <server><properties><displayName>dc 1</displayName><name>dc1.example.com</name><comment>first</comment></properties></server>
      <server>
        <properties><name>192.0.2.7</name></properties>
        <logonCredentials inherit="None"><profileName scope="File">ops</profileName></logonCredentials>
        <connectionSettings inherit="FromParent" />
        <gatewaySettings inherit="None"><enabled>True</enabled><hostName>gw.example.com</hostName>
          <userName>edge</userName><domain>DMZ</domain><password>SECRETC</password><credSharing>True</credSharing></gatewaySettings>
      </server>
      <server>
        <properties><name>192.0.2.8</name></properties>
        <logonCredentials inherit="None"><userName>root</userName><domain>[server]</domain></logonCredentials>
        <connectionSettings inherit="None"><port>3389</port><startProgram>SECRETPROGRAM</startProgram></connectionSettings>
      </server>
      <server>
        <properties><name>192.0.2.9</name></properties>
        <logonCredentials inherit="None"><profileName scope="Global">elsewhere</profileName></logonCredentials>
      </server>
      <server><properties><displayName>vm</displayName><connectionType>VirtualMachineConsoleConnect</connectionType><name>hv1</name></properties></server>
      <smartGroup><properties><name>all</name></properties><ruleGroup><rule><value>x</value></rule></ruleGroup></smartGroup>
    </group>
  </file>
  <connected /><favorites><server>Lab\R&amp;D\dc 1</server></favorites><recentlyUsed />
</RDCMan>"#;

    #[test]
    fn groups_and_inherited_settings() {
        let imp = parse(FILE.as_bytes()).expect("import");
        let got: Vec<_> = (imp.entries.iter())
            .map(|e| (e.name.as_str(), e.host.as_str(), e.port, e.user.as_deref()))
            .collect();
        assert_eq!(
            got,
            [
                ("dc 1", "dc1.example.com", Some(3390), Some("LAB\\admin")),
                ("192.0.2.7", "192.0.2.7", Some(3390), Some("CORP\\ops1")),
                ("192.0.2.8", "192.0.2.8", Some(3389), Some(".\\root")),
                ("192.0.2.9", "192.0.2.9", Some(3390), None),
            ]
        );
        for e in &imp.entries {
            assert_eq!(
                (e.kind, e.folder.as_slice()),
                (Kind::Rdp, &["Lab".into(), "R&D".into()][..])
            );
        }
        let g = imp.entries[1].desktop.gateway.as_ref().expect("gateway");
        assert_eq!(
            (g.address().as_str(), g.user.as_deref(), g.same_user),
            ("gw.example.com:443", Some("DMZ\\edge"), false)
        );
        assert_eq!(imp.entries[0].desktop.gateway, None);
        assert_eq!(imp.entries[0].notes.as_deref(), Some("first"));
        assert_eq!(
            (imp.saved_passwords, imp.unsupported_fields.len()),
            (3, 3),
            "{:?}",
            imp.unsupported_fields
        );
        assert_eq!(imp.skipped.len(), 1, "{:?}", imp.skipped);
        assert_eq!(imp.skipped[0].kind, "Hyper-V console");
        assert!(!format!("{imp:?}").contains("SECRET"), "{imp:?}");
    }

    /// The file's profile isn't taken for one of RDCMan's own settings, and of two that differ neither is.
    #[test]
    fn a_profile_that_is_not_certain_gives_no_user() {
        let users = |file: &str| -> Vec<Option<String>> {
            let imp = parse(file.as_bytes()).expect("import");
            imp.entries.iter().map(|e| e.user.clone()).collect()
        };
        let own = r#"<profileName scope="File">ops</profileName>"#;
        assert!(FILE.contains(own));
        let global = FILE.replace(own, r#"<profileName scope="Global">ops</profileName>"#);
        assert_eq!(users(&global)[1], None);
        let other = r#"</credentialsProfile><credentialsProfile inherit="None">
            <profileName>ops</profileName><userName>ops2</userName></credentialsProfile></credentialsProfiles>"#;
        let twice = FILE.replacen(
            "</credentialsProfile>\n    </credentialsProfiles>",
            other,
            1,
        );
        assert_ne!(twice, FILE);
        assert_eq!(users(&twice)[1], None);
        assert_eq!(users(FILE)[1].as_deref(), Some("CORP\\ops1"));
    }

    /// 2.2 keeps a server's name beside its sections and a group's login inside its properties.
    #[test]
    fn the_older_form() {
        let file = r#"<RDCMan schemaVersion="1"><version>2.2</version><file>
          <properties><name>Old</name><logonCredentials inherit="None"><userName>me</userName><domain></domain>
          </logonCredentials></properties>
          <server><name>h1.example.com</name><displayName>one</displayName><comment />
            <logonCredentials inherit="FromParent" /><connectionSettings inherit="FromParent" /></server>
        </file></RDCMan>"#;
        let imp = parse(file.as_bytes()).expect("import");
        let e = &imp.entries[0];
        assert_eq!(
            (e.name.as_str(), e.host.as_str(), e.user.as_deref()),
            ("one", "h1.example.com", Some("me"))
        );
        assert_eq!(e.folder, ["Old"]);
    }

    #[test]
    fn hostile_files() {
        assert!(parse(b"<html/>").is_err());
        let bomb = r#"<!DOCTYPE a [<!ENTITY b "c">]><RDCMan><file/></RDCMan>"#;
        assert!(parse(bomb.as_bytes()).is_err());
        assert!(
            parse(b"<RDCMan><file><properties><name>&b;</name></properties></file></RDCMan>")
                .is_err()
        );
        let deep = "<RDCMan><file>".to_string() + &"<group>".repeat(10_000);
        assert!(parse(deep.as_bytes()).is_err());
        let long = format!(
            "<RDCMan><file><server><properties><name>{}</name></properties></server></file></RDCMan>",
            "h".repeat(1_000_000)
        );
        let imp = parse(long.as_bytes()).expect("read");
        assert_eq!((imp.entries.len(), imp.skipped.len()), (0, 1));
        never_panics(FILE.as_bytes(), |b| drop(parse(b)));
    }
}
