//! Read-only Remmina import from `*.remmina` files (`~/.local/share/remmina`).
//!
//! Format: Remmina's own source (gitlab.com/Remmina/Remmina: `src/remmina_file.c`, `remmina_ssh.c`,
//! `remmina_ssh_plugin.c`, `remmina_protocol_widget.c`, `plugins/rdp/rdp_plugin.c`): a GKeyFile with one `[remmina]`
//! group; `name`, `group` (`/` between levels), `protocol`, `server` (`host`, `host:port`, `[v6]:port`), `username`,
//! `ssh_privatekey`, `ssh_tunnel_*`; a password is `.` (in the keyring) or encrypted.
//!
//! Security (REG-025, untrusted input): limits and checks as in [`crate::putty`]. Passwords are only counted. Commands
//! (`exec`, `precommand`, `postcommand`) are reported, never taken.

use crate::Kind;
use crate::putty::{
    Builder, Fields, Found, MAX_LINE_BYTES, MAX_SESSION_FILE_BYTES, checked, decode_text,
};
pub use crate::putty::{Import, ImportError, Skipped};
use crate::securecrt::{Files, walk};
use std::path::Path;

/// Reads every `.remmina` file of a folder.
pub fn parse_dir(dir: &Path) -> Result<Import, ImportError> {
    let mut b = Builder::default();
    let files = Files {
        ext: ".remmina",
        ignore: |_, _| false,
        read: |b, _, stem, text| session(b, stem, text),
    };
    walk(&mut b, dir, &mut Vec::new(), &files)?;
    Ok(b.finish())
}

/// Reads one `.remmina` file; `name` is the file name without the extension.
pub fn parse_session(name: &str, bytes: &[u8]) -> Result<Import, ImportError> {
    if bytes.len() > MAX_SESSION_FILE_BYTES {
        return Err(ImportError::TooLarge(MAX_SESSION_FILE_BYTES));
    }
    let text = decode_text(bytes);
    if !text.lines().any(|l| l.trim() == "[remmina]") {
        return Err(ImportError::Malformed(
            "not a Remmina connection file (.remmina)".into(),
        ));
    }
    let mut b = Builder::default();
    if b.admit() {
        session(&mut b, name, &text);
    }
    Ok(b.finish())
}

/// GKeyFile's escapes in a value.
fn unescape(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut chars = v.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some(o) => out.push(o),
            None => out.push('\\'),
        }
    }
    out
}

/// `host`, `host:port`, `[v6]`, `[v6]:port`; a bare IPv6 address has several colons and no port.
fn host_port(server: &str) -> (&str, &str) {
    if let Some((host, rest)) = server.strip_prefix('[').and_then(|r| r.split_once(']')) {
        return (host, rest.strip_prefix(':').unwrap_or(""));
    }
    match server.split_once(':') {
        Some((host, port)) if !port.contains(':') => (host, port),
        _ => (server, ""),
    }
}

