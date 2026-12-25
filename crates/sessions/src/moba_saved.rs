//! The saved passwords of a MobaXterm file, still encrypted (VAULT-103, `docs/design/MOBAXTERM_SECRETS_IMPORT.md`):
//! `[Credentials]` and `[Passwords]` of `MobaXterm.ini`, or the registry keys `C` and `P` that an installed MobaXterm
//! uses instead (`PasswordsInRegistry=1`), from an exported `.reg` file. Nothing here decrypts anything.
//!
//! - `[Credentials]` / `C`: `name=user:value`. A session names one as `[name]` in its user field
//!   ([`crate::mobaxterm::MobaImport::refs`]).
//! - `[Passwords]` / `P`: `name=value`, a password for one login on one host ([`ssh_name`]); the entry `mobauser@mobaserver` tells whether a master password is right.
//! - `M` (the remembered master password), `SessionP` and `[Sesspass]` are never read.
//!
//! Untrusted input: never panics; bounded lines and counts; errors carry nothing of the file.

use crate::mobaxterm::{MAX_LINE_BYTES, decode_escapes};
use crate::putty::{RegValue, decode_text, reg_value, skip_continuations};
use std::collections::BTreeMap;

/// Largest file read for passwords.
pub const MAX_FILE_BYTES: usize = 16 * 1024 * 1024;
/// Entries read from one file, both kinds together.
pub const MAX_ITEMS: usize = 10_000;
/// The entry of the password list that the master password is checked with.
pub const CHECK_NAME: &str = "mobauser@mobaserver";

/// The name MobaXterm 26.7 saves an SSH password under, measured with an SSH session, one that asked for the user name
/// and an SFTP session. It writes the same password again as `user@host`. Names are composed and compared, never taken
/// apart: what an unknown one means isn't guessed.
pub fn ssh_name(user: &str, host: &str, port: u16) -> String {
    format!("ssh{port}:{user}@{host}")
}

/// One entry of `[Credentials]`.
#[derive(Clone, PartialEq, Eq)]
pub struct Named {
    pub user: String,
    /// As in the file: encrypted, or empty.
    pub value: String,
}

/// What a file holds. Values are as in the file; none is readable without the master password.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Saved {
    /// By name. The first of two equal names counts, as MobaXterm reads them.
    pub credentials: BTreeMap<String, Named>,
    /// How many entries `[Passwords]` has besides the check entry.
    pub passwords: usize,
    /// Those entries, by their exact name ([`ssh_name`]). The first of two equal names counts.
    pub hosts: BTreeMap<String, String>,
    /// The value of [`CHECK_NAME`].
    pub check: Option<String>,
    /// `PasswordsInRegistry` of the `.ini`: the passwords are in the registry, not here.
    pub in_registry: bool,
    /// Lines that weren't read: too long, too many, or not an entry.
    pub unread: usize,
}

impl std::fmt::Debug for Saved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Saved({} credentials, {} passwords)",
            self.credentials.len(),
            self.passwords
        )
    }
}

/// Why a `.reg` file isn't taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegError {
    TooLarge,
    /// Not a registry export.
    NotReg,
    /// It holds other keys than MobaXterm's: more of the registry than this import should see.
    OtherKeys,
    /// No MobaXterm key with passwords in it.
    NoPasswords,
}

impl Saved {
    /// The credential a session calls `name`.
    pub fn credential_named(&self, name: &str) -> Option<&Named> {
        self.credentials.get(&name.to_lowercase())
    }

    pub fn is_empty(&self) -> bool {
        self.credentials.is_empty() && self.passwords == 0
    }

    fn len(&self) -> usize {
        self.credentials.len() + self.passwords
    }

    fn credential(&mut self, name: &str, value: &str) {
        let name = decode_escapes(name.trim());
        // `user:value`. A value never holds a colon, so a second one belongs to the user name: which part is which
        // wasn't measured, so the entry is left out rather than split wrongly.
        let parts = value.trim().split_once(':').filter(|(u, v)| {
            !u.trim().is_empty() && !v.contains(':') && !u.chars().any(char::is_control)
        });
        match parts {
            Some((user, sealed)) if !name.is_empty() && self.len() < MAX_ITEMS => {
                // As Windows reads .ini keys and registry values: in any case, and the first one counts.
                (self.credentials.entry(name.to_lowercase())).or_insert_with(|| Named {
                    user: decode_escapes(user.trim()),
                    value: sealed.trim().to_string(),
                });
            }
            _ => self.unread += 1,
        }
    }

