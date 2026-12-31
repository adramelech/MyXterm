//! Answers and commands for images, volumes, networks and projects.

use super::*;

const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn found(kind: Kind, rows: &str) -> Found {
    let t = format!("Welcome\nMYXCONT1 engine docker\n{rows}\nMYXCONT1 rc 0\nMYXCONT1 end\n");
    match parse(kind, t.as_bytes()) {
        Answer::Found(f) => f,
        other => panic!("{other:?}"),
    }
}

fn names(f: &Found) -> Vec<&str> {
    f.list.iter().map(Thing::name).collect()
}

fn project(name: &str, running: usize, all: usize, engine: Engine) -> Thing {
    Thing {
        engine,
        item: Item::Project(Project {
            name: Name::new(name).expect("name"),
            running,
            all,
            services: Vec::new(),
            folder: String::new(),
        }),
    }
}

fn volume(name: &str, made: &str) -> Thing {
    Thing {
        engine: Engine::Docker,
        item: Item::Volume(Volume {
            name: Name::new(name).expect("name"),
            driver: "local".into(),
            made: made.into(),
            path: String::new(),
        }),
    }
}

#[test]
fn every_kind_is_read() {
    let f = found(
        Kind::Image,
        &format!(
            "sha256:{A}|142MB|2 weeks ago|web/app:1.2\n{B}|5MB|3 days ago|<none>:<none>\nshort|1|1|x:1"
        ),
    );
    assert_eq!(names(&f), ["web/app:1.2", &B[..12]]);
    assert!(
        f.list
            .iter()
            .all(|t| t.can(Act::Remove) && !t.can(Act::Stop))
    );

    let f = found(
        Kind::Volume,
        "local|2026-05-01T10:00:00+02:00|db-data|/var/lib/docker/volumes/db-data/_data\nlocal|x|--all|/\nlocal|x|a b|/",
    );
    assert_eq!(names(&f), ["db-data"]);

    let f = found(
        Kind::Network,
        &format!("{A}|bridge|bridge\n{B}|bridge|shop_default"),
    );
    assert_eq!(names(&f), ["bridge", "shop_default"]);
    assert!(!f.list[0].can(Act::Remove) && f.list[1].can(Act::Remove));

    let f = found(
        Kind::Project,
        &format!(
            "{A}|Up 3 hours|shop|web|/srv/shop\n{B}|Exited (0) 2 days ago|shop|db|/srv/shop\n{A}|Up 1 hour|shop|web|/x\n\
             {A}|Up 1 hour|$(reboot)|web|/x"
        ),
    );
    assert_eq!(names(&f), ["shop"]);
    let Item::Project(p) = &f.list[0].item else {
        panic!("a project")
    };
    assert_eq!((p.running, p.all, p.folder.as_str()), (2, 3, "/srv/shop"));
    assert_eq!(p.services, ["db", "web"]);
    assert!(f.list[0].can(Act::Start) && f.list[0].can(Act::Stop) && f.list[0].can(Act::Remove));
    let all_up = project("shop", 2, 2, Engine::Podman);
    assert!(!all_up.can(Act::Start) && !all_up.can(Act::Remove));
    assert_eq!(act(Act::Remove, &all_up), None);
}

#[test]
fn what_is_no_list() {
    assert_eq!(parse(Kind::Image, b"MYXCONT1 end\n"), Answer::NoEngine);
    for t in ["", "% Invalid input", "MYXCONT1 engine sh\n"] {
        assert_eq!(
            parse(Kind::Image, t.as_bytes()),
            Answer::NotUnderstood,
            "{t}"
        );
    }
    let t = "MYXCONT1 engine docker\npermission denied while trying to connect to the docker daemon socket\nMYXCONT1 rc 1\nMYXCONT1 end\n";
    let Answer::Found(f) = parse(Kind::Volume, t.as_bytes()) else {
        panic!("found")
    };
    assert_eq!(f.troubles, [(Engine::Docker, Trouble::NoPermission)]);
    // Cut off, and too many.
    let row = format!("{A}|bridge|n\n");
    let t = format!("MYXCONT1 engine docker\n{row}");
    assert!(
        matches!(parse(Kind::Network, t.as_bytes()), Answer::Found(f) if f.more && f.list.len() == 1)
    );
    let f = found(Kind::Network, &row.repeat(MAX_ITEMS + 1));
    assert!(f.more && f.list.len() == MAX_ITEMS);
}

