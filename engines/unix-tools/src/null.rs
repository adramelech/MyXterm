//! `/dev/null` as an argument. Windows calls it `NUL`, and some commands can't open that ("Incorrect function"); they get
//! what is in it: nothing.

use std::ffi::{OsStr, OsString};

use crate::guards;

const NULL: &str = "/dev/null";

/// The commands for which a file called `-` is the standard input.
const READ_DASH: &[&str] = &[
    "cat",
    "cmp",
    "comm",
    "cut",
    "diff",
    "egrep",
    "fgrep",
    "fold",
    "grep",
    "head",
    "md5sum",
    "nl",
    "od",
    "paste",
    "sed",
    "sha1sum",
    "sha256sum",
    "sha512sum",
    "sort",
    "tac",
    "tail",
    "uniq",
    "wc",
];

/// `/dev/null`, or `NUL` when a command that started this one has already renamed it.
fn is_null(arg: &OsStr) -> bool {
    arg == NULL || arg.eq_ignore_ascii_case("nul")
}

/// Changes the arguments of `command` where it is needed. `Err`: there is nothing more to do, the status to leave with.
/// What comes back must live as long as the command runs.
pub fn device(
    command: &str,
    app: Option<fn() -> clap::Command>,
    args: &mut Vec<OsString>,
) -> Result<Option<EmptyFile>, i32> {
    // `cat /dev/stdin`: for these `-` is the same.
    if cfg!(windows) && READ_DASH.contains(&command) {
        for arg in args[1..].iter_mut().filter(|arg| *arg == "/dev/stdin") {
            *arg = "-".into();
        }
    }
    // diff knows the name itself and prints it in its header, as `patch` and git want it.
    if !cfg!(windows) || command == "diff" {
        return Ok(None);
    }
    if !args[1..]
        .iter()
        .any(|arg| is_null(arg) || arg.to_string_lossy().ends_with(NULL))
    {
        return Ok(None);
    }
    let mut empty = None;
    match command {
        "cat" | "head" | "ls" | "tail" | "touch" | "truncate" => {
            let Some(app) = app else { return Ok(None) };
            let Some(before) = guards::operands(app(), args) else {
                return Ok(None);
            };
            let nulls = before.iter().filter(|name| is_null(name)).count();
            if nulls > 0 {
                // Not the value of an option, as in `touch -r nul x`.
                let names: Vec<_> = before
                    .iter()
                    .filter(|name| is_null(name))
                    .cloned()
                    .collect();
                guards::take_out(args, &names);
                match command {
                    "ls" => (0..nulls).for_each(|_| println!("{NULL}")),
                    "tail" if before.len() == nulls && follows(args) => loop {
                        // `tail -f /dev/null`: waits until it is ended.
                        std::thread::park();
                    },
                    _ => {}
                }
                // Without a name they would read the keyboard or list this folder.
                if before.len() == nulls {
                    return Err(0);
                }
            }
        }
        "find" => {
            // Only the names to start from, which come before the first test.
            let end = args[1..]
                .iter()
                .position(|arg| {
                    arg.as_encoded_bytes().starts_with(b"-") || arg == "(" || arg == "!"
                })
                .map_or(args.len(), |position| position + 1);
            let places: Vec<OsString> = args.drain(1..end).collect();
            let (nulls, others): (Vec<_>, Vec<_>) =
                places.into_iter().partition(|arg| is_null(arg));
            nulls.iter().for_each(|_| println!("{NULL}"));
            if !nulls.is_empty() && others.is_empty() {
                return Err(0);
            }
            args.splice(1..1, others);
        }
        "cp" => {
            // The last one is the target, unless `-t` names it.
            let into = |arg: &OsString| {
                let arg = arg.to_string_lossy();
                arg.starts_with("--target")
                    || (arg.starts_with('-') && !arg.starts_with("--") && arg.contains('t'))
            };
            let last = args.len() - usize::from(!args[1..].iter().any(into));
            for arg in args[1..last].iter_mut().filter(|arg| is_null(arg)) {
                match empty.get_or_insert_with(EmptyFile::new) {
                    Ok(file) => *arg = file.0.clone().into(),
                    Err(err) => {
                        eprintln!("cp: cannot make an empty file: {err}");
                        return Err(1);
                    }
                }
            }
        }
        _ => {}
    }
    for arg in &mut args[1..] {
        if arg == NULL {
            *arg = "NUL".into();
        } else if let Some(option) = arg
            .to_str()
            .and_then(|arg| arg.strip_suffix(NULL))
            .filter(|option| option.ends_with('='))
        {
            // `dd of=/dev/null`, `--file=/dev/null`
            *arg = format!("{option}NUL").into();
        }
    }
    Ok(empty.and_then(Result::ok))
}

fn follows(args: &[OsString]) -> bool {
    args.iter().filter_map(|arg| arg.to_str()).any(|arg| {
        arg.starts_with("--follow")
            || (arg.starts_with('-') && !arg.starts_with("--") && arg.contains(['f', 'F']))
    })
}

/// An empty file that lives as long as the command.
#[derive(Debug)]
pub struct EmptyFile(std::path::PathBuf);

impl EmptyFile {
    fn new() -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!("myxterm-unix-empty-{}", std::process::id()));
        // Never a file that is already there.
        std::fs::File::create_new(&path)?;
        Ok(Self(path))
    }
}

impl Drop for EmptyFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
