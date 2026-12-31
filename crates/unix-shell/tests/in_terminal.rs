//! The Unix shell in MyXterm's own terminal: the real program, started as a local tab starts it. Needs `MYXTERM_UNIX_PROGRAMS`,
//! the folder with the finished programs (the workflow unix-tools sets it).
#![cfg(windows)]

use myxterm_terminal::{Command, Session, Size};
use std::time::{Duration, Instant};

struct Tab(Session);

/// `#` for an administrator, as in bash.
fn at_prompt(screen: &str) -> bool {
    screen.trim_end().ends_with(['$', '#'])
}

impl Tab {
    fn open(folder: &std::path::Path, home: &std::path::Path) -> Tab {
        let own = myxterm_unix_shell::checked(folder).expect("the Unix shell");
        let home = home.to_string_lossy().into_owned();
        let command = Command {
            program: Some(own.to_string_lossy().into_owned()),
            working_directory: Some((&home).into()),
            env: vec![
                ("HOME".into(), home.clone()),
                (
                    myxterm_unix_shell::HISTORY_VARIABLE.into(),
                    format!("{home}\\{}", myxterm_unix_shell::HISTORY_FILE),
                ),
            ],
            ..Default::default()
        };
        let size = Size {
            cols: 100,
            rows: 30,
            cell_width: 8,
            cell_height: 16,
        };
        let tab = Tab(Session::spawn(&command, size, |_| {}).expect("a terminal"));
        tab.wait("the first prompt", at_prompt);
        tab
    }

    fn wait(&self, what: &str, done: impl Fn(&str) -> bool) -> String {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let screen = self.0.screen_squeezed();
            if done(&screen) {
                return screen;
            }
            assert!(Instant::now() < end, "no {what} on this screen:\n{screen}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn run(&self, line: &str, want: &str) {
        self.0.write(format!("{line}\r").into_bytes());
        // The screen comes without its blanks.
        let want = want.replace(' ', "");
        self.wait(&want, |s| s.contains(&want) && at_prompt(s));
    }
}

#[test]
fn a_tab_with_the_unix_shell() {
    let Some(folder) = std::env::var_os("MYXTERM_UNIX_PROGRAMS") else {
        assert!(
            std::env::var_os("MYXTERM_UNIX_REQUIRED").is_none(),
            "MYXTERM_UNIX_PROGRAMS isn't set"
        );
        eprintln!("skipped: MYXTERM_UNIX_PROGRAMS isn't set");
        return;
    };
    let home = tempfile::tempdir().expect("a folder");
    let tab = Tab::open(folder.as_ref(), home.path());
    tab.run(
        "echo sum=$((40+2)) term=$TERM",
        "sum=42 term=xterm-256color",
    );
    tab.run(
        "seq 100 | grep 7$ | awk '{ s += $1 } END { print \"seven=\" s }'",
        "seven=520",
    );
    tab.run("printf 'дом\\n家\\n' | tac | xargs", "家 дом");
    // The system's own programs, by the search path of the system.
    tab.run(
        "for p in ssh scp; do which $p >/dev/null && echo got-$p; done",
        "got-scp",
    );
    tab.run("ssh -V 2>&1 | tr a-z A-Z", "OPENSSH");
    // Our commands don't leak into programs that this shell starts: those find what they find anywhere else (Git's grep
    // on GitHub's computers).
    let outside = std::process::Command::new("cmd")
        .args(["/c", "where grep"])
        .output()
        .expect("cmd");
    let outside = String::from_utf8_lossy(&outside.stdout).lines().count();
    tab.run(
        "echo $(cmd /c 'where grep' 2>/dev/null | wc -l)-grep-outside",
        &format!("{outside}-grep-outside"),
    );

    tab.0.write(&b"sleep 60\r"[..]);
    std::thread::sleep(Duration::from_millis(1200));
    tab.0.write(&b"\x03"[..]);
    tab.wait("a prompt after Ctrl+C", at_prompt);
    tab.run("echo status=$?", "status=130");

    tab.0.write(&b"seq 500 | less\r"[..]);
    tab.wait("less", |s| s.ends_with("2829:"));
    tab.0.write(&b"G"[..]);
    tab.wait("the end of the text", |s| s.contains("500"));
    tab.0.write(&b"q"[..]);
    tab.wait("the prompt after less", at_prompt);

    // A line with a space before it isn't kept.
    tab.run(" echo secret-$((3*3))", "secret-9");
    tab.0.write(&b"exit\r"[..]);
    let file = home.path().join(myxterm_unix_shell::HISTORY_FILE);
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let kept = std::fs::read_to_string(&file).unwrap_or_default();
        if kept.contains("seq 500 | less") {
            assert!(!kept.contains("secret-"), "{kept}");
            break;
        }
        assert!(Instant::now() < end, "no history: {kept:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}