#[test]
fn names_that_go_into_commands() {
    for ok in [
        "web",
        "registry.example.test:5000/a/b:1.0",
        "x@sha256",
        "_a",
        "1",
    ] {
        assert!(Name::new(ok).is_some(), "{ok}");
    }
    for no in [
        "",
        "-a",
        "a b",
        "a;b",
        "$x",
        "a'b",
        "a\nb",
        "<none>:<none>",
        "\u{e4}",
        "`a`",
        "a*",
    ] {
        assert!(Name::new(no).is_none(), "{no}");
    }
    assert!(Name::new(&"a".repeat(256)).is_none());
}

#[test]
fn an_act_ends_in_words_that_are_known() {
    let say = |t: &str| parse_act(t.as_bytes());
    assert_eq!(say("db\nMYXCONT1 rc 0\n"), Done::Ok);
    assert_eq!(say("MYXCONT1 gone\n"), Done::Gone);
    assert_eq!(
        say("Error: No such volume: db\nMYXCONT1 rc 1\n"),
        Done::Gone
    );
    assert_eq!(say("MYXCONT1 nocompose\n"), Done::NoCompose);
    assert_eq!(
        say("Error: volume is in use - [1f]\nMYXCONT1 rc 1\n"),
        Done::Not(Trouble::Failed("Error: volume is in use - [1f]".into()))
    );
    assert_eq!(say(""), Done::NotUnderstood);

    let (l, more) = parse_inspect(
        b"hi\nMYXCONT1 text\n[\n    {\n        \"Name\": \"a\x1b[2Jb\"\n    }\n]\nMYXCONT1 rc 0\n",
    )
    .expect("lines");
    assert_eq!(
        l,
        ["[", "    {", "        \"Name\": \"a[2Jb\"", "    }", "]"]
    );
    assert!(!more);
    let long = format!(
        "MYXCONT1 text\n{}MYXCONT1 rc 0\n",
        "x\n".repeat(MAX_LINES + 1)
    );
    let (l, more) = parse_inspect(long.as_bytes()).expect("lines");
    assert!(more && l.len() == MAX_LINES);
    assert_eq!(parse_inspect(b"MYXCONT1 gone\n"), Err(Done::Gone));
}

#[test]
fn the_commands_are_one_word_for_every_login_shell() {
    let net = Thing {
        engine: Engine::Podman,
        item: Item::Network(Network {
            id: Id::new(A).expect("id"),
            name: "x; reboot".into(),
            driver: String::new(),
            fixed: false,
        }),
    };
    let shop = project("shop", 1, 2, Engine::Docker);
    let mut all: Vec<String> = Kind::ALL.map(list).into();
    for t in [&net, &shop, &volume("db", "2026-05-01")] {
        all.push(inspect(t));
        all.extend(
            [Act::Look, Act::Start, Act::Stop, Act::Restart, Act::Remove]
                .iter()
                .filter_map(|a| act(*a, t)),
        );
    }
    assert_eq!(all.len(), 4 + 3 + 2 + 5 + 2);
    for c in all {
        let inside = c.strip_prefix("exec sh -c '").expect("start");
        let (inside, args) = inside.split_once("' myxterm-containers ").expect("end");
        assert!(!inside.contains(['\'', '\\', '!', '\n']), "{inside}");
        assert!(
            args.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b" -_.:/@".contains(&b)),
            "{args}"
        );
        assert!(!c.contains("reboot"));
    }
}

/// The commands with a made-up `docker`, in a real `sh`.
#[cfg(unix)]
mod sh {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;
    use std::process::Command;

