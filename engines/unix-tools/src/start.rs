//! What to start for a command name: our own commands live in this program, so no `grep.exe` exists to be found.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::sync::OnceLock;

/// The full path of this program.
pub fn this_program() -> Option<&'static PathBuf> {
    static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    PATH.get_or_init(|| std::env::current_exe().ok()).as_ref()
}

/// Takes the entries of PATH away that aren't full paths: with `.`, `bin` or nothing between two `;` in it, any name that
/// is typed could start a file of the current folder. Every command of ours starts here, so the programs that `env`,
/// `xargs`, `find -exec`, `timeout` and awk look for are found by the same rule, whatever the shell's PATH says by then.
pub fn only_full_paths() {
    let Some(path) = std::env::var_os("PATH") else {
        return;
    };
    let (kept, dropped): (Vec<PathBuf>, Vec<PathBuf>) =
        std::env::split_paths(&path).partition(|entry| entry.is_absolute());
    if dropped.is_empty() {
        return;
    }
    if let Ok(path) = std::env::join_paths(kept) {
        // SAFETY: the first thing that `main` does; no other thread is there that could read the environment.
        unsafe { std::env::set_var("PATH", path) };
    }
    let named = dropped.iter().filter(|entry| !entry.as_os_str().is_empty());
    let _ = DROPPED.set(named.cloned().collect());
}

/// What [`only_full_paths`] has taken away; the shell tells it to the person once. An empty entry isn't worth a word.
pub static DROPPED: OnceLock<Vec<PathBuf>> = OnceLock::new();

/// Whether `name`, as typed, is one of our commands. A path (`./grep`, `C:/x/grep`) never is.
pub fn is_ours(name: &OsStr) -> bool {
    name.to_str()
        .is_some_and(|name| matches!(name, "sh" | "bash") || crate::applets::find(name).is_some())
}

/// The program and the first argument to start for `name`, if it is one of our commands.
pub fn own_command(name: &OsStr) -> Option<(OsString, OsString)> {
    let program = this_program().filter(|_| is_ours(name))?;
    Some((program.into(), name.to_owned()))
}

/// Rewrites the arguments of `env` or `timeout` so that they start our own command: `timeout 5 grep x` becomes
/// `timeout 5 C:\…\myxterm-unix.exe grep x`. `operands` is the id of the trailing arguments in `app`, and `skip` says
/// which of them come before the command (`A=1` for env).
pub fn rewrite(
    args: &mut Vec<OsString>,
    app: clap::Command,
    operands: &str,
    skip: impl Fn(&OsStr) -> bool,
) {
    // An unusable command line is for the command itself to complain about.
    let Ok(matches) = app.try_get_matches_from(args.iter()) else {
        return;
    };
    let Ok(Some(values)) = matches.try_get_raw(operands) else {
        return;
    };
    let values: Vec<&OsStr> = values.collect();
    let Some(position) = values.iter().position(|value| !skip(value)) else {
        return;
    };
    let index = args.len() - values.len() + position;
    // The operands are the end of the command line; anything else means that we read it wrongly.
    if args.get(index).map(OsString::as_os_str) != Some(values[position]) {
        return;
    }
    if let Some((program, name)) = own_command(values[position]) {
        args[index] = name;
        args.insert(index, program);
    }
}
