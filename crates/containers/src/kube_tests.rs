use super::*;

const U: &str = "4dec6f51-5f94-4355-ade9-0cbcadcc3493";

fn ctx(n: &str) -> Context {
    Context::new(n).unwrap()
}

fn name(n: &str) -> Name {
    Name::new(n).unwrap()
}

fn place() -> PodPlace {
    PodPlace {
        context: ctx("arn:aws:eks:eu-1:1:cluster/shop"),
        namespace: name("apps"),
        pod: name("web-1"),
        uid: Uid::new(U).unwrap(),
        container: name("app"),
        prod: false,
    }
}

fn all() -> Vec<Ask> {
    let c = || ctx("shop-prod");
    vec![
        Ask::Contexts,
        Ask::Current,
        Ask::Namespaces(c()),
        Ask::Pods(c(), None),
        Ask::Pods(c(), Some(name("apps"))),
        Ask::Pod(c(), name("apps"), name("web-1")),
        Ask::Delete(c(), name("apps"), name("web-1"), Uid::new(U).unwrap()),
    ]
}

fn ok(text: &str) -> Said {
    Said {
        well: true,
        text: text.into(),
        cut: false,
    }
}

fn bad(text: &str) -> Trouble {
    pods(&Said {
        well: false,
        ..ok(text)
    })
    .unwrap_err()
}

/// REG-260: every command is one word for every login shell, names its cluster, and is no answer when sent back.
#[test]
fn the_commands_are_safe_for_every_login_shell_and_name_the_cluster() {
    let tabs = [What::Shell, What::Logs].map(|w| place().remote(w));
    for c in all().iter().map(Ask::remote).chain(tabs) {
        let (program, args) = (c.strip_prefix("exec sh -c '").unwrap())
            .split_once("' myxterm-kube ")
            .unwrap();
        for part in std::iter::once(program).chain(args.split('\'')) {
            assert!(!part.contains(['\'', '\\', '!', '\n']), "{c}");
        }
        assert!(!c.contains("sudo"));
        assert_eq!(said(c.as_bytes()), Err(Trouble::NotUnderstood));
    }
    for a in all() {
        let names = a.args().iter().any(|x| x == "--context=shop-prod");
        assert_eq!(names, !matches!(a, Ask::Contexts | Ask::Current), "{a:?}");
    }
    for w in [What::Shell, What::Logs] {
        assert_eq!(
            place().args(w)[..2],
            [
                "--context=arn:aws:eks:eu-1:1:cluster/shop",
                "--namespace=apps"
            ]
        );
    }
}

#[test]
fn only_plain_names_go_into_a_command() {
    for good in [
        "lab",
        "gke_shop_eu-1_main",
        "ops@web.example.test",
        "a:6443/x=y+z~1,2",
    ] {
        assert!(Context::new(good).is_some(), "{good}");
    }
    for evil in [
        "",
        "a b",
        "a'b",
        "$(id)",
        "a;b",
        "a\\b",
        "a!b",
        "a\nb",
        "\"",
        "\u{202e}x",
        "`id`",
        &"x".repeat(254),
    ] {
        assert_eq!(Context::new(evil), None, "{evil:?}");
        assert_eq!(Name::new(evil), None, "{evil:?}");
        assert_eq!(Uid::new(evil), None, "{evil:?}");
    }
    for evil in ["-x", "x-", "Web", "../x", "a/b", ".", "..", "a_b"] {
        assert_eq!(Name::new(evil), None, "{evil:?}");
    }
    assert!(Name::new("web-6f44984b65-wxx7t").is_some() && Name::new("a.b-1").is_some());
}

#[test]
fn a_context_that_says_production_is_production() {
    let says = |n: &str| ctx(n).says_prod(|w| w == "live");
    for yes in [
        "prod",
        "shop-prod",
        "PROD",
        "eu_production_2",
        "admin@prod1",
        "x/prd",
        "shop-live",
    ] {
        assert!(says(yes), "{yes}");
    }
    for no in [
        "lab",
        "non-prod",
        "nonprod",
        "pre-prod",
        "preprod",
        "product-team",
        "reproduce",
        "staging",
        "delivery",
    ] {
        assert!(!says(no), "{no}");
    }
}

