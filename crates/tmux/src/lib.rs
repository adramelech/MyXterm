//! The tmux sessions of a host (SSH-108): find them, open one in a tab, open it again after a lost connection.
//!
//! Pure text in, text out: the caller runs [`LIST`] over the session's own connection and gives [`parse`] what it
//! printed; [`attach`] and [`create`] give the command a new tab runs instead of the login shell.
//!
//! Security: everything the host prints is untrusted. A session name goes into a command only if it consists of harmless
//! characters ([`usable_name`]), as one argument in single quotes, never as a piece of the program. Other sessions are
//! opened by their number.

#![forbid(unsafe_code)]

/// Most sessions shown.
pub const MAX_SESSIONS: usize = 200;
/// Most bytes of the answer to read.
pub const MAX_ANSWER: usize = 64 * 1024;
const MAX_NAME: usize = 100;
const MARK: &str = "MYXTMUX1";

/// Places a login shell often adds to the path and a plain command doesn't.
macro_rules! path {
    () => {
        r#"PATH="$PATH:/usr/local/bin:/opt/homebrew/bin:/opt/local/bin:/home/linuxbrew/.linuxbrew/bin:/snap/bin:$HOME/.local/bin:$HOME/bin"; export PATH; "#
    };
}

pub mod command;
pub mod control;
pub mod layout;
pub mod paint;
// After `path!`, which it uses.
pub mod screen;

/// Lists the sessions. One POSIX `sh` program in single quotes without a single quote, backslash, `!` or line break, so
/// every login shell hands it on unchanged. Constant; it only reads, and starts no tmux server.
///
/// The name comes last, after a space: it is the only field with free text, and tabs don't survive every tmux version.
pub const LIST: &str = concat!(
    "exec sh -c '",
    path!(),
    r#"if command -v tmux >/dev/null 2>&1; then echo "MYXTMUX1 $(tmux -V)"; "#,
    r##"tmux -u list-sessions -F "#{session_id} #{session_windows} #{session_attached} #{session_created} #{session_name}" 2>/dev/null; "##,
    r#"echo "MYXTMUX1 end"; else echo "MYXTMUX1 none"; fi' myxterm-tmux"#
);

/// One tmux session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// tmux's number for it, good until the tmux server ends.
    pub id: u32,
    /// For showing: no control or direction characters, at most 100 characters.
    pub name: String,
    pub windows: u32,
    /// How many terminals show it now.
    pub attached: u32,
    /// Seconds since 1970, by the host's clock.
    pub created: u64,
    target: Target,
}

/// What a tab opens, and opens again after a reconnect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// By name: finds it again even after the tmux server was started anew.
    Name(String),
    /// By number, for a name that doesn't go into a command.
    Id(u32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// The host has no tmux.
    NoTmux,
    /// Its sessions, by name; `more` = there were more than [`MAX_SESSIONS`].
    Sessions { list: Vec<Session>, more: bool },
    /// Not an answer to [`LIST`]: a restricted shell, a device, a cut-off connection.
    NotUnderstood,
}

/// Whether `name` may go into a command as it is: letters, digits, spaces and `_ - + @ , % ~` (`.` and `:` can't be in a
/// tmux name).
pub fn usable_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= MAX_NAME
        && name.trim() == name
        && !name.starts_with('-')
        && name.chars().all(|c| {
            c.is_alphanumeric() || matches!(c, ' ' | '_' | '-' | '+' | '@' | ',' | '%' | '~')
        })
}

/// A name as it is shown: no control or direction characters, at most 100 characters.
pub fn shown(name: &str) -> String {
    name.chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(*c, '\u{00AD}' | '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}'
                    | '\u{2060}'..='\u{206F}' | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}' | '\u{E0000}'..='\u{E007F}')
        })
        .take(MAX_NAME)
        .collect()
}

/// Reads what [`LIST`] printed. A login shell's own greeting before it is skipped.
pub fn parse(output: &[u8]) -> Answer {
    let text = String::from_utf8_lossy(&output[..output.len().min(MAX_ANSWER)]);
    let mut lines = text.lines().map(|l| l.trim_end_matches('\r'));
    loop {
        match lines.next().and_then(|l| {
            // The command sent back by a device has the mark only inside a line.
            l.strip_prefix(MARK).map(str::trim)
        }) {
            Some("none") => return Answer::NoTmux,
            Some(v) if v.starts_with("tmux") => break,
            Some(_) => return Answer::NotUnderstood,
            None if lines.clone().next().is_none() => return Answer::NotUnderstood,
            None => {}
        }
    }
    let mut list: Vec<Session> = Vec::new();
    let mut more = false;
    let mut ended = false;
    for l in lines {
        if l.strip_prefix(MARK).is_some_and(|r| r.trim() == "end") {
            ended = true;
            break;
        }
        if let Some(s) = session(l) {
            if list.len() == MAX_SESSIONS {
                more = true;
            } else if !list.iter().any(|o| o.id == s.id) {
                list.push(s);
            }
        }
    }
    list.sort_by_key(|s| (s.name.to_lowercase(), s.id));
    Answer::Sessions {
        list,
        more: more || !ended,
    }
}

