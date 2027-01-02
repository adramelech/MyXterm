//! Read-only Xshell session import (SESS-133): one `.xsh` file, or the `Sessions` folder with its sub-folders
//! ([`parse_dir`], [`parse_session`]). An exported `.xts` is a ZIP of the same files; it has to be unpacked first.
//!
//! A `.xsh` file is an INI file, in the ANSI code page up to version 5 and in UTF-16 since version 6. Names measured in a
//! file that Xshell 5 wrote: `[CONNECTION]` Host, Port, Protocol; `[CONNECTION:AUTHENTICATION]` UserName, UserKey,
//! Password; `[CONNECTION:PROXY]` Proxy; `[CONNECTION:SSH]` Compression, ForwardX11, FwdReqCount.
//!
//! Port forwards, measured in files of Xshell 8: `FwdReqCount` rules `FwdReq_<n>_…` with `Incoming` (0 = local,
//! 2 = SOCKS), `Port`, `Host` and `HostPort`. No other value of `Incoming` was measured, so such a rule is reported, not
//! guessed. All of them listen on this computer only, whatever `Source` and `LocalOnly` say, and the import card names
//! them ([`crate::ImportPreview::forwards`]).
//!
//! `UserKey` is the key's name in Xshell's own key store, not a path: [`Import::stored_keys`]. It counts only while
//! sign-in with a key is on: `AuthMethodList` holds method and switch as two digits, `11` is a key, switched on. The serial values are positions in Xshell's lists
//! (`BaudRate=6`) that we haven't measured, so serial sessions are skipped instead of guessed. `Proxy` names a proxy or a
//! jump host defined elsewhere in Xshell: reported.
//!
//! Security (REG-025, untrusted input): limits and checks as in [`crate::putty`]. A saved password of an SSH or Remote
//! Desktop session is handed on encrypted, as it is in the file ([`Import::sealed`]). Not that of a session with a proxy or
//! a jump host: without it the same address can be another machine. Those and the others that stay behind are named
//! ([`Import::passwords_left`]).

