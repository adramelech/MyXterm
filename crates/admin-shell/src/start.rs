//! What the elevated program checks before it opens a window, in order, and how it is marked once it does. Pure,
//! so every refusal is tested on every OS; `lib.rs` gathers the facts on Windows.
//!
//! Order: the argument (one id from the fixed list), the process really is elevated, the program's own folder can't
//! be changed by non-administrators, the shell exists in its system location, and the shell's folder passes the same
//! check. Any failure ends the program with a message; nothing is retried and nothing is started.

use myxterm_elevation::Token;
use myxterm_elevation::folder::Refusal;
use myxterm_elevation::shells::{AdminShell, Args};
use std::path::{Path, PathBuf};

/// The product name in titles and messages.
pub const PRODUCT: &str = "MyXterm administrator shell"; // the program's own name (English in 0.1.4)

/// The tag: the class is never told by colour alone (the app's `admin::TAG`).
pub const TAG: &str = "ADMIN";

/// The facts the program gathered about itself.
pub struct Facts {
    pub args: Args,
    pub token: Token,
    /// The check on the program's own path (the resolved path on success).
    pub own_folder: Result<PathBuf, Refusal>,
    /// The shell's path, once the argument named one (`Ok(None)`: not installed).
    pub shell_path: Option<std::io::Result<Option<PathBuf>>>,
    /// The check on the shell's path: the resolved path, the one that is started (review M1).
    pub shell_folder: Option<Result<PathBuf, Refusal>>,
}

/// Why the program stops.
#[derive(Debug, PartialEq, Eq)]
pub enum Stop {
    /// The argument was not one known shell id.
    Arguments(String),
    /// The process is not elevated (started without the consent prompt), or its token can't be read.
    NotElevated,
    /// The program's folder can be changed by non-administrators.
    OwnFolder(String),
    /// The shell isn't installed where Windows keeps it.
    NoShell(AdminShell),
    /// The shell's location couldn't be read.
    ShellUnknown(AdminShell, String),
    /// The shell's folder can be changed by non-administrators.
    ShellFolder(AdminShell, String),
    /// The shell's path can't be written as a command line (not Unicode, or a character Windows paths don't have).
    ShellPath(AdminShell, String),
}

impl Stop {
    /// The message box text (English in 0.1.4).
    pub fn message(&self) -> String {
        match self {
            Stop::Arguments(why) => format!(
                "This program is started by MyXterm (Open as administrator) with the name of one shell. It was started with something else ({why}), so it does nothing."
            ),
            Stop::NotElevated => {
                "This program runs only as administrator, started from MyXterm with Open as administrator. Nothing was started.".into()
            }
            Stop::OwnFolder(why) => format!(
                "MyXterm's folder can be changed by users who are not administrators, so a file planted there could run as administrator. To use administrator shells, install MyXterm on the Windows drive, with the MSI installer or from the Microsoft Store. Nothing was started. ({why})"
            ),
            Stop::NoShell(s) => format!("{} is not installed on this computer.", s.name()),
            Stop::ShellUnknown(s, why) => format!("Can't find {}: {why}", s.name()),
            Stop::ShellFolder(s, why) => format!(
                "The folder of {} can be changed by users who are not administrators, so it is not started as administrator. ({why})",
                s.name()
            ),
            Stop::ShellPath(s, why) => format!(
                "The path of {} can't be passed to Windows safely, so it is not started. ({why})",
                s.name()
            ),
        }
    }
}

/// What to start, when every check passed.
#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    pub shell: AdminShell,
    /// The resolved path that passed the folder check.
    pub program: PathBuf,
    /// `program` as the first part of the command line: in double quotes ([`quoted_program`]).
    pub command: String,
}

/// The program part of the shell's command line, in double quotes (review M2). The PTY layer starts the shell with
/// `CreateProcessW` and no application name, so an unquoted `C:\Program Files\…\pwsh.exe` would make Windows try
/// `C:\Program.exe` first. Refused: a path that is not Unicode (never changed by a lossy conversion), and one with
/// a double quote or a control character (no Windows path has them; they would end or break the quoting).
pub fn quoted_program(program: &Path) -> Result<String, String> {
    let text = program
        .to_str()
        .ok_or_else(|| "the path is not valid Unicode".to_string())?;
    if text.is_empty() {
        return Err("the path is empty".into());
    }
    if text.chars().any(|c| c == '"' || c.is_control()) {
        return Err("the path has a quote or a control character".into());
    }
    Ok(format!("\"{text}\""))
}