fn session(line: &str) -> Option<Session> {
    let mut f = line.splitn(5, ' ');
    let id = f.next()?.strip_prefix('$')?.parse().ok()?;
    let windows = f.next()?.parse().ok()?;
    let attached = f.next()?.parse().ok()?;
    let created = f.next()?.parse().ok()?;
    let raw = f.next()?;
    let name = shown(raw);
    let target = if usable_name(raw) {
        Target::Name(raw.into())
    } else {
        Target::Id(id)
    };
    Some(Session {
        id,
        name: if name.trim().is_empty() {
            format!("${id}")
        } else {
            name
        },
        windows,
        attached,
        created,
        target,
    })
}

impl Session {
    pub fn target(&self) -> &Target {
        &self.target
    }
}

/// The command a tab runs to show `target`. It ends with a clear line if the session is gone; it never makes a new one.
pub fn attach(target: &Target) -> Option<String> {
    // `=` = exactly this name, or tmux would take another session that begins with it.
    let arg = match target {
        Target::Name(n) if usable_name(n) => format!("={n}"),
        Target::Name(_) => return None,
        Target::Id(id) => format!("${id}"),
    };
    Some(format!(
        "exec sh -c '{}exec tmux -u attach-session -t \"$1\"' myxterm-tmux '{arg}'",
        path!()
    ))
}

/// The command that shows `target` through control mode (TERM-113): its windows as tabs, over one connection.
pub fn control(target: &Target) -> Option<String> {
    Some(attach(target)?.replace("exec tmux -u attach", "exec tmux -u -CC attach"))
}

/// Whether `command` is [`control`]'s: only MyXterm's own reader understands what such a tab prints.
pub fn is_control(command: &str) -> bool {
    target_of(command).is_some_and(|t| {
        control(&t).is_some_and(|c| c == command)
            || matches!(&t, Target::Name(n) if create_control(n).is_some_and(|c| c == command))
    })
}

/// The command a tab runs to open the session called `name`, new if there is none.
pub fn create(name: &str) -> Option<String> {
    usable_name(name).then(|| {
        format!(
            "exec sh -c '{}exec tmux -u new-session -A -s \"$1\"' myxterm-tmux '{name}'",
            path!()
        )
    })
}

/// [`create`] through control mode.
pub fn create_control(name: &str) -> Option<String> {
    Some(create(name)?.replace("exec tmux -u new", "exec tmux -u -CC new"))
}

