//! `./script.sh`: Windows can start only programs, so what Unix does with the first line of a script is done here.

use std::io::{Error, Read as _};
use std::path::Path;

use brush_core::extensions::{DefaultProcessLauncher, ProcessLauncher};
use brush_core::processes::{ChildProcess, LaunchRequest};

use crate::start;

/// Starts programs, and scripts with the program that their first line names.
#[derive(Clone, Default)]
pub struct Starter;

impl ProcessLauncher for Starter {
    fn spawn(&self, mut request: LaunchRequest) -> Result<ChildProcess, Error> {
        if cfg!(windows)
            && !is_program(&request.program)
            && let Some(program) = start::this_program()
            && let Some(mut args) = interpreter(&request.working_dir.join(&request.program))
        {
            args.push(request.argv0.clone());
            args.append(&mut request.args);
            request.args = args;
            request.program.clone_from(program);
        }
        DefaultProcessLauncher.spawn(request)
    }
}

/// What Windows starts itself. Almost every command: no file is read for these.
fn is_program(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            ["exe", "com", "bat", "cmd"]
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
}

/// The arguments for this program that run the script at `path`; `None` if it isn't a script.
fn interpreter(path: &Path) -> Option<Vec<String>> {
    let mut start = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(512)
        .read_to_end(&mut start)
        .ok()?;
    let line = start.split(|&byte| byte == b'\n').next()?;
    if start.starts_with(b"MZ") || line.contains(&0) {
        return None;
    }
    let Some(line) = line.strip_prefix(b"#!") else {
        // Without such a line a shell runs it itself. `x.ps1` and `notes.txt` are something else.
        let ours = path
            .extension()
            .is_none_or(|extension| extension == "sh" || extension == "bash");
        return ours.then(|| vec!["sh".to_owned()]);
    };
    let line = std::str::from_utf8(line).ok()?.trim();
    let (program, argument) = line.split_once([' ', '\t']).unwrap_or((line, ""));
    let name = program.rsplit(['/', '\\']).next()?.to_owned();
    // As on Linux, all that follows the program is one argument.
    let argument = Some(argument.trim())
        .filter(|argument| !argument.is_empty())
        .map(str::to_owned);
    // `/usr/bin/python3`: found by name on the PATH, because there is no `/usr/bin` here.
    let mut args = if start::is_ours(name.as_ref()) {
        vec![name]
    } else {
        vec!["env".to_owned(), name]
    };
    if args[0] == "env" && args.len() == 1 {
        // `#!/usr/bin/env -S bash -e`: split here, so that env sees the command and finds ours.
        let words = argument.unwrap_or_default();
        args.extend(
            words
                .trim_start_matches("-S")
                .split_whitespace()
                .map(str::to_owned),
        );
    } else {
        args.extend(argument);
    }
    Some(args)
}
