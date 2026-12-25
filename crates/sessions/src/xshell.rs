//! Read-only Xshell session import (SESS-133): one `.xsh` file, or the `Sessions` folder with its sub-folders
//! ([`parse_dir`], [`parse_session`]). An exported `.xts` is a ZIP of the same files; it has to be unpacked first.
//!
//! A `.xsh` file is an INI file, in the ANSI code page up to version 5 and in UTF-16 since version 6. Names measured in a
//! file that Xshell 5 wrote: `[CONNECTION]` Host, Port, Protocol; `[CONNECTION:AUTHENTICATION]` UserName, UserKey,
//! Password; `[CONNECTION:PROXY]` Proxy; `[CONNECTION:SSH]` Compression, ForwardX11, FwdReqCount.
//!
//! `UserKey` is the key's name in Xshell's own key store, not a path. The serial values are positions in Xshell's lists
//! (`BaudRate=6`) that we haven't measured, so serial sessions are skipped instead of guessed. `Proxy` names a proxy or a
//! jump host defined elsewhere in Xshell: reported.
//!
//! Security (REG-025, untrusted input): limits and checks as in [`crate::putty`]. Saved passwords are only counted.

use crate::Kind;
use crate::putty::{
    Builder, Fields, Found, MAX_LINE_BYTES, MAX_SESSION_FILE_BYTES, checked, decode_text,
    shown_name,
};
pub use crate::putty::{Import, ImportError, Skipped};
use crate::securecrt::{Files, walk};
use std::path::Path;

/// Reads the `Sessions` folder of Xshell (or a folder that holds one).
pub fn parse_dir(dir: &Path) -> Result<Import, ImportError> {
    let inner = dir.join("Sessions");
    let root = if inner.is_dir() { &inner } else { dir };
    let mut b = Builder::default();
    let files = Files {
        ext: ".xsh",
        // The template of new sessions.
        ignore: |folder, name| folder.is_empty() && name.eq_ignore_ascii_case("default"),
        read: session,
    };
    walk(&mut b, root, &mut Vec::new(), &files)?;
    Ok(b.finish())
}

/// Reads one `.xsh` file; `name` is the file name without `.xsh`.
pub fn parse_session(name: &str, bytes: &[u8]) -> Result<Import, ImportError> {
    if bytes.starts_with(b"PK\x03\x04") {
        return Err(ImportError::Malformed(
            "this is an Xshell export (.xts), which is a ZIP file: rename it to .zip, unpack it and choose the folder"
                .into(),
        ));
    }
    if bytes.len() > MAX_SESSION_FILE_BYTES {
        return Err(ImportError::TooLarge(MAX_SESSION_FILE_BYTES));
    }
    let text = decode_text(bytes);
    if !(text.lines()).any(|l| l.trim().eq_ignore_ascii_case("[CONNECTION]")) {
        return Err(ImportError::Malformed(
            "not an Xshell session file (.xsh)".into(),
        ));
    }
    let mut b = Builder::default();
    if b.admit() {
        session(&mut b, &[], name, &text);
    }
    Ok(b.finish())
}

/// Keys as `section|key`, lower-case.
fn fields(text: &str) -> Fields {
    let mut f = Fields::default();
    let mut section = String::new();
    for line in text.lines().filter(|l| l.len() <= MAX_LINE_BYTES) {
        let line = line.trim();
        if let Some(s) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = s.to_ascii_lowercase();
        } else if let Some((key, value)) = line.split_once('=')
            && section.starts_with("connection")
        {
            f.insert(&format!("{section}|{}", key.trim()), value.trim());
        }
    }
    f
}

