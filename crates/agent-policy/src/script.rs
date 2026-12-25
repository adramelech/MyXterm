//! Which file on the host a command runs, as far as its text says (design MCP_SCRIPT_FILES 3; review R1 M3, S5).
//!
//! Pure text, no I/O. It decides what MyXterm offers to check and what a repeat window is bound to; it never says that
//! a command is safe. The rules assume a POSIX shell and work from an allow-list of characters: anything else is never
//! [`ScriptUse::File`]. What isn't recognised is [`ScriptUse::NotDetected`], which promises nothing: `make deploy`, a
//! script found through `PATH` and a shell function all look like that.

/// What a command's text says about running a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptUse {
    /// It runs this one file, as written: relative to `cd` when there is one, else to the folder commands start in.
    File { cd: Option<String>, path: String },
    /// It seems to run a file, and which one can't be told.
    Unclear,
    /// Nothing recognised. Not a statement that no file is run.
    NotDetected,
}

impl ScriptUse {
    /// The file's path as SFTP should resolve it.
    pub fn target(&self) -> Option<String> {
        match self {
            ScriptUse::File { path, .. } if path.starts_with('/') => Some(path.clone()),
            ScriptUse::File { cd: Some(cd), path } => {
                Some(format!("{}/{path}", cd.trim_end_matches('/')))
            }
            ScriptUse::File { cd: None, path } => Some(path.clone()),
            ScriptUse::Unclear | ScriptUse::NotDetected => None,
        }
    }
}

const INTERPRETERS: [&str; 15] = [
    "sh", "bash", "dash", "ksh", "zsh", "ash", "fish", "python", "perl", "ruby", "node", "php",
    "lua", "tclsh", "pwsh",
];

/// Programs that run another program named in their arguments. Never complete, which is why nothing is promised for a
/// command that isn't recognised.
const WRAPPERS: [&str; 37] = [
    "sudo",
    "doas",
    "su",
    "runuser",
    "env",
    "nohup",
    "time",
    "timeout",
    "nice",
    "ionice",
    "setsid",
    "stdbuf",
    "flock",
    "chroot",
    "exec",
    "command",
    "builtin",
    "eval",
    "xargs",
    "watch",
    "script",
    "strace",
    "ltrace",
    "taskset",
    "chrt",
    "unshare",
    "nsenter",
    "systemd-run",
    "busybox",
    "toybox",
    "sg",
    "ssh",
    "source",
    ".",
    "coproc",
    "parallel",
    "caffeinate",
];