/// The decision. Only `Token::Elevated` passes: an unreadable token is not proof of elevation here (the opposite
/// of the app's fail-closed marking, for the same reason: the stricter answer).
pub fn decide(f: Facts) -> Result<Plan, Stop> {
    let shell = match f.args {
        Args::Shell(s) => s,
        Args::Refused(why) => return Err(Stop::Arguments(why)),
    };
    if f.token != Token::Elevated {
        return Err(Stop::NotElevated);
    }
    f.own_folder.map_err(|r| Stop::OwnFolder(r.to_string()))?;
    match f.shell_path {
        Some(Ok(Some(_))) => {}
        Some(Ok(None)) | None => return Err(Stop::NoShell(shell)),
        Some(Err(e)) => return Err(Stop::ShellUnknown(shell, e.to_string())),
    }
    // The resolved path that passed is the one started (review M1), never the path that was looked up.
    let program = match f.shell_folder {
        Some(Ok(real)) => real,
        Some(Err(r)) => return Err(Stop::ShellFolder(shell, r.to_string())),
        None => return Err(Stop::ShellFolder(shell, "not checked".into())),
    };
    let command = quoted_program(&program).map_err(|why| Stop::ShellPath(shell, why))?;
    Ok(Plan {
        shell,
        program,
        command,
    })
}

/// The window title: the Windows "Administrator:" convention, the ADMIN tag, the shell and the account. The shell's
/// own title (OSC 0/2) is never shown, so a program can't push the mark out of the title.
pub fn window_title(shell: AdminShell, account: Option<&str>) -> String {
    format!(
        "Administrator: {TAG} · {} · as {} · MyXterm",
        shell.name(),
        account.unwrap_or("(account unknown)")
    )
}

/// The strip under the top band: what runs and as whom.
pub fn strip_text(shell: AdminShell, account: Option<&str>) -> String {
    format!(
        "Administrator shell: {} · as {}",
        shell.name(),
        account.unwrap_or("(account unknown)")
    )
}

