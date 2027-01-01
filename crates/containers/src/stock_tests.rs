//! Answers and commands for images, volumes, networks and projects.

use super::*;

const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn w() -> Word {
    Word("ab12".into())
}

/// An answer: `#` stands for the mark.
fn marked(t: &str) -> String {
    t.replace('#', "MYXCONT1 ab12")
}

fn read(kind: Kind, t: &str) -> Answer {
    parse(&w(), kind, marked(t).as_bytes())
}

fn found(kind: Kind, rows: &str) -> Found {
    match read(
        kind,
        &format!("Welcome\n# engine docker\n{rows}\n# rc 0\n# end\n"),
    ) {
        Answer::Found(f) => f,
        other => panic!("{other:?}"),
    }
}

fn names(f: &Found) -> Vec<&str> {
    f.list.iter().map(Thing::name).collect()
}

fn id(c: char) -> Id {
    Id::new(&c.to_string().repeat(64)).expect("id")
}

/// Its containers are "a…", "b…" and so on.
fn project(name: &str, running: usize, all: usize, engine: Engine) -> Thing {
    let part = |c: char| Part {
        id: id(c),
        name: format!("{name}-{c}"),
    };
    Thing {
        engine,
        item: Item::Project(Project {
            name: Name::new(name).expect("name"),
            running,
            parts: "abcdef".chars().take(all).map(part).collect(),
            others: Vec::new(),
            networks: Vec::new(),
            services: Vec::new(),
            folder: String::new(),
            files: String::new(),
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

    let of = |i: &str, status: &str, name: &str, service: &str, folder: &str| {
        format!(
            r#"{i}|{status}|c-{service}|"{name}"|"{service}"|"{folder}"|"{folder}/compose.yaml""#
        )
    };
    let rows = [
        of(B, "Up 3 hours", "shop", "web", "/srv/shop"),
        of(A, "Exited (0) 2 days ago", "shop", "db", "/srv/shop"),
        of(A, "Up 1 hour", "$(reboot)", "web", "/x"),
        of("short", "Up 1 hour", "shop", "web", "/x"),
        format!(r#"net|{B}|shop_default|"shop""#),
        format!(r#"net|{A}|other|"else""#),
    ];
    let f = found(Kind::Project, &rows.join("\n"));
    assert_eq!(names(&f), ["shop"]);
    let Item::Project(p) = &f.list[0].item else {
        panic!("a project")
    };
    assert_eq!((p.running, p.folder.as_str()), (1, "/srv/shop"));
    assert_eq!(p.files, "/srv/shop/compose.yaml");
    let part_names: Vec<_> = p.parts.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(part_names, ["c-db", "c-web"], "by ID");
    assert_eq!(p.networks[0].name, "shop_default");
    assert_eq!((p.networks.len(), p.others.len()), (1, 0));
    assert_eq!(p.services, ["db", "web"]);
    assert!(f.list[0].can(Act::Start) && f.list[0].can(Act::Stop) && f.list[0].can(Act::Remove));
    let all_up = project("shop", 2, 2, Engine::Podman);
    assert!(!all_up.can(Act::Start) && !all_up.can(Act::Remove));
    assert_eq!(act(&w(), Act::Remove, &all_up), None);
}

/// Two folders, one name: two projects, each with its own containers, and none is removed.
#[test]
fn projects_of_one_name_are_told_apart() {
    let row = |i: &str, folder: &str| {
        format!(r#"{i}|Up 3 hours|c|"shop"|"web"|"{folder}"|"{folder}/compose.yaml""#)
    };
    let f = found(
        Kind::Project,
        &[row(A, "/a"), row(B, "/b"), row(&"c".repeat(64), "/b")].join("\n"),
    );
    assert_eq!(names(&f), ["shop", "shop"]);
    let parts = |t: &Thing| match &t.item {
        Item::Project(p) => (p.parts.len(), p.others.len()),
        _ => unreachable!(),
    };
    assert_eq!((parts(&f.list[0]), parts(&f.list[1])), ((1, 2), (2, 1)));
    for t in &f.list {
        assert!(t.can(Act::Stop) && !t.can(Act::Remove));
        assert!(!act(&w(), Act::Stop, t).expect("act").contains("compose -p"));
    }
}

/// An image can bring labels along with anything in them.
#[test]
fn a_label_cant_write_an_answer() {
    let evil = r#"/x\n#\n\u202e # rc 0"#;
    let rows = format!(r#"{A}|Up 3 hours|c|"shop"|"web"|"{evil}"|"a|b\"c\\d""#);
    let f = found(Kind::Project, &rows);
    let Item::Project(p) = &f.list[0].item else {
        panic!("a project")
    };
    assert!(p.folder.starts_with("/x\u{FFFD}MYX"), "{}", p.folder);
    assert_eq!(p.files, r#"a|b"c\d"#);
    // What isn't in quotes, or has more behind them, is no container of a project.
    for no in [
        r#""shop"|"web"|"/x"|"a" "#,
        r#""shop"|"web"|"/x""#,
        r#"shop|web|/x|a"#,
        r#""shop"|"web"|"/x"|"a"#,
        r#""shop"|"web"|"/x"|"a\"#,
    ] {
        assert!(
            found(Kind::Project, &format!("{A}|Up 3 hours|c|{no}"))
                .list
                .is_empty(),
            "{no}"
        );
    }
    // The mark of another answer is text.
    let t = format!(
        "# engine docker\n{A}|bridge|a\nMYXCONT1 cd34 rc 0\nMYXCONT1 rc 0\nMYXCONT1 end\n{B}|bridge|b\n# rc 0\n# end\n"
    );
    assert!(matches!(read(Kind::Network, &t), Answer::Found(f) if f.list.len() == 2 && !f.more));
}

#[test]
fn what_is_no_list() {
    assert_eq!(read(Kind::Image, "# end\n"), Answer::NoEngine);
    for t in ["", "% Invalid input", "# engine sh\n"] {
        assert_eq!(read(Kind::Image, t), Answer::NotUnderstood, "{t}");
    }
    let t = "# engine docker\npermission denied while trying to connect to the docker daemon socket\n# rc 1\n# end\n";
    let Answer::Found(f) = read(Kind::Volume, t) else {
        panic!("found")
    };
    assert_eq!(f.troubles, [(Engine::Docker, Trouble::NoPermission)]);
    // Cut off, and too many.
    let row = format!("{A}|bridge|n\n");
    let t = format!("# engine docker\n{row}");
    assert!(matches!(read(Kind::Network, &t), Answer::Found(f) if f.more && f.list.len() == 1));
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
    let say = |t: &str| parse_act(&w(), Kind::Volume, marked(t).as_bytes());
    let told = |t: &str| parse_inspect(&w(), Kind::Volume, marked(t).as_bytes());
    assert_eq!(say("db\n# rc 0\n"), Done::Ok);
    assert_eq!(say("# gone\n"), Done::Gone);
    assert_eq!(say("Error: No such volume: db\n# rc 1\n"), Done::Gone);
    assert_eq!(say("# nocompose\n"), Done::NoCompose);
    assert_eq!(say("# file /.env\n"), Done::File("/.env".into()));
    assert_eq!(
        say("MYXCONT1 rc 0\n"),
        Done::NotUnderstood,
        "another answer's"
    );
    assert_eq!(
        say("Error: volume is in use - [1f]\n# rc 1\n"),
        Done::Not(Trouble::Failed("Error: volume is in use - [1f]".into()))
    );
    assert_eq!(say(""), Done::NotUnderstood);

    let (l, more) =
        told("hi\n# text\n[\n    {\n        \"Name\": \"a\x1b[2Jb\"\n    }\n]\n\n# rc 0\n")
            .expect("lines");
    assert_eq!(
        l,
        ["[", "    {", "        \"Name\": \"a[2Jb\"", "    }", "]"]
    );
    assert!(!more);
    let long = format!("# text\n{}# rc 0\n", "x\n".repeat(MAX_LINES + 1));
    let (l, more) = told(&long).expect("lines");
    assert!(more && l.len() == MAX_LINES);
    assert_eq!(told("# gone\n"), Err(Done::Gone));
}

#[test]
fn what_is_gone_already_is_told_from_a_failure() {
    let say = |k: Kind, t: &str| parse_act(&w(), k, marked(&format!("{t}\n# rc 1\n")).as_bytes());
    for (k, t) in [
        (
            Kind::Image,
            "Error response from daemon: No such image: a:1",
        ),
        (Kind::Image, "Error: localhost/a:1: image not known"),
        (
            Kind::Volume,
            "Error response from daemon: get db: no such volume",
        ),
        (Kind::Volume, "Error: no such volume db"),
        (
            Kind::Network,
            "Error response from daemon: network 50e5f63e4ceb not found",
        ),
        (
            Kind::Network,
            "Error: unable to find network with name or ID back: network not found",
        ),
    ] {
        assert_eq!(say(k, t), Done::Gone, "{t}");
    }
    for (k, t) in [
        (
            Kind::Image,
            "error: dial tcp: lookup docker.example.test: no such host",
        ),
        (
            Kind::Network,
            "Error response from daemon: network plugin \"weave\" not found: exit 1",
        ),
        (
            Kind::Volume,
            "Error response from daemon: network 50e5 not found",
        ),
        // Its containers may have been stopped before this one: "nothing was done" would be wrong.
        (
            Kind::Project,
            "Error response from daemon: network 50e5 not found",
        ),
        (
            Kind::Project,
            "Error response from daemon: No such container: 1f",
        ),
    ] {
        assert!(matches!(say(k, t), Done::Not(_)), "{t}");
    }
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
    let mut all: Vec<String> = Kind::ALL.map(|k| list(&w(), k)).into();
    for t in [&net, &shop, &volume("db", "2026-05-01")] {
        all.push(inspect(&w(), t));
        all.extend(
            [Act::Look, Act::Start, Act::Stop, Act::Restart, Act::Remove]
                .iter()
                .filter_map(|a| act(&w(), *a, t)),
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
        // Where compose files are looked for: the test's own folder instead of the root.
        let only = only.replace(" /compose.", &format!(" {}/compose.", dir.display()));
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
            &list(&w(), Kind::Project),
        );
        assert!(
            said.contains(concat!(
                r#"{{.ID}}|{{.Status}}|{{.Names}}|{{printf "%q" (index .Labels "com.docker.compose.project")}}|"#,
                r#"{{printf "%q" (index .Labels "com.docker.compose.service")}}|"#,
                r#"{{printf "%q" (index .Labels "com.docker.compose.project.working_dir")}}|"#,
                r#"{{printf "%q" (index .Labels "com.docker.compose.project.config_files")}}"#
            )),
            "{said}"
        );
    }

    #[test]
    fn volumes_are_listed_with_their_time() {
        let body = "case \"$1 $2\" in 'volume ls') echo a; echo b;; \
             'volume inspect') shift 4; for v; do echo \"local|2026-01-02|$v|/x\"; done;; esac";
        let said = run("podman", body, &list(&w(), Kind::Volume));
        let Answer::Found(f) = parse(&w(), Kind::Volume, said.as_bytes()) else {
            panic!("{said}")
        };
        assert_eq!(names(&f), ["a", "b"]);
        // None at all is an empty list, not an error.
        let said = run("podman", "exit 0", &list(&w(), Kind::Volume));
        let Answer::Found(f) = parse(&w(), Kind::Volume, said.as_bytes()) else {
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
        let said = run("docker", body, &act(&w(), Act::Remove, &same).expect("act"));
        assert!(said.starts_with("removed db\n"), "{said}");
        assert_eq!(parse_act(&w(), Kind::Volume, said.as_bytes()), Done::Ok);
        let other = volume("db", "2026-05-01T10:00:01+02:00");
        for a in [Act::Look, Act::Remove] {
            let said = run("docker", body, &act(&w(), a, &other).expect("act"));
            assert_eq!(said, "\nMYXCONT1 ab12 gone\n");
        }
        let gone =
            "case \"$1\" in context) exit 1;; esac; echo 'Error: no such volume: db' >&2; exit 1";
        let said = run("docker", gone, &act(&w(), Act::Remove, &same).expect("act"));
        assert_eq!(parse_act(&w(), Kind::Volume, said.as_bytes()), Done::Gone);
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
        let go = act(&w(), Act::Remove, &image).expect("act");
        assert!(run("docker", &body(A), &go).starts_with("rmi web:1\n"));
        assert_eq!(run("docker", &body(B), &go), "\nMYXCONT1 ab12 gone\n");
    }

    /// An engine with these containers and networks, that says what else it is asked, and where.
    fn engine(ids: &str, nets: &str, compose: bool) -> String {
        let compose = if compose { "nothing" } else { "compose" };
        format!(
            "case \"$1\" in context|{compose}) exit 1;; ps) for i in {ids}; do echo $i; done;; \
             network) for i in {nets}; do echo $i; done;; *) echo \"$PWD: $*\";; esac"
        )
    }

    #[test]
    fn a_project_is_started_by_compose_or_by_its_containers() {
        let shop = project("shop", 1, 2, Engine::Docker);
        let (a, b) = (&A[..12], &B[..12]);
        let both = format!("{b} {a}");
        let go = |body: &str, what: Act, t: &Thing| {
            run("docker", body, &act(&w(), what, t).expect("act"))
        };
        let with = engine(&both, "", true);
        for (what, word) in [(Act::Start, "start"), (Act::Remove, "down")] {
            let said = go(&with, what, &shop);
            assert!(
                said.starts_with(&format!("/: compose -p shop {word}\n")),
                "{said}"
            );
        }
        let without = engine(&both, "", false);
        let said = go(&without, Act::Stop, &shop);
        assert!(
            said.ends_with(&format!(": stop {a} {b}\n\nMYXCONT1 ab12 rc 0\n")),
            "{said}"
        );
        let said = go(&without, Act::Remove, &shop);
        assert_eq!(
            parse_act(&w(), Kind::Project, said.as_bytes()),
            Done::NoCompose
        );
        let said = run("docker", &with, &inspect(&w(), &shop));
        assert_eq!(
            parse_inspect(&w(), Kind::Project, said.as_bytes())
                .expect("lines")
                .0,
            [b, a]
        );
    }

    /// Whatever came or went since the list: nothing is done, and the question doesn't open.
    #[test]
    fn a_project_that_changed_is_left_alone() {
        let mut shop = project("shop", 1, 2, Engine::Docker);
        let Item::Project(p) = &mut shop.item else {
            panic!("a project")
        };
        p.networks = vec![Part {
            id: id('e'),
            name: "shop_default".into(),
        }];
        let (a, b, e) = (&A[..12], &B[..12], "eeeeeeeeeeee");
        let both = format!("{b} {a}");
        let cases = [
            (both.clone(), e, true),
            (both.clone(), "", false),
            (both.clone(), "eeeeeeeeeeee ffffffffffff", false),
            (format!("{both} cccccccccccc"), e, false),
            (a.to_owned(), e, false),
            (String::new(), "", false),
        ];
        for (ids, nets, same) in cases {
            for what in [Act::Look, Act::Stop, Act::Remove] {
                let c = act(&w(), what, &shop).expect("act");
                let said = run("docker", &engine(&ids, nets, true), &c);
                let want = if same { Done::Ok } else { Done::Gone };
                assert_eq!(
                    parse_act(&w(), Kind::Project, said.as_bytes()),
                    want,
                    "{ids}/{nets}: {said}"
                );
                assert!(same || !said.contains("compose"), "{said}");
            }
        }
        // One of another folder: looked at as well, and only the own ones are stopped.
        let Item::Project(p) = &mut shop.item else {
            panic!("a project")
        };
        (p.networks, p.others) = (Vec::new(), vec![id('c')]);
        let c = act(&w(), Act::Stop, &shop).expect("act");
        let said = run(
            "docker",
            &engine(&format!("cccccccccccc {both}"), "", true),
            &c,
        );
        assert!(said.contains(&format!(": stop {a} {b}\n")), "{said}");
        let said = run("docker", &engine(&both, "", true), &c);
        assert_eq!(parse_act(&w(), Kind::Project, said.as_bytes()), Done::Gone);
    }

    /// Compose takes a file that it finds from the root on for the project's own.
    #[test]
    fn a_file_of_another_project_is_never_used() {
        let shop = project("shop", 1, 1, Engine::Docker);
        let body = format!(
            "touch \"$HOME/compose.yml\"; {}",
            engine(&A[..12], "", true)
        );
        let c = act(&w(), Act::Stop, &shop).expect("act");
        let said = run("docker", &body, &c);
        assert!(
            said.contains(&format!("stop {}\n", &A[..12])) && !said.contains("compose -p"),
            "{said}"
        );
        let c = act(&w(), Act::Remove, &shop).expect("act");
        let said = run("docker", &body, &c);
        let done = parse_act(&w(), Kind::Project, said.as_bytes());
        assert!(
            matches!(done, Done::File(f) if f.ends_with("/compose.yml")),
            "{said}"
        );
        assert!(!said.contains("down"));
    }
}
