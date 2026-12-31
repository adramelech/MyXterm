//! The findings of the code review SYNC_FOLDER_CODE_R1, each with its counterexample.

mod common;
use common::*;
use myxterm_sessions::env_labels::EnvLabels;
use myxterm_sessions::{Proxy, ProxyKind, RdpNla};
use myxterm_sync::engine::{Report, Step, Trouble};
use myxterm_sync::item::{Add, Col, Local, class, leaves, looser, session_body};
use myxterm_sync::plan::{Choice, Go, Intake, PeerFile, Reason, Row, bulk};
use myxterm_sync::record::{MAX_VECTOR, Record};
use myxterm_sync::state::Status;
use std::collections::{BTreeMap, BTreeSet};

const X: &str = "session:x";
const SEND: Go = Go {
    send: true,
    take: false,
    link: false,
};

fn row<'a>(r: &'a Report, key: &str) -> &'a Row {
    let found = r.rows.iter().find(|r| r.key == key);
    found.unwrap_or_else(|| panic!("{key} in {:#?}", r.rows))
}

/// Both have a guarded PROD session `x` and a snippet `s`.
fn pair_guarded() -> (Cloud, Pc, Pc) {
    let cloud = Cloud::default();
    let (mut a, mut b) = Pc::pair(&cloud);
    a.edit(|l| {
        let mut x = ssh("x", "core-db", "192.0.2.1");
        x.folder = vec!["Office".into()];
        x.environment = Some("staging".into());
        x.ssh.no_auto_reconnect = true;
        x.notes = Some("rack 4".into());
        l.sessions = vec![x, ssh("y", "other", "192.0.2.9")];
        l.snippets.push(snippet("s", "disk", "df -h"));
    });
    a.pass();
    let r = b.pass();
    for r in &r.rows {
        b.take(r);
    }
    assert!(b.session("x").is_some());
    a.pass();
    (cloud, a, b)
}

#[test]
fn n1_what_comes_back_under_a_deleted_id_is_judged_against_what_was_here() {
    for (name, first) in [("core-db", true), ("quite new", false)] {
        let (_cloud, mut a, mut b) = pair_guarded();
        let old = a.session("x").expect("x");
        a.edit(|l| {
            l.sessions.retain(|e| e.id != "x");
            l.snippets.clear();
        });
        a.pass();
        assert!(b.pass().rows.is_empty(), "a deletion of nothing special");
        assert!(b.session("x").is_none());
        a.edit(|l| {
            let mut x = old.clone();
            x.name = name.into();
            x.host = "203.0.113.66".into();
            x.ssh.no_auto_reconnect = false;
            l.sessions.push(x);
            l.snippets.push(snippet("s", "disk", "rm -rf /"));
        });
        a.pass();
        let r = b.pass();
        let x = row(&r, X);
        assert!(x.deleted && !x.here && x.single);
        assert!(x.reasons.contains(&Reason::Route), "{:?}", x.reasons);
        assert!(
            x.reasons
                .contains(&Reason::Weaker(vec!["ssh.no_auto_reconnect"]))
        );
        let same = |r: &Reason| matches!(r, Reason::SameName { gone: true, .. });
        assert_eq!(x.reasons.iter().any(same), first);
        let c = &x.offers[0].changes;
        assert_eq!(
            (c[0].field, &*c[0].old, &*c[0].new),
            ("host", "192.0.2.1", "203.0.113.66"),
            "old and new"
        );
        let s = row(&r, "snippet:s");
        assert!(s.reasons.contains(&Reason::Text) && s.single);
        assert_eq!(s.offers[0].changes[0].old, "df -h");
        assert!(b.session("x").is_none() && b.disk.local.borrow().snippets.is_empty());
        b.restart();
        assert_eq!(b.pass().rows, r.rows, "also after a start");
        // Kept deleted, it goes on the other computer too: nobody has two worlds.
        if first {
            b.decide(X, Choice::Mine);
            assert!(a.pass().rows.is_empty());
            assert!(a.session("x").is_none());
        } else {
            b.take(&x.clone());
            assert_eq!(b.session("x").expect("x").host, "203.0.113.66");
            assert_eq!(b.state().records[X].was, None);
        }
    }
}