    /// Runs `command` where `docker` (or `podman`) is `body`.
    fn run(engine: &str, body: &str, command: &str) -> String {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("mxs-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join(engine);
        std::fs::write(&f, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        // A real docker on the computer that runs the tests is never asked.
        let only = command.replace(
            ":/usr/local/bin:/opt/homebrew/bin:/opt/local/bin:/snap/bin:",
            ":",
        );
        assert_ne!(only, command);
        // The other engine, if the system's own folder has one, says nothing.
        let other = dir.join(if engine == "docker" {
            "podman"
        } else {
            "docker"
        });
        std::fs::write(&other, "#!/bin/sh\necho podman; exit 0\n").unwrap();
        std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o755)).unwrap();
        let out = Command::new("/bin/sh")
            .args(["-c", &only])
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", dir.display()))
            .env("HOME", &dir)
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    #[test]
    fn the_label_is_asked_for_in_quotes() {
        let said = run(
            "podman",
            "case \"$1\" in ps) for a; do :; done; echo \"$a\";; esac",
            &list(Kind::Project),
        );
        assert!(
            said.contains(
                "{{.ID}}|{{.Status}}|{{index .Labels \"com.docker.compose.project\"}}|{{index .Labels \"com.docker.compose.service\"}}|{{index .Labels \"com.docker.compose.project.working_dir\"}}"
            ),
            "{said}"
        );
    }

    #[test]
    fn volumes_are_listed_with_their_time() {
        let body = "case \"$1 $2\" in 'volume ls') echo a; echo b;; \
             'volume inspect') shift 4; for v; do echo \"local|2026-01-02|$v|/x\"; done;; esac";
        let said = run("podman", body, &list(Kind::Volume));
        let Answer::Found(f) = parse(Kind::Volume, said.as_bytes()) else {
            panic!("{said}")
        };
        assert_eq!(names(&f), ["a", "b"]);
        // None at all is an empty list, not an error.
        let said = run("podman", "exit 0", &list(Kind::Volume));
        let Answer::Found(f) = parse(Kind::Volume, said.as_bytes()) else {
            panic!("{said}")
        };
        assert!(f.list.is_empty() && f.troubles.is_empty());
    }

    #[test]
    fn only_the_same_volume_is_removed() {
        let body = "case \"$1 $2\" in 'volume inspect') echo '2026-05-01 10:00:00 +0200 CEST';; \
             'volume rm') echo \"removed $3\";; context*) exit 1;; esac";
        let same = volume("db", "2026-05-01T10:00:00+02:00");
        // docker writes the time in the same way both times; here only the digits agree.
        let said = run("docker", body, &act(Act::Remove, &same).expect("act"));
        assert!(said.starts_with("removed db\n"), "{said}");
        assert_eq!(parse_act(said.as_bytes()), Done::Ok);
        let other = volume("db", "2026-05-01T10:00:01+02:00");
        for a in [Act::Look, Act::Remove] {
            let said = run("docker", body, &act(a, &other).expect("act"));
            assert_eq!(said, "MYXCONT1 gone\n");
        }
        let gone =
            "case \"$1\" in context) exit 1;; esac; echo 'Error: no such volume: db' >&2; exit 1";
        let said = run("docker", gone, &act(Act::Remove, &same).expect("act"));
        assert_eq!(parse_act(said.as_bytes()), Done::Gone);
    }

    #[test]
    fn an_image_that_got_another_id_stays() {
        let image = Thing {
            engine: Engine::Docker,
            item: Item::Image(Image {
                id: Id::new(A).expect("id"),
                name: Name::new("web:1"),
                size: String::new(),
                made: String::new(),
            }),
        };
        let body = |id: &str| {
            format!(
                "case \"$1\" in context) exit 1;; image) echo sha256:{id};; rmi) echo \"rmi $2\";; esac"
            )
        };
        let go = act(Act::Remove, &image).expect("act");
        assert!(run("docker", &body(A), &go).starts_with("rmi web:1\n"));
        assert_eq!(run("docker", &body(B), &go), "MYXCONT1 gone\n");
    }

    #[test]
    fn a_project_is_started_by_compose_or_by_its_containers() {
        let shop = project("shop", 1, 2, Engine::Docker);
        let with =
            "case \"$1\" in context) exit 1;; ps) echo c1; echo c2;; *) echo \"$PWD: $*\";; esac";
        let said = run("docker", with, &act(Act::Start, &shop).expect("act"));
        assert!(said.starts_with("/: compose -p shop start\n"), "{said}");
        let said = run("docker", with, &act(Act::Remove, &shop).expect("act"));
        assert!(said.starts_with("/: compose -p shop down\n"), "{said}");
        let without =
            "case \"$1\" in context|compose) exit 1;; ps) echo c1; echo c2;; *) echo \"$*\";; esac";
        let said = run("docker", without, &act(Act::Stop, &shop).expect("act"));
        assert!(said.starts_with("stop c1 c2\n"), "{said}");
        let said = run("docker", without, &act(Act::Remove, &shop).expect("act"));
        assert_eq!(parse_act(said.as_bytes()), Done::NoCompose);
        let none = "case \"$1\" in context) exit 1;; esac";
        let said = run("docker", none, &act(Act::Stop, &shop).expect("act"));
        assert_eq!(parse_act(said.as_bytes()), Done::Gone);
        let said = run("docker", with, &inspect(&shop));
        assert_eq!(
            parse_inspect(said.as_bytes()).expect("lines").0,
            ["c1", "c2"]
        );
    }
}
