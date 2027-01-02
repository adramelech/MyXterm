//! Which program wrote a chosen file or folder, told by what is in it (the name is only used where the content can't
//! say: none so far), and its import. MobaXterm is only recognised: the app reads it itself, with the code page the
//! user picks.

use crate::putty::{
    Import, ImportError, MAX_FILE_BYTES, MAX_SESSION_FILE_BYTES, decode_text, read_bounded,
};
use crate::{
    csv, electerm, kitty, mremoteng, putty, rdcman, rdm, rdp_file, remmina, securecrt, superputty,
};
use crate::{tabby, windterm, xshell};
use std::path::Path;

/// What a file or folder was recognised as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Program {
    MobaXterm,
    Putty,
    Kitty,
    SuperPutty,
    SecureCrt,
    Xshell,
    WindTerm,
    MRemoteNg,
    Remmina,
    Tabby,
    Electerm,
    Rdp,
    RdcMan,
    Rdm,
    Csv,
}

#[derive(Debug)]
pub enum Read {
    /// A MobaXterm file, as read.
    MobaXterm(Vec<u8>),
    Sessions(Program, Import),
}

const UNKNOWN: &str =
    "MyXterm doesn't recognise this as a file or folder of a program it imports from";

fn unknown() -> ImportError {
    ImportError::Malformed(UNKNOWN.into())
}

/// The program a file's content belongs to. `text` is the whole file.
pub fn of_text(text: &str) -> Option<Program> {
    let head: String = text.chars().take(4096).collect();
    let start = head.trim_start_matches('\u{FEFF}').trim_start();
    let line = |want: &str| text.lines().any(|l| l.trim().eq_ignore_ascii_case(want));
    if start.starts_with('<') {
        let has = |tag: &str| head.contains(tag);
        return if has("<mrng:Connections") || has("<Connections") {
            Some(Program::MRemoteNg)
        } else if has("<ArrayOfSessionData") {
            Some(Program::SuperPutty)
        } else if has("<VanDyke") {
            Some(Program::SecureCrt)
        } else if has("<RDCMan") {
            Some(Program::RdcMan)
        } else {
            None
        };
    }
    if start.starts_with("Windows Registry Editor") || start.starts_with("REGEDIT4") {
        let lower = text.to_ascii_lowercase();
        return Some(if lower.contains(kitty::REG_MARK) {
            Program::Kitty
        } else {
            Program::Putty
        });
    }
    if line("[remmina]") {
        return Some(Program::Remmina);
    }
    if line("[CONNECTION]") {
        return Some(Program::Xshell);
    }
    if line("[Bookmarks]") || head.contains("[Bookmarks_") {
        return Some(Program::MobaXterm);
    }
    if start.starts_with('[') || start.starts_with('{') {
        return Some(if head.contains("\"session.") {
            Program::WindTerm
        } else if text.contains(rdm::MARK) {
            Program::Rdm
        } else {
            Program::Electerm
        });
    }
    if rdp_file::is_rdp(text) {
        return Some(Program::Rdp);
    }
    if kitty::is_session_file(text) {
        return Some(Program::Kitty);
    }
    if text
        .lines()
        .any(|l| l == "profiles:" || l == "profiles: []" || l == "encrypted: true")
    {
        return Some(Program::Tabby);
    }
    let header = text.lines().find(|l| !l.trim().is_empty())?;
    header
        .to_ascii_lowercase()
        .split([',', ';', '\t'])
        .any(|c| {
            matches!(
                c.trim().trim_matches('"'),
                "host" | "hostname" | "hostname/ip" | "address" | "ip"
            )
        })
        .then_some(Program::Csv)
}

fn file(path: &Path) -> Result<Read, ImportError> {
    let io = |e| ImportError::Io(path.to_path_buf(), e);
    let bytes = read_bounded(path, MAX_FILE_BYTES)
        .map_err(io)?
        .ok_or(ImportError::TooLarge(MAX_FILE_BYTES))?;
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    let program = of_text(&decode_text(&bytes)).ok_or_else(unknown)?;
    let import = match program {
        Program::MobaXterm => return Ok(Read::MobaXterm(bytes)),
        Program::Putty => putty::parse_reg(&bytes),
        Program::Kitty if kitty::is_session_file(&decode_text(&bytes)) => {
            let file = path.file_name().unwrap_or_default().to_string_lossy();
            kitty::parse_session(&file, &bytes)
        }
        Program::Kitty => kitty::parse_reg(&bytes),
        Program::SuperPutty => superputty::parse(&bytes),
        Program::SecureCrt => securecrt::parse_xml(&bytes),
        Program::Xshell => xshell::parse_session(&name, &bytes),
        Program::WindTerm => windterm::parse(&bytes),
        Program::MRemoteNg => mremoteng::parse(&bytes),
        Program::Remmina => remmina::parse_session(&name, &bytes),
        Program::Tabby => tabby::parse(&bytes),
        Program::Electerm => electerm::parse(&bytes),
        Program::Rdp => rdp_file::parse_session(&name, &bytes),
        Program::RdcMan => rdcman::parse(&bytes),
        Program::Rdm => rdm::parse(&bytes),
        Program::Csv => csv::parse(&bytes),
    };
    Ok(Read::Sessions(program, import?))
}