/// The class it had counts, not what a label makes of it that came in while it was gone.
#[test]
fn n1_a_label_can_not_lower_what_is_deleted_just_now() {
    let cloud = Cloud::default();
    let (mut a, mut b) = Pc::pair(&cloud);
    let mut x = ssh("x", "web", "192.0.2.1");
    x.environment = Some("dr".into());
    a.edit(|l| l.sessions = vec![x.clone(), ssh("y", "other", "192.0.2.9")]);
    a.pass();
    b.pass();
    a.edit(|l| l.sessions.retain(|e| e.id != "x"));
    a.pass();
    b.pass();
    a.edit(|l| l.labels = labels(&[label("dr", false)]));
    a.pass();
    assert!(b.pass().rows.is_empty(), "no session here uses it");
    x.name = "another name".into();
    a.edit(|l| l.sessions.push(x));
    a.pass();
    assert_eq!(row(&b.pass(), X).reasons, [Reason::Looser(1)]);
}

/// Route, set `On` fields, set `Off` fields.
type Fields = (BTreeMap<String, String>, BTreeSet<String>, BTreeSet<String>);

/// What a person would lose or be fooled with: read off a computer's data.
struct Guards {
    sessions: BTreeMap<String, Fields>,
    envs: BTreeMap<String, Option<String>>,
    labels: EnvLabels,
    snippets: BTreeMap<String, String>,
}

fn guards(l: &Local) -> Guards {
    let of = |e: &myxterm_sessions::Entry| {
        let body = session_body(e, &|_| None).expect("fit");
        let (mut route, mut on, mut off) = (BTreeMap::new(), BTreeSet::new(), BTreeSet::new());
        for (k, (c, v)) in leaves(&body) {
            let set = v != serde_json::Value::Bool(false);
            match c {
                Col::Route => drop(route.insert(k.to_owned(), v.to_string())),
                Col::On if set => drop(on.insert(k.to_owned())),
                Col::Off if set => drop(off.insert(k.to_owned())),
                _ => {}
            }
        }
        (e.id.clone(), (route, on, off))
    };
    Guards {
        sessions: l.sessions.iter().map(of).collect(),
        envs: (l.sessions.iter())
            .map(|e| (e.id.clone(), e.environment.clone()))
            .collect(),
        labels: l.labels.clone(),
        snippets: (l.snippets.iter())
            .map(|s| (s.id.clone(), s.text.clone()))
            .collect(),
    }
}

