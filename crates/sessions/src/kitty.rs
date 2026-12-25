//! Read-only KiTTY session import, where it differs from PuTTY ([`crate::putty`]).
//!
//! Format: KiTTY's own source (github.com/cyd01/KiTTY: `0.76b_My_PuTTY/windows/platform.h`, `windows/storage.c`,
//! `kitty_store.c`, `kitty.c`): PuTTY's value names under `HKCU\Software\9bis.com\KiTTY\Sessions` with a `Folder`
//! value of its own, or (portable) one file per session in `Sessions`, lines `Name\value\` with `%XX` escapes.
//!
//! Security (REG-025, untrusted input): as PuTTY. The saved password is only counted; the automatic command is
//! reported, never taken.

use crate::putty::{
    Builder, Fields, MAX_LINE_BYTES, MAX_SESSION_FILE_BYTES, check_name, decode_text,
    parse_reg_keys, putty_session, unescape_name,
};
pub use crate::putty::{Import, ImportError, Skipped};
use crate::securecrt::{Files, walk};
use std::path::Path;

pub(crate) const REG_MARK: &str = "\\software\\9bis.com\\kitty\\sessions\\";

/// Parses a registry export of KiTTY's sessions.
pub fn parse_reg(bytes: &[u8]) -> Result<Import, ImportError> {
    parse_reg_keys(bytes, REG_MARK, session)
}

/// Reads the portable `Sessions` folder; sub-folders become folders.
pub fn parse_dir(dir: &Path) -> Result<Import, ImportError> {
    let inner = dir.join("Sessions");
    let root = if inner.is_dir() { &inner } else { dir };
    let mut b = Builder::default();
    let files = Files {
        ext: "",
        ignore: |_, name| name.starts_with('.'),
        read: |b, folder, name, text| {
            if is_session_file(text) {
                let fields = fields(text);
                session_in(b, folder, name, &fields, false);
            } else {
                b.skip(name, "malformed", "not a KiTTY session file".into());
            }
        },
    };
    walk(&mut b, root, &mut Vec::new(), &files)?;
    Ok(b.finish())
}

/// Parses one portable session file.
pub fn parse_session(file_name: &str, bytes: &[u8]) -> Result<Import, ImportError> {
    if bytes.len() > MAX_SESSION_FILE_BYTES {
        return Err(ImportError::TooLarge(MAX_SESSION_FILE_BYTES));
    }
    let text = decode_text(bytes);
    if !is_session_file(&text) {
        return Err(ImportError::Malformed("not a KiTTY session file".into()));
    }
    let mut b = Builder::default();
    if b.admit() {
        session_in(&mut b, &[], file_name, &fields(&text), false);
    }
    Ok(b.finish())
}

pub(crate) fn is_session_file(text: &str) -> bool {
    text.lines()
        .any(|l| l.starts_with("HostName\\") && l.ends_with('\\'))
}

fn fields(text: &str) -> Fields {
    let mut f = Fields::default();
    for line in text.lines().filter(|l| l.len() <= MAX_LINE_BYTES) {
        if let Some((k, v)) = line.strip_suffix('\\').and_then(|l| l.split_once('\\')) {
            f.insert(k, &unescape_name(v));
        }
    }
    f
}

fn session(b: &mut Builder, name: &str, f: &Fields) {
    session_in(b, &[], name, f, true);
}

fn session_in(
    b: &mut Builder,
    folder: &[String],
    escaped_name: &str,
    f: &Fields,
    from_registry: bool,
) {
    let before = b.entries_len();
    putty_session(b, escaped_name, f, from_registry);
    if b.entries_len() == before {
        return;
    }
    let get = |k: &str| f.get(k).map_or("", str::trim);
    if !get("password").is_empty() {
        b.saved_password();
    }
    if !get("autocommand").is_empty() {
        b.unsupported("programs and commands of the connection were not imported");
    }
    let own = get("folder");
    let mut full = folder.to_vec();
    if !own.is_empty() && own != "Default" && check_name(own).is_ok() {
        full.push(own.to_string());
    }
    if let Some(e) = b.last_entry() {
        full.append(&mut e.folder);
        e.folder = full;
        let rest = e.id.strip_prefix("putty:").unwrap_or(&e.id);
        e.id = format!("kitty:{}", crate::putty::shown_name(folder, rest));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import_tests::never_panics;

    const REG: &str = "Windows Registry Editor Version 5.00\r\n\r\n\
        [HKEY_CURRENT_USER\\Software\\9bis.com\\KiTTY\\Sessions\\gw%201]\r\n\
        \"HostName\"=\"192.0.2.50\"\r\n\"PortNumber\"=dword:00000016\r\n\"Protocol\"=\"ssh\"\r\n\
        \"Folder\"=\"Lab\"\r\n\"Password\"=\"SECRET\"\r\n\"Autocommand\"=\"SECRETCMD\"\r\n";
    const FILE: &str = "HostName\\192.0.2.51\\\r\nPortNumber\\2222\\\r\nUserName\\ops\\\r\n\
        Protocol\\ssh\\\r\nFolder\\Default\\\r\nPassword\\SECRET\\\r\n";

    #[test]
    fn registry_and_portable_sessions() {
        let imp = parse_reg(REG.as_bytes()).expect("import");
        let e = &imp.entries[0];
        assert_eq!(
            (e.name.as_str(), e.host.as_str(), e.id.as_str()),
            ("gw 1", "192.0.2.50", "kitty:gw 1")
        );
        assert_eq!(e.folder, ["Lab"]);
        assert_eq!(imp.saved_passwords, 1);
        assert!(!format!("{imp:?}").contains("SECRET"), "{imp:?}");
        let imp = parse_session("my%20box", FILE.as_bytes()).expect("import");
        let e = &imp.entries[0];
        assert_eq!(
            (e.name.as_str(), e.port, e.user.as_deref()),
            ("my box", Some(2222), Some("ops"))
        );
        assert!(e.folder.is_empty());
        never_panics(REG.as_bytes(), |b| drop(parse_reg(b)));
        never_panics(FILE.as_bytes(), |b| drop(parse_session("x", b)));
    }
}
