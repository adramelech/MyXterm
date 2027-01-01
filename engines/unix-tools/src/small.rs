//! Small commands that uutils doesn't have, or not on Windows: which, clear and stat.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::start;

pub fn clear(_: Vec<OsString>) -> i32 {
    // To the first line, the screen, the lines above it.
    print!("\x1b[H\x1b[2J\x1b[3J");
    0
}

/// Prints what would start: a name for our own commands (they have no file), otherwise the path.
pub fn which(args: Vec<OsString>) -> i32 {
    let all = args[1..].iter().any(|arg| arg == "-a");
    let names = args[1..].iter().filter(|arg| *arg != "-a" && *arg != "--");
    let mut status = 0;
    for name in names {
        let mut found = Vec::new();
        if start::is_ours(name) {
            found.push(name.to_string_lossy().into_owned());
        }
        if all || found.is_empty() {
            found.extend(
                on_path(Path::new(name))
                    .into_iter()
                    .map(|path| path.to_string_lossy().replace('\\', "/")),
            );
        }
        if !all {
            found.truncate(1);
        }
        if found.is_empty() {
            eprintln!("which: no {} in the PATH", name.to_string_lossy());
            status = 1;
        }
        found.iter().for_each(|path| println!("{path}"));
    }
    status
}

/// The programs called `name` in the folders of PATH. The current folder isn't one of them.
fn on_path(name: &Path) -> Vec<PathBuf> {
    let endings = if cfg!(windows) {
        &["", ".exe", ".com", ".bat", ".cmd"][..]
    } else {
        &[""]
    };
    let with_endings = |place: &Path| -> Vec<PathBuf> {
        endings
            .iter()
            .map(|ending| {
                let mut file = place.as_os_str().to_owned();
                file.push(ending);
                PathBuf::from(file)
            })
            .filter(|file| file.is_file())
            .collect()
    };
    if name.components().count() > 1 {
        return with_endings(name);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .filter(|folder| folder.is_absolute())
        .flat_map(|folder| with_endings(&folder.join(name)))
        .collect()
}

const STAT_USAGE: &str = "usage: stat [-L] [-c format | --printf=format] file ...";

pub fn stat(args: Vec<OsString>) -> i32 {
    let mut follow = false;
    let mut format: Option<(String, bool)> = None;
    let mut files = Vec::new();
    let mut rest = args[1..].iter();
    while let Some(arg) = rest.next() {
        let text = arg.to_string_lossy();
        match text.as_ref() {
            "-L" | "--dereference" => follow = true,
            "-c" | "--format" => match rest.next() {
                Some(value) => format = Some((value.to_string_lossy().into_owned(), true)),
                None => {
                    eprintln!("stat: {text} needs a format\n{STAT_USAGE}");
                    return 1;
                }
            },
            "--" => files.extend(rest.by_ref()),
            "--help" => {
                println!("{STAT_USAGE}\n{STAT_FORMATS}");
                return 0;
            }
            _ if text.starts_with("--format=") => {
                format = Some((text["--format=".len()..].to_owned(), true))
            }
            _ if text.starts_with("--printf=") => {
                format = Some((escapes(&text["--printf=".len()..]), false))
            }
            _ if text.starts_with("-c") => format = Some((text[2..].to_owned(), true)),
            _ if text.len() > 1 && text.starts_with('-') => {
                eprintln!("stat: unknown option {text}\n{STAT_USAGE}");
                return 1;
            }
            _ => files.push(arg),
        }
    }
    if files.is_empty() {
        eprintln!("stat: missing operand\n{STAT_USAGE}");
        return 1;
    }
    let mut status = 0;
    for file in files {
        let path = Path::new(file);
        let name = file.to_string_lossy();
        let about = if follow {
            std::fs::metadata(path)
        } else {
            std::fs::symlink_metadata(path)
        };
        let about = match about {
            Ok(about) => about,
            Err(err) => {
                eprintln!(
                    "stat: cannot stat '{name}': {}",
                    uucore::error::strip_errno(&err)
                );
                status = 1;
                continue;
            }
        };
        let (format, newline) = match &format {
            Some((format, newline)) => (format.as_str(), *newline),
            None => (
                "  File: %N\n  Size: %-15s %F\nAccess: (%04a/%A)\nAccess: %x\nModify: %y\n Birth: %w",
                true,
            ),
        };
        match filled(format, &name, path, &about) {
            Ok(text) if newline => println!("{text}"),
            Ok(text) => print!("{text}"),
            Err(what) => {
                eprintln!("stat: {what}\n{STAT_FORMATS}");
                return 1;
            }
        }
    }
    status
}

const STAT_FORMATS: &str = "formats: %n name  %N quoted name  %s size  %F type  %a %A rights  %x %X read  %y %Y changed  %w %W made  %%";

/// `format` with what `about` says. The rights are what `ls -l` shows: Windows has only "read-only".
fn filled(format: &str, name: &str, path: &Path, about: &Metadata) -> Result<String, String> {
    let mut out = String::new();
    let mut chars = format.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let left = chars.next_if_eq(&'-').is_some();
        let zero = chars.next_if_eq(&'0').is_some();
        let mut width = 0;
        while let Some(digit) = chars.peek().and_then(|c| c.to_digit(10)) {
            width = (width * 10 + digit as usize).min(1000);
            chars.next();
        }
        let kind = about.file_type();
        let writable = !about.permissions().readonly();
        let runs = kind.is_dir()
            || path.extension().is_some_and(|ending| {
                ["exe", "com", "bat", "cmd"]
                    .iter()
                    .any(|e| ending.eq_ignore_ascii_case(e))
            });
        let mode = 0o444 | if writable { 0o200 } else { 0 } | if runs { 0o111 } else { 0 };
        let value = match chars.next() {
            Some('%') => "%".to_owned(),
            Some('n') => name.to_owned(),
            Some('N') => match std::fs::read_link(path) {
                Ok(target) if kind.is_symlink() => format!("'{name}' -> '{}'", target.display()),
                _ => format!("'{name}'"),
            },
            Some('s') => about.len().to_string(),
            Some('F') if kind.is_symlink() => "symbolic link".to_owned(),
            Some('F') if kind.is_dir() => "directory".to_owned(),
            Some('F') if about.len() == 0 => "regular empty file".to_owned(),
            Some('F') => "regular file".to_owned(),
            Some('a') => format!("{mode:o}"),
            Some('A') => {
                let mut text = String::from(if kind.is_dir() {
                    "d"
                } else if kind.is_symlink() {
                    "l"
                } else {
                    "-"
                });
                for shift in [6, 3, 0] {
                    for (bit, letter) in [(4, 'r'), (2, 'w'), (1, 'x')] {
                        text.push(if (mode >> shift) & bit != 0 {
                            letter
                        } else {
                            '-'
                        });
                    }
                }
                text
            }
            Some(which @ ('x' | 'y' | 'w')) => {
                time(moment(about, which)).unwrap_or_else(|| "-".to_owned())
            }
            Some(which @ ('X' | 'Y' | 'W')) => {
                let since = moment(about, which.to_ascii_lowercase())
                    .and_then(|at| at.duration_since(SystemTime::UNIX_EPOCH).ok());
                since.map_or(0, |since| since.as_secs()).to_string()
            }
            Some(other) => return Err(format!("%{other} isn't known here")),
            None => return Err("the format ends with %".to_owned()),
        };
        let _ = match (left, zero) {
            (true, _) => write!(out, "{value:<width$}"),
            (_, true) => write!(out, "{value:0>width$}"),
            _ => write!(out, "{value:>width$}"),
        };
    }
    Ok(out)
}

fn moment(about: &Metadata, which: char) -> Option<SystemTime> {
    match which {
        'x' => about.accessed(),
        'y' => about.modified(),
        _ => about.created(),
    }
    .ok()
}

/// As GNU stat writes it: `2026-12-31 14:05:09.123456789 +0200`.
fn time(at: Option<SystemTime>) -> Option<String> {
    let at = jiff::Timestamp::try_from(at?)
        .ok()?
        .to_zoned_datetime(jiff::tz::TimeZone::system());
    Some(at.strftime("%Y-%m-%d %H:%M:%S.%9f %z").to_string())
}

/// `\n`, `\t` and `\\` in the format of `--printf`.
fn escapes(text: &str) -> String {
    text.replace("\\\\", "\0")
        .replace("\\n", "\n")
        .replace("\\t", "\t")
        .replace('\0', "\\")
}
