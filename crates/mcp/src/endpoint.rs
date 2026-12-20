//! Where the app's agent endpoint is (design 4.2, 5.2; review R2-S7, R2-S8).
//!
//! The name is derived from the canonical data folder, so two portable copies, or a portable copy beside an installed
//! one, never collide. On Windows the pipe name also covers the user's SID and the Terminal Services session id (the
//! same user in two sessions); on macOS and Linux the socket lives in a per-user control directory that both sides check
//! before use: owned by the current user, mode 0700, not a symlink. Never a shared `/tmp` path without those checks.

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// Longest Unix socket path used (macOS allows 104 bytes including the terminator).
pub const SOCKET_PATH_MAX: usize = 100;

fn short_hash(parts: &[&[u8]]) -> String {
    let mut h = Sha256::new();
    h.update(b"myxterm-agents/1");
    for p in parts {
        h.update((p.len() as u32).to_le_bytes());
        h.update(p);
    }
    hex::encode(&h.finalize()[..10])
}

fn path_bytes(p: &Path) -> Vec<u8> {
    p.to_string_lossy().into_owned().into_bytes()
}

/// The Windows pipe name for this user, session and data folder.
pub fn pipe_name(user_sid: &str, session_id: u32, data_dir: &Path) -> String {
    format!(
        r"\\.\pipe\myxterm-agents-{}",
        short_hash(&[
            user_sid.as_bytes(),
            &session_id.to_le_bytes(),
            &path_bytes(data_dir)
        ])
    )
}

/// The socket file name inside the control directory.
pub fn socket_file_name(data_dir: &Path) -> String {
    format!("{}.sock", short_hash(&[&path_bytes(data_dir)]))
}

/// Candidate control directories, in order: `$XDG_RUNTIME_DIR/myxterm` (Linux, when set and absolute), the data
/// folder's `run/`, then a per-user folder in the OS temporary directory (only used when the others give a path too long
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
    v
}

/// The first candidate whose socket path fits [`SOCKET_PATH_MAX`].
pub fn socket_path(data_dir: &Path, candidates: &[PathBuf]) -> Option<PathBuf> {
    let name = socket_file_name(data_dir);
    candidates
        .iter()
        .map(|d| d.join(&name))
        .find(|p| p.as_os_str().len() <= SOCKET_PATH_MAX)
}

/// The socket both the app and the bridge use for `data_dir` (canonicalised when it exists, so two spellings of one
/// folder meet). `None` when no candidate gives a short enough path.
#[cfg(unix)]
pub fn default_socket_path(data_dir: &Path) -> Option<PathBuf> {
    let data = std::fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    let xdg = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    let candidates =
        control_dir_candidates(&data, xdg.as_deref(), &std::env::temp_dir(), current_uid());
    socket_path(&data, &candidates)
}

/// The pipe both the app and the bridge use for `data_dir` (canonicalised when it exists, so two spellings of one
/// folder meet): this user's SID, this logon session and the data folder (design 4.2, 5.2). `None` when Windows does
/// not tell the user or the session.
#[cfg(windows)]
pub fn default_pipe_name(data_dir: &Path) -> Option<String> {
    let data = std::fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    let user = myxterm_agent_pipe::current_user_sid().ok()?;
    let session = myxterm_agent_pipe::current_session_id().ok()?;
    Some(pipe_name(&user, session, &data))
}

/// Why a control directory is refused.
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
            DirProblem::Missing => write!(f, "the agents control folder does not exist"),
            DirProblem::NotADirectory => write!(f, "the agents control path is not a folder"),
            DirProblem::Symlink => write!(f, "the agents control folder is a symbolic link"),
            DirProblem::WrongOwner => {
                write!(f, "the agents control folder belongs to another user")
            }
            DirProblem::TooOpen(m) => {
                write!(f, "the agents control folder is not private (mode {m:o})")
            }
            DirProblem::Io(e) => write!(f, "can't check the agents control folder: {e}"),
        }
    }
}

/// Checks a control directory without following links: a directory, owned by `uid`, no group or other access.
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

/// Creates the control directory (0700) if missing, then checks it. Only the app does this; the bridge only checks.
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
    fn names_differ_per_data_folder_user_and_session() {
        let a = Path::new("/Users/u/Library/Application Support/MyXterm");
        let b = Path::new("/Volumes/USB/MyXterm-portable/data");
        assert_ne!(socket_file_name(a), socket_file_name(b));
        assert_eq!(socket_file_name(a), socket_file_name(a));
        assert_ne!(pipe_name("S-1-5-21-1", 1, a), pipe_name("S-1-5-21-2", 1, a));
        assert_ne!(pipe_name("S-1-5-21-1", 1, a), pipe_name("S-1-5-21-1", 2, a));
        assert_ne!(pipe_name("S-1-5-21-1", 1, a), pipe_name("S-1-5-21-1", 1, b));
        assert!(pipe_name("S-1-5-21-1", 1, a).starts_with(r"\\.\pipe\myxterm-agents-"));
    }

    #[test]
    fn long_data_folders_fall_back_to_a_shorter_candidate() {
        let long = PathBuf::from(format!(
            "/Users/{}/Library/Application Support/MyXterm",
            "u".repeat(80)
        ));
        let c = control_dir_candidates(&long, None, Path::new("/var/folders/ab/T"), 501);
        let p = socket_path(&long, &c).unwrap();
        assert!(p.starts_with("/var/folders/ab/T/myxterm-501"));
        assert!(p.as_os_str().len() <= SOCKET_PATH_MAX);
        let short = Path::new("/home/u/.local/share/myxterm");
        let c = control_dir_candidates(short, None, Path::new("/tmp"), 1000);
        assert!(
            socket_path(short, &c)
                .unwrap()
                .starts_with("/home/u/.local/share/myxterm/run")
        );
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
