//! The GNU Screen sessions of a host (TERM-149): find them, open one in a tab, open it again after a lost connection.
//!
//! The same rules as for tmux (the crate's first page): what the host prints is untrusted, and a session name goes into a
//! command only if it consists of harmless characters. Screen has no control mode, so its windows stay in one tab.

use super::{MAX_ANSWER, MAX_SESSIONS, shown};

const MARK: &str = "MYXSCRN1";
/// Longer ones are cut by some versions of Screen.
const MAX_NAME: usize = 80;

/// Lists the sessions. As [`super::LIST`]: one constant `sh` program that every login shell hands on unchanged. It only
/// reads. `screen -ls` ends with an error status even when all is well, so its status says nothing.
pub const LIST: &str = concat!(
    "exec sh -c '",
    path!(),
    r#"if command -v screen >/dev/null 2>&1; then echo "MYXSCRN1 screen"; screen -ls 2>/dev/null; "#,
    r#"echo "MYXSCRN1 end"; else echo "MYXSCRN1 none"; fi' myxterm-screen"#
);

/// One session of Screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// The process number of the session: it stays the same for as long as the session lives.
    pub pid: u32,
    /// For showing: no control or direction characters, at most 100 characters.
    pub name: String,
    /// Whether a terminal shows it now.
    pub attached: bool,
    target: Target,
}

/// What a tab opens, and opens again after a reconnect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// This very session. The name is left out if it doesn't go into a command.
    Running { pid: u32, name: Option<String> },
    /// The session with this name, made if there is none.
    Named(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// The host has no Screen.
    NoScreen,
    /// Its sessions, by name; `more` = there were more than [`MAX_SESSIONS`].
    Sessions { list: Vec<Session>, more: bool },
    /// Not an answer to [`LIST`]: a restricted shell, a device, a cut-off connection.
    NotUnderstood,
}

impl Session {
    pub fn target(&self) -> &Target {
        &self.target
    }
}

/// Whether `name` may go into a command as it is: letters, digits and `_ - + @ , % ~ .`, no spaces.
pub fn usable_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME
        && !name.starts_with('-')
        && name.chars().all(|c| {
            c.is_alphanumeric() || matches!(c, '_' | '-' | '+' | '@' | ',' | '%' | '~' | '.')
        })
}

/// Reads what [`LIST`] printed. A login shell's own greeting before it is skipped.
pub fn parse(output: &[u8]) -> Answer {
    let text = String::from_utf8_lossy(&output[..output.len().min(MAX_ANSWER)]);
    let mut lines = text.lines().map(|l| l.trim_end_matches('\r'));
    // The command sent back by a device has the mark only inside a line.
    match lines.find_map(|l| l.strip_prefix(MARK).map(str::trim)) {
        Some("none") => return Answer::NoScreen,
        Some("screen") => {}
        _ => return Answer::NotUnderstood,
    }
    let mut list: Vec<Session> = Vec::new();
    let (mut more, mut ended) = (false, false);
    for l in lines {
        if l.strip_prefix(MARK).is_some_and(|r| r.trim() == "end") {
            ended = true;
            break;
        }
        if let Some(s) = session(l) {
            if list.len() == MAX_SESSIONS {
                more = true;
            } else if !list.iter().any(|o| o.pid == s.pid) {
                list.push(s);
            }
        }
    }
    list.sort_by_key(|s| (s.name.to_lowercase(), s.pid));
    Answer::Sessions {
        list,
        more: more || !ended,
    }
}

/// `<tab>pid.name<tab>(date)<tab>(Detached)`; the date is not there in every version. A dead session, or one that can't be
/// reached, can't be opened and is left out.
fn session(line: &str) -> Option<Session> {
    let (rest, state) = line.strip_prefix('\t')?.rsplit_once('\t')?;
    let state = state.to_ascii_lowercase();
    let attached = state.contains("attached");
    if !attached && !state.contains("detached") {
        return None;
    }
    let (pid, name) = rest.split('\t').next()?.split_once('.')?;
    if !pid.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let pid = pid.parse().ok()?;
    let label = shown(name);
    Some(Session {
        pid,
        name: if label.trim().is_empty() {
            pid.to_string()
        } else {
            label
        },
        attached,
        target: Target::Running {
            pid,
            name: usable_name(name).then(|| name.to_owned()),
        },
    })
}

