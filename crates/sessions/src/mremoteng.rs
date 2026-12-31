//! Read-only mRemoteNG import from `confCons.xml` (also what `File > Export to File…` writes).
//!
//! Format: mRemoteNG's own source (github.com/mRemoteNG/mRemoteNG, `Config/Serializers/ConnectionSerializers/Xml`:
//! `XmlRootNodeSerializer.cs`, `XmlConnectionNodeSerializer27.cs`, `XmlConnectionsDeserializer.cs`, and
//! `Connection/Protocol/ProtocolType.cs`): `<mrng:Connections FullFileEncryption=…>` holding nested `<Node Name Type=
//! "Container|Connection" Protocol Hostname Port Username Domain …>`; `InheritX="true"` takes the folder's value.
//!
//! Security (REG-025, untrusted input): [`crate::xml`] and the limits of [`crate::putty`]. Passwords are only counted;
//! a file encrypted as a whole is refused. Programs, commands and tunnels of a connection are reported, never taken.

use crate::Kind;
use crate::putty::{Builder, Fields, Found, MAX_FOLDER_DEPTH, checked};
pub use crate::putty::{Import, ImportError, Skipped};
use crate::xml::{self, Tag};

/// The settings a connection takes from its folder when it says so.
const INHERITABLE: [(&str, &str); 14] = [
    ("protocol", "inheritprotocol"),
    ("port", "inheritport"),
    ("username", "inheritusername"),
    ("domain", "inheritdomain"),
    ("password", "inheritpassword"),
    ("descr", "inheritdescription"),
    ("puttysession", "inheritputtysession"),
    ("sshtunnelconnectionname", "inheritsshtunnelconnectionname"),
    ("openingcommand", "inheritopeningcommand"),
    ("preextapp", "inheritpreextapp"),
    ("postextapp", "inheritpostextapp"),
    ("extapp", "inheritextapp"),
    ("rdgatewayusagemethod", "inheritrdgatewayusagemethod"),
    ("rdgatewayhostname", "inheritrdgatewayhostname"),
];

const ENCRYPTED: &str = "this mRemoteNG file is encrypted as a whole: in mRemoteNG, turn off \"Completely encrypt connection file\" under Tools > Options > Security, save, and import the file again";

/// Parses `confCons.xml`.
pub fn parse(bytes: &[u8]) -> Result<Import, ImportError> {
    let mut b = Builder::default();
    // One level per open element below the root: the folder's settings, or `None` for anything else.
    let mut open: Vec<Option<(String, Vec<String>)>> = Vec::new();
    xml::read(bytes, "mRemoteNG connection", |tag| {
        match tag {
            Tag::Open {
                depth: 0,
                name,
                attributes,
            } => {
                if name != "Connections" {
                    return Err(ImportError::Malformed(
                        "not an mRemoteNG connection file".into(),
                    ));
                }
                let full = attributes.get("fullfileencryption").unwrap_or("");
                if full.eq_ignore_ascii_case("true") {
                    return Err(ImportError::Malformed(ENCRYPTED.into()));
                }
            }
            Tag::Open {
                name, attributes, ..
            } => {
                let folder: Vec<String> = open.iter().flatten().map(|f| f.0.clone()).collect();
                let parent = open.iter().rev().flatten().next().map(|f| f.1.as_slice());
                let values: Vec<String> = INHERITABLE
                    .iter()
                    .enumerate()
                    .map(|(i, (key, inherit))| {
                        let yes = attributes
                            .get(inherit)
                            .is_some_and(|v| v.eq_ignore_ascii_case("true"));
                        match parent {
                            Some(p) if yes => p[i].clone(),
                            _ => attributes.get(key).unwrap_or("").trim().to_string(),
                        }
                    })
                    .collect();
                let node = attributes.get("name").unwrap_or("").trim().to_string();
                let container = attributes
                    .get("type")
                    .is_some_and(|t| t.eq_ignore_ascii_case("container"));
                if name != "Node" {
                    open.push(None);
                } else if container {
                    open.push(Some((node, values)));
                } else {
                    if b.admit() {
                        connection(&mut b, &folder, &node, &attributes, &values);
                    }
                    open.push(None);
                }
            }
            Tag::Close { depth, .. } => {
                if depth > 0 {
                    open.pop();
                }
            }
        }
        Ok(())
    })?;
    Ok(b.finish())
}

