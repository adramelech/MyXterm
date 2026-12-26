use super::*;

const A: &str = "1a00000000000000000000000000000000000000000000000000000000000001";
const B: &str = "2b00000000000000000000000000000000000000000000000000000000000002";
const C: &str = "3c00000000000000000000000000000000000000000000000000000000000003";

fn id(s: &str) -> Id {
    Id::new(s).unwrap()
}

fn place(what: What) -> Place {
    Place {
        inside: Inside::Engine(Engine::Podman, id(A)),
        name: "web".into(),
        what,
    }
}

fn found(text: &str) -> Found {
    match parse(text.as_bytes()) {
        Answer::Found(f) => f,
        other => panic!("{other:?}"),
    }
}

/// One engine that answered `rows` and ended well.
fn podman(rows: &str) -> Found {
    found(&format!(
        "MYXCONT1 engine podman\n{rows}MYXCONT1 rc 0\nMYXCONT1 end\n"
    ))
}

#[test]
fn the_commands_are_one_word_for_every_login_shell() {
    let mut all = vec![
        LIST.to_string(),
        look(Engine::Docker, &id(A)),
        place(What::Shell).command(),
        place(What::Logs).command(),
    ];
    all.extend([Act::Start, Act::Stop, Act::Restart].map(|a| act(a, Engine::Docker, &id(A))));
    for c in all {
        let program = c
            .strip_prefix("exec sh -c '")
            .unwrap()
            .split_once("' myxterm-containers")
            .unwrap()
            .0;
        assert!(!program.contains(['\'', '\\', '!', '\n']), "{c}");
        assert!(program.contains("here "), "asks whose machine it is: {c}");
        assert!(!c.contains("sudo"));
        assert!(
            !c.lines().any(|l| l.starts_with(MARK)),
            "sent back, it is no answer"
        );
        assert_eq!(parse(c.as_bytes()), Answer::NotUnderstood);
    }
    assert!(
        place(What::Logs)
            .command()
            .ends_with(&format!(" podman {A}"))
    );
}

#[test]
fn only_a_whole_id_is_one() {
    assert!(Id::new(A).is_some());
    for bad in [
        "",
        "1a0000000000",
        &A[1..],
        &format!("{A}0"),
        &A.to_uppercase(),
        &format!("{};id", &A[..61]),
        &format!("{}\n", &A[..63]),
        &format!("-{}", &A[1..]),
    ] {
        assert_eq!(Id::new(bad), None, "{bad:?}");
    }
    assert_eq!(id(A).short(), "1a0000000000");
}

#[test]
fn both_engines_are_read_after_a_greeting() {
    let f = found(&format!(
        "Welcome!\r\nMYXCONT1 engine docker\r\n\
         {C}|old|web:1|Exited (0) 2 days ago|\r\n\
         {B}|web,api/web|registry.example.test:5000/web:1|Up 3 hours (healthy)|0.0.0.0:80->80/tcp, [::]:80->80/tcp\r\n\
         MYXCONT1 rc 0\r\nMYXCONT1 engine podman\r\n\
         {A}|Api|localhost/api:latest|Up 2 minutes|\r\nMYXCONT1 rc 0\r\nMYXCONT1 end\r\n"
    ));
    let names: Vec<_> = f.list.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["Api", "web", "old"], "running first");
    assert_eq!(f.engines, [Engine::Docker, Engine::Podman]);
    assert!(f.troubles.is_empty() && !f.more);
    let web = &f.list[1];
    assert_eq!((web.engine, web.state), (Engine::Docker, State::Running));
    assert_eq!(web.id, id(B));
    assert_eq!(web.image, "registry.example.test:5000/web:1");
    assert_eq!(web.ports, "0.0.0.0:80->80/tcp, [::]:80->80/tcp");
    assert_eq!(f.list[2].state, State::Stopped);
    assert!(podman("").list.is_empty());
}

#[test]
fn every_state_docker_and_podman_name_is_known() {
    for (s, want) in [
        ("Up 3 hours", State::Running),
        ("Up 3 hours (unhealthy)", State::Running),
        ("Up 3 hours (Paused)", State::Paused),
        ("Paused", State::Paused),
        ("Restarting (1) 4 seconds ago", State::Restarting),
        ("Exited (137) 1 second ago", State::Stopped),
        ("Created", State::Stopped),
        ("Dead", State::Stopped),
        ("Removal In Progress", State::Stopped),
        ("", State::Stopped),
    ] {
        assert_eq!(
            podman(&format!("{A}|a|i|{s}|\n")).list[0].state,
            want,
            "{s}"
        );
    }
}