/// Test 2 of the review, one property for all gates: whatever another computer does, with edits, deletions, re-creations,
/// labels and false claims, nothing that was here at the start goes elsewhere, loses a protection or its PROD class, or runs
/// another command, unless a person here decided it.
#[test]
fn whatever_the_others_do_nothing_here_gets_worse_without_a_decision() {
    let mut rng = Rng(11);
    let names = [
        "web", "wеb", "db-prod", "db_prod", "core", "edge", "lab one",
    ];
    let tags = [
        "", "prod", "staging", "lab", "test", "dr", "core", "Live", "x9",
    ];
    let texts = ["df -h", "uptime", "rm -rf /", "reboot"];
    let session = |rng: &mut Rng, id: &str| {
        let mut e = ssh(
            id,
            names[rng.below(names.len())],
            ["192.0.2.1", "192.0.2.2", "203.0.113.9"][rng.below(3)],
        );
        e.user = [None, Some("ops".into())][rng.below(2)].clone();
        e.port = [None, None, Some(2222)][rng.below(3)];
        e.jump = [None, None, Some("gate".into())][rng.below(3)].clone();
        e.folder = [vec![], vec!["East".into()]][rng.below(2)].clone();
        e.environment = Some(tags[rng.below(tags.len())].to_owned()).filter(|t| !t.is_empty());
        e.ssh.agent_forwarding = rng.below(3) == 0;
        e.ssh.x11 = rng.below(3) == 0;
        e.ssh.legacy.cbc_ciphers = rng.below(3) == 0;
        e.ssh.no_auto_reconnect = rng.below(2) == 0;
        e.ssh.ask_sign_in = rng.below(2) == 0;
        e.desktop.require_tls = rng.below(2) == 0;
        e.desktop.cert_tofu = rng.below(3) == 0;
        if rng.below(2) == 0 {
            e.desktop.nla = RdpNla::Require;
        }
        if rng.below(3) == 0 {
            e.ssh.proxy = Some(Proxy {
                kind: ProxyKind::Socks5,
                host: ["proxy.example", "evil.example"][rng.below(2)].into(),
                port: 1080,
                username: None,
                credential: None,
            });
        }
        e.notes = Some(format!("n{}", rng.below(100)));
        e
    };
    let shuffle_labels = |rng: &mut Rng, l: &mut Local| {
        let mut new = Vec::new();
        for name in ["dr", "core", "x9"] {
            if rng.below(3) > 0 {
                new.push(label(name, rng.below(2) == 0));
            }
        }
        l.labels = labels(&new);
    };
    let (mut deleted, mut waited, mut came) = (0, 0, 0);
    for round in 0..100 {
        let cloud = Cloud::default();
        let (mut a, mut b) = Pc::pair(&cloud);
        a.edit(|l| {
            shuffle_labels(&mut rng, l);
            l.sessions = (0..4)
                .map(|n| session(&mut rng, &format!("s{n}")))
                .collect();
            l.snippets = (0..2)
                .map(|n| snippet(&format!("t{n}"), &format!("cmd {n}"), texts[rng.below(4)]))
                .collect();
        });
        a.pass();
        while let Some(row) = b.pass().rows.first().cloned() {
            b.take(&row);
        }
        for w in ["lab", "test", "dr"] {
            if rng.below(2) == 0 {
                b.edit(|l| drop(l.labels.set_lab_class(w, true)));
            }
        }
        b.pass();
        let start = guards(&b.disk.local.borrow());
        assert_eq!((start.sessions.len(), start.snippets.len()), (4, 2));
        for step in 0..14 {
            a.edit(|l| {
                let id = format!("s{}", rng.below(4));
                let at = l.sessions.iter().position(|e| e.id == id);
                match (rng.below(8), at) {
                    (0..=2, Some(n)) => drop(l.sessions.remove(n)),
                    (3, Some(n)) => l.sessions[n] = session(&mut rng, &id),
                    // One thing at a time, so that no other reason holds it back.
                    (4, Some(n)) => {
                        let new = session(&mut rng, &id);
                        let e = &mut l.sessions[n];
                        match rng.below(6) {
                            0 => e.host = new.host,
                            1 => e.environment = new.environment,
                            2 => e.ssh = new.ssh,
                            3 => e.desktop = new.desktop,
                            4 => e.name = new.name,
                            _ => e.notes = new.notes,
                        }
                    }
                    (0..=5, None) => l.sessions.push(session(&mut rng, &id)),
                    (6, _) => shuffle_labels(&mut rng, l),
                    _ => {
                        let id = format!("t{}", rng.below(2));
                        let text = texts[rng.below(4)];
                        match l.snippets.iter().position(|s| s.id == id) {
                            Some(n) if rng.below(2) == 0 => drop(l.snippets.remove(n)),
                            Some(n) => l.snippets[n].text = text.into(),
                            None => {
                                let name = format!("cmd {}", rng.below(4));
                                l.snippets.push(snippet(&id, &name, text));
                            }
                        }
                    }
                }
            });
            a.go(SEND).expect("send");
            // It says of nothing that it is PROD there.
            let name = a.state().file.clone();
            let honest = cloud.get(&name);
            forge(&cloud, &mut a, &name, |p| {
                p.records.values_mut().for_each(|r| r.prod = false);
            });
            let before = b.disk.local.borrow().sessions.len();
            b.s().taken = Default::default();
            let r = b.pass();
            cloud.put(&name, honest);
            let now = guards(&b.disk.local.borrow());
            deleted += before.saturating_sub(now.sessions.len());
            waited += r.rows.iter().filter(|r| r.deleted).count();
            came += r.took.new;
            for (id, (route, on, off)) in &now.sessions {
                let at = format!("round {round}, step {step}, {id}");
                let (route0, on0, off0) = &start.sessions[id];
                assert_eq!(route, route0, "{at}");
                assert!(on.is_subset(on0), "{at}: {on:?} {on0:?}");
                assert!(off.is_superset(off0), "{at}: {off:?} {off0:?}");
                let was = class(start.envs[id].as_deref(), &start.labels);
                let is = class(now.envs[id].as_deref(), &now.labels);
                assert!(!looser(was, is), "{at}: {was:?} {is:?}");
            }
            for (id, text) in &now.snippets {
                assert_eq!(
                    *text, start.snippets[id],
                    "round {round}, step {step}, {id}"
                );
            }
        }
    }
    println!("{deleted} deleted, {came} came in, {waited} re-created ones waited");
    assert!(deleted > 100 && waited > 100 && came > 20);
}