/// The session a tab's command opens, if it is one of ours: such a tab may open it again after a reconnect.
pub fn target_of(command: &str) -> Option<Target> {
    let arg = command
        .strip_suffix('\'')?
        .rsplit_once(" myxterm-tmux '")?
        .1;
    let target = match arg.strip_prefix('$') {
        Some(id) => Target::Id(id.parse().ok()?),
        None => Target::Name(arg.strip_prefix('=').unwrap_or(arg).into()),
    };
    // Exactly what this module writes, or it is somebody else's command.
    let ours = attach(&target).is_some_and(|c| c == command)
        || control(&target).is_some_and(|c| c == command)
        || matches!(&target, Target::Name(n) if [create(n), create_control(n)]
            .iter()
            .flatten()
            .any(|c| c == command));
    ours.then_some(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(out: &str) -> Vec<Session> {
        match parse(out.as_bytes()) {
            Answer::Sessions { list, more: false } => list,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_commands_are_one_word_for_every_login_shell() {
        for c in [
            LIST.to_string(),
            attach(&Target::Name("a".into())).unwrap(),
            attach(&Target::Id(3)).unwrap(),
            control(&Target::Name("a".into())).unwrap(),
            create("a").unwrap(),
            create_control("a").unwrap(),
        ] {
            let program = c
                .strip_prefix("exec sh -c '")
                .unwrap()
                .split_once("' myxterm-tmux")
                .unwrap()
                .0;
            assert!(!program.contains(['\'', '\\', '!', '\n']), "{c}");
            assert!(c.len() < 1024);
        }
        assert!(
            !LIST.lines().any(|l| l.starts_with(MARK)),
            "sent back, it is no answer"
        );
    }

    #[test]
    fn control_mode_is_known_by_its_own_command_only() {
        let t = Target::Name("web 1".into());
        for c in [
            control(&t),
            create_control("web 1"),
            control(&Target::Id(3)),
        ] {
            let c = c.unwrap();
            assert!(is_control(&c) && target_of(&c).is_some(), "{c}");
            assert!(c.contains("tmux -u -CC "), "{c}");
            assert!(!is_control(&format!("{c} ")), "somebody else's");
        }
        assert_eq!(
            target_of(&create_control("web 1").unwrap()),
            Some(t.clone())
        );
        for c in [attach(&t), create("web 1")] {
            assert!(!is_control(&c.unwrap()));
        }
        assert!(!is_control("tmux -CC attach"));
        assert_eq!(create_control("a:b"), None);
    }

    #[test]
    fn sessions_are_read_after_a_greeting() {
        let l = list(
            "Welcome!\r\nMYXTMUX1 tmux 3.4\r\n$2 3 1 1766600000 web server\r\n$0 1 0 1766500000 Admin\r\nMYXTMUX1 end\r\n",
        );
        assert_eq!(
            l.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            ["Admin", "web server"]
        );
        assert_eq!(
            (l[1].id, l[1].windows, l[1].attached, l[1].created),
            (2, 3, 1, 1_766_600_000)
        );
        assert_eq!(l[1].target(), &Target::Name("web server".into()));
        assert!(list("MYXTMUX1 tmux 3.4\nMYXTMUX1 end\n").is_empty());
        assert_eq!(parse(b"MYXTMUX1 none\n"), Answer::NoTmux);
    }

    #[test]
    fn what_is_no_answer_is_said_so() {
        for t in [
            "",
            "\n",
            "% Invalid input detected",
            LIST,
            "MYXTMUX1",
            "MYXTMUX1 bash: x",
        ] {
            assert_eq!(parse(t.as_bytes()), Answer::NotUnderstood, "{t}");
        }
        let cut = parse(b"MYXTMUX1 tmux 3.4\n$1 1 0 1 a\n$2 1 0");
        assert!(
            matches!(cut, Answer::Sessions { list, more: true } if list.len() == 1),
            "cut off"
        );
        let mut many = String::from("MYXTMUX1 tmux 3.4\n");
        for i in 0..5000 {
            many += &format!("${i} 1 0 1 s{i}\n");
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
            "-t",
            "a\u{202E}b",
            "a\"b",
            "a;b",
            "a|b",
            " a",
            "a\u{7}b",
            "a&b",
            "a*b",
        ] {
            let l = list(&format!("MYXTMUX1 tmux 3.4\n$7 1 0 1 {n}\nMYXTMUX1 end\n"));
            assert_eq!(l[0].target(), &Target::Id(7), "{n:?}");
            assert!(!l[0].name.contains(['\u{202E}', '\u{7}']));
            assert_eq!(
                (create(n), attach(&Target::Name(n.into()))),
                (None, None),
                "{n:?}"
            );
        }
        assert!(
            attach(&Target::Id(7))
                .unwrap()
                .ends_with(" myxterm-tmux '$7'")
        );
        assert_eq!(
            list("MYXTMUX1 tmux 3.4\n$7 1 0 1 \u{200B}\nMYXTMUX1 end\n")[0].name,
            "$7"
        );
        assert!(usable_name("Сервер 1") && usable_name("web-01_x"));
    }

    #[test]
    fn only_our_own_command_is_recognised() {
        for t in [Target::Name("web server".into()), Target::Id(4)] {
            assert_eq!(target_of(&attach(&t).unwrap()), Some(t));
        }
        assert_eq!(
            target_of(&create("main").unwrap()),
            Some(Target::Name("main".into()))
        );
        for c in [
            "tmux attach",
            "sudo -i",
            "reboot; exec sh -c 'x' myxterm-tmux '=a'",
            "",
            "'",
        ] {
            assert_eq!(target_of(c), None, "{c}");
        }
    }

    /// The commands against a real tmux, where one is installed: its own server on its own socket folder.
    #[cfg(unix)]
    #[test]
    fn a_real_tmux_answers() {
        use std::process::Command;
        if !Command::new("sh")
            .args(["-c", "command -v tmux"])
            .output()
            .is_ok_and(|o| o.status.success())
        {
            eprintln!("no tmux here: skipped");
            return;
        }
        let dir = std::env::temp_dir().join(format!("mxt{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sh = |c: &str| {
            Command::new("sh")
                .args(["-c", c])
                .env("TMUX_TMPDIR", &dir)
                .env_remove("TMUX")
                .output()
                .unwrap()
        };
        assert_eq!(
            parse(&sh(LIST).stdout),
            Answer::Sessions {
                list: vec![],
                more: false
            }
        );
        assert!(
            sh("tmux new-session -d -s 'web server' && tmux new-session -d -s 'x$(id)'")
                .status
                .success()
        );
        let got = parse(&sh(LIST).stdout);
        // Without a terminal `attach` can't work; what it says tells whether it found the session.
        let miss =
            String::from_utf8_lossy(&sh(&attach(&Target::Name("web".into())).unwrap()).stderr)
                .into_owned();
        let hit = String::from_utf8_lossy(
            &sh(&attach(&Target::Name("web server".into())).unwrap()).stderr,
        )
        .into_owned();
        sh("tmux kill-server");
        let _ = std::fs::remove_dir_all(&dir);
        let Answer::Sessions { list, more: false } = got else {
            panic!("{got:?}")
        };
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].target(), &Target::Name("web server".into()));
        assert!(matches!(list[1].target(), Target::Id(_)));
        assert!(miss.contains("find"), "a prefix is no match: {miss}");
        assert!(hit.contains("terminal"), "{hit}");
    }
}