fn session(b: &mut Builder, file: &str, text: &str) {
    let mut f = Fields::default();
    let mut ours = false;
    for line in text.lines().filter(|l| l.len() <= MAX_LINE_BYTES) {
        let line = line.trim_start();
        if line.starts_with('[') {
            ours = line.trim_end() == "[remmina]";
        } else if ours
            && !line.starts_with('#')
            && let Some((k, v)) = line.split_once('=')
        {
            f.insert(k.trim(), &unescape(v.trim()));
        }
    }
    let get = |k: &str| f.get(k).unwrap_or("").trim();
    let name = Some(get("name")).filter(|n| !n.is_empty()).unwrap_or(file);
    let folder: Vec<String> = (get("group").split('/').map(str::trim))
        .filter(|g| !g.is_empty())
        .map(str::to_string)
        .collect();
    let shown = crate::putty::shown_name(&folder, name);
    let critical = ["name", "group", "protocol", "server", "username"];
    if let Some(bad) = f.unusable(&critical) {
        return b.skip(&shown, "malformed", bad);
    }
    let protocol = get("protocol");
    let kind = match protocol.to_ascii_uppercase().as_str() {
        "SSH" | "SFTP" => Kind::Ssh,
        "RDP" => Kind::Rdp,
        "VNC" | "GVNC" => Kind::Vnc,
        "" => return b.skip(&shown, "malformed", "the connection has no protocol".into()),
        _ => {
            let kind = crate::putty::display_name(protocol);
            return b.skip(&shown, &kind, "MyXterm has no such connection".into());
        }
    };
    let (host, port) = host_port(get("server"));
    let tunnel = get("ssh_tunnel_enabled") == "1";
    if tunnel && get("ssh_tunnel_loopback") == "1" {
        let why = "it is reached through an SSH tunnel on the server itself; add it by hand";
        return b.skip(&shown, kind.name(), why.into());
    }
    let user = match (get("username"), get("domain")) {
        ("", _) if kind == Kind::Ssh => get("ssh_username").to_string(),
        (u, d) if kind == Kind::Rdp && !u.is_empty() && !d.is_empty() && !u.contains('@') => {
            format!("{d}\\{u}")
        }
        (u, _) => u.to_string(),
    };
    let found = Found {
        id: format!("remmina:{shown}"),
        folder: &folder,
        name,
        kind,
        host,
        user: &user,
        port,
    };
    let Some(mut e) = checked(b, found) else {
        return;
    };
    let key = get("ssh_privatekey");
    if kind == Kind::Ssh && !key.is_empty() {
        if key.starts_with('-') || key.chars().any(char::is_control) {
            b.unsupported(
                "private key path with control characters or a leading '-' (not imported)",
            );
        } else {
            e.identity_file = Some(key.to_string());
        }
    }
    if tunnel {
        b.unsupported("proxy or jump host was not imported (set it in MyXterm before you connect)");
    }
    if kind == Kind::Rdp && !get("gateway_server").is_empty() {
        crate::gateway::import(
            b,
            &mut e,
            get("gateway_server"),
            get("gateway_username"),
            get("gateway_domain"),
        );
    }
    if kind == Kind::Rdp && (!get("drive").is_empty() || !get("sharefolder").is_empty()) {
        b.unsupported("shared folders were not imported (add them in the session)");
    }
    if [
        "exec",
        "precommand",
        "postcommand",
        "ssh_tunnel_command_args",
    ]
    .iter()
    .any(|k| !get(k).is_empty())
    {
        b.unsupported("programs and commands of the connection were not imported");
    }
    if protocol.eq_ignore_ascii_case("SFTP") {
        b.unsupported(
            "SFTP connections became SSH sessions (their files open beside the terminal)",
        );
    }
    if !get("password").is_empty() || !get("ssh_tunnel_password").is_empty() {
        b.saved_password();
    }
    b.push(e);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import_tests::never_panics;

    const SSH: &str = "[remmina]\nname=edge\ngroup=Lab/Core\nprotocol=SSH\nserver=192.0.2.5:2200\n\
        username=ops\npassword=SECRET\nssh_privatekey=/home/u/.ssh/id_ed25519\nprecommand=rm -rf /tmp/x\n\
        ssh_tunnel_enabled=1\nssh_tunnel_server=jump.example.com:22\nssh_tunnel_password=.\n";
    const RDP: &str = "[remmina]\nname=win\\sbox\nprotocol=RDP\nserver=[2001:db8::1]:3390\n\
        username=admin\ndomain=CORP\ndrive=/home/u\n";

    #[test]
    fn connections_come_over() {
        let imp = parse_session("f", SSH.as_bytes()).expect("import");
        let e = &imp.entries[0];
        assert_eq!(e.folder, ["Lab", "Core"]);
        assert_eq!(
            (e.host.as_str(), e.port, e.user.as_deref()),
            ("192.0.2.5", Some(2200), Some("ops"))
        );
        assert_eq!(e.identity_file.as_deref(), Some("/home/u/.ssh/id_ed25519"));
        assert_eq!((e.jump.as_deref(), imp.saved_passwords), (None, 1));
        assert!(!format!("{imp:?}").contains("SECRET"));
        assert!(!format!("{imp:?}").contains("rm -rf"));
        let e = &parse_session("f", RDP.as_bytes()).expect("import").entries[0];
        assert_eq!(e.name, "win box");
        assert_eq!(
            (e.host.as_str(), e.port, e.user.as_deref()),
            ("2001:db8::1", Some(3390), Some("CORP\\admin"))
        );
        assert!(e.desktop.shared_folders.is_empty());
    }

    #[test]
    fn a_folder_and_hostile_files() {
        let dir = std::env::temp_dir().join(format!("myxterm-remmina-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(dir.join("a.remmina"), SSH).expect("write");
        std::fs::write(dir.join("b.remmina"), RDP).expect("write");
        std::fs::write(dir.join("notes.txt"), "no").expect("write");
        let imp = parse_dir(&dir);
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(imp.expect("folder").entries.len(), 2);
        assert!(parse_session("f", b"name=x").is_err());
        never_panics(SSH.as_bytes(), |b| drop(parse_session("f", b)));
    }
}