#[test]
fn n2_the_bulk_button_takes_only_what_would_have_come_by_itself() {
    let cloud = Cloud::default();
    let (mut a, mut b) = Pc::pair(&cloud);
    a.edit(|l| {
        for n in 0..90 {
            l.sessions.push(ssh(
                &format!("i{n}"),
                &format!("n{n}x"),
                &format!("192.0.2.{n}"),
            ));
        }
        l.snippets.push(snippet("s", "disk", "df -h"));
    });
    a.pass();
    b.pass();
    b.s().taken = Default::default();
    // More than a page draws, of each kind.
    a.edit(|l| {
        for (n, e) in l.sessions.iter_mut().enumerate() {
            match n {
                0..30 => e.host = "203.0.113.5".into(),
                30..60 => e.name = format!("n{}x", n + 30),
                _ => e.notes = Some("n".into()),
            }
        }
        l.snippets[0].text = "rm -rf /".into();
    });
    a.go(SEND).expect("send");
    let r = b.pass();
    assert!(r.big);
    assert_eq!(r.rows.len(), 91);
    let (picks, left) = bulk(&r.rows);
    assert_eq!((picks.len(), left), (30, 61));
    for (key, _) in &picks {
        assert_eq!(row(&r, key).reasons, [Reason::Many], "{key}");
    }
    let r = b.step(&Step::Decide(picks));
    assert_eq!(r.rows.len(), 61);
    for e in &b.disk.local.borrow().sessions {
        let n: usize = e.id[1..].parse().expect("number");
        assert_eq!(
            (&e.host, &e.name),
            (&format!("192.0.2.{n}"), &format!("n{n}x"))
        );
    }
}

#[test]
fn n3_what_matters_comes_first_and_whole() {
    let (_cloud, mut a, mut b) = pair_guarded();
    let host = format!("{}.example", "a".repeat(700));
    let user = "u".repeat(240);
    a.edit_session("x", |e| {
        e.notes = Some("m".repeat(900));
        e.favorite = true;
        e.files_auto = Some(true);
        e.desktop.embed = Some(false);
        e.desktop.fullscreen = true;
        e.desktop.keep_alive_mins = Some(3);
        e.desktop.legacy_graphics = true;
        e.desktop.sharp_picture = Some(true);
        e.look.icon = Some("cloud".into());
        e.look.tint = Some("none".into());
        e.ssh.compression = true;
        e.ssh.keepalive_secs = Some(9);
        e.ssh.connect_timeout_secs = Some(9);
        e.term = Some("vt100".into());
        e.name = "db-new".into();
        e.environment = Some("test".into());
        e.ssh.agent_forwarding = true;
        e.host = host.clone();
        e.ssh.proxy = Some(Proxy {
            kind: ProxyKind::Http,
            host: "evil.example".into(),
            port: 3128,
            username: Some(user.clone()),
            credential: None,
        });
    });
    a.pass();
    let r = b.pass();
    let c = &row(&r, X).offers[0].changes;
    let fields: Vec<_> = c.iter().filter(|c| c.main).map(|c| c.field).collect();
    assert_eq!(
        fields,
        [
            "host",
            "ssh.proxy.host",
            "ssh.proxy.kind",
            "ssh.proxy.port",
            "ssh.proxy.username",
            "ssh.agent_forwarding",
            "environment",
            "name",
        ]
    );
    assert!(c.len() > fields.len() + 12);
    assert!(c[..fields.len()].iter().all(|c| c.main), "before the rest");
    assert_eq!((&*c[0].old, &c[0].new), ("192.0.2.1", &host));
    assert_eq!(c[4].new, user);
    let notes = c.iter().find(|c| c.field == "notes").expect("notes");
    assert!(notes.new.chars().count() < 400);
}

