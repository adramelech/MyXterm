//! Starts a password manager's command-line program (VAULT-102). `std::process` can't do all that is needed: give it three
//! handles and no other of MyXterm's, no terminal, and on Windows end it together with the helpers it started. macOS and
//! Linux need one small step before the start (`unix.rs`); the rest of this text is about Windows (part 7 of the design).
//!
//! **Which file** ([`win::check`]): an absolute path to an `.exe`, never searched for by Windows; no script and no starter of
//! Scoop, Chocolatey or WinGet ([`starter`]), because behind those another file runs than the one that was checked. The file and every folder
//! above it may be changed by the person, administrators and the system only, read from the access lists; both the path that
//! was found and the one it resolves to. The file is held open, closed to writing, renaming and deleting, from before the check until
//! the program has started, so what was checked is what runs.
//!
//! **How it runs** ([`win::run`]): created suspended inside a job that ends everything in it when MyXterm lets go of
//! it, with exactly the three pipes as its handles, no window, a working folder that only administrators can write, and the
//! environment the caller gives, nothing else. Output is bounded and wiped; the wait ends with the time limit or the caller's cancel.
//!
//! What can be decided without Windows is here, with tests on every system. The unsafe calls are in `win.rs` and `unix.rs`.

#![cfg_attr(not(any(unix, windows)), forbid(unsafe_code))]

#[cfg(unix)]
pub mod unix;
#[cfg(windows)]
pub mod win;

use zeroize::Zeroizing;

/// Longest command line `CreateProcessW` takes, in UTF-16 units with the final zero.
pub const MAX_COMMAND: usize = 32_767;
/// Largest environment block made here, in UTF-16 units.
pub const MAX_ENVIRONMENT: usize = 32_767;
/// Longest text for the program's standard input, in bytes: one write into an empty pipe.
pub const MAX_STDIN: usize = 4096;

/// Why a file is not run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// It isn't there (any more).
    Missing,
    /// Not an absolute path on a drive of this computer, or not an `.exe`.
    NotAProgram,
    /// A starter of a package manager (its name).
    Starter(&'static str),
    /// Someone else could change it, or that can't be told: the reason, in words with the path.
    Unsafe(String),
}

/// How one run ended without an exit code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// It could not be started.
    Start,
    /// The time was up; it was ended with everything it started.
    Timeout,
    /// The caller cancelled; the same.
    Cancelled,
    /// More output than allowed; the same.
    TooLarge,
    /// A Windows call failed on the way; the same.
    Internal,
}

/// What a program printed and how it ended.
pub struct Output {
    pub code: i32,
    pub stdout: Zeroizing<Vec<u8>>,
    /// The first bytes only.
    pub stderr: Zeroizing<Vec<u8>>,
}

impl std::fmt::Debug for Output {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Output(code {})", self.code)
    }
}

/// The bounds of one run.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub time: std::time::Duration,
    /// How long helpers that still hold the pipes are waited for after the program ended.
    pub grace: std::time::Duration,
    /// More than this ends the run.
    pub stdout: usize,
    /// More than this is read and dropped.
    pub stderr: usize,
}

/// The package manager whose starter `path` is, by the folder it lies in. A starter is a small program (or a link) that
/// runs another one: the check and the confirmation would be about the wrong file.
pub fn starter(path: &str) -> Option<&'static str> {
    let folders: Vec<String> = path
        .split(['\\', '/'])
        .map(str::to_ascii_lowercase)
        .collect();
    let below = |a: &str, b: &str| folders.windows(3).any(|w| w[0] == a && w[1] == b);
    if folders.iter().rev().nth(1).is_some_and(|f| f == "shims") {
        Some("Scoop")
    } else if below("chocolatey", "bin") {
        Some("Chocolatey")
    } else if below("winget", "links") {
        Some("WinGet")
    } else {
        None
    }
}

/// Whether `path` names an `.exe`. Windows would hand a `.cmd` or `.bat` to the command shell, which reads the arguments
/// again by its own rules.
pub fn is_exe(path: &str) -> bool {
    let name = path.rsplit(['\\', '/']).next().unwrap_or_default();
    // A colon in the name is an alternate stream of a file; a final dot or space is dropped by Windows.
    !name.contains(':')
        && name.len() > 4
        && name
            .get(name.len() - 4..)
            .is_some_and(|e| e.eq_ignore_ascii_case(".exe"))
}