fn base(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

/// `python3.12`, `php8.3` and `Rscript` count as their interpreter.
fn is_interpreter(word: &str) -> bool {
    let b = base(word);
    let stem = b.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    b == "Rscript" || INTERPRETERS.contains(&stem)
}

fn is_wrapper(word: &str) -> bool {
    WRAPPERS.contains(&base(word))
}

/// A program of the system written with its folder: the same as its bare name, which names no file either (code review R2
/// S9). `/usr/local/bin` is not in the list: that is where an administrator's own scripts are.
fn is_system_program(word: &str) -> bool {
    word.rsplit_once('/')
        .is_some_and(|(dir, _)| ["/bin", "/sbin", "/usr/bin", "/usr/sbin"].contains(&dir))
}

fn plain(c: char) -> bool {
    c.is_ascii_alphanumeric() || "_./-+:,@%".contains(c)
}

/// Whether some word of a command that isn't simple looks like a program file, an interpreter or a wrapper.
fn hints(command: &str) -> bool {
    command
        .split(|c: char| c.is_whitespace() || "|&;()<>{}`\"'$=".contains(c))
        .filter(|w| !w.is_empty())
        .any(|w| {
            w.starts_with("./")
                || w.starts_with("../")
                || w.starts_with("~/")
                || w.contains('\\')
                || is_interpreter(w)
                || is_wrapper(w)
        })
        || starts_with_a_path(command)
}

/// A command of the line (after an operator, or the first) whose program is written as a path.
fn starts_with_a_path(command: &str) -> bool {
    command
        .split(['|', '&', ';', '(', '\n', '{', '`'])
        .filter_map(|part| part.split_whitespace().next())
        .any(|w| w.contains('/') && !is_system_program(w))
}

/// What `command` says about running a file (see the module notes).
pub fn classify(command: &str) -> ScriptUse {
    let whole = command.trim_matches(' ');
    let unsure = || {
        if hints(whole) {
            ScriptUse::Unclear
        } else {
            ScriptUse::NotDetected
        }
    };
    let simple = whole.strip_suffix(" 2>&1").unwrap_or(whole);
    let (cd, simple) = match simple.split_once(" && ") {
        Some((first, rest)) => match first.strip_prefix("cd ") {
            Some(dir) if dir.starts_with('/') && dir.chars().all(plain) => {
                (Some(dir.to_owned()), rest)
            }
            _ => return unsure(),
        },
        None => (None, simple),
    };
    if simple.is_empty() || !simple.chars().all(|c| plain(c) || c == ' ') {
        return unsure();
    }
    let mut words = simple.split(' ').filter(|w| !w.is_empty());
    let Some(program) = words.next() else {
        return ScriptUse::NotDetected;
    };
    let first = words.next();
    // A program named by its path and nothing else is that file, whatever it is called (`./watch`).
    let named = || {
        if !program.contains('/') || program.ends_with('/') || is_system_program(program) {
            ScriptUse::NotDetected
        } else {
            ScriptUse::File {
                cd: cd.clone(),
                path: program.to_owned(),
            }
        }
    };
    // The base name decides before the path does: `/bin/bash x.sh` runs x.sh, not bash (review R1 M3).
    if is_wrapper(program) {
        return match first {
            Some(_) => ScriptUse::Unclear,
            None => named(),
        };
    }
    if is_interpreter(program) {
        return match first {
            Some(file) if !file.starts_with('-') => ScriptUse::File {
                cd,
                path: file.to_owned(),
            },
            Some("--version" | "-V") if words.next().is_none() => ScriptUse::NotDetected,
            Some(_) => ScriptUse::Unclear,
            None => named(),
        };
    }
    named()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str) -> ScriptUse {
        ScriptUse::File {
            cd: None,
            path: path.into(),
        }
    }

    #[test]
    fn a_simple_command_that_runs_a_file() {
        for (cmd, path) in [
            ("./deploy.sh", "./deploy.sh"),
            ("./deploy.sh --fast prod-eu", "./deploy.sh"),
            ("  ./deploy.sh  ", "./deploy.sh"),
            ("./deploy.sh 2>&1", "./deploy.sh"),
            ("/opt/app/bin/deploy", "/opt/app/bin/deploy"),
            ("../tools/x", "../tools/x"),
            ("scripts/run", "scripts/run"),
            ("sh x.sh", "x.sh"),
            ("bash deploy.sh a b", "deploy.sh"),
            ("/bin/bash deploy.sh", "deploy.sh"),
            ("/usr/bin/python3 x.py", "x.py"),
            ("python3.12 /srv/x.py", "/srv/x.py"),
            ("php8.3 x.php", "x.php"),
            ("node index.js", "index.js"),
            ("Rscript a.R", "a.R"),
            ("perl  x.pl", "x.pl"),
        ] {
            assert_eq!(classify(cmd), file(path), "{cmd}");
        }
        let cd = ScriptUse::File {
            cd: Some("/srv/app/".into()),
            path: "./deploy.sh".into(),
        };
        assert_eq!(classify("cd /srv/app/ && ./deploy.sh 2>&1"), cd);
        assert_eq!(cd.target().as_deref(), Some("/srv/app/./deploy.sh"));
        assert_eq!(
            classify("cd /srv && bash x.sh").target().as_deref(),
            Some("/srv/x.sh")
        );
        assert_eq!(
            classify("cd /srv && /opt/x").target().as_deref(),
            Some("/opt/x")
        );
        assert_eq!(classify("./x").target().as_deref(), Some("./x"));
    }

    /// Code review R2 S9, N1.
    #[test]
    fn a_program_of_the_system_is_no_script_and_a_named_file_is_one() {
        for cmd in [
            "/usr/bin/systemctl status nginx",
            "/usr/bin/systemctl status nginx | head",
            "/usr/bin/make deploy",
            "/bin/ls -la",
            "/usr/sbin/ip a",
            "/bin/bash",
            "/usr/bin/sudo",
        ] {
            assert_eq!(classify(cmd), ScriptUse::NotDetected, "{cmd}");
        }
        for path in [
            "./bash",
            "./watch",
            "scripts/exec",
            "/opt/bin/time",
            "/usr/local/bin/deploy",
            "/usr/bin/../local/x",
        ] {
            assert_eq!(classify(path), file(path), "{path}");
        }
        assert_eq!(classify("./watch ./x.sh"), ScriptUse::Unclear);
    }

    #[test]
    fn it_seems_to_run_a_file_but_which_one() {
        for cmd in [
            // Wrappers, whatever folder they are written with.
            "sudo ./deploy.sh",
            "sudo -n ./deploy.sh",
            "/usr/bin/sudo ./x.sh",
            "/usr/bin/env bash x.sh",
            "/usr/bin/timeout 60 ./x.sh",
            "/bin/busybox sh x.sh",
            "timeout 60 ./x.sh",
            "nice ./x.sh",
            "xargs ./x.sh",
            "exec ./x",
            "command ./x",
            "source ./env.sh",
            ". ./env.sh",
            "ssh web02 uptime",
            // Interpreter options.
            "bash -c 'rm -rf /srv/x'",
            "bash -x deploy.sh",
            "python3 -m http.server",
            "sh -s",
            // Shell syntax around something that looks like a program file.
            "./deploy.sh | tail -50",
            "cd /opt/app && ./deploy.sh 2>&1 | tail -50",
            "cd app && ./deploy.sh",
            "cd - && ./deploy.sh",
            "cd ~/app && ./deploy.sh",
            "./a.sh; ./b.sh",
            "./a.sh\n./b.sh",
            "X=1 ./deploy.sh",
            "~/bin/deploy",
            "\"./deploy.sh\"",
            "$(./x)",
            "uptime; /opt/x",
            "./x > /tmp/log",
            "sh < x.sh",
            "curl https://h.example/x.sh | bash",
            ".\\deploy.ps1",
            "./deploy*.sh",
            "./d\u{0435}ploy.sh",
            "cd /srv && cd app && ./x",
        ] {
            assert_eq!(classify(cmd), ScriptUse::Unclear, "{cmd}");
        }
    }

    /// Nothing is promised about these; several of them do run files.
    #[test]
    fn nothing_recognised() {
        for cmd in [
            "",
            " ",
            "uptime",
            "df -h",
            "systemctl status nginx",
            "tail -n 50 /var/log/syslog",
            "grep -r foo /etc | head -5",
            "make deploy",
            "npm run build",
            "ansible-playbook site.yml",
            "psql -f x.sql",
            "git pull; make",
            "bash --version",
            "python3 -V",
            "bash",
            "sudo",
            "ls /opt/",
            "cat /srv/x.sh",
        ] {
            assert_eq!(classify(cmd), ScriptUse::NotDetected, "{cmd}");
        }
    }

    /// Whatever the text: no character outside the allow-list ever gives a file, and nothing panics.
    #[test]
    fn only_plain_characters_give_a_file() {
        let odd = "\0\t\n\r!\"#$&'()*;<=>?[\\]^`{|}~\u{200b}\u{202e}\u{e9}";
        for c in odd.chars() {
            for cmd in [
                format!("./x{c}.sh"),
                format!("{c}./x.sh"),
                format!("./x.sh {c}"),
                format!("bash {c}x.sh"),
                format!("cd /srv{c} && ./x.sh"),
            ] {
                assert!(!matches!(classify(&cmd), ScriptUse::File { .. }), "{cmd:?}");
            }
        }
        // A small deterministic generator: words, separators and odd characters in any order.
        let parts = [
            "./x", "bash", "sudo", " ", "  ", "&&", " && ", "cd /a", "|", "2>&1", " 2>&1", "/",
            ".", "-c", "\u{e9}", "\\", "'", "~/", "$", "x",
        ];
        let mut n: u32 = 1;
        for _ in 0..20_000 {
            let mut cmd = String::new();
            for _ in 0..6 {
                n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                cmd.push_str(parts[(n >> 16) as usize % parts.len()]);
            }
            if let ScriptUse::File { path, .. } = classify(&cmd) {
                assert!(!path.is_empty() && path.chars().all(plain), "{cmd:?}");
            }
        }
    }
}