fn connection(b: &mut Builder, folder: &[String], name: &str, own: &Fields, values: &[String]) {
    let get = |key: &str| {
        INHERITABLE
            .iter()
            .position(|(k, _)| *k == key)
            .map_or("", |i| values[i].as_str())
    };
    let host = own.get("hostname").unwrap_or("").trim();
    let shown = crate::putty::shown_name(folder, name);
    if let Some(bad) = own.unusable(&["name", "hostname", "protocol", "port", "username"]) {
        return b.skip(&shown, "malformed", bad);
    }
    if folder.len() > MAX_FOLDER_DEPTH {
        return b.skip(&shown, "malformed", "folder path is too deep".into());
    }
    let protocol = get("protocol");
    let kind = match protocol.to_ascii_uppercase().as_str() {
        "SSH2" => Kind::Ssh,
        "TELNET" => Kind::Telnet,
        "RLOGIN" => Kind::Rlogin,
        "RDP" => Kind::Rdp,
        "VNC" => Kind::Vnc,
        "HTTP" | "HTTPS" => Kind::Web,
        "" => return b.skip(&shown, "malformed", "the connection has no protocol".into()),
        "POWERSHELL" => {
            let why = "MyXterm reaches PowerShell through SSH: see the help page about PowerShell";
            return b.skip(&shown, "PowerShell", why.into());
        }
        _ => {
            let kind = crate::putty::display_name(protocol);
            return b.skip(&shown, &kind, "MyXterm has no such connection".into());
        }
    };
    let id = match own.get("id").filter(|i| !i.trim().is_empty()) {
        Some(id) => format!("mremoteng:{}", id.trim()),
        None => format!("mremoteng:{shown}"),
    };
    let port = get("port");
    let user = get("username");
    let with_domain = match get("domain") {
        d if kind == Kind::Rdp && !d.is_empty() && !user.is_empty() && !user.contains('@') => {
            format!("{d}\\{user}")
        }
        _ => user.to_string(),
    };
    let web = (kind == Kind::Web).then(|| {
        let scheme = protocol.to_ascii_lowercase();
        if host.contains("://") {
            host.to_string()
        } else {
            let default = if scheme == "https" { "443" } else { "80" };
            let port = if port.is_empty() || port == default || port == "0" {
                String::new()
            } else {
                format!(":{port}")
            };
            format!("{scheme}://{host}{port}")
        }
    });
    let web = match web.map(|url| crate::web::parse_url(&url).map(|parsed| (url, parsed))) {
        None => None,
        Some(Ok(w)) => Some(w),
        Some(Err(_)) => {
            return b.skip(&shown, "Web", "the web address can't be used".into());
        }
    };
    let found = Found {
        id,
        folder,
        name,
        kind,
        host: web.as_ref().map_or(host, |w| w.1.host.as_str()),
        user: &with_domain,
        port: if web.is_some() { "" } else { port },
    };
    let Some(mut e) = checked(b, found) else {
        return;
    };
    if let Some((url, _)) = web {
        e.web.url = url;
    }
    let notes = get("descr");
    if !notes.is_empty() && !notes.chars().any(|c| c.is_control() && c != '\n') {
        e.notes = Some(notes.to_string());
    }
    if !get("password").is_empty() {
        b.saved_password();
    }
    if !get("puttysession").is_empty() && get("puttysession") != "Default Settings" {
        b.unsupported("settings of a PuTTY session were not imported (import from PuTTY too)");
    }
    if !get("sshtunnelconnectionname").is_empty() {
        b.unsupported("proxy or jump host was not imported (set it in MyXterm before you connect)");
    }
    let gateway = get("rdgatewayusagemethod");
    if kind == Kind::Rdp
        && !get("rdgatewayhostname").is_empty()
        && !gateway.is_empty()
        && !gateway.eq_ignore_ascii_case("never")
    {
        crate::gateway::import(b, &mut e, get("rdgatewayhostname"), "", "");
    }
    let ssh_options = own.get("sshoptions").is_some_and(|o| !o.trim().is_empty());
    if ssh_options
        || ["openingcommand", "preextapp", "postextapp", "extapp"]
            .iter()
            .any(|k| !get(k).is_empty())
    {
        b.unsupported("programs and commands of the connection were not imported");
    }
    b.push(e);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import_tests::never_panics;

    const FILE: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<mrng:Connections xmlns:mrng="http://mremoteng.org" Name="Connections" Export="false" EncryptionEngine="AES"
    BlockCipherMode="GCM" KdfIterations="1000" FullFileEncryption="false" Protected="SECRETPROTECTED" ConfVersion="2.7">
  <Node Name="Lab" Type="Container" Protocol="SSH2" Port="2222" Username="ops" Password="SECRETFOLDER">
    <Node Name="sw1" Type="Connection" Id="a1" Hostname="192.0.2.1" Protocol="RDP" Port="3389" Username="x"
        InheritProtocol="true" InheritPort="true" InheritUsername="true" InheritPassword="true" />
    <Node Name="Win" Type="Container">
      <Node Name="dc" Type="Connection" Hostname="dc.example.com" Protocol="RDP" Port="3389" Username="admin"
          Domain="CORP" Password="SECRET" Descr="a note" RDGatewayUsageMethod="Always"
          RDGatewayHostname="gw.example.com" PreExtApp="calc" />
    </Node>
    <Node Name="ui" Type="Connection" Hostname="ui.example.com" Protocol="HTTPS" Port="8443" />
    <Node Name="old" Type="Connection" Hostname="192.0.2.2" Protocol="Rlogin" Port="513" />
    <Node Name="ps" Type="Connection" Hostname="192.0.2.4" Protocol="PowerShell" Port="5985" />
  </Node>
  <Node Name="v" Type="Connection" Hostname="192.0.2.3" Protocol="VNC" Port="5901" />
</mrng:Connections>"#;

    #[test]
    fn folders_inheritance_and_protocols() {
        let imp = parse(FILE.as_bytes()).expect("import");
        let at = |n: &str| imp.entries.iter().find(|e| e.name == n).expect(n);
        assert_eq!(imp.entries.len(), 4, "{imp:?}");
        let sw = at("sw1");
        assert_eq!(
            (sw.kind, sw.port, sw.user.as_deref(), sw.id.as_str()),
            (Kind::Ssh, Some(2222), Some("ops"), "mremoteng:a1")
        );
        assert_eq!(sw.folder, ["Lab"]);
        let dc = at("dc");
        assert_eq!(dc.folder, ["Lab", "Win"]);
        assert_eq!(dc.user.as_deref(), Some("CORP\\admin"));
        assert_eq!(dc.notes.as_deref(), Some("a note"));
        assert_eq!(at("ui").web.url, "https://ui.example.com:8443");
        assert_eq!(at("ui").host, "ui.example.com");
        assert!(at("v").folder.is_empty());
        assert_eq!(imp.saved_passwords, 2, "{imp:?}");
        assert_eq!(imp.skipped.len(), 1);
        assert_eq!(at("old").kind, Kind::Rlogin);
        assert_eq!(imp.skipped[0].kind, "PowerShell");
        assert!(format!("{:?}", imp.skipped[0]).contains("through SSH"));
        let g = dc.desktop.gateway.as_ref().expect("gateway");
        assert_eq!(g.address(), "gw.example.com:443");
        assert_eq!(imp.unsupported_fields.len(), 2, "{imp:?}");
        assert!(!format!("{imp:?}").contains("SECRET"), "{imp:?}");
    }

    #[test]
    fn an_encrypted_file_says_what_to_do() {
        let file = r#"<mrng:Connections xmlns:mrng="http://mremoteng.org" FullFileEncryption="true">AAAA</mrng:Connections>"#;
        let why = parse(file.as_bytes()).expect_err("encrypted").to_string();
        assert!(why.contains("Completely encrypt connection file"), "{why}");
    }

    #[test]
    fn hostile_files() {
        let bomb = r#"<!DOCTYPE a [<!ENTITY b "c">]><Connections><Node Name="&b;"/></Connections>"#;
        assert!(parse(bomb.as_bytes()).is_err());
        assert!(parse(br#"<Connections><Node Name="&b;"/></Connections>"#).is_err());
        let deep = "<Connections>".to_string() + &"<Node Type=\"Container\">".repeat(10_000);
        assert!(parse(deep.as_bytes()).is_err());
        never_panics(FILE.as_bytes(), |b| drop(parse(b)));
    }
}
