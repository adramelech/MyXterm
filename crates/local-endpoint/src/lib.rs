//! What MyXterm's local endpoints share: the one for AI agents (MCP-001, `docs/design/MCP_SERVER.md` 4.2, 5.2) and the
//! one that opens sessions in the running window (discussion #464, `docs/design/OPEN_IN_RUNNING_464.md`).
//!
//! Names come from the canonical data folder, so two portable copies, or a portable copy beside an installed one, never
//! collide; each endpoint has its own hash domain, so no name of one is a name of the other. On macOS and Linux the
//! socket lives in a per-user control folder that both sides check before use: owned by the current user, mode 0700,
//! not a symlink. Never a shared `/tmp` path without those checks. Windows uses named pipes (`myxterm-agent-pipe`).

#![forbid(unsafe_code)]

mod lock;
#[cfg(unix)]
mod socket;

pub use lock::Lock;
#[cfg(unix)]
pub use socket::{OwnedSocket, peer_uid};

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// Longest Unix socket path used (macOS allows 104 bytes including the terminator).
pub const SOCKET_PATH_MAX: usize = 100;

/// The name part of an endpoint: `domain` (which endpoint, and its version) and each part with its length.
pub fn short_hash(domain: &str, parts: &[&[u8]]) -> String {
    let mut h = Sha256::new();
    h.update(domain.as_bytes());
    for p in parts {
        h.update((p.len() as u32).to_le_bytes());
        h.update(p);
    }
    hex::encode(&h.finalize()[..10])
}

pub fn path_bytes(p: &Path) -> Vec<u8> {
    p.to_string_lossy().into_owned().into_bytes()
}

/// The data folder as both sides name it: canonical when it exists, so two spellings of one folder meet.
pub fn canonical(data_dir: &Path) -> PathBuf {
    std::fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf())
}

/// Candidate control folders, in order: `$XDG_RUNTIME_DIR/myxterm` (Linux, when set and absolute), the data
/// folder's `run/`, then a per-user folder in the OS temporary folder (only used when the others give a path too long
/// for a socket; it gets the same checks).
pub fn control_dir_candidates(
    data_dir: &Path,
    xdg_runtime: Option<&Path>,
    temp: &Path,
    uid: u32,
) -> Vec<PathBuf> {
    let mut v = Vec::new();
    if cfg!(target_os = "linux")
        && let Some(x) = xdg_runtime.filter(|x| x.is_absolute())
    {
        v.push(x.join("myxterm"));
    }
    v.push(data_dir.join("run"));
    v.push(temp.join(format!("myxterm-{uid}")));
    // The Mac App Store edition: both folders above lie deep in the app's container, where a path is too long for a
    // socket. `<container>/Data/s` is the shortest place the app may write to.
    if cfg!(target_os = "macos")
        && let Some(data) = data_dir.ancestors().find(|a| {
            a.ends_with("Data")
                && (a.ancestors().nth(2)).is_some_and(|c| c.ends_with("Library/Containers"))
        })
    {
        v.push(data.join("s"));
    }
    v
}

/// The socket `name` in the first candidate where its path fits [`SOCKET_PATH_MAX`].
pub fn socket_path(name: &str, candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates
        .iter()
        .map(|d| d.join(name))
        .find(|p| p.as_os_str().len() <= SOCKET_PATH_MAX)
}

/// Where the socket `name` of `data_dir` (already [`canonical`]) is for this process.
#[cfg(unix)]
pub fn default_socket_path(data_dir: &Path, name: &str) -> Option<PathBuf> {
    let xdg = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    let candidates = control_dir_candidates(
        data_dir,
        xdg.as_deref(),
        &std::env::temp_dir(),
        current_uid(),
    );
    socket_path(name, &candidates)
}

/// Why a control folder is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirProblem {
    Missing,
    NotADirectory,
    Symlink,
    WrongOwner,
    TooOpen(u32),
    Io(String),
}

impl std::fmt::Display for DirProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DirProblem::Missing => write!(f, "the control folder does not exist"),
            DirProblem::NotADirectory => write!(f, "the control path is not a folder"),
            DirProblem::Symlink => write!(f, "the control folder is a symbolic link"),
            DirProblem::WrongOwner => write!(f, "the control folder belongs to another user"),
            DirProblem::TooOpen(m) => write!(f, "the control folder is not private (mode {m:o})"),
            DirProblem::Io(e) => write!(f, "can't check the control folder: {e}"),
        }
    }
}