/// How far a folder is looked into to tell whose it is.
const LOOK_DEPTH: usize = 4;
const LOOK_FILES: usize = 200;

/// The program of the first session file found in a folder.
fn of_dir(dir: &Path, depth: usize, left: &mut usize) -> Option<Program> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .ok()?
        .take(LOOK_FILES)
        .filter_map(|e| Some(e.ok()?.path()))
        .collect();
    names.sort();
    let mut folders = Vec::new();
    for path in names {
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            folders.push(path);
            continue;
        }
        if !meta.is_file() || *left == 0 {
            continue;
        }
        *left -= 1;
        let Ok(Some(bytes)) = read_bounded(&path, MAX_SESSION_FILE_BYTES) else {
            continue;
        };
        let text = decode_text(&bytes);
        if let Some(p @ (Program::Remmina | Program::Rdp | Program::Xshell | Program::Kitty)) =
            of_text(&text)
        {
            return Some(p);
        }
        let has = |start: &str| text.lines().any(|l| l.starts_with(start));
        if has("S:\"Hostname\"=") {
            return Some(Program::SecureCrt);
        }
        if has("HostName=") {
            return Some(Program::Putty);
        }
    }
    if depth == 0 {
        return None;
    }
    folders.iter().find_map(|f| of_dir(f, depth - 1, left))
}

/// Reads whatever the user chose.
pub fn read(path: &Path) -> Result<Read, ImportError> {
    if !path.is_dir() {
        return file(path);
    }
    let mut left = LOOK_FILES;
    let program = of_dir(path, LOOK_DEPTH, &mut left).ok_or_else(unknown)?;
    let import = match program {
        Program::Remmina => remmina::parse_dir(path),
        Program::Rdp => rdp_file::parse_dir(path),
        Program::Xshell => xshell::parse_dir(path),
        Program::Kitty => kitty::parse_dir(path),
        Program::SecureCrt => securecrt::parse_ini_dir(path),
        _ => putty::parse_unix_dir(path),
    };
    Ok(Read::Sessions(program, import?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn told_by_content() {
        for (text, want) in [
            (
                "<?xml version=\"1.0\"?>\n<mrng:Connections>",
                Program::MRemoteNg,
            ),
            ("<ArrayOfSessionData>", Program::SuperPutty),
            ("<RDCMan programVersion=\"2.7\">", Program::RdcMan),
            ("<VanDyke version=\"3.0\">", Program::SecureCrt),
            ("[remmina]\nname=a", Program::Remmina),
            ("[CONNECTION]\nHost=h", Program::Xshell),
            ("[Bookmarks]\nSubRep=", Program::MobaXterm),
            ("[{\"session.protocol\":\"SSH\"}]", Program::WindTerm),
            ("{\"bookmarks\":[]}", Program::Electerm),
            (
                "{\"Connections\":[{\"ConnectionType\":\"RDPConfigured\"}]}",
                Program::Rdm,
            ),
            ("full address:s:h", Program::Rdp),
            ("HostName\\h\\", Program::Kitty),
            ("version: 7\nprofiles:\n  - type: ssh", Program::Tabby),
            ("Label,Hostname/IP,Port", Program::Csv),
            (
                "Windows Registry Editor Version 5.00\n[HKEY_CURRENT_USER\\Software\\9bis.com\\KiTTY\\Sessions\\a]",
                Program::Kitty,
            ),
        ] {
            assert_eq!(of_text(text), Some(want), "{text}");
        }
        for text in ["", "hello", "<html>", "PK\u{3}\u{4}", "\0\0\0"] {
            assert_eq!(of_text(text), None, "{text:?}");
        }
    }

    #[test]
    fn a_file_with_any_name_and_a_folder() {
        let dir = std::env::temp_dir().join(format!("myxterm-detect-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("in/lab")).expect("dir");
        let rdp = "full address:s:192.0.2.70\r\n";
        std::fs::write(dir.join("in/lab/a.rdp"), rdp).expect("write");
        std::fs::write(dir.join("some.dat"), rdp).expect("write");
        let one = read(&dir.join("some.dat"));
        let folder = read(&dir.join("in"));
        std::fs::remove_dir_all(&dir).ok();
        for r in [one, folder] {
            match r.expect("read") {
                Read::Sessions(Program::Rdp, i) => assert_eq!(i.entries.len(), 1),
                other => panic!("{other:?}"),
            }
        }
    }
}
