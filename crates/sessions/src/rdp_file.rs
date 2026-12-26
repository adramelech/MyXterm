//! Read-only import of Remote Desktop connection files (`*.rdp`), one or a folder.
//!
//! Format: Microsoft's documented RDP file properties (learn.microsoft.com, "Supported RDP properties"): lines
//! `name:type:value` with `full address`, `server port`, `username`, `domain`, `screen mode id`, `password 51`,
//! `gatewayhostname`, `gatewayusagemethod`, `alternate shell`, `remoteapplicationprogram`, `drivestoredirect`.
//!
//! Security (REG-025, untrusted input): limits and checks as in [`crate::putty`]. The password is only counted.
//! Programs to start and drive redirection are reported, never taken.

use crate::Kind;
use crate::putty::{
    Builder, Fields, Found, MAX_LINE_BYTES, MAX_SESSION_FILE_BYTES, checked, decode_text,
    shown_name,
};
pub use crate::putty::{Import, ImportError, Skipped};
use crate::securecrt::{Files, walk};
use std::path::Path;

/// Reads every `.rdp` file below a folder; sub-folders become folders.
pub fn parse_dir(dir: &Path) -> Result<Import, ImportError> {
    let mut b = Builder::default();
    let files = Files {
        ext: ".rdp",
        ignore: |folder, name| folder.is_empty() && name.eq_ignore_ascii_case("default"),
        read: session,
    };
    walk(&mut b, dir, &mut Vec::new(), &files)?;
    Ok(b.finish())
}

/// Reads one `.rdp` file; `name` is the file name without the extension.
pub fn parse_session(name: &str, bytes: &[u8]) -> Result<Import, ImportError> {
    if bytes.len() > MAX_SESSION_FILE_BYTES {
        return Err(ImportError::TooLarge(MAX_SESSION_FILE_BYTES));
    }
    let text = decode_text(bytes);
    if !is_rdp(&text) {
        return Err(ImportError::Malformed(
            "not a Remote Desktop file (.rdp): it has no \"full address\"".into(),
        ));
    }
    let mut b = Builder::default();
    if b.admit() {
        session(&mut b, &[], name, &text);
    }
    Ok(b.finish())
}

pub(crate) fn is_rdp(text: &str) -> bool {
    text.lines().any(|l| {
        let l = l.trim_start().as_bytes();
        l.len() >= 15 && l[..15].eq_ignore_ascii_case(b"full address:s:")
    })
}