/// The strip's text once the shell ended.
pub fn ended_text(shell: AdminShell) -> String {
    format!(
        "{} ended. Close this window; nothing else runs in it.",
        shell.name()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn ok() -> Facts {
        Facts {
            args: Args::Shell(AdminShell::Cmd),
            token: Token::Elevated,
            own_folder: Ok(PathBuf::from(
                r"C:\Program Files\MyXterm\myxterm-admin-shell.exe",
            )),
            shell_path: Some(Ok(Some(PathBuf::from(r"C:\Windows\System32\cmd.exe")))),
            shell_folder: Some(Ok(PathBuf::from(r"C:\Windows\System32\cmd.exe"))),
        }
    }

    #[test]
    fn every_check_passing_starts_the_named_shell() {
        assert_eq!(
            decide(ok()),
            Ok(Plan {
                shell: AdminShell::Cmd,
                program: PathBuf::from(r"C:\Windows\System32\cmd.exe"),
                command: r#""C:\Windows\System32\cmd.exe""#.into(),
            })
        );
    }

    /// Review M1: the shell started is the resolved path the folder check returned, not the looked-up one.
    #[test]
    fn the_checked_path_is_the_one_started() {
        let real = PathBuf::from(r"C:\Program Files\PowerShell\7\pwsh.exe");
        let plan = decide(Facts {
            args: Args::Shell(AdminShell::Pwsh),
            shell_path: Some(Ok(Some(PathBuf::from(
                r"C:\PROGRA~1\PowerShell\7\pwsh.exe",
            )))),
            shell_folder: Some(Ok(real.clone())),
            ..ok()
        })
        .expect("plan");
        assert_eq!(plan.program, real);
    }

    /// Review M2: the program is quoted, so `C:\Program.exe` is never tried; a non-Unicode path or a quote refuses.
    #[test]
    fn the_shell_program_is_quoted() {
        assert_eq!(
            quoted_program(Path::new(r"C:\Program Files\PowerShell\7\pwsh.exe")),
            Ok(r#""C:\Program Files\PowerShell\7\pwsh.exe""#.to_string())
        );
        assert_eq!(
            quoted_program(Path::new(r"C:\Windows\System32\cmd.exe")),
            Ok(r#""C:\Windows\System32\cmd.exe""#.to_string())
        );
        for bad in ["", "C:\\a\"b.exe", "C:\\a\nb.exe"] {
            assert!(quoted_program(Path::new(bad)).is_err(), "{bad:?}");
        }
        assert!(matches!(
            decide(Facts {
                shell_folder: Some(Ok(PathBuf::from("C:\\x\"y.exe"))),
                ..ok()
            }),
            Err(Stop::ShellPath(..))
        ));
    }

    /// Review M2: a path that isn't valid Unicode is refused, never converted lossily.
    #[cfg(windows)]
    #[test]
    fn a_non_unicode_path_is_refused() {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;
        let lone_surrogate =
            OsString::from_wide(&[0x43, 0x3a, 0x5c, 0xd800, 0x2e, 0x65, 0x78, 0x65]);
        assert!(quoted_program(Path::new(&lone_surrogate)).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_non_unicode_path_is_refused() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        assert!(quoted_program(Path::new(OsStr::from_bytes(b"C:\\\xff.exe"))).is_err());
    }

    /// Argument rejection: anything but one known id stops before anything else is looked at.
    #[test]
    fn a_bad_argument_stops_first() {
        let f = Facts {
            args: Args::Refused("2 arguments".into()),
            token: Token::NotElevated,
            own_folder: Err(Refusal::NotWindows),
            ..ok()
        };
        assert!(matches!(decide(f), Err(Stop::Arguments(_))));
    }

    /// No test mode: only a real elevated token passes; unreadable, not elevated and not read all stop.
    #[test]
    fn only_a_real_elevated_token_runs() {
        for token in [Token::NotElevated, Token::Unreadable, Token::NotRead] {
            assert_eq!(
                decide(Facts { token, ..ok() }),
                Err(Stop::NotElevated),
                "{token:?}"
            );
        }
    }

    /// The folder re-check inside the elevated program (ADR-0015: "again inside the elevated program").
    #[test]
    fn a_writable_own_folder_stops() {
        let f = Facts {
            own_folder: Err(Refusal::Writable {
                path: Path::new(r"C:\Users\u\Downloads\MyXterm").into(),
                sid: "S-1-5-21-1-2-3-1001".into(),
                mask: 2,
            }),
            ..ok()
        };
        let stop = decide(f).expect_err("refused");
        assert!(matches!(stop, Stop::OwnFolder(_)));
        assert!(stop.message().contains("MSI installer"));
    }

    #[test]
    fn a_missing_or_unsafe_shell_stops() {
        assert_eq!(
            decide(Facts {
                shell_path: Some(Ok(None)),
                ..ok()
            }),
            Err(Stop::NoShell(AdminShell::Cmd))
        );
        assert!(matches!(
            decide(Facts {
                shell_path: Some(Err(std::io::Error::other("x"))),
                ..ok()
            }),
            Err(Stop::ShellUnknown(..))
        ));
        assert!(matches!(
            decide(Facts {
                shell_folder: Some(Err(Refusal::NoDacl(PathBuf::new()))),
                ..ok()
            }),
            Err(Stop::ShellFolder(..))
        ));
        assert!(matches!(
            decide(Facts {
                shell_folder: None,
                ..ok()
            }),
            Err(Stop::ShellFolder(..))
        ));
    }

    /// Marking: ADMIN and the account in the title; the account in the strip.
    #[test]
    fn the_window_says_admin_and_the_account() {
        let t = window_title(AdminShell::WindowsPowerShell, Some(r"LAB\admin"));
        assert!(t.starts_with("Administrator: ADMIN"));
        assert!(t.contains("Windows PowerShell") && t.contains(r"as LAB\admin"));
        assert!(window_title(AdminShell::Cmd, None).contains("account unknown"));
        assert!(strip_text(AdminShell::Pwsh, Some(r"LAB\admin")).contains(r"as LAB\admin"));
    }
}
