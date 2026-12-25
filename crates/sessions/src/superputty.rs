//! Read-only SuperPuTTY import from `Sessions.XML`.
//!
//! Format: SuperPuTTY's own source (github.com/jimradford/superputty, `SuperPutty/Data/SessionData.cs`):
//! `<ArrayOfSessionData>` of `<SessionData SessionId="Folder/Name" SessionName Host Port Proto PuttySession Username
//! ExtraArgs …/>`.
//!
//! Security (REG-025, untrusted input): [`crate::xml`] and the limits of [`crate::putty`]. A password element is never
//! read; `ExtraArgs` (PuTTY's command line, which may hold `-pw`) is reported, never taken.

use crate::Kind;
use crate::putty::{Builder, Fields, Found, checked, display_name, shown_name};
pub use crate::putty::{Import, ImportError, Skipped};
use crate::xml::{self, Tag};

/// Parses `Sessions.XML`.
pub fn parse(bytes: &[u8]) -> Result<Import, ImportError> {
    let mut b = Builder::default();
    xml::read(bytes, "SuperPuTTY sessions", |tag| {
        if let Tag::Open {
            depth,
            name,
            attributes,
        } = tag
        {
            if depth == 0 && name != "ArrayOfSessionData" {
                return Err(ImportError::Malformed(
                    "not a SuperPuTTY Sessions.XML file".into(),
                ));
            }
            if depth == 1 && name == "SessionData" && b.admit() {
                session(&mut b, &attributes);
            }
            if name == "Password" {
                b.saved_password();
            }
        }
        Ok(())
    })?;
    Ok(b.finish())
}

fn session(b: &mut Builder, f: &Fields) {
    let get = |k: &str| f.get(k).unwrap_or("").trim();
    let full = get("sessionid");
    let mut folder: Vec<String> = (full.split('/').map(str::trim))
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect();
    let last = folder.pop().unwrap_or_default();
    let name = Some(get("sessionname"))
        .filter(|n| !n.is_empty())
        .unwrap_or(&last);
    let shown = shown_name(&folder, name);
    let critical = [
        "sessionid",
        "sessionname",
        "host",
        "port",
        "proto",
        "username",
    ];
    if let Some(bad) = f.unusable(&critical) {
        return b.skip(&shown, "malformed", bad);
    }
    let kind = match get("proto").to_ascii_lowercase().as_str() {
        "" | "ssh" | "ssh2" => Kind::Ssh,
        "telnet" => Kind::Telnet,
        "rdp" => Kind::Rdp,
        "vnc" => Kind::Vnc,
        other => {
            let kind = display_name(other);
            return b.skip(&shown, &kind, "MyXterm doesn't import this kind".into());
        }
    };
    let port = match get("port") {
        "0" => "",
        p => p,
    };
    let found = Found {
        id: format!("superputty:{shown}"),
        folder: &folder,
        name,
        kind,
        host: get("host"),
        user: get("username"),
        port,
    };
    let Some(e) = checked(b, found) else {
        return;
    };
    let putty = get("puttysession");
    if !putty.is_empty() && putty != "Default Settings" {
        b.unsupported("settings of a PuTTY session were not imported (import from PuTTY too)");
    }
    if !get("extraargs").is_empty() {
        b.unsupported("programs and commands of the connection were not imported");
    }
    b.push(e);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import_tests::never_panics;

    const FILE: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<ArrayOfSessionData xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
  <SessionData SessionId="Lab/Core/sw1" SessionName="sw1" Host="192.0.2.40" Port="22" Proto="SSH"
      PuttySession="Default Settings" Username="ops" ExtraArgs="-pw SECRET">
    <Password>SECRET</Password>
  </SessionData>
  <SessionData SessionId="con" SessionName="con" Host="" Port="0" Proto="Serial" />
</ArrayOfSessionData>"#;

    #[test]
    fn sessions_come_over() {
        let imp = parse(FILE.as_bytes()).expect("import");
        let e = &imp.entries[0];
        assert_eq!(e.folder, ["Lab", "Core"]);
        assert_eq!(
            (e.host.as_str(), e.port, e.user.as_deref()),
            ("192.0.2.40", Some(22), Some("ops"))
        );
        assert_eq!((imp.saved_passwords, imp.skipped.len()), (1, 1));
        assert!(!format!("{imp:?}").contains("SECRET"), "{imp:?}");
        never_panics(FILE.as_bytes(), |b| drop(parse(b)));
    }
}
