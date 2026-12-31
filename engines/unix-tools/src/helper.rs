//! awk and less: programs of their own beside this one (packaging/windows/unix-tools), because one is written in Go and the
//! other in C. Only the very files that this program was built with are started.

use std::ffi::OsString;
use std::fs::File;
use std::io::Read as _;
use std::path::Path;
use std::process::Command;

use sha2::{Digest as _, Sha256};

use crate::{console, start};

/// The SHA-256 of the two files, as the release build knows them. Without them only a debug build starts what it finds.
const AWK_SUM: Option<&str> = option_env!("MYXTERM_AWK_SHA256");
const LESS_SUM: Option<&str> = option_env!("MYXTERM_LESS_SHA256");

pub fn awk(args: Vec<OsString>) -> i32 {
    // Letters and not bytes are counted, and lines end with LF.
    run(
        "awk",
        "myxterm-awk.exe",
        AWK_SUM,
        &["-c", "-N", "raw"],
        &[],
        &args[1..],
    )
}

pub fn less(args: Vec<OsString>) -> i32 {
    run(
        "less",
        "myxterm-less.exe",
        LESS_SUM,
        &[],
        &[("LESSCHARSET", "utf-8")],
        &args[1..],
    )
}

pub fn more(args: Vec<OsString>) -> i32 {
    // Ends at the end of the text, as more does, and leaves it on the screen.
    let options = ["--quit-at-eof", "--quit-if-one-screen", "--no-init"];
    run(
        "more",
        "myxterm-less.exe",
        LESS_SUM,
        &options,
        &[("LESSCHARSET", "utf-8")],
        &args[1..],
    )
}

fn run(
    name: &str,
    file: &str,
    sum: Option<&str>,
    first: &[&str],
    env: &[(&str, &str)],
    args: &[OsString],
) -> i32 {
    let Some(path) = start::this_program().and_then(|program| Some(program.parent()?.join(file)))
    else {
        eprintln!("{name}: cannot find this program's folder");
        return 126;
    };
    // Open until the program runs: Windows lets nobody change or replace the file meanwhile.
    let _file = match checked(&path, sum) {
        Ok(file) => file,
        Err(why) => {
            eprintln!("{name}: {file} {why}");
            return 126;
        }
    };
    console::leave_ctrl_c_to_child();
    let child = Command::new(&path)
        .args(first)
        .args(args)
        .envs(env.iter().copied())
        .spawn();
    match child.and_then(|mut child| {
        console::end_with_us(&child);
        child.wait()
    }) {
        // Also the status of a program that Ctrl+C has ended: the shell knows it.
        Ok(status) => status.code().unwrap_or(1),
        Err(err) => {
            eprintln!("{name}: cannot start {file}: {err}");
            126
        }
    }
}

fn checked(path: &Path, sum: Option<&str>) -> Result<File, String> {
    let mut open = File::options();
    open.read(true);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut open, 1); // FILE_SHARE_READ
    let mut file = open.open(path).map_err(|err| {
        format!("beside this program can't be read ({err}). Install MyXterm again to get it back")
    })?;
    let Some(sum) = sum else {
        return if cfg!(debug_assertions) {
            Ok(file)
        } else {
            Err("isn't part of this build".to_owned())
        };
    };
    let mut hash = Sha256::new();
    let mut part = vec![0; 256 * 1024];
    loop {
        match file.read(&mut part) {
            Ok(0) => break,
            Ok(n) => hash.update(&part[..n]),
            Err(err) => return Err(format!("beside this program can't be read: {err}")),
        }
    }
    let is: String = hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    // `black_box`: the sum stays readable in the program, for scripts/release/unix-tools-pair.sh.
    if is == std::hint::black_box(sum) {
        Ok(file)
    } else {
        Err("beside this program belongs to another version of MyXterm and wasn't started. Install MyXterm again".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_right_file() {
        let folder = tempfile::tempdir().expect("a folder");
        let path = folder.path().join("x.exe");
        assert!(checked(&path, None).is_err());
        std::fs::write(&path, "abc").expect("a file");
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(checked(&path, Some(abc)).is_ok());
        std::fs::write(&path, "abd").expect("a file");
        assert!(checked(&path, Some(abc)).is_err());
        assert!(checked(&path, Some("")).is_err());
    }
}