/// Checks a control folder without following links: a folder, owned by `uid`, no group or other access.
#[cfg(unix)]
pub fn check_control_dir(dir: &Path, uid: u32) -> Result<(), DirProblem> {
    use std::os::unix::fs::MetadataExt;
    let m = match std::fs::symlink_metadata(dir) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(DirProblem::Missing),
        Err(e) => return Err(DirProblem::Io(e.to_string())),
    };
    if m.file_type().is_symlink() {
        return Err(DirProblem::Symlink);
    }
    if !m.is_dir() {
        return Err(DirProblem::NotADirectory);
    }
    if m.uid() != uid {
        return Err(DirProblem::WrongOwner);
    }
    let mode = m.mode() & 0o777;
    if mode & 0o077 != 0 {
        return Err(DirProblem::TooOpen(mode));
    }
    Ok(())
}

/// Creates the control folder (0700) if missing, then checks it. Only the serving app does this; clients only check.
#[cfg(unix)]
pub fn ensure_control_dir(dir: &Path, uid: u32) -> Result<(), DirProblem> {
    use std::os::unix::fs::DirBuilderExt;
    match std::fs::symlink_metadata(dir) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some(parent) = dir.parent() {
                std::fs::create_dir_all(parent).map_err(|e| DirProblem::Io(e.to_string()))?;
            }
            match std::fs::DirBuilder::new().mode(0o700).create(dir) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(DirProblem::Io(e.to_string())),
            }
        }
        Err(e) => return Err(DirProblem::Io(e.to_string())),
    }
    check_control_dir(dir, uid)
}

/// The current effective user id.
#[cfg(unix)]
pub fn current_uid() -> u32 {
    nix::unistd::geteuid().as_raw()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_data_folders_fall_back_to_a_shorter_candidate() {
        let name = "0123456789abcdef0123.sock";
        let long = PathBuf::from(format!(
            "/Users/{}/Library/Application Support/MyXterm",
            "u".repeat(80)
        ));
        let c = control_dir_candidates(&long, None, Path::new("/var/folders/ab/T"), 501);
        let p = socket_path(name, &c).unwrap();
        assert!(p.starts_with("/var/folders/ab/T/myxterm-501"));
        assert!(p.as_os_str().len() <= SOCKET_PATH_MAX);
        let short = Path::new("/home/u/.local/share/myxterm");
        let c = control_dir_candidates(short, None, Path::new("/tmp"), 1000);
        assert!(
            socket_path(name, &c)
                .unwrap()
                .starts_with("/home/u/.local/share/myxterm/run")
        );
    }

    #[test]
    fn a_domain_and_every_part_count() {
        let h = short_hash("a/1", &[b"x", b"yz"]);
        assert_eq!(h.len(), 20);
        assert_eq!(h, short_hash("a/1", &[b"x", b"yz"]));
        for other in [
            short_hash("b/1", &[b"x", b"yz"]),
            short_hash("a/1", &[b"xy", b"z"]),
            short_hash("a/1", &[b"xyz"]),
        ] {
            assert_ne!(h, other);
        }
    }

    #[cfg(unix)]
    #[test]
    fn control_dir_checks() {
        use std::os::unix::fs::PermissionsExt;
        let uid = current_uid();
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("run");
        assert_eq!(check_control_dir(&d, uid), Err(DirProblem::Missing));
        ensure_control_dir(&d, uid).unwrap();
        check_control_dir(&d, uid).unwrap();
        assert_eq!(check_control_dir(&d, uid + 1), Err(DirProblem::WrongOwner));
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o750)).unwrap();
        assert_eq!(check_control_dir(&d, uid), Err(DirProblem::TooOpen(0o750)));
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700)).unwrap();
        let link = t.path().join("link");
        std::os::unix::fs::symlink(&d, &link).unwrap();
        assert_eq!(check_control_dir(&link, uid), Err(DirProblem::Symlink));
        let f = t.path().join("file");
        std::fs::write(&f, b"").unwrap();
        assert_eq!(check_control_dir(&f, uid), Err(DirProblem::NotADirectory));
    }
}