/// The command a tab runs to show `target`. A running session that is gone ends it with a clear line.
pub fn open(target: &Target) -> Option<String> {
    let (program, arg) = match target {
        // `-x` also shows a session that is open elsewhere, and leaves it open there. The number with its dot is one
        // session only; with the name, a number that another session has got since doesn't fit.
        Target::Running { pid, name: None } => (r#"exec screen -U -x "$1""#, format!("{pid}.")),
        Target::Running {
            pid,
            name: Some(name),
        } if usable_name(name) => (r#"exec screen -U -x "$1""#, format!("{pid}.{name}")),
        // Screen itself takes any session whose name begins with the wanted one, so the name is compared here.
        // The bracket before the pattern is for bash 3.2, the `sh` of macOS.
        Target::Named(name) if usable_name(name) => (
            concat!(
                r#"set -f; n="${1#=}"; for s in $(screen -ls 2>/dev/null | while read -r a b; do "#,
                r#"case "$b" in (*etached*|*ttached*) echo "$a";; esac; done); "#,
                r#"do if [ "${s#*.}" = "$n" ]; then exec screen -U -x "$s"; fi; done; exec screen -U -S "$n""#
            ),
            format!("={name}"),
        ),
        _ => return None,
    };
    Some(format!(
        "exec sh -c '{}{program}' myxterm-screen '{arg}'",
        path!()
    ))
}

/// The session a tab's command opens, if it is one of ours: such a tab may open it again after a reconnect.
pub fn target_of(command: &str) -> Option<Target> {
    let arg = command
        .strip_suffix('\'')?
        .rsplit_once(" myxterm-screen '")?
        .1;
    let target = match arg.strip_prefix('=') {
        Some(name) => Target::Named(name.into()),
        None => {
            let (pid, name) = arg.split_once('.')?;
            Target::Running {
                pid: pid.parse().ok()?,
                name: (!name.is_empty()).then(|| name.into()),
            }
        }
    };
    // Exactly what this module writes, or it is somebody else's command.
    (open(&target)? == command).then_some(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(out: &str) -> Vec<Session> {
        match parse(format!("MYXSCRN1 screen\n{out}MYXSCRN1 end\n").as_bytes()) {
            Answer::Sessions { list, more: false } => list,
            other => panic!("{other:?}"),
        }
    }

    fn running(pid: u32, name: &str) -> Target {
        Target::Running {
            pid,
            name: Some(name.into()),
        }
    }

    #[test]
    fn the_commands_are_one_word_for_every_login_shell() {
        for c in [
            LIST.to_string(),
            open(&running(3, "a")).unwrap(),
            open(&Target::Named("a".into())).unwrap(),
        ] {
            let program = c
                .strip_prefix("exec sh -c '")
                .unwrap()
                .split_once("' myxterm-screen")
                .unwrap()
                .0;
            assert!(!program.contains(['\'', '\\', '!', '\n']), "{c}");
            assert!(c.len() < 1024);
        }
        assert!(!LIST.lines().any(|l| l.starts_with(MARK)));
    }

    /// The forms of Screen 4.0 (macOS), 4.9 and 5.0.
    #[test]
    fn sessions_are_read_in_every_form() {
        let l = list(
            "There are screens on:\r\n\t42738.a b\t(Detached)\r\n\t42732.web\t(12/31/2026 10:00:00 AM)\t(Attached)\r\n\
             \t77.pts-0.db01\t(12/31/26 10:00:00)\t(Multi, detached)\r\n\t5.gone\t(Dead ???)\r\n\t6.far\t(Remote or dead)\r\n\
             3 Sockets in /run/screen/S-me.\r\n",
        );
        assert_eq!(
            l.iter()
                .map(|s| (s.pid, s.name.as_str(), s.attached))
                .collect::<Vec<_>>(),
            [
                (42738, "a b", false),
                (77, "pts-0.db01", false),
                (42732, "web", true)
            ]
        );
        assert_eq!(l[2].target(), &running(42732, "web"));
        assert_eq!(
            l[0].target(),
            &Target::Running {
                pid: 42738,
                name: None
            }
        );
        assert!(list("No Sockets found in /run/screen/S-me.\n\n").is_empty());
        assert_eq!(parse(b"Welcome\nMYXSCRN1 none\n"), Answer::NoScreen);
    }

    #[test]
    fn what_is_no_answer_is_said_so() {
        for t in [
            "",
            "\n",
            "% Invalid input",
            LIST,
            "MYXSCRN1",
            "MYXSCRN1 sh: x",
        ] {
            assert_eq!(parse(t.as_bytes()), Answer::NotUnderstood, "{t}");
        }
        assert!(matches!(
            parse(b"MYXSCRN1 screen\n\t1.a\t(Detached)\n\t2.b"),
            Answer::Sessions { list, more: true } if list.len() == 1
        ));
        let mut many = String::from("MYXSCRN1 screen\n");
        for i in 0..5000 {
            many += &format!("\t{i}.s\t(Detached)\n");
        }
        assert!(
            matches!(parse(many.as_bytes()), Answer::Sessions { list, more: true } if list.len() == MAX_SESSIONS)
        );
    }

    #[test]
    fn a_hostile_name_never_gets_into_a_command() {
        for n in [
            "x';reboot;'",
            "$(reboot)",
            "`id`",
            "a\\b",
            "a!b",
            "a\u{202E}b",
            "a\"b",
            "a;b",
            "a|b",
            " a",
            "a b",
            "a\u{7}b",
            "a&b",
            "a*b",
            "-x",
            "",
        ] {
            let l = list(&format!("\t7.{n}\t(Detached)\n"));
            assert_eq!(
                l[0].target(),
                &Target::Running { pid: 7, name: None },
                "{n:?}"
            );
            assert!(!l[0].name.is_empty() && !l[0].name.contains(['\u{202E}', '\u{7}']));
            assert_eq!(open(&running(7, n)), None, "{n:?}");
            assert_eq!(open(&Target::Named(n.into())), None, "{n:?}");
        }
        for p in ["+7", "-7", "7x", "", "99999999999"] {
            assert!(list(&format!("\t{p}.a\t(Detached)\n")).is_empty(), "{p}");
        }
    }

    #[test]
    fn only_our_own_command_is_recognised() {
        for t in [
            running(4, "web.1"),
            Target::Running { pid: 4, name: None },
            Target::Named("main".into()),
        ] {
            let c = open(&t).unwrap();
            assert_eq!(target_of(&c), Some(t));
            assert_eq!(target_of(&format!("{c} ")), None);
            assert_eq!(crate::target_of(&c), None, "not tmux's");
        }
        for c in [
            "screen -r",
            "reboot; exec sh -c 'x' myxterm-screen '4.a'",
            "",
            "'",
        ] {
            assert_eq!(target_of(c), None, "{c}");
        }
    }

    /// The commands against a real Screen, where one is installed: with a socket folder of its own.
    #[cfg(unix)]
    #[test]
    fn a_real_screen_answers() {
        use std::os::unix::fs::PermissionsExt as _;
        use std::process::{Command, Stdio};
        if !Command::new("sh")
            .args(["-c", "command -v screen"])
            .output()
            .is_ok_and(|o| o.status.success())
        {
            eprintln!("no screen here: skipped");
            return;
        }
        let dir = std::env::temp_dir().join(format!("mxs{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let sh = |c: &str| {
            let o = Command::new("sh")
                .args(["-c", c])
                .env("SCREENDIR", &dir)
                .env("TERM", "xterm")
                .env_remove("STY")
                .stdin(Stdio::null())
                .output()
                .unwrap();
            String::from_utf8_lossy(&[o.stdout, o.stderr].concat()).into_owned()
        };
        let sessions = || match parse(sh(LIST).as_bytes()) {
            Answer::Sessions { list, more: false } => list,
            other => panic!("{other:?}"),
        };
        // Runs `c` in a terminal and says which session is shown there; ends when that one is put away again.
        let shown_by = |c: &str| {
            let mut script = Command::new("script");
            if cfg!(target_os = "macos") {
                script.args(["-q", "/dev/null", "sh", "-c", c]);
            } else {
                script.args(["-qc", c, "/dev/null"]);
            }
            // Its input stays open: at its end `script` would end, too.
            let mut child = script
                .env("SCREENDIR", &dir)
                .env("TERM", "xterm")
                .env_remove("STY")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            for _ in 0..50 {
                std::thread::sleep(std::time::Duration::from_millis(100));
                let on = sessions().into_iter().find(|s| s.attached);
                let over = child.try_wait().unwrap().is_some();
                if on.is_some() || over {
                    if let Some(s) = &on {
                        sh(&format!("screen -d {}.", s.pid));
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    return on.map(|s| s.name);
                }
            }
            let _ = child.kill();
            let _ = child.wait();
            None
        };
        let none = sessions();
        sh(
            "screen -dmS web-2 sleep 60; screen -dmS web sleep 60; screen -dmS \"x\\$(id)\" sleep 60",
        );
        let some = sessions();
        let shown: Vec<_> = some
            .iter()
            .map(|s| s.target().clone())
            .chain([running(1, "web"), Target::Named("web".into())])
            .map(|t| shown_by(&open(&t).unwrap()))
            .collect();
        let after = sessions().len();
        // The start of another one's name is no match: a new session.
        let new = shown_by(&open(&Target::Named("we".into())).unwrap());
        let all = sessions();
        for s in &all {
            sh(&format!("screen -S {}. -X quit", s.pid));
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert!(none.is_empty(), "{none:?}");
        let names: Vec<_> = some.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["web", "web-2", "x$(id)"]);
        let shown: Vec<_> = shown.iter().map(Option::as_deref).collect();
        assert_eq!(
            shown,
            [
                Some("web"),
                Some("web-2"),
                Some("x$(id)"),
                None,
                Some("web")
            ],
            "each by its number, none for a number that is gone, and by its exact name"
        );
        assert_eq!((after, new.as_deref(), all.len()), (3, Some("we"), 4));
    }
}