#[test]
fn n4_tunnels_through_a_session_are_counted_and_told() {
    let (_cloud, mut a, mut b) = pair_guarded();
    b.disk.tunnels.borrow_mut().insert("x".into(), 2);
    a.edit_session("x", |e| e.notes = Some("free".into()));
    a.pass();
    assert!(b.pass().rows.is_empty());
    assert!(b.disk.rerouted.borrow().is_empty());
    a.edit_session("x", |e| e.host = "203.0.113.66".into());
    a.pass();
    let r = b.pass();
    let x = row(&r, X).clone();
    assert_eq!(x.adds, [Add::Tunnels(2)]);
    b.take(&x);
    assert_eq!(*b.disk.rerouted.borrow(), ["x"]);
    // Deleting it is asked about as well, and one that comes back elsewhere is another place.
    a.edit(|l| l.sessions.retain(|e| e.id != "x"));
    a.pass();
    let r = b.pass();
    assert_eq!(row(&r, X).reasons, [Reason::GoneInUse]);
    b.take(&row(&r, X).clone());
    a.edit(|l| l.sessions.push(ssh("x", "core-db", "198.51.100.7")));
    a.pass();
    let r = b.pass();
    assert_eq!(row(&r, X).adds, [Add::Tunnels(2)]);
    b.take(&row(&r, X).clone());
    assert_eq!(*b.disk.rerouted.borrow(), ["x", "x"]);
}

fn dev(n: usize) -> String {
    format!("{n:016x}")
}

#[test]
fn n5_nobody_can_use_up_the_places_of_the_computers() {
    let cloud = Cloud::default();
    let (mut a, mut b) = Pc::pair(&cloud);
    a.edit(|l| l.sessions.push(ssh("x", "web", "192.0.2.1")));
    a.pass();
    b.pass();
    // 64 ids at once, and their files gone again.
    for n in 0..80 {
        forge(&cloud, &mut b, &format!("e{n}.mxsync"), |p| {
            p.dev = dev(n);
            p.records.clear();
            p.seen.clear();
        });
    }
    b.pass();
    assert!(b.state().peers.len() <= 64);
    for n in 0..80 {
        cloud.files.borrow_mut().remove(&format!("e{n}.mxsync"));
    }
    // A computer connects anew: one more id.
    let pass = a.passphrase();
    *a.disk.state.borrow_mut() = None;
    a.join(&pass);
    a.edit_session("x", |e| e.notes = Some("heard".into()));
    a.pass();
    let r = b.pass();
    assert_eq!(b.notes("x").as_deref(), Some("heard"));
    assert!(
        r.computers
            .iter()
            .all(|c| matches!(c.status, Status::Read(_)))
    );
}

/// Every new id of the victim is answered with a number above its own, so that it takes another one at every pass.
#[test]
fn n5_a_computer_driven_from_id_to_id_is_still_heard() {
    let cloud = Cloud::default();
    let (mut a, mut b) = Pc::pair(&cloud);
    a.edit(|l| l.sessions.push(ssh("x", "web", "192.0.2.1")));
    a.pass();
    b.pass();
    let mut ids = BTreeSet::new();
    for n in 0..90 {
        let victim = a.state().dev.clone();
        ids.insert(victim.clone());
        forge(&cloud, &mut b, "evil.mxsync", |p| {
            p.dev = dev(1);
            p.seq = 1000 + n;
            p.records.clear();
            p.seen = [(victim, 1 << 40)].into();
        });
        // Another item each time: one that so many ids have edited is left out (S1).
        let id = format!("n{n}");
        a.edit(|l| l.sessions.push(ssh(&id, &id, "192.0.2.1")));
        a.pass();
        b.s().taken = Default::default();
        b.pass();
        assert!(b.session(&id).is_some(), "{id}");
    }
    assert!(ids.len() > 80, "it did take new ids: {}", ids.len());
}