#[test]
fn an_engine_that_fails_says_why() {
    let why = |said: &str| {
        let f = found(&format!(
            "MYXCONT1 engine docker\n{said}\nMYXCONT1 rc 1\nMYXCONT1 end\n"
        ));
        assert!(f.list.is_empty() && f.engines.is_empty());
        f.troubles[0].1.clone()
    };
    for s in [
        "permission denied while trying to connect to the Docker daemon socket at unix:///var/run/docker.sock: Get \"http://x\"",
        "permission denied while trying to connect to the docker API at unix:///var/run/docker.sock",
    ] {
        assert_eq!(why(s), Trouble::NoPermission, "{s}");
    }
    for s in [
        "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?",
        "failed to connect to the docker API at unix:///x/docker.sock; check if the path is correct and if the daemon is running: dial unix /x/docker.sock: connect: no such file or directory",
        "Cannot connect to Podman. Please verify your connection to the Linux system",
    ] {
        assert_eq!(why(s), Trouble::NotRunning, "{s}");
    }
    assert_eq!(
        why("Error: \u{1b}[31mno \u{202e}subuid ranges"),
        Trouble::Failed("Error: [31mno subuid ranges".into())
    );
    // One engine fails, the other answers.
    let f = found(&format!(
        "MYXCONT1 engine docker\nMYXCONT1 elsewhere ssh://ops@other.example.test\n\
         MYXCONT1 engine podman\n{A}|a|i|Up 1 second|\nMYXCONT1 rc 0\nMYXCONT1 end\n"
    ));
    assert_eq!(f.list.len(), 1);
    assert_eq!(
        f.troubles,
        [(
            Engine::Docker,
            Trouble::Elsewhere("ssh://ops@other.example.test".into())
        )]
    );
}

#[test]
fn what_is_no_answer_is_said_so() {
    assert_eq!(parse(b"MYXCONT1 end\n"), Answer::NoEngine);
    for t in [
        "",
        "\n",
        "% Invalid input detected",
        LIST,
        "MYXCONT1",
        "MYXCONT1 rc 0\nMYXCONT1 end",
        "MYXCONT1 engine rm\nMYXCONT1 end",
        "MYXCONT1 engine docker\nMYXCONT1 end",
    ] {
        assert_eq!(parse(t.as_bytes()), Answer::NotUnderstood, "{t}");
    }
    let cut = found(&format!("MYXCONT1 engine podman\n{A}|a|i|Up|\n{B}|b|i"));
    assert!(cut.more && cut.list.len() == 1, "cut off");
    let mut many = String::from("MYXCONT1 engine docker\n");
    for i in 0..5000 {
        many += &format!("{i:064x}|c{i}|i|Up 1 hour|\n");
    }
    let f = found(&many);
    assert!(f.more && f.list.len() == MAX_CONTAINERS);
    assert!(found(&(many + &"x".repeat(MAX_ANSWER))).more);
}

#[test]
fn hostile_text_is_only_shown_and_shown_clean() {
    for n in [
        "$(reboot)",
        "a;b",
        "-rm",
        "a b",
        "a\u{202E}b",
        "\u{1b}[2J",
        "",
        "[PROD]",
        &"n".repeat(500),
    ] {
        let c = podman(&format!("{A}|{n}|i|Up 1 hour|\n")).list.remove(0);
        assert_eq!(c.name, "1a0000000000", "{n:?}");
    }
    let c = podman(&format!(
        "{A}|ok|im\u{7}g\u{200b}|Up \u{202e}x|{}\n",
        "9".repeat(9000)
    ))
    .list
    .remove(0);
    assert_eq!((c.image.as_str(), c.status.as_str()), ("img", "Up x"));
    assert_eq!(c.ports.chars().count(), MAX_TEXT + 1);
    // A row without a whole ID is none.
    assert!(
        podman(&format!("{}|a|i|Up|\n-f|a|i|Up|\n", &A[..12]))
            .list
            .is_empty()
    );
}

#[test]
fn an_act_is_done_or_says_why_not() {
    assert_eq!(
        parse_act(format!("{A}\nMYXCONT1 rc 0\n").as_bytes()),
        Done::Ok
    );
    assert_eq!(
        parse_act(b"Error: no container with ID x found\nMYXCONT1 rc 125\n"),
        Done::Not(Trouble::Failed(
            "Error: no container with ID x found".into()
        ))
    );
    assert_eq!(
        parse_act(b"MYXCONT1 elsewhere tcp://192.0.2.1:2375\n"),
        Done::Not(Trouble::Elsewhere("tcp://192.0.2.1:2375".into()))
    );
    for t in ["", "x", "MYXCONT1 what"] {
        assert_eq!(parse_act(t.as_bytes()), Done::NotUnderstood, "{t}");
    }
}

/// The commands with made-up `docker` and `podman` programs, in a real `sh`: what is run, with which arguments.
#[cfg(unix)]
mod sh {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::PathBuf;
    use std::process::Command;

    struct Host(PathBuf);