/// What a real k3s printed (names as they were made there).
const REAL: &str = "\
MYXPOD|kube-system|coredns-b665f9f77-x2gc6|544c499d-27f0-4a15-8a96-13284374d011|Running|||node-1|ReplicaSet/coredns-b665f9f77|2026-12-26T17:01:32Z|coredns,|coredns,true,0,Running;|
MYXPOD|apps|web-6f44984b65-wxx7t|fc690370-0d55-4e87-8de1-dde5ea3de826|Running|||node-1|ReplicaSet/web-6f44984b65|2026-12-26T17:02:36Z|web,side,|side,true,1,Running;web,true,2,Running;|
MYXPOD|default|badimage|d01e2ab4-793a-4a45-b967-8bc04da90847|Pending|||node-1||2026-12-26T17:02:36Z|c,|c,false,0,ImagePullBackOff;|
MYXPOD|default|crash|b73a02cb-10e4-4432-8fec-f198dc9af954|Running|||node-1||2026-12-26T17:02:36Z|c,|c,false,3,Error;|
MYXPOD|default|done|8dec824b-e8fb-4002-90d2-838d3b3e4db4|Succeeded|||node-1|Job/done|2026-12-26T17:02:36Z|c,|c,false,0,Completed;|
MYXPOD|default|leaving|8dec824b-e8fb-4002-90d2-838d3b3e4db5|Running|1||node-1|Node/node-1|<no value>|c,|c,true,0,Running;|
MYXPOD|default|new|8dec824b-e8fb-4002-90d2-838d3b3e4db6|Pending|||||<no value>|c,||
";

#[test]
fn pods_are_read_with_their_containers_and_state() {
    let f = pods(&ok(REAL)).unwrap();
    let of = |n: &str| f.list.iter().find(|p| p.name.0.starts_with(n)).unwrap();
    let states: Vec<_> = f
        .list
        .iter()
        .map(|p| (p.name.as_str(), p.status.as_str()))
        .collect();
    assert_eq!(
        states,
        [
            ("web-6f44984b65-wxx7t", "Running"),
            ("badimage", "ImagePullBackOff"),
            ("crash", "Error"),
            ("done", "Completed"),
            ("leaving", "Terminating"),
            ("new", "Pending"),
            ("coredns-b665f9f77-x2gc6", "Running"),
        ]
    );
    let web = of("web");
    let parts: Vec<_> = web.parts.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(
        parts,
        ["web", "side"],
        "in the pod's own order: the first is kubectl's own choice"
    );
    assert_eq!((web.ready(), web.restarts(), web.is_well()), (2, 3, true));
    assert_eq!(web.after(), After::New("ReplicaSet web-6f44984b65".into()));
    assert_eq!(web.since, Some(1_798_304_556));
    assert!(!of("crash").is_well() && !of("leaving").is_well() && of("leaving").is_leaving());
    assert_eq!(of("crash").after(), After::Gone);
    assert_eq!(of("done").after(), After::Maybe("Job done".into()));
    assert!(of("done").is_done());
    assert_eq!(of("leaving").after(), After::Stays);
    let new = of("new");
    assert_eq!(
        (new.parts.len(), new.node.as_str(), new.since),
        (1, "", None)
    );
}

#[test]
fn hostile_and_cut_off_rows_do_no_harm() {
    let row = |ns: &str, n: &str, uid: &str| {
        format!("MYXPOD|{ns}|{n}|{uid}|Running||||||c,|c,true,0,Running;|\n")
    };
    let evil = row("$(id)", "web", U)
        + &row("apps", "web;id", U)
        + &row("apps", "web", "'x'")
        + "MYXPOD|apps|web|";
    assert_eq!(pods(&ok(&evil)).unwrap().list, []);
    let p = pods(&ok(&format!(
        "Warning: x\nMYXPOD|apps|web|{U}|Run\u{202e}ning||\u{1b}[31mbad|no\u{7}de|Re\u{200b}plicaSet/x|2026-99-01T00:00:00Z|c,$(id),|c,true,x,Running;c2|\n"
    )))
    .unwrap()
    .list
    .remove(0);
    assert_eq!((p.status.as_str(), p.node.as_str()), ("[31mbad", "node"));
    assert_eq!(p.after(), After::New("ReplicaSet x".into()));
    assert_eq!((p.parts.len(), p.since), (1, None));
    // Bounded, and said.
    let many: String = (0..MAX_ROWS + 5)
        .map(|i| row("apps", &format!("web-{i}"), U))
        .collect();
    let f = pods(&ok(&many)).unwrap();
    assert!(f.more && f.list.len() == MAX_ROWS);
}