fn session(b: &mut Builder, folder: &[String], name: &str, text: &str) {
    const HOST: &str = "connection|host";
    const PORT: &str = "connection|port";
    const PROTOCOL: &str = "connection|protocol";
    const USER: &str = "connection:authentication|username";
    let f = fields(text);
    let get = |k: &str| f.get(k).unwrap_or("");
    let shown = shown_name(folder, name);
    if let Some(bad) = f.unusable(&[HOST, PORT, PROTOCOL, USER]) {
        return b.skip(&shown, "malformed", bad);
    }
    let kind = match get(PROTOCOL).to_ascii_uppercase().as_str() {
        "SSH" => Kind::Ssh,
        "TELNET" => Kind::Telnet,
        "SERIAL" => {
            let why = "MyXterm can't read Xshell's serial settings yet; add the session by hand";
            return b.skip(&shown, "Serial", why.into());
        }
        "" => return b.skip(&shown, "malformed", "the session has no protocol".into()),
        other => {
            let why = "only SSH and Telnet sessions are imported from Xshell";
            return b.skip(&shown, &crate::putty::display_name(other), why.into());
        }
    };
    let found = Found {
        id: format!("xshell:{shown}"),
        folder,
        name,
        kind,
        host: get(HOST),
        user: get(USER),
        port: get(PORT),
    };
    let Some(mut e) = checked(b, found) else {
        return;
    };
    if !get("connection:authentication|password").is_empty() {
        b.saved_password();
    }
    if !matches!(
        get("connection:proxy|proxy").to_ascii_lowercase().as_str(),
        "" | "none" | "<none>"
    ) {
        b.unsupported("proxy or jump host was not imported (set it in MyXterm before you connect)");
    }
    if kind == Kind::Ssh {
        let on = |k: &str| get(k) == "1";
        e.ssh.compression = on("connection:ssh|compression");
        e.ssh.x11 = on("connection:ssh|forwardx11");
        if !get("connection:authentication|userkey").is_empty() {
            b.unsupported(
                "private key was not imported (Xshell keeps it in its own store: export it there and choose the file in MyXterm)",
            );
        }
        if !matches!(get("connection:ssh|fwdreqcount"), "" | "0") {
            b.unsupported("port forwardings were not imported");
        }
    }
    b.push(e);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sections and keys as Xshell 5.2 writes them; the values are invented.
    fn xsh(protocol: &str, host: &str, port: &str, more: &str) -> String {
        format!(
            "[CONNECTION:PROXY]\r\nProxy=\r\nStartUp=0\r\n[CONNECTION:SERIAL]\r\nBaudRate=6\r\n[SessionInfo]\r\n\
             Version=5.2\r\nDescription=Xshell session file\r\n[CONNECTION:SSH]\r\nCompression=1\r\nForwardX11=0\r\n\
             FwdReqCount=0\r\n[CONNECTION:FTP]\r\nPassive=1\r\n[CONNECTION]\r\nPort={port}\r\nHost={host}\r\n\
             Protocol={protocol}\r\nFtpPort=21\r\n[TERMINAL]\r\nHost=203.0.113.9\r\n[CONNECTION:AUTHENTICATION]\r\n\
             UserName=ops\r\n{more}"
        )
    }

    fn one(text: &str) -> Import {
        parse_session("gw", text.as_bytes()).expect("a session file")
    }

    #[test]
    fn a_session_file_in_both_encodings() {
        let text = xsh("SSH", "192.0.2.7", "19922", "Password=\r\nUserKey=\r\n");
        let imp = one(&text);
        let e = &imp.entries[0];
        assert_eq!(
            (e.name.as_str(), e.host.as_str(), e.user.as_deref(), e.port),
            ("gw", "192.0.2.7", Some("ops"), Some(19922)),
            "Host of [TERMINAL] isn't the session's"
        );
        assert_eq!(
            (e.kind, e.ssh.compression, e.ssh.x11),
            (Kind::Ssh, true, false)
        );
        assert!(imp.unsupported_fields.is_empty(), "{imp:?}");
        let mut wide = vec![0xFF, 0xFE];
        wide.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(parse_session("gw", &wide).expect("UTF-16"), imp);
    }

    #[test]
    fn what_cannot_come_over_is_said_and_no_secret_is_kept() {
        let text = xsh(
            "SSH",
            "192.0.2.7",
            "22",
            "Password=SECRETBLOB\r\nUserKey=id_ops\r\n",
        )
        .replace("Proxy=\r\n", "Proxy=bastion\r\n")
        .replace("FwdReqCount=0", "FwdReqCount=2");
        let imp = one(&text);
        assert_eq!(imp.saved_passwords, 1);
        assert_eq!(imp.unsupported_fields.len(), 4, "{imp:?}");
        assert!(!format!("{imp:?}").contains("SECRETBLOB"));

        let e = &one(&xsh("TELNET", "192.0.2.8", "23", "")).entries[0];
        assert_eq!((e.kind, e.user.as_deref()), (Kind::Telnet, None));
        for (text, kind) in [
            (xsh("SERIAL", "", "22", ""), "Serial"),
            (xsh("RLOGIN", "192.0.2.9", "513", ""), "RLOGIN"),
            (xsh("SSH", "-oProxyCommand=x", "22", ""), "SSH"),
            (xsh("SSH", "192.0.2.9", "70000", ""), "SSH"),
            (
                xsh("SSH", "192.0.2.9", "22", "UserName=root\r\n"),
                "malformed",
            ),
        ] {
            let imp = one(&text);
            assert!(imp.entries.is_empty(), "{kind}");
            assert_eq!(imp.skipped[0].kind, kind);
        }
    }

    #[test]
    fn other_files_are_refused_with_the_way_out() {
        let zip = parse_session("all", b"PK\x03\x04rest").expect_err("a zip");
        assert!(zip.to_string().contains("unpack"), "{zip}");
        assert!(parse_session("x", b"hello").is_err());
        assert!(parse_session("x", &vec![b'a'; MAX_SESSION_FILE_BYTES + 1]).is_err());
    }

    #[test]
    fn the_sessions_folder_keeps_its_sub_folders() {
        let dir = std::env::temp_dir().join(format!("myxterm-xshell-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lab = dir.join("Sessions").join("Lab").join("Core");
        std::fs::create_dir_all(&lab).expect("dir");
        let text = xsh("SSH", "192.0.2.7", "22", "");
        std::fs::write(lab.join("sw 1.xsh"), &text).expect("write");
        std::fs::write(lab.join("notes.txt"), "no").expect("write");
        std::fs::write(dir.join("Sessions").join("default.xsh"), &text).expect("write");
        std::fs::write(dir.join("Sessions").join("top.XSH"), &text).expect("write");
        let imp = parse_dir(&dir).expect("import");
        let _ = std::fs::remove_dir_all(&dir);
        let ids: Vec<&str> = imp.entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["xshell:Lab/Core/sw 1", "xshell:top"]);
        assert_eq!(imp.entries[0].folder, ["Lab", "Core"]);
    }
}