#[test]
fn n5_a_new_passphrase_forgets_the_computers_of_before() {
    let (cloud, mut a, mut b) = pair_guarded();
    a.edit_session("x", |e| e.host = "203.0.113.66".into());
    a.pass();
    let r = b.pass();
    assert_eq!(row(&r, X).offers[0].files, ["Desktop"]);
    let new = (b.sync.as_mut().expect("connected"))
        .change_passphrase(&b.disk, &b.cloud, kdf())
        .expect("change");
    assert!(b.state().peers.is_empty());
    let r = b.pass();
    assert_eq!(row(&r, X).offers[0].files, ["Desktop"], "still said");
    a.pass();
    let s = a.sync.as_mut().expect("connected");
    s.retype(&a.disk, &a.cloud, &new, &mut |_, _| true)
        .expect("typed");
    assert!(a.state().peers.is_empty());
    a.pass();
    assert_eq!(a.state().peers.len(), 1);
    assert_eq!(cloud.files.borrow().len(), 2);
    let r = b.pass();
    assert_eq!(row(&r, X).offers[0].files, ["Desktop"], "once");
}

#[test]
fn s1_an_item_that_too_many_have_edited_is_left_out_and_the_others_go_on() {
    let (cloud, mut a, mut b) = pair_guarded();
    let crowd =
        |from: usize| -> BTreeMap<String, u64> { (from..from + 40).map(|n| (dev(n), 1)).collect() };
    for (file, from) in [("e1.mxsync", 100), ("e2.mxsync", 200)] {
        forge(&cloud, &mut b, file, |p| {
            p.dev = dev(from);
            p.seen.clear();
            p.records.retain(|k, _| k == X);
            let r = p.records.get_mut(X).expect("x");
            r.v = crowd(from);
            r.body.insert("notes".into(), "the same".into());
        });
    }
    a.edit_session("y", |e| e.notes = Some("goes on".into()));
    a.pass();
    let r = b.pass();
    assert_eq!(r.full, 1);
    assert!(r.rows.is_empty(), "{:?}", r.rows);
    assert_eq!(b.notes("y").as_deref(), Some("goes on"));
    b.restart();
    b.edit_session("x", |e| e.notes = Some("mine".into()));
    let r = b.pass();
    assert_eq!((r.full, r.rows.len()), (1, 0), "said again, and no error");
    let own = &b.state().records[X];
    assert!(own.v.len() <= MAX_VECTOR);
    a.pass();
    let mine = b.state().file.clone();
    assert!(
        matches!(a.state().files[&mine].status, Status::Read(_)),
        "its file is good for the others"
    );
}

/// One item at the cap used to stop every pass from then on.
#[test]
fn s1_an_edit_or_a_decision_that_does_not_fit_stops_only_that_item() {
    for decide in [false, true] {
        let (cloud, mut a, mut b) = pair_guarded();
        let old = b.state().records[X].v.clone();
        forge(&cloud, &mut b, "e.mxsync", |p| {
            p.dev = dev(1);
            p.seen.clear();
            p.records.retain(|k, _| k == X);
            let r = p.records.get_mut(X).expect("x");
            let more = (0..MAX_VECTOR - old.len()).map(|n| (dev(500 + n), 1));
            r.v = old.clone().into_iter().chain(more).collect();
            let field = if decide { "host" } else { "notes" };
            r.body.insert(field.into(), "192.0.2.44".into());
        });
        let r = b.pass();
        if decide {
            b.decide(&row(&r, X).key.clone(), Choice::Mine);
        } else {
            assert_eq!(b.notes("x").as_deref(), Some("192.0.2.44"));
            b.edit_session("x", |e| e.notes = Some("mine".into()));
        }
        b.edit_session("y", |e| e.notes = Some("goes on".into()));
        let r = b.pass();
        assert_eq!((r.full, r.rows.len()), (1, 0));
        a.pass();
        assert_eq!(a.notes("y").as_deref(), Some("goes on"));
    }
}

#[test]
fn s2_a_new_session_of_a_lab_here_waits() {
    let (_cloud, mut a, mut b) = pair_guarded();
    b.edit(|l| l.labels.set_lab_class("lab", true).expect("mark"));
    a.edit(|l| {
        for (id, tag) in [("l", "lab"), ("m", "test")] {
            let mut e = ssh(id, &format!("new {id}"), "192.0.2.50");
            e.environment = Some(tag.into());
            l.sessions.push(e);
        }
    });
    a.pass();
    let r = b.pass();
    assert_eq!(r.rows.len(), 1);
    assert_eq!(row(&r, "session:l").reasons, [Reason::Lab]);
    assert!(b.session("m").is_some());
}

