//! `myxterm-unix.exe`: a Unix shell for Windows with its commands, all in one program (TOOL-105, ADR-0023).
//!
//! ```text
//! myxterm-unix.exe                    the shell
//! myxterm-unix.exe -c 'ls | wc -l'    the shell, one command line
//! myxterm-unix.exe grep x file        one of the commands
//! ```
//!
//! Inside the shell a command name starts this same program again with the name as the first argument. Programs that
//! start others by name (`find -exec`, `xargs`, `env`, `timeout`) do the same, see [`start`].

mod applets;
mod console;
mod files;
mod guards;
mod helper;
mod input;
mod null;
mod rm;
mod script;
mod shell;
mod small;
mod start;

use std::ffi::OsString;

fn main() {
    start::only_full_paths();
    let mut args = std::env::args_os();
    let program = args.next().unwrap_or_default();
    let mut rest: Vec<OsString> = args.collect();
    let code = match rest.first().and_then(|name| name.to_str()) {
        Some("sh" | "bash") => {
            let name = rest.remove(0);
            shell::run(name, rest)
        }
        Some(name) if applets::find(name).is_some() => applets::run(rest),
        _ => shell::run(program, rest),
    };
    std::process::exit(code);
}