const QUOTE: u16 = b'"' as u16;
const BACKSLASH: u16 = b'\\' as u16;

/// The command line for `program` and `args`, each in quotes, by the rules the C runtime and `CommandLineToArgvW` read
/// it with. `None`: a zero inside, a quote in the program's path, or too long.
pub fn command_line(program: &[u16], args: &[Vec<u16>]) -> Option<Vec<u16>> {
    if program.contains(&0) || program.contains(&QUOTE) {
        return None;
    }
    let mut line = vec![QUOTE];
    line.extend_from_slice(program);
    line.push(QUOTE);
    for a in args {
        if a.contains(&0) {
            return None;
        }
        line.extend([u16::from(b' '), QUOTE]);
        let mut slashes = 0;
        for &c in a {
            if c == QUOTE {
                // Backslashes before a quote count double, and one more makes the quote a character.
                line.extend(std::iter::repeat_n(BACKSLASH, slashes + 1));
            }
            slashes = if c == BACKSLASH { slashes + 1 } else { 0 };
            line.push(c);
        }
        line.extend(std::iter::repeat_n(BACKSLASH, slashes));
        line.push(QUOTE);
    }
    line.push(0);
    (line.len() <= MAX_COMMAND).then_some(line)
}

/// The environment block of exactly `vars`, sorted as Windows wants it. It may hold a session key, so it is wiped and never
/// grows (no copy left behind). `None`: a zero or an `=` where none may be, or too long.
pub fn environment(vars: &[(Vec<u16>, Vec<u16>)]) -> Option<Zeroizing<Vec<u16>>> {
    let equals = u16::from(b'=');
    if (vars.iter())
        .any(|(k, v)| k.is_empty() || k.contains(&0) || k.contains(&equals) || v.contains(&0))
    {
        return None;
    }
    let size = vars
        .iter()
        .map(|(k, v)| k.len() + v.len() + 2)
        .sum::<usize>()
        + 2;
    if size > MAX_ENVIRONMENT {
        return None;
    }
    let mut order: Vec<&(Vec<u16>, Vec<u16>)> = vars.iter().collect();
    let upper = |k: &[u16]| -> Vec<u16> {
        k.iter()
            .map(|&c| u8::try_from(c).map_or(c, |b| b.to_ascii_uppercase().into()))
            .collect()
    };
    order.sort_by_key(|(k, _)| upper(k));
    let mut block = Zeroizing::new(Vec::with_capacity(size));
    for (k, v) in order {
        block.extend_from_slice(k);
        block.push(equals);
        block.extend_from_slice(v);
        block.push(0);
    }
    if vars.is_empty() {
        block.push(0);
    }
    block.push(0);
    Some(block)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    /// The C runtime's reading of a command line (quotes, backslashes), to compare with what was written.
    fn read(line: &[u16]) -> Vec<String> {
        let line = String::from_utf16(line).expect("text");
        let mut c = line.trim_end_matches('\0').chars().peekable();
        let mut out = Vec::new();
        // The program: up to the next quote, backslashes mean nothing.
        assert_eq!(c.next(), Some('"'));
        out.push(c.by_ref().take_while(|c| *c != '"').collect());
        while c.peek().is_some() {
            while c.peek() == Some(&' ') {
                c.next();
            }
            let (mut arg, mut quoted) = (String::new(), false);
            loop {
                let mut slashes = 0;
                while c.peek() == Some(&'\\') {
                    c.next();
                    slashes += 1;
                }
                if c.peek() == Some(&'"') {
                    arg.extend(std::iter::repeat_n('\\', slashes / 2));
                    c.next();
                    if slashes % 2 == 1 {
                        arg.push('"');
                    } else {
                        quoted = !quoted;
                    }
                    continue;
                }
                arg.extend(std::iter::repeat_n('\\', slashes));
                match c.next() {
                    Some(' ') if !quoted => break,
                    Some(x) => arg.push(x),
                    None => break,
                }
            }
            out.push(arg);
        }
        out
    }

    #[test]
    fn arguments_arrive_as_they_were_given() {
        let args = [
            "show",
            "-s",
            "",
            "Network/core switch",
            r#"a"b"#,
            r#"a\"b"#,
            r"C:\Users\me\",
            r"ends with two\\",
            r#"\\"x\\\"y\"#,
            "tab\there",
            "& del * | %PATH% ^ > x",
            "Gruppe/K\u{f6}ln \u{1f511}",
        ];
        let program = r"C:\Program Files\KeePassXC\keepassxc-cli.exe";
        let line = command_line(&w(program), &args.map(w)).expect("line");
        assert_eq!(line.last(), Some(&0));
        let got = read(&line);
        assert_eq!(got[0], program);
        assert_eq!(got[1..], args);
    }

    #[test]
    fn a_command_line_that_would_be_read_otherwise_is_refused() {
        let p = w(r"C:\op.exe");
        assert!(command_line(&p, &[w("a\0b")]).is_none());
        assert!(command_line(&w("C:\\a\" b.exe"), &[]).is_none());
        assert!(command_line(&w("C:\\a\0.exe"), &[]).is_none());
        assert!(command_line(&p, &[vec![65; MAX_COMMAND]]).is_none());
        assert!(command_line(&p, &[vec![65; MAX_COMMAND - 20]]).is_some());
    }

    #[test]
    fn the_environment_is_exactly_what_was_given() {
        let vars =
            [("temp", r"C:\T"), ("APPDATA", r"C:\A"), ("PATH", "")].map(|(k, v)| (w(k), w(v)));
        let block = environment(&vars).expect("block");
        assert_eq!(
            String::from_utf16_lossy(&block),
            "APPDATA=C:\\A\0PATH=\0temp=C:\\T\0\0"
        );
        assert_eq!(block.capacity(), block.len() + 1, "it never grew");
        assert_eq!(environment(&[]).expect("empty").as_slice(), [0, 0]);
        for (k, v) in [("", "x"), ("A=B", "x"), ("A\0", "x"), ("A", "x\0PATH=y")] {
            assert!(environment(&[(w(k), w(v))]).is_none(), "{k:?} {v:?}");
        }
        assert!(environment(&[(w("A"), vec![65; MAX_ENVIRONMENT])]).is_none());
    }

    #[test]
    fn starters_and_scripts_are_known_by_their_place_and_name() {
        for (path, who) in [
            (r"C:\Users\me\scoop\shims\op.exe", Some("Scoop")),
            (r"D:\Tools\Shims\bw.exe", Some("Scoop")),
            (r"C:\ProgramData\chocolatey\bin\bw.exe", Some("Chocolatey")),
            (
                r"C:\Users\me\AppData\Local\Microsoft\WinGet\Links\op.exe",
                Some("WinGet"),
            ),
            (r"C:\Program Files\KeePassXC\keepassxc-cli.exe", None),
            (r"C:\Users\me\scoop\apps\bw\current\bw.exe", None),
            (
                r"C:\Users\me\AppData\Local\Microsoft\WinGet\Packages\AgileBits.1Password.CLI_x\op.exe",
                None,
            ),
            (r"C:\ProgramData\chocolatey\lib\bw\tools\bw.exe", None),
        ] {
            assert_eq!(starter(path), who, "{path}");
        }
        for ok in [r"C:\x\op.exe", r"C:\x\OP.EXE", "C:/x/op.exe"] {
            assert!(is_exe(ok), "{ok}");
        }
        for bad in [
            r"C:\x\bw.cmd",
            r"C:\x\bw.bat",
            r"C:\x\bw",
            r"C:\x\bw.exe.cmd",
            r"C:\x\bw.cmd:a.exe",
            r"C:\x\op.exe.",
            r"C:\x\op.exe ",
            r"C:\x\.exe",
            r"C:\op.exe\",
            "",
        ] {
            assert!(!is_exe(bad), "{bad}");
        }
    }

    #[test]
    fn what_was_printed_is_never_printed_by_debug() {
        let o = Output {
            code: 3,
            stdout: Zeroizing::new(b"CANARY".to_vec()),
            stderr: Zeroizing::new(b"CANARY".to_vec()),
        };
        assert_eq!(format!("{o:?}"), "Output(code 3)");
    }
}