    fn password(&mut self, name: &str, value: &str) {
        if name.trim().eq_ignore_ascii_case(CHECK_NAME) {
            self.check.get_or_insert_with(|| value.trim().to_string());
        } else if self.len() < MAX_ITEMS {
            self.passwords += 1;
            (self.hosts.entry(decode_escapes(name.trim())))
                .or_insert_with(|| value.trim().to_string());
        } else {
            self.unread += 1;
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Credentials,
    Passwords,
    Misc,
    Other,
}

/// The saved passwords of the text of a `MobaXterm.ini`.
pub fn from_ini(text: &str) -> Saved {
    let mut out = Saved::default();
    let mut part = Part::Other;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    for raw in text.lines() {
        if raw.len() > MAX_LINE_BYTES {
            if matches!(part, Part::Credentials | Part::Passwords) {
                out.unread += 1;
            }
            continue;
        }
        let line = raw.trim();
        if line.is_empty() || line.starts_with(';') {
            continue;
        }
        if let Some(h) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            part = match h.trim().to_ascii_lowercase().as_str() {
                "credentials" => Part::Credentials,
                "passwords" => Part::Passwords,
                "misc" => Part::Misc,
                _ => Part::Other,
            };
            continue;
        }
        // The value's own padding is `=` too: the first one ends the name.
        let entry = line.split_once('=');
        match (part, entry) {
            (Part::Credentials, Some((k, v))) => out.credential(k, v),
            (Part::Passwords, Some((k, v))) => out.password(k, v),
            (Part::Misc, Some((k, v))) => {
                if k.trim().eq_ignore_ascii_case("PasswordsInRegistry") {
                    out.in_registry = v.trim() == "1";
                }
            }
            (Part::Credentials | Part::Passwords, None) => out.unread += 1,
            _ => {}
        }
    }
    out
}

/// The saved passwords of an exported MobaXterm registry key. A file with other programs' keys in it is refused.
pub fn from_reg(bytes: &[u8]) -> Result<Saved, RegError> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(RegError::TooLarge);
    }
    let text = decode_text(bytes);
    let mut lines = text.lines().peekable();
    let header = lines.by_ref().map(str::trim).find(|l| !l.is_empty());
    if !header.is_some_and(|h| {
        let h = h.trim_start_matches('\u{feff}');
        h.eq_ignore_ascii_case("Windows Registry Editor Version 5.00")
            || h.eq_ignore_ascii_case("REGEDIT4")
    }) {
        return Err(RegError::NotReg);
    }
    let mut out = Saved::default();
    let mut part = Part::Other;
    while let Some(raw) = lines.next() {
        let line = raw.trim();
        let continued = line.ends_with('\\') && !line.starts_with('[');
        if line.starts_with('[') {
            part = reg_part(line).ok_or(RegError::OtherKeys)?;
            continue;
        }
        let wanted = matches!(part, Part::Credentials | Part::Passwords);
        if wanted && raw.len() > MAX_LINE_BYTES {
            out.unread += 1;
        } else if wanted && !line.is_empty() && !line.starts_with(';') {
            match (part, reg_value(line)) {
                (Part::Credentials, Some((k, RegValue::Str(v)))) => out.credential(&k, &v),
                (Part::Passwords, Some((k, RegValue::Str(v)))) => out.password(&k, &v),
                _ => out.unread += 1,
            }
        }
        skip_continuations(&mut lines, continued);
    }
    if out.is_empty() && out.check.is_none() {
        return Err(RegError::NoPasswords);
    }
    Ok(out)
}