use crate::putty::{
    Builder, Fields, Found, MAX_LINE_BYTES, MAX_SESSION_FILE_BYTES, checked, decode_text,
    shown_name,
};
pub use crate::putty::{Import, ImportError, PasswordLeft, Skipped};
use crate::securecrt::{Files, walk};
use crate::{ForwardKind, Kind, MAX_SESSION_FORWARDS, SessionForward, validate_forwards};
use myxterm_xshell_secrets::Sealed;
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
    const PROXY: &str = "connection:proxy|proxy";
    let f = fields(text);
    let get = |k: &str| f.get(k).unwrap_or("");
    let shown = shown_name(folder, name);
    if let Some(bad) = f.unusable(&[HOST, PORT, PROTOCOL, USER]) {
        return b.skip(&shown, "malformed", bad);
    }
    let kind = match get(PROTOCOL).to_ascii_uppercase().as_str() {
        "SSH" => Kind::Ssh,
        "TELNET" => Kind::Telnet,
        "RDP" => Kind::Rdp,
        "SERIAL" => {
            let why = "MyXterm can't read Xshell's serial settings yet; add the session by hand";
            return b.skip(&shown, "Serial", why.into());
        }
        "" => return b.skip(&shown, "malformed", "the session has no protocol".into()),
        other => {
            let why = "only SSH, Telnet and RDP sessions are imported from Xshell";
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
    let direct = matches!(
        get(PROXY).to_ascii_lowercase().as_str(),
        "" | "none" | "<none>"
    );
    if !direct {
        b.unsupported("proxy or jump host was not imported (set it in MyXterm before you connect)");
    }
    const PASSWORD: &str = "connection:authentication|password";
    const METHODS: &str = "connection:authentication|authmethodlist";
    const PROFILE: &str = "connection:authentication|useauthprofile";
    if !get(PASSWORD).is_empty() {
        let methods = f.get(METHODS);
        let why = if kind == Kind::Telnet {
            Err(PasswordLeft::Telnet)
        } else if !direct {
            Err(PasswordLeft::Proxy)
        } else if get(PROFILE) == "1" {
            Err(PasswordLeft::Profile)
        } else if methods.is_some_and(|m| !m.split(',').any(|m| m.trim() == "01")) {
            Err(PasswordLeft::Off)
        } else if e.user.is_none() {
            Err(PasswordLeft::NoUser)
        } else if f.unusable(&[PASSWORD, PROXY, METHODS, PROFILE]).is_some() {
            Err(PasswordLeft::Unclear)
        } else {
            Sealed::parse(get(PASSWORD)).ok_or(PasswordLeft::Unclear)
        };
        match why {
            Ok(sealed) => b.sealed(&e.id, sealed),
            Err(why) => b.password_left(why, &shown),
        }
    }
    if kind == Kind::Ssh {
        let on = |k: &str| get(k) == "1";
        e.ssh.compression = on("connection:ssh|compression");
        e.ssh.x11 = on("connection:ssh|forwardx11");
        let key = get("connection:authentication|userkey");
        let methods = f.get("connection:authentication|authmethodlist");
        if get("connection:authentication|useauthprofile") == "1" {
            b.unsupported("sign-in by an authentication profile of Xshell: its user, key and password were not imported");
        } else if !key.is_empty() && methods.is_none_or(|m| m.split(',').any(|m| m.trim() == "11"))
        {
            let passphrase = !get("connection:authentication|passphrase").is_empty();
            b.stored_key(&e.id, key, passphrase);
        } else if !key.is_empty() {
            b.unsupported("private key: sign-in with a key is turned off in the session");
        }
        e.ssh.forwards = forwards(b, &f);
    }
    b.push(e);
}

/// The session's port forwards that MyXterm can run; what is left out is reported once per session. A line above
/// [`MAX_LINE_BYTES`] was never read ([`fields`]), so a count in one is as good as not there.
fn forwards(b: &mut Builder, f: &Fields) -> Vec<SessionForward> {
    const COUNT: &str = "connection:ssh|fwdreqcount";
    if f.unusable(&[COUNT]).is_some() {
        b.unsupported(
            "port forwardings: the file gives two numbers of them, or one that is too long",
        );
        return Vec::new();
    }
    let count = match f.get(COUNT).unwrap_or("") {
        "" => 0,
        n => n.parse().unwrap_or(usize::MAX),
    };
    if count > MAX_SESSION_FORWARDS {
        b.unsupported("port forwardings after the 16th");
    }
    let mut out: Vec<SessionForward> = Vec::new();
    let mut dropped = false;
    for i in 0..count.min(MAX_SESSION_FORWARDS) {
        let key = |k: &str| format!("connection:ssh|fwdreq_{i}_{k}");
        let get = |k: &str| f.get(&key(k)).unwrap_or("");
        let port = |k: &str| get(k).parse::<u16>().unwrap_or(0);
        let (kind, to_host, to_port) = match get("incoming") {
            "0" => (ForwardKind::Local, get("host"), port("hostport")),
            // A SOCKS rule may still have a destination; it means nothing there.
            "2" => (ForwardKind::Dynamic, "", 0),
            _ => {
                dropped = true;
                continue;
            }
        };
        out.push(SessionForward {
            kind,
            bind: "127.0.0.1".into(),
            port: port("port"),
            to_host: to_host.into(),
            to_port,
            network: false,
        });
        let twice = f.unusable(
            &["incoming", "port", "host", "hostport"]
                .map(key)
                .each_ref()
                .map(String::as_str),
        );
        if twice.is_some() || validate_forwards(&out).is_err() {
            out.pop();
            dropped = true;
        }
    }
    if dropped {
        b.unsupported("port forwarding of another kind, with a bad address or listed twice");
    }
    out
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
        .replace("FwdReqCount=0", "FwdReqCount=1\r\nFwdReq_0_Incoming=1");
        let imp = one(&text);
        let left = [(PasswordLeft::Proxy, "gw".to_string())];
        assert_eq!(imp.passwords_left, left);
        assert_eq!(imp.unsupported_fields.len(), 2, "{imp:?}");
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
    fn rdp_comes_in_without_the_ssh_settings() {
        let text = xsh(
            "RDP",
            "192.0.2.10",
            "3389",
            "UserKey=id_ops\r\nPassword=SECRETBLOB\r\n",
        )
        .replace("UserName=ops", r"UserName=EXAMPLE\ops")
        .replace("ForwardX11=0", "ForwardX11=1")
        .replace(
            "FwdReqCount=0",
            "FwdReqCount=1\r\nFwdReq_0_Incoming=2\r\nFwdReq_0_Port=1080",
        );
        let imp = one(&text);
        let e = &imp.entries[0];
        assert_eq!(
            (e.kind, e.host.as_str(), e.port, e.user.as_deref()),
            (Kind::Rdp, "192.0.2.10", Some(3389), Some(r"EXAMPLE\ops"))
        );
        assert!(e.ssh == crate::SshOptions::default());
        assert_eq!(imp.passwords_left.len(), 1);
    }

    #[test]
    fn a_key_counts_only_while_sign_in_with_a_key_is_on() {
        let keys = |more: &str| {
            let imp = one(&xsh("SSH", "192.0.2.7", "22", more));
            (imp.stored_keys, imp.unsupported_fields.len())
        };
        let ops = vec![("xshell:gw".to_string(), "ops".to_string())];
        assert_eq!(keys("UserKey=ops\r\n"), (ops.clone(), 0));
        let on = keys("UserKey=ops\r\nAuthMethodList=00,11,20,30\r\n");
        assert_eq!(on, (ops, 0));
        let off = keys("UserKey=ops\r\nAuthMethodList=01,10,20,30\r\n");
        assert_eq!(off, (Vec::new(), 1));
        assert_eq!(keys("UserKey=\r\n"), (Vec::new(), 0));
        // The profile has a key of its own; the one in the file isn't used.
        let profile = keys("UserKey=ops\r\nUseAuthProfile=1\r\n");
        assert_eq!(profile, (Vec::new(), 1));
        let saved = |more: &str| {
            let imp = one(&xsh("SSH", "192.0.2.7", "22", more));
            assert!(!format!("{imp:?}").contains("SECRETBLOB"));
            imp.key_passphrases
        };
        assert_eq!(saved("UserKey=ops\r\nPassphrase=SECRETBLOB\r\n"), 1);
        assert_eq!(saved("UserKey=ops\r\nPassphrase=\r\n"), 0);
    }

    #[test]
    fn a_password_is_handed_on_sealed_unless_its_way_is_lost() {
        // Written by Xshell 8.0 for a made-up session.
        const VALUE: &str = "1QZPbMkJYYV10vekr/sWOtlfNZP0xvmwW4moEFv80mBBBZZH1j23WJU=";
        let saved = |protocol: &str, more: &str, proxy: &str| {
            let text = xsh(protocol, "192.0.2.7", "22", &format!("Password={more}\r\n"));
            let imp = one(&text.replace("Proxy=\r\n", &format!("Proxy={proxy}\r\n")));
            assert!(!format!("{imp:?}").contains(VALUE));
            assert_eq!(imp.saved_passwords, 0);
            let left: Vec<_> = imp.passwords_left.into_iter().map(|(why, _)| why).collect();
            (imp.sealed.len(), left)
        };
        let handed_on = (1, Vec::new());
        let left = |why| (0, vec![why]);
        assert_eq!(saved("SSH", VALUE, ""), handed_on);
        assert_eq!(saved("RDP", VALUE, "<None>"), handed_on);
        assert_eq!(saved("SSH", VALUE, "bastion"), left(PasswordLeft::Proxy));
        assert_eq!(saved("TELNET", VALUE, ""), left(PasswordLeft::Telnet));
        let with = |more: &str| saved("SSH", &format!("{VALUE}\r\n{more}"), "");
        assert_eq!(with("AuthMethodList=01,10,20,30"), handed_on);
        assert_eq!(with("AuthMethodList=00,11,20,30"), left(PasswordLeft::Off));
        assert_eq!(with("UseAuthProfile=0"), handed_on);
        assert_eq!(with("UseAuthProfile=1"), left(PasswordLeft::Profile));
        // Two answers to one question: none is taken.
        for twice in ["Password=other", "UseAuthProfile=0\r\nUseAuthProfile=1"] {
            assert_eq!(with(twice), left(PasswordLeft::Unclear), "{twice}");
        }
        assert_eq!(saved("SSH", VALUE, "\r\nProxy=bastion").0, 0);
        assert_eq!(
            saved("SSH", "bm90IG9uZQ==", ""),
            left(PasswordLeft::Unclear)
        );
        assert_eq!(saved("SSH", "", ""), (0, Vec::new()));
        let text = xsh("SSH", "192.0.2.7", "22", &format!("Password={VALUE}\r\n"));
        let user = text
            .lines()
            .find(|l| l.starts_with("UserName="))
            .expect("a user");
        let imp = one(&text.replace(user, "UserName="));
        assert!(imp.sealed.is_empty(), "{imp:?}");
        assert_eq!(imp.passwords_left[0].0, PasswordLeft::NoUser);
    }

    /// An SSH session with these lines about forwards.
    fn with_forwards(count: &str, lines: &str) -> Import {
        let text = xsh("SSH", "192.0.2.7", "22", "");
        one(&text.replace("FwdReqCount=0", &format!("{lines}FwdReqCount={count}")))
    }

    #[test]
    fn local_and_socks_forwards_listen_on_this_computer_only() {
        let imp = with_forwards(
            "2",
            "FwdReq_0_Incoming=0\r\nFwdReq_0_LocalOnly=0\r\nFwdReq_0_Source=0.0.0.0\r\nFwdReq_0_Port=8443\r\n\
             FwdReq_0_Host=db.example\r\nFwdReq_0_HostPort=443\r\n\
             FwdReq_1_Incoming=2\r\nFwdReq_1_Port=1080\r\nFwdReq_1_Host=\r\nFwdReq_1_HostPort=1080\r\n",
        );
        let f = &imp.entries[0].ssh.forwards;
        let labels: Vec<String> = f.iter().map(SessionForward::label).collect();
        assert_eq!(labels, ["L 8443 → db.example:443", "D 1080 (SOCKS)"]);
        assert!(f.iter().all(|f| f.loopback() && !f.network), "{f:?}");
        assert!(imp.unsupported_fields.is_empty(), "{imp:?}");
    }

    #[test]
    fn forwards_that_stay_behind_are_said() {
        let rule = |n: usize, incoming: &str, port: &str, host: &str| {
            format!(
                "FwdReq_{n}_Incoming={incoming}\r\nFwdReq_{n}_Port={port}\r\nFwdReq_{n}_Host={host}\r\n\
                 FwdReq_{n}_HostPort=80\r\n"
            )
        };
        let good = rule(0, "0", "8080", "web");
        for bad in [
            rule(1, "1", "9000", "localhost"),
            rule(1, "", "9000", "web"),
            rule(1, "0", "0", "web"),
            rule(1, "0", "70000", "web"),
            rule(1, "0", "9000", "-oProxyCommand=x"),
            rule(1, "0", "9000", ""),
            rule(1, "2", "8080", ""),
            rule(1, "0", "9000", "web") + "FwdReq_1_Host=other\r\n",
        ] {
            let imp = with_forwards("2", &format!("{good}{bad}"));
            assert_eq!(imp.entries[0].ssh.forwards.len(), 1, "{bad}");
            assert_eq!(imp.unsupported_fields.len(), 1, "{bad}");
            assert!(imp.unsupported_fields[0].starts_with("port forwarding"));
        }
        let many: String = (0..20)
            .map(|n| rule(n, "0", &(8000 + n).to_string(), "web"))
            .collect();
        for count in ["20", "4000000000", "99999999999999999999999", "x"] {
            let imp = with_forwards(count, &many);
            assert_eq!(imp.entries[0].ssh.forwards.len(), MAX_SESSION_FORWARDS);
            assert_eq!(
                imp.unsupported_fields,
                ["port forwardings after the 16th (1 session)"]
            );
        }
    }

    #[test]
    fn two_counts_of_forwards_bring_none() {
        let rules = "FwdReq_0_Incoming=2\r\nFwdReq_0_Port=1080\r\n";
        let same = with_forwards("1", &format!("{rules}FwdReqCount=1\r\n"));
        assert_eq!(same.entries[0].ssh.forwards.len(), 1);
        let long = "1".repeat(5000);
        for (first, then) in [
            ("1", "0"),
            ("0", "1"),
            ("1", "2"),
            (&long, "1"),
            ("1", &long),
        ] {
            let imp = with_forwards(then, &format!("{rules}FwdReqCount={first}\r\n"));
            assert_eq!(imp.entries.len(), 1, "the session itself comes");
            assert!(imp.entries[0].ssh.forwards.is_empty(), "{imp:?}");
            assert_eq!(
                imp.unsupported_fields,
                [
                    "port forwardings: the file gives two numbers of them, or one that is too long (1 session)"
                ]
            );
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