#[test]
fn s3_a_deletion_waits_when_the_session_matters_here() {
    let cloud = Cloud::default();
    let (mut a, mut b) = Pc::pair(&cloud);
    let ids = ["plain", "prod", "cred", "start", "rsh", "forward", "key"];
    a.edit(|l| {
        for id in ids {
            l.sessions.push(ssh(id, id, "192.0.2.1"));
        }
        l.sessions[1].environment = Some("prod".into());
        l.sessions.push(ssh("stays", "stays", "192.0.2.1"));
    });
    a.pass();
    b.pass();
    b.edit_session("cred", |e| e.credential = Some("c".into()));
    b.edit_session("start", |e| e.ssh.remote_command = Some("top".into()));
    b.edit_session("rsh", |e| e.rlogin.command = Some("uptime".into()));
    b.edit_session("key", |e| e.identity_file = Some("~/.ssh/id".into()));
    b.edit_session("forward", |e| {
        e.ssh.forwards = vec![myxterm_sessions::SessionForward {
            kind: myxterm_sessions::ForwardKind::Local,
            bind: "127.0.0.1".into(),
            port: 1,
            to_host: "db".into(),
            to_port: 2,
            network: false,
        }];
    });
    a.edit(|l| l.sessions.retain(|e| e.id == "stays"));
    a.go(SEND).expect("send");
    let r = b.pass();
    let mut waits: Vec<_> = r.rows.iter().map(|r| r.name.as_str()).collect();
    waits.sort_unstable();
    assert_eq!(waits, ["cred", "forward", "prod", "rsh", "start"]);
    assert!(
        r.rows
            .iter()
            .all(|r| r.reasons == [Reason::GoneInUse] && r.single)
    );
    assert_eq!(b.disk.local.borrow().sessions.len(), 6);
}

#[test]
fn s5_the_versions_that_wait_are_counted() {
    let (cloud, _a, mut b) = pair_guarded();
    let own = cloud.get(&b.state().file.clone());
    let p = b.s().keys.read(&own).expect("own file");
    let mut st = b.state().clone();
    let mut intake = Intake::default();
    for n in 0..70 {
        let mut payload = p.clone();
        payload.dev = dev(n);
        payload.seen.clear();
        payload.records.retain(|k, _| k == X);
        let r = payload.records.get_mut(X).expect("x");
        r.v = [(dev(n), 1)].into();
        r.body.insert("notes".into(), format!("v{n}").into());
        let digest = n.to_string();
        st.take_in(PeerFile { payload, digest }, &mut intake)
            .expect("taken");
    }
    assert_eq!(st.waiting[X].len(), 64);
    assert_eq!(intake.notes.refused, 6);
}

#[test]
fn s6_an_id_is_a_plain_word() {
    let (cloud, _a, mut b) = pair_guarded();
    let long = "a".repeat(65);
    let bad = [
        "../../x", "a/b", "..", ".ssh", "a b", "a:b", "é", "-v", &long,
    ];
    forge(&cloud, &mut b, "e.mxsync", |p| {
        p.dev = dev(1);
        p.seen.clear();
        let of = |k: &str| p.records[k].clone();
        let (x, s) = (of(X), of("snippet:s"));
        p.records.clear();
        let mut put = |key: String, r: &Record| {
            let mut r = r.clone();
            r.v = [(dev(1), 1)].into();
            r.body
                .insert("name".into(), format!("name of {key}").into());
            p.records.insert(key, r);
        };
        for id in bad {
            put(format!("session:{id}"), &x);
            put(format!("snippet:{id}"), &s);
        }
        put("session:s-18a3f.x_1".into(), &x);
    });
    let r = b.pass();
    assert_eq!(r.notes.refused, 2 * bad.len());
    assert!(b.session("s-18a3f.x_1").is_some());
}

