//! Who started this helper. Without MyXterm it would be a screen server without bar and question, so it refuses a start by
//! mistake. It is no wall: a program that runs as the user can get around it (threat model V-10).

use std::path::Path;

/// The app's file, beside this one.
const APP: &str = if cfg!(windows) {
    "myxterm.exe"
} else {
    "myxterm"
};

/// Whether `parent` is the app that belongs to `own`: the file of that name in the same folder.
pub fn fits(parent: &Path, own: &Path) -> bool {
    let real = |p: &Path| p.canonicalize().ok();
    let (Some(parent), Some(own)) = (real(parent), real(own)) else {
        return false;
    };
    let name = parent.file_name().and_then(|n| n.to_str());
    name.is_some_and(|n| n.eq_ignore_ascii_case(APP)) && parent.parent() == own.parent()
}

pub fn is_the_app() -> bool {
    let Ok(own) = std::env::current_exe() else {
        return false;
    };
    path().is_some_and(|p| fits(&p, &own))
}

#[cfg(windows)]
fn path() -> Option<std::path::PathBuf> {
    myxterm_screen::win::parent()
}

#[cfg(target_os = "linux")]
fn path() -> Option<std::path::PathBuf> {
    std::fs::read_link(format!("/proc/{}/exe", std::os::unix::process::parent_id())).ok()
}

#[cfg(not(any(windows, target_os = "linux")))]
fn path() -> Option<std::path::PathBuf> {
    None
}
