//! Where the app's agent endpoint is (design 4.2, 5.2; review R2-S7, R2-S8).
//!
//! The name is derived from the canonical data folder, so two portable copies, or a portable copy beside an installed
//! one, never collide. On Windows the pipe name also covers the user's SID and the Terminal Services session id (the
//! same user in two sessions); on macOS and Linux the socket lives in a per-user control directory that both sides check
//! before use: owned by the current user, mode 0700, not a symlink. Never a shared `/tmp` path without those checks.

#[cfg(unix)]
pub use myxterm_local_endpoint::{check_control_dir, current_uid, ensure_control_dir};
use myxterm_local_endpoint::{path_bytes, short_hash};
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;

const DOMAIN: &str = "myxterm-agents/1";

/// The Windows pipe name for this user, session and data folder.
pub fn pipe_name(user_sid: &str, session_id: u32, data_dir: &Path) -> String {
    format!(
        r"\\.\pipe\myxterm-agents-{}",
        short_hash(
            DOMAIN,
            &[
                user_sid.as_bytes(),
                &session_id.to_le_bytes(),
                &path_bytes(data_dir)
            ]
        )
    )
}

/// The socket file name inside the control directory.
pub fn socket_file_name(data_dir: &Path) -> String {
    format!("{}.sock", short_hash(DOMAIN, &[&path_bytes(data_dir)]))
}

/// The socket both the app and the bridge use for `data_dir` (canonicalised when it exists, so two spellings of one
/// folder meet). `None` when no candidate gives a short enough path.
#[cfg(unix)]
pub fn default_socket_path(data_dir: &Path) -> Option<PathBuf> {
    let data = myxterm_local_endpoint::canonical(data_dir);
    myxterm_local_endpoint::default_socket_path(&data, &socket_file_name(&data))
}

/// The pipe both the app and the bridge use for `data_dir` (canonicalised when it exists, so two spellings of one
/// folder meet): this user's SID, this logon session and the data folder (design 4.2, 5.2). `None` when Windows does
/// not tell the user or the session.
#[cfg(windows)]
pub fn default_pipe_name(data_dir: &Path) -> Option<String> {
    let data = myxterm_local_endpoint::canonical(data_dir);
    let user = myxterm_agent_pipe::current_user_sid().ok()?;
    let session = myxterm_agent_pipe::current_session_id().ok()?;
    Some(pipe_name(&user, session, &data))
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
}