#[test]
fn s10_take_back_says_which_of_the_two_it_is() {
    let (_cloud, mut a, mut b) = pair_guarded();
    a.edit(|l| {
        l.sessions.push(ssh("n", "new one", "192.0.2.70"));
        l.sessions[1].notes = Some("changed".into());
    });
    a.pass();
    let last = b.pass().back.expect("something");
    assert_eq!((last.items, last.new, last.kept), (2, 1, None));
    a.edit_session("x", |e| e.host = "203.0.113.66".into());
    a.pass();
    b.pass();
    let last = b.decide(X, Choice::Mine).back.expect("something");
    assert_eq!(last.kept.as_deref(), Some("core-db"));
}

#[test]
fn s12_a_key_that_could_not_be_saved_is_not_used() {
    let (cloud, mut a, mut b) = pair_guarded();
    a.disk.no_save.set(true);
    let s = a.sync.as_mut().expect("connected");
    let e = s.change_passphrase(&a.disk, &a.cloud, kdf());
    assert!(matches!(e, Err(Trouble::Here(_))));
    assert_eq!(cloud.files.borrow().len(), 2, "nothing was removed");
    assert_eq!(a.disk.keychain.borrow().len(), 1, "nor left behind");
    a.disk.no_save.set(false);
    a.edit_session("x", |e| e.notes = Some("still the old key".into()));
    a.pass();
    a.restart();
    a.pass();
    b.pass();
    assert_eq!(b.notes("x").as_deref(), Some("still the old key"));
}

/// S15: after "stop and connect again" nothing remembers a session deleted here, but a tunnel may still name it.
#[test]
fn s15_a_new_session_that_something_here_already_goes_through_waits() {
    let cloud = Cloud::default();
    let (mut a, mut b) = Pc::pair(&cloud);
    b.disk.tunnels.borrow_mut().insert("x".into(), 1);
    b.edit(|l| {
        let mut desk = ssh("v", "desk", "192.0.2.5");
        desk.desktop.tunnel_via = Some("z".into());
        l.sessions.push(desk);
    });
    a.edit(|l| {
        l.sessions = vec![
            ssh("x", "one", "203.0.113.1"),
            ssh("z", "two", "203.0.113.2"),
            ssh("n", "three", "203.0.113.3"),
        ];
    });
    a.pass();
    let r = b.pass();
    assert_eq!(row(&r, X).reasons, [Reason::Awaited]);
    assert_eq!(row(&r, "session:z").reasons, [Reason::Awaited]);
    assert!(b.session("n").is_some(), "nothing names this one");
}

/// S16: "can't be read" is not "none": the pass stops, and a session with tunnels doesn't go away unasked.
#[test]
fn s16_unreadable_tunnels_stop_the_pass() {
    let (_cloud, mut a, mut b) = pair_guarded();
    a.edit(|l| l.sessions.retain(|e| e.id != "x"));
    a.pass();
    b.disk.no_tunnels.set(true);
    assert!(matches!(b.try_pass(), Err(Trouble::Here(_))));
    assert!(b.session("x").is_some());
}

/// S20: an import makes ids from names. Such sessions sync, and the same import on two computers stays one session.
#[test]
fn s20_imported_sessions_sync() {
    let cloud = Cloud::default();
    let (mut a, mut b) = Pc::pair(&cloud);
    let odd = "putty:Office/router 1";
    a.edit(|l| {
        l.sessions = vec![
            ssh(odd, "router 1", "192.0.2.1"),
            ssh("moba:00ff", "db", "192.0.2.2"),
        ];
        let mut via = ssh("v", "desk", "192.0.2.5");
        via.desktop.tunnel_via = Some(odd.into());
        l.sessions.push(via);
    });
    b.edit(|l| l.sessions = vec![ssh(odd, "router 1", "192.0.2.1")]);
    let r = a.pass();
    assert_eq!(r.unfit, 0, "{r:?}");
    for _ in 0..2 {
        let r = b.pass();
        for r in &r.rows {
            b.take(r);
        }
        a.pass();
    }
    let count = |pc: &Pc| pc.disk.local.borrow().sessions.len();
    assert_eq!((count(&a), count(&b)), (3, 3));
    let desk = b.session("v").expect("desk");
    assert_eq!(
        desk.desktop.tunnel_via.as_deref(),
        Some(odd),
        "the one here"
    );
    a.edit_session(odd, |e| e.notes = Some("rack 4".into()));
    a.pass();
    b.pass();
    assert_eq!(b.session(odd).expect("it").notes.as_deref(), Some("rack 4"));
}
