//! "Send root password" (AUTO-107) against a real sshd with the real `su` and `sudo`: whether their questions are found, and
//! what a right and a wrong password come to. Ignored, and does nothing without its environment.
//!
//! `MYXTERM_ROOT_STEP_LAB`: a folder with `target` (`user host port`), `key` (a private key for the sign-in),
//! `known_hosts` and `passwords` (the user's, then root's, one a line). Made for a throw-away machine: `ci.yml` does it.
#![cfg(unix)]

use myxterm_ssh::AgentSource;
use myxterm_sshterm::root_step::{How, Mark, Moment, Outcome, Press, RootStep};
use myxterm_sshterm::{EngineLink, Hop, Target, UiBroker};
use myxterm_terminal::{Palette, Session, Size};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const SIZE: Size = Size {
    cols: 100,
    rows: 30,
    cell_width: 8,
    cell_height: 16,
};

fn moment(s: &Session) -> Moment {
    Moment {
        connection: 1,
        output: s.received(),
        inputs: s.inputs(),
        question: s.question(),
        on_screen: true,
    }
}

fn screen(s: &Session) -> String {
    let lines = s.snapshot(&Palette::default()).lines;
    let text: Vec<_> = lines.iter().map(|l| l.text.trim_end()).collect();
    text.join("\n").trim().to_string()
}

fn wait<T>(what: &str, s: &Session, mut f: impl FnMut() -> Option<T>) -> T {
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(t) = f() {
            return t;
        }
        assert!(Instant::now() < until, "{what}:\n{}", screen(s));
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// One connection that becomes root, up to what the password came to.
fn try_it(dir: &Path, how: How, password: &str, random: u8) -> (Session, Outcome) {
    let target = std::fs::read_to_string(dir.join("target")).expect("target");
    let [user, host, port] = target.split_whitespace().collect::<Vec<_>>()[..] else {
        panic!("target: user host port")
    };
    let mut hop = Hop::new(host, port.parse().expect("port"), user);
    hop.identity_files = vec![dir.join("key")];
    let mut t = Target::new(hop, vec![dir.join("known_hosts")]);
    t.agent = AgentSource::Disabled;
    t.timeout = Some(Duration::from_secs(15));
    let mark = Mark::new([random; 8]);
    t.command = Some(mark.command(how));
    let (broker, _rx) = UiBroker::new(&t, None, None);
    let link = EngineLink::default();
    let spec = myxterm_sshterm::stream_spec_linked(&t, broker, (100, 30), link.clone());
    let s = Session::spawn_stream(spec, SIZE, |_| {}).expect("session");
    wait("no sign-in", &s, || link.is_up().then_some(()));

    let mut step = RootStep::new(how, mark, user, Instant::now()).expect("a step");
    wait("the question wasn't found", &s, || {
        step.look(&moment(&s), Instant::now()).then_some(())
    });
    let pressed = wait("no press was taken", &s, || {
        match step.press(false, &moment(&s), Instant::now()) {
            Press::Go(p) => Some(p),
            _ => None,
        }
    });
    assert!(step.still(&pressed, &moment(&s), Instant::now()));
    assert!(s.write_secret(password.as_bytes(), Some(Duration::from_secs(2))));
    let out = wait("nothing came of it", &s, || {
        if s.exit_reason().is_some() {
            return step.ended(s.exit_status(), Instant::now());
        }
        step.outcome(&moment(&s), Instant::now())
    });
    assert_eq!(
        s.secret_shown(),
        myxterm_terminal::Shown::No,
        "su and sudo don't echo"
    );
    assert!(!screen(&s).contains(password));
    (s, out)
}

#[test]
#[ignore = "needs a real server with su and sudo, see the top of the file"]
fn real_questions_are_found_and_answered() {
    let Some(dir) = std::env::var_os("MYXTERM_ROOT_STEP_LAB").map(PathBuf::from) else {
        return eprintln!("MYXTERM_ROOT_STEP_LAB is not set: nothing was tried");
    };
    let passwords = std::fs::read_to_string(dir.join("passwords")).expect("passwords");
    let [own, root] = passwords.lines().collect::<Vec<_>>()[..] else {
        panic!("passwords: the user's, then root's")
    };
    for (n, how, right) in [(1, How::Sudo, own), (2, How::Su, root)] {
        let (s, out) = try_it(&dir, how, right, n);
        assert_eq!(out, Outcome::Worked, "{how:?}\n{}", screen(&s));
        s.write(&b"echo uid=$(id -u).\r"[..]);
        wait("not root", &s, || {
            screen(&s).contains("uid=0.").then_some(())
        });
        let (s, out) = try_it(&dir, how, "not-the-password", n + 2);
        assert_eq!(out, Outcome::Refused, "{how:?}\n{}", screen(&s));
    }
}