/// Which of MobaXterm's keys a `[HKEY…]` header is; `None` for a key of another program.
fn reg_part(line: &str) -> Option<Part> {
    let key = line
        .strip_prefix('[')?
        .strip_suffix(']')?
        .to_ascii_lowercase();
    let rest = match key.strip_prefix("hkey_current_user\\") {
        Some(r) => r,
        // An administrator's export of another user's key.
        None => key.strip_prefix("hkey_users\\")?.split_once('\\')?.1,
    };
    let below = rest.strip_prefix("software\\mobatek")?;
    match below {
        "\\mobaxterm\\c" => Some(Part::Credentials),
        "\\mobaxterm\\p" => Some(Part::Passwords),
        "" => Some(Part::Other),
        b if b.starts_with('\\') => Some(Part::Other),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const V: &str = "_@J2wN0TuZSV+zcGVRxY4M99ineXDc4tr4dtR5GsFPsS";
    const C: &str = "_@wcU0YKY+IiMtxEFWBMSQOCgU5eNlnZRzud3ERl4Q2q/XaGZcXdu6M=";

    #[test]
    fn an_ini_file() {
        let text = format!(
            "\u{feff}[Misc]\r\nPasswordsInRegistry=1\r\n[Bookmarks]\r\nroot@x=not a password\r\n\
             [Passwords]\r\nMobauser@Mobaserver={C}\r\nssh22:a@b={V}\r\n\
             [Credentials]\r\nswitches=admin:{V}\r\nswitches=other:{V}\r\nempty=bob:\r\nodd=a:b:{V}\r\n\
             nobody=:{V}\r\nno value\r\nwith__PIPE__bar=LAB\\ops:{V}\r\n\
             [Sesspass]\r\nX=Y\r\n"
        );
        let s = from_ini(&text);
        assert_eq!(s.check.as_deref(), Some(C), "with its padding");
        assert_eq!((s.passwords, s.unread, s.in_registry), (1, 3, true));
        assert_eq!(
            s.hosts.get(&ssh_name("a", "b", 22)).map(String::as_str),
            Some(V)
        );
        let names: Vec<&str> = s.credentials.keys().map(String::as_str).collect();
        assert_eq!(names, ["empty", "switches", "with|bar"]);
        let first = &s.credentials["switches"];
        assert!(first.user == "admin" && first.value == V);
        assert!(s.credentials["empty"].value.is_empty());
        assert_eq!(s.credentials["with|bar"].user, "LAB\\ops");
        assert_eq!(format!("{s:?}"), "Saved(3 credentials, 1 passwords)");
        assert!(from_ini("[Misc]\nPasswordsInRegistry=1\n").in_registry);
        assert!(from_ini("no sections").is_empty());
    }

    fn reg(body: &str) -> Vec<u8> {
        let text = format!("Windows Registry Editor Version 5.00\r\n\r\n{body}");
        let mut out = vec![0xFF, 0xFE];
        out.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        out
    }

    const ROOT: &str = "HKEY_CURRENT_USER\\Software\\Mobatek\\MobaXterm";

    #[test]
    fn a_registry_export() {
        let body = format!(
            "[{ROOT}]\r\n\"SessionP\"=\"1982\"\r\n\r\n\
             [{ROOT}\\C]\r\n\"with \\\"quotes\\\"\"=\"LAB\\\\ops:{V}\"\r\n\"number\"=dword:00000001\r\n\
             \"blob\"=hex:00,01,\\\r\n  02,\\\r\n  03\r\n\"last\"=\"u:{V}\"\r\n\r\n\
             [{ROOT}\\M]\r\n\"Administrator@PC\"=\"AQAAA\"\r\n\r\n\
             [{ROOT}\\P]\r\n\"mobauser@mobaserver\"=\"{C}\"\r\n\"x\"=\"{V}\"\r\n\r\n\
             [{ROOT}\\P\\deeper]\r\n\"y\"=\"{V}\"\r\n"
        );
        let s = from_reg(&reg(&body)).expect("read");
        assert_eq!(s.check.as_deref(), Some(C));
        assert_eq!((s.passwords, s.unread), (1, 2));
        assert_eq!(s.credentials["with \"quotes\""].user, "LAB\\ops");
        assert!(s.credentials.contains_key("last") && s.credentials.len() == 2);
    }

    #[test]
    fn only_a_mobaxterm_key_is_taken() {
        let c = format!("[{ROOT}\\C]\r\n\"a\"=\"u:{V}\"\r\n");
        assert!(from_reg(&reg(&c)).is_ok());
        let parent = format!("[HKEY_CURRENT_USER\\Software\\Mobatek]\r\n{c}");
        assert!(from_reg(&reg(&parent)).is_ok());
        let user = c.replace("HKEY_CURRENT_USER", "HKEY_USERS\\S-1-5-21-1");
        assert!(from_reg(&reg(&user)).is_ok());
        for other in [
            "[HKEY_CURRENT_USER\\Software]",
            "[HKEY_CURRENT_USER\\Software\\Mobatek2\\MobaXterm\\C]",
            "[HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY]",
            "[HKEY_LOCAL_MACHINE\\Software\\Mobatek\\MobaXterm\\C]",
            "[-HKEY_CURRENT_USER\\Software\\Mobatek\\MobaXterm\\C]",
            "[",
        ] {
            let r = from_reg(&reg(&format!("{c}\r\n{other}\r\n")));
            assert_eq!(r, Err(RegError::OtherKeys), "{other}");
        }
        assert_eq!(from_reg(b"[Misc]\nx=1"), Err(RegError::NotReg));
        assert_eq!(from_reg(b""), Err(RegError::NotReg));
        assert_eq!(
            from_reg(&reg(&format!("[{ROOT}]\r\n"))),
            Err(RegError::NoPasswords)
        );
        assert_eq!(
            from_reg(&vec![0; MAX_FILE_BYTES + 1]),
            Err(RegError::TooLarge)
        );
    }

    #[test]
    fn the_counts_are_bounded_and_nothing_panics() {
        let mut text = String::from("[Credentials]\n");
        for i in 0..MAX_ITEMS + 5 {
            text.push_str(&format!("n{i}=u:{V}\n"));
        }
        text.push_str(&format!("long=u:{}\n", "A".repeat(MAX_LINE_BYTES)));
        let s = from_ini(&text);
        assert_eq!((s.credentials.len(), s.unread), (MAX_ITEMS, 6));

        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        const BITS: [&str; 12] = [
            "[Credentials]",
            "[Passwords]",
            "\n",
            "=",
            ":",
            "\"",
            "\\",
            "[",
            "]",
            "é",
            "a",
            "hex:\\\n",
        ];
        for _ in 0..3_000 {
            let mut t = String::new();
            for _ in 0..(x % 60) {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                t.push_str(BITS[(x % 12) as usize]);
            }
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
            let _ = from_ini(&t);
            let _ = from_reg(&reg(&format!("[{ROOT}\\C]\r\n{t}")));
        }
    }
}