fn session(b: &mut Builder, folder: &[String], name: &str, text: &str) {
    let mut f = Fields::default();
    for line in text.lines().filter(|l| l.len() <= MAX_LINE_BYTES) {
        let mut parts = line.trim().splitn(3, ':');
        if let (Some(key), Some(_), Some(value)) = (parts.next(), parts.next(), parts.next()) {
            f.insert(key, value.trim());
        }
    }
    let get = |k: &str| f.get(k).unwrap_or("");
    let shown = shown_name(folder, name);
    if let Some(bad) = f.unusable(&["full address", "server port", "username", "domain"]) {
        return b.skip(&shown, "malformed", bad);
    }
    let address = get("full address");
    let (host, port) = match address.strip_prefix('[').and_then(|r| r.split_once(']')) {
        Some((h, rest)) => (h, rest.strip_prefix(':').unwrap_or("")),
        None => match address.split_once(':') {
            Some((h, p)) if !p.contains(':') => (h, p),
            _ => (address, ""),
        },
    };
    let port = if port.is_empty() {
        get("server port")
    } else {
        port
    };
    let user = match (get("username"), get("domain")) {
        (u, d) if !u.is_empty() && !d.is_empty() && !u.contains(['\\', '@']) => {
            format!("{d}\\{u}")
        }
        (u, _) => u.to_string(),
    };
    let found = Found {
        id: format!("rdp:{shown}|{address}"),
        folder,
        name,
        kind: Kind::Rdp,
        host,
        user: &user,
        port,
    };
    let Some(mut e) = checked(b, found) else {
        return;
    };
    e.desktop.fullscreen = get("screen mode id") == "2";
    if get("use multimon") == "1" {
        // Nobody else's file covers this person's monitors with a remote picture.
        b.unsupported(
            "the file asks for all monitors; switch that on in Edit session if you want it",
        );
    }
    if !get("password 51").is_empty() {
        b.saved_password();
    }
    // 0 and 4: never. 2: only if a direct connection fails.
    let usage = get("gatewayusagemethod");
    if !get("gatewayhostname").is_empty() && !matches!(usage, "0" | "4") {
        crate::gateway::import(b, &mut e, get("gatewayhostname"), "", "");
        if usage == "2" {
            b.unsupported("the Remote Desktop gateway is always used, not only when a direct connection fails");
        }
    }
    if !get("alternate shell").is_empty() || !get("remoteapplicationprogram").is_empty() {
        b.unsupported("programs and commands of the connection were not imported");
    }
    if !get("drivestoredirect").is_empty() {
        b.unsupported("shared folders were not imported (add them in the session)");
    }
    b.push(e);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import_tests::never_panics;

    const FILE: &str = "screen mode id:i:2\r\nfull address:s:win.example.com:3390\r\nusername:s:admin\r\n\
        domain:s:CORP\r\npassword 51:b:SECRETBLOB\r\ngatewayhostname:s:gw.example.com\r\n\
        gatewayusagemethod:i:1\r\nalternate shell:s:SECRETSHELL\r\ndrivestoredirect:s:*\r\n";

    #[test]
    fn a_file_comes_over() {
        let utf16: Vec<u8> = std::iter::once(0xfeff)
            .chain(FILE.encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect();
        let imp = parse_session("dc", &utf16).expect("import");
        let e = &imp.entries[0];
        assert_eq!(
            (e.name.as_str(), e.host.as_str(), e.port, e.user.as_deref()),
            ("dc", "win.example.com", Some(3390), Some("CORP\\admin"))
        );
        assert!(e.desktop.fullscreen && e.desktop.shared_folders.is_empty());
        let g = e.desktop.gateway.as_ref().expect("gateway");
        assert_eq!(
            (g.address().as_str(), g.same_user),
            ("gw.example.com:443", false)
        );
        assert_eq!((imp.saved_passwords, imp.unsupported_fields.len()), (1, 3));
        for (never, gateway) in [("0", false), ("4", false), ("2", true)] {
            let text = FILE.replace("usagemethod:i:1", &format!("usagemethod:i:{never}"));
            let e = &parse_session("dc", text.as_bytes())
                .expect("import")
                .entries[0];
            assert_eq!(e.desktop.gateway.is_some(), gateway, "{never}");
        }
        // PROTO-105: a file never switches full screen on all monitors on; the summary says that it asked.
        let wide = format!("{FILE}use multimon:i:1\r\n");
        let imp = parse_session("dc", wide.as_bytes()).expect("import");
        assert_eq!(imp.entries[0].desktop.monitors, None);
        assert!(
            imp.unsupported_fields
                .iter()
                .any(|f| f.contains("all monitors"))
        );
        let odd = FILE.replace("s:gw.example.com", "s:gw example");
        let imp = parse_session("dc", odd.as_bytes()).expect("import");
        assert_eq!(imp.entries[0].desktop.gateway, None);
        assert_eq!(imp.unsupported_fields.len(), 4, "said");
        assert!(!format!("{imp:?}").contains("SECRET"), "{imp:?}");
    }

    #[test]
    fn a_folder_and_hostile_files() {
        let dir = std::env::temp_dir().join(format!("myxterm-rdp-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Lab")).expect("dir");
        std::fs::write(dir.join("Lab/a.rdp"), FILE).expect("write");
        std::fs::write(dir.join("b.rdp"), "full address:s:-x\r\n").expect("write");
        let imp = parse_dir(&dir);
        std::fs::remove_dir_all(&dir).ok();
        let imp = imp.expect("folder");
        assert_eq!((imp.entries.len(), imp.skipped.len()), (1, 1), "{imp:?}");
        assert_eq!(imp.entries[0].folder, ["Lab"]);
        assert!(parse_session("x", b"a:s:b").is_err());
        never_panics(FILE.as_bytes(), |b| drop(parse_session("x", b)));
    }
}