/// Review KS2: free text of the cluster (whoever may create a pod chooses its owner's kind) makes no row and moves none.
#[test]
fn a_pod_cannot_write_a_row_of_its_own() {
    let evil =
        format!("x\nMYXPOD|kube-system|dns|{U}|Running||||||c,|c,true,0,Running;|\nReplicaSet");
    let coded: String = evil
        .bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' => (b as char).to_string(),
            b' ' => "+".into(),
            b => format!("%{b:02X}"),
        })
        .collect();
    let row = |kind: &str| {
        format!("MYXPOD|apps|web|{U}|Running||||{kind}/a%7Cb||c,|c,false,0,Bad%3B+%2541;|\n")
    };
    let list = pods(&ok(&row(&coded))).unwrap().list;
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].status, "Bad; %41", "decoded once");
    let After::Maybe(owner) = list[0].after() else {
        panic!("no controller of Kubernetes itself")
    };
    assert!(owner.starts_with("xMYXPOD|kube-system|dns|"), "{owner}");
    // As it would come without the coding: neither of the two halves counts.
    assert_eq!(pods(&ok(&row("a|b"))).unwrap().list, []);
    let raw = pods(&ok(&row(&evil))).unwrap().list;
    assert!(raw.iter().all(|p| p.name.as_str() != "web"), "{raw:?}");
    // Every field that isn't a name, a UID, a time or a number is asked for coded.
    for free in ["kind", "reason", "nodeName", "phase"] {
        assert!(!TEMPLATE.contains(&format!("{free}}}}}|")), "{free}");
        assert!(!TEMPLATE.contains(&format!("{{{{.{free}}}}}")), "{free}");
    }
    assert_eq!(TEMPLATE.matches("urlquery").count(), 7);
}

/// Review KM3: what may have happened isn't told as not done.
#[test]
fn a_change_without_an_answer_is_left_open() {
    for t in [
        "net/http: request canceled (Client.Timeout exceeded while awaiting headers)",
        "Unable to connect to the server: context deadline exceeded",
        "error: unexpected EOF",
        "",
    ] {
        assert!(bad(t).leaves_open(), "{t}");
    }
    assert!(Trouble::TimedOut.leaves_open() && Trouble::NotUnderstood.leaves_open());
    for t in [
        "The connection to the server 127.0.0.1:1 was refused - did you specify the right host or port?",
        "Unable to connect to the server: dial tcp: lookup x: no such host",
        "Error from server (Forbidden): no",
        "Error from server (NotFound): pods \"a\" not found",
        "error: You must be logged in to the server (Unauthorized)",
    ] {
        assert!(!bad(t).leaves_open(), "{t}");
    }
}

#[test]
fn why_there_is_no_answer_is_told_apart() {
    assert_eq!(
        bad("Error from server (Forbidden): pods is forbidden: User \"nobody\" cannot list resource \"pods\""),
        Trouble::Forbidden("Error from server (Forbidden): pods is forbidden: User \"nobody\" cannot list resource \"pods\"".into())
    );
    let refused = "E1226 19:03:31.190155 1234813 memcache.go:381] \"Couldn't get\" err=\"x\"\nThe connection to the server 127.0.0.1:1 was refused - did you specify the right host or port?\n";
    assert_eq!(
        bad(refused),
        Trouble::NoCluster("The connection to the server 127.0.0.1:1 was refused - did you specify the right host or port?".into())
    );
    assert!(matches!(
        bad("error: You must be logged in to the server (Unauthorized)"),
        Trouble::SignIn(_)
    ));
    assert!(matches!(
        bad("Unable to connect to the server: getting credentials: exec: \"aws\" not found"),
        Trouble::SignIn(_)
    ));
    assert_eq!(
        bad("Error from server (NotFound): pods \"alone\" not found"),
        Trouble::Gone
    );
    assert_eq!(
        bad(
            "Error from server (Conflict): Operation cannot be fulfilled on Pod \"alone\": the UID in the precondition (1) does not match"
        ),
        Trouble::Replaced
    );
    assert_eq!(
        bad("Error in configuration: context was not found for specified context: nope"),
        Trouble::Failed(
            "Error in configuration: context was not found for specified context: nope".into()
        )
    );
    assert_eq!(bad(""), Trouble::Failed(String::new()));
}

