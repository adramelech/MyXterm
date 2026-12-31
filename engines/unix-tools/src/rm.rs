//! `rm -r` of a folder. uutils goes through it by path on Windows: between its look at a subfolder and its next step another
//! user could put a junction there, and `rm` would empty the folder that the junction leads to. Here each folder is opened
//! once and all goes through that handle (`std::fs::remove_dir_all`).
//!
//! What this can't do is left to uutils: questions for each file, and naming every file that can't be deleted. In a window
//! with an administrator's rights that second try isn't made.

use std::ffi::OsString;
use std::io::{IsTerminal as _, Write as _};
use std::path::Path;

use crate::guards;

/// Deletes the folders among the operands and takes them out of `args`. Gives the status so far, and whether something is
/// left for uutils.
pub fn folders(app: clap::Command, args: &mut Vec<OsString>) -> (i32, bool) {
    folders_as(app, args, elevated())
}

fn folders_as(app: clap::Command, args: &mut Vec<OsString>, elevated: bool) -> (i32, bool) {
    // An unusable command line is for uutils to complain about.
    let Ok(matches) = app.clone().try_get_matches_from(args.iter()) else {
        return (0, true);
    };
    let flag = |id: &str| matches!(matches.try_get_one::<bool>(id), Ok(Some(true)));
    let asks = flag("prompt-always")
        || flag("prompt-once")
        || matches.try_contains_id("interactive").unwrap_or(false);
    let force = flag("force");
    let person = std::io::stdin().is_terminal();
    if !flag("recursive")
        || asks
        || (!elevated && (flag("verbose") || flag("progress") || (person && !force)))
    {
        return (0, true);
    }
    let mut status = 0;
    let mut done = Vec::new();
    let operands = guards::operands(app, args).unwrap_or_default();
    for operand in &operands {
        let shown = operand.to_string_lossy();
        let bare = shown.trim_end_matches(['/', '\\']);
        // A whole drive (with --no-preserve-root), `.` and `..` are for uutils to allow or refuse; a link to a folder
        // isn't a folder, and `link/` is for uutils, too.
        let folder = Path::new(bare);
        if bare.is_empty()
            || operand.to_str().is_none()
            || guards::is_root(&shown)
            || matches!(bare.rsplit(['/', '\\']).next(), Some("." | ".."))
            || !std::fs::symlink_metadata(folder).is_ok_and(|it| it.is_dir())
        {
            continue;
        }
        if elevated && person && !force && !yes(bare) {
            done.push(operand.clone());
            continue;
        }
        match std::fs::remove_dir_all(folder) {
            Ok(()) => {
                if flag("verbose") {
                    println!("removed directory '{bare}'");
                }
            }
            Err(_) if !elevated => continue,
            Err(err) => {
                eprintln!("rm: cannot remove all of '{bare}': {err}");
                status = 1;
            }
        }
        done.push(operand.clone());
    }
    guards::take_out(args, &done);
    (status, done.is_empty() || done.len() < operands.len())
}

fn yes(folder: &str) -> bool {
    eprint!("rm: delete '{folder}' and all that is in it, with an administrator's rights? [y/N] ");
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer).is_ok() && answer.trim_start().starts_with(['y', 'Y'])
}

/// Whether this process has an administrator's rights.
fn elevated() -> bool {
    #[cfg(windows)]
    return check_elevation::is_elevated().unwrap_or(true);
    #[cfg(not(windows))]
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same for both kinds of window; only one of them can be had in a test run.
    #[test]
    fn folders_go_and_links_stay() {
        for elevated in [false, true] {
            let place = tempfile::tempdir().expect("a folder");
            let path = |name: &str| place.path().join(name);
            std::fs::create_dir_all(path("a/b/c")).expect("folders");
            std::fs::write(path("a/b/file"), "x").expect("a file");
            std::fs::write(path("file"), "x").expect("a file");
            let mut args: Vec<OsString> = vec!["rm".into(), "-rf".into()];
            args.extend(["a", "file", "missing"].map(|name| path(name).into_os_string()));
            let left = folders_as(uu_rm::uu_app(), &mut args, elevated);
            assert_eq!(left, (0, true));
            assert!(!path("a").exists() && path("file").exists());
            assert_eq!(args.len(), 4, "{args:?}");

            // Refused by uutils, so it must see them.
            for name in [".", "..", "a/.."] {
                let mut args: Vec<OsString> = ["rm", "-rf", name].map(Into::into).into();
                assert_eq!(folders_as(uu_rm::uu_app(), &mut args, elevated), (0, true));
                assert_eq!(args.len(), 3);
            }
            let mut args: Vec<OsString> = vec!["rm".into(), "-ri".into(), path("").into()];
            assert_eq!(folders_as(uu_rm::uu_app(), &mut args, elevated), (0, true));
            assert!(place.path().exists());
        }
    }
}