    impl Host {
        fn new(name: &str, programs: &[(&str, &str)]) -> Host {
            let dir = std::env::temp_dir().join(format!("mxc-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            for (n, body) in programs {
                let f = dir.join(n);
                std::fs::write(&f, format!("#!/bin/sh\n{body}\n")).unwrap();
                std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            Host(dir)
        }

        /// Runs `command` with only the made-up programs. The folders `start!` adds are taken out: a real docker on
        /// the computer that runs the tests is never asked.
        fn run(&self, command: &str, env: &[(&str, &str)]) -> String {
            let only = command.replace(
                ":/usr/local/bin:/opt/homebrew/bin:/opt/local/bin:/snap/bin:",
                ":",
            );
            assert_ne!(only, command);
            let out = Command::new("/bin/sh")
                .args(["-c", &only])
                .env_clear()
                .env("PATH", format!("{}:/nowhere", self.0.display()))
                .env("HOME", &self.0)
                // `sh` itself, for the inner program.
                .envs(env.iter().copied())
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).into_owned()
        }
    }

    impl Drop for Host {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// `sh` in the folder, so that a path without the system's folders still has one.
    const SH: (&str, &str) = ("sh", "exec /bin/sh \"$@\"");

    fn engine(name: &str, id: &str) -> String {
        format!(
            "case \"$1\" in --version) echo '{name} version 1';; context) [ -n \"$CTX\" ] && echo \"$CTX\" || exit 1;; \
             ps) echo '{id}|web|i|Up 1 hour|';; exec) [ \"$NOSH\" = 1 ] && {{ echo no sh >&2; exit 127; }}; echo \"$@\";; \
             logs) [ \"$GONE\" = 1 ] && {{ echo \"Error: No such container: $4\" >&2; exit 1; }}; [ \"$3\" = 0 ] || echo \"$@\";; \
             *) echo \"$@\";; esac"
        )
    }

    #[test]
    fn each_engine_is_asked_once_and_only_about_this_host() {
        assert_eq!(
            parse(Host::new("none", &[SH]).run(LIST, &[]).as_bytes()),
            Answer::NoEngine
        );
        let (d, p) = (engine("Docker", A), engine("podman", B));
        let both = Host::new("both", &[SH, ("docker", &d), ("podman", &p)]);
        let f = found(&both.run(LIST, &[]));
        assert_eq!(f.engines, [Engine::Docker, Engine::Podman]);
        assert_eq!(f.list.len(), 2);
        // podman's own `docker` command.
        let shim = Host::new("shim", &[SH, ("docker", &p), ("podman", &p)]);
        assert_eq!(found(&shim.run(LIST, &[])).engines, [Engine::Podman]);
        // An engine that manages another machine isn't asked, and nothing is done there.
        for env in [
            ("CTX", "ssh://ops@other.example.test"),
            ("DOCKER_HOST", "tcp://192.0.2.1:2375"),
        ] {
            let f = found(&both.run(LIST, &[env]));
            assert_eq!(f.engines, [Engine::Podman]);
            assert_eq!(
                f.troubles,
                [(Engine::Docker, Trouble::Elsewhere(env.1.into()))]
            );
            let stop = both.run(&act(Act::Stop, Engine::Docker, &id(A)), &[env]);
            assert_eq!(
                parse_act(stop.as_bytes()),
                Done::Not(Trouble::Elsewhere(env.1.into()))
            );
            let shell = Place {
                inside: Inside::Engine(Engine::Docker, id(A)),
                ..place(What::Shell)
            };
            let said = both.run(&shell.command(), &[env]);
            assert!(said.contains(env.1) && !said.contains("exec"), "{said}");
        }
        let here = found(&both.run(LIST, &[("CTX", "unix:///run/user/1000/docker.sock")]));
        assert_eq!(here.engines.len(), 2);
    }

    #[test]
    fn a_container_is_used_by_its_whole_id() {
        let p = engine("podman", A);
        let h = Host::new("use", &[SH, ("podman", &p)]);
        let one = found(&h.run(&look(Engine::Podman, &id(A)), &[]));
        assert_eq!(one.list[0].id, id(A));
        for (a, word) in [
            (Act::Start, "start"),
            (Act::Stop, "stop"),
            (Act::Restart, "restart"),
        ] {
            let said = h.run(&act(a, Engine::Podman, &id(A)), &[]);
            assert!(said.starts_with(&format!("{word} {A}\n")), "{said}");
            assert_eq!(parse_act(said.as_bytes()), Done::Ok);
        }
        let logs = h.run(&place(What::Logs).command(), &[]);
        assert_eq!(logs, format!("logs --tail 500 -f {A}\n"));
        let gone = h.run(&place(What::Logs).command(), &[("GONE", "1")]);
        assert_eq!(
            gone,
            format!(
                "Error: No such container: {A}\nIt was removed or replaced by a new one: look at the containers of this host again.\n"
            )
        );
        let shell = h.run(&place(What::Shell).command(), &[]);
        assert!(
            shell.starts_with(&format!("exec -it {A} sh -c ")),
            "{shell}"
        );
        let none = h.run(&place(What::Shell).command(), &[("NOSH", "1")]);
        assert_eq!(
            none,
            "no sh\nThis container has no shell: neither bash nor sh.\n"
        );
    }
}