#[test]
fn a_host_answers_in_a_frame() {
    assert_eq!(said(b"Welcome\nMYXKUBE1 none\n"), Err(Trouble::NoKubectl));
    assert_eq!(
        said(b"MYXKUBE1 run\r\na\r\n\r\nMYXKUBE1 rc 0\r\n"),
        Ok(ok("a\n\n"))
    );
    assert!(
        !said(b"MYXKUBE1 run\nerror\n\nMYXKUBE1 rc 1\n")
            .unwrap()
            .well
    );
    // The host ended it.
    for rc in [124, 137] {
        let t = format!("MYXKUBE1 run\nlate\nMYXKUBE1 rc {rc}\n");
        assert_eq!(said(t.as_bytes()), Err(Trouble::TimedOut));
    }
    for t in ["", "% Invalid input", "MYXKUBE1 rc 0"] {
        assert_eq!(said(t.as_bytes()), Err(Trouble::NotUnderstood), "{t:?}");
    }
    assert_eq!(said(b"MYXKUBE1 run\na\n"), Err(Trouble::CutOff));
    let long = format!("MYXKUBE1 run\n{}", REAL.repeat(MAX_ANSWER / REAL.len() + 1));
    let f = pods(&said(long.as_bytes()).unwrap()).unwrap();
    assert!(f.more && f.list.len() == MAX_ROWS);
}

#[test]
fn contexts_and_namespaces() {
    let (f, odd) = contexts(&ok("shop-prod\nlab\nmy cluster\n$(id)\n\n")).unwrap();
    assert_eq!(f.list, [ctx("lab"), ctx("shop-prod")]);
    assert_eq!(odd, 2, "said, not left out in silence");
    assert_eq!(current(&ok("lab\n\n")), Some(ctx("lab")));
    assert_eq!(current(&ok("")), None);
    let none = Said {
        well: false,
        ..ok("error: current-context is not set")
    };
    assert_eq!(current(&none), None);
    let n = namespaces(&ok(
        "namespace/apps\nnamespace/default\nx\nnamespace/$(id)\n",
    ))
    .unwrap();
    assert_eq!(n.list, [name("apps"), name("default")]);
}

#[test]
fn ages_are_short() {
    let ages = [5, 119, 120, 7199, 7200, 172_799, 172_800].map(|s| age(1000, 1000 + s));
    assert_eq!(ages, ["5s", "119s", "2m", "119m", "2h", "47h", "2d"]);
    assert_eq!(age(1000, 5), "0s");
    assert_eq!(epoch("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(epoch("2000-02-29T00:00:01Z"), Some(951_782_401));
}

/// The commands with a made-up `kubectl`, in a real `sh`: what is run, with which arguments.
#[cfg(unix)]
mod sh {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;
    use std::process::Command;

    /// Runs `command` where `kubectl` is `body`, and no other one.
    fn run(name: &str, body: Option<&str>, command: &str) -> String {
        run_with(name, body, None, command)
    }

    fn run_with(name: &str, body: Option<&str>, limit: Option<&str>, command: &str) -> String {
        let dir = std::env::temp_dir().join(format!("mxk-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let all = [
            ("sh", Some("exec /bin/sh \"$@\"")),
            ("cat", Some("exec /bin/cat")),
            ("kubectl", body),
            ("timeout", limit),
        ];
        for (n, body) in all.into_iter().filter_map(|(n, b)| Some((n, b?))) {
            let f = dir.join(n);
            std::fs::write(&f, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let folders =
            ":/usr/local/bin:/opt/homebrew/bin:/opt/local/bin:/snap/bin:/var/lib/rancher/rke2/bin:";
        let only = command.replace(folders, ":");
        assert_ne!(only, command);
        let out = Command::new("/bin/sh")
            .args(["-c", &only])
            .env_clear()
            .env("PATH", format!("{}:/nowhere", dir.display()))
            .env("HOME", &dir)
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    #[test]
    fn kubectl_gets_the_arguments_as_they_are() {
        assert_eq!(
            said(run("none", None, &Ask::Contexts.remote()).as_bytes()),
            Err(Trouble::NoKubectl)
        );
        for a in all() {
            let out = run(
                "args",
                Some("for a; do echo \"[$a]\"; done; cat"),
                &a.remote(),
            );
            let got = said(out.as_bytes()).unwrap();
            let want: String = a.args().iter().map(|x| format!("[{x}]\n")).collect();
            assert!(got.well);
            assert_eq!(
                got.text.trim_end(),
                (want + &a.input().unwrap_or_default()).trim_end()
            );
        }
        let out = run(
            "fails",
            Some("echo no >&2; exit 7"),
            &Ask::Contexts.remote(),
        );
        assert_eq!(
            contexts(&said(out.as_bytes()).unwrap()),
            Err(Trouble::Failed("no".into()))
        );
    }

    /// Review KS5: nothing on the host ends a kubectl that waits for a sign-in when MyXterm stops listening.
    #[test]
    fn the_host_itself_ends_kubectl_where_it_can() {
        let ask = Ask::Pods(ctx("lab"), None).remote();
        // As the real one is called, and as it ends: with everything in it.
        let real = "[ \"$1 $2 $3\" = \"-s KILL 20\" ] || exit 125; shift 3; case \"$1\" in sh) exec \"$@\";; esac; echo \"LIMITED $1\"; exit 137";
        let out = run_with("limit", Some("echo ran"), Some(real), &ask);
        assert!(out.contains("LIMITED kubectl"), "{out}");
        assert_eq!(said(out.as_bytes()), Err(Trouble::TimedOut));
        // One that takes its limit another way, or none: kubectl runs without it.
        for other in [Some("echo usage; exit 1"), None] {
            let out = run_with("nolimit", Some("echo ran"), other, &ask);
            assert_eq!(said(out.as_bytes()).unwrap().text.trim(), "ran");
        }
        assert!(ask.contains(&format!("timeout -s KILL {HOST_ENDS_IT} sh")));
    }

    /// REG-261: a tab goes only into the pod that was picked, not into a later one of the same name.
    #[test]
    fn a_tab_goes_only_into_the_pod_that_was_picked() {
        let same = format!(
            "case \"$*\" in *jsonpath*) echo {U};; *\"-c :\") ;; *) for a; do echo \"[$a]\"; done;; esac"
        );
        let shell = run("shell", Some(&same), &place().remote(What::Shell));
        let args: String = place()
            .args(What::Shell)
            .iter()
            .map(|a| format!("[{a}]\n"))
            .collect();
        assert_eq!(shell, args, "the same as on this computer");
        let logs = run("logs", Some(&same), &place().remote(What::Logs));
        let args: String = place()
            .args(What::Logs)
            .iter()
            .map(|a| format!("[{a}]\n"))
            .collect();
        assert_eq!(logs, args);

        let other = "case \"$*\" in *jsonpath*) echo 11111111-2222;; *) echo RAN;; esac";
        let gone = "case \"$*\" in *jsonpath*) exit 1;; *\"-o name\"*) echo not found;; *) echo RAN;; esac";
        for (body, says) in [(other, "replaced by a new one"), (gone, "not found")] {
            for w in [What::Shell, What::Logs] {
                let out = run("other", Some(body), &place().remote(w));
                assert!(out.contains(says) && !out.contains("RAN"), "{out}");
            }
        }
        let none = format!(
            "case \"$*\" in *jsonpath*) echo {U};; *) echo 'exec: \"sh\": executable file not found in $PATH'; exit 1;; esac"
        );
        let out = run("noshell", Some(&none), &place().remote(What::Shell));
        assert!(
            out.ends_with("This container has no shell: neither bash nor sh.\n"),
            "{out}"
        );
    }
}
