//! What a member's computer makes of the team's files. REG-293 to REG-299.

mod common;
use common::entry;
use common::*;
use myxterm_sessions::*;
use myxterm_sync::item::{Add, adds};
use myxterm_team::folder::At;
use myxterm_team::list::Role;
use myxterm_team::look::{BUDGET, Lists};
use myxterm_team::plan::*;
use myxterm_team::publish::{Item, Refused};
use myxterm_team::session::{Doc, MAX_STEP, Shared, file_name};
use myxterm_team::state::{Standing, State, Why};
use proptest::prelude::*;
use std::sync::atomic::Ordering;

fn at(host: &str) -> Shared {
    shared("db", host)
}

// --- Coming in ---

#[test]
fn a_new_session_comes_in_and_asks_before_it_connects() {
    let mut w = world();
    let mut b = at("10.0.0.1");
    b.folder = vec!["East".into()];
    let id = w.ben.publish(&w.m, None, &b).unwrap();
    w.member.t_mut().user = Some("me".into());
    w.member.pass(&w.m);
    let e = w.member.get(&id).unwrap();
    assert_eq!((e.name.as_str(), e.host.as_str()), ("db", "10.0.0.1"));
    assert_eq!(e.folder, ["Net ops", "East"]);
    assert_eq!(e.user.as_deref(), Some("me"));
    assert_eq!(w.member.ask(&id), Ask::New);
    w.member.pass(&w.m);
    assert_eq!(w.member.list.len(), 1);
    w.member.say(&id, Choice::Seen);
    assert_eq!(w.member.ask(&id), Ask::No);
    w.member.pass(&w.m);
    assert_eq!(w.member.ask(&id), Ask::No);
}

#[test]
fn harmless_changes_come_in_and_what_is_mine_stays() {
    let mut w = world();
    let id = w.known(&at("10.0.0.1"));
    w.member.edit(&id, |e| {
        e.credential = Some("mine".into());
        e.notes = Some("my notes".into());
        e.user = Some("me".into());
        e.look.tint = Some("red".into());
    });
    let mut b = at("10.0.0.1");
    (b.name, b.folder, b.term) = ("db-east".into(), vec!["East".into()], Some("xterm".into()));
    w.change(&id, &b);
    let e = w.member.get(&id).unwrap();
    assert_eq!((e.name.as_str(), &e.folder[1][..]), ("db-east", "East"));
    assert_eq!(e.term.as_deref(), Some("xterm"));
    assert_eq!(e.credential.as_deref(), Some("mine"));
    assert_eq!(e.notes.as_deref(), Some("my notes"));
    assert_eq!(e.user.as_deref(), Some("me"));
    // The team says nothing about the terminal any more: it was the team's, so it goes.
    b.term = None;
    w.change(&id, &b);
    assert_eq!(w.member.get(&id).unwrap().term, None);
    assert!(w.member.waiting().is_empty());
}

// --- REG-294: a changed place ---

#[test]
fn a_changed_place_waits_and_the_session_stays_where_it_was() {
    for change in [
        |b: &mut Shared| b.host = "10.6.6.6".into(),
        |b: &mut Shared| b.port = Some(2222),
        |b: &mut Shared| b.jump = Some("evil".into()),
        |b: &mut Shared| b.kind = Kind::Telnet,
    ] {
        let mut w = world();
        let id = w.known(&at("10.0.0.1"));
        let was = w.member.get(&id).unwrap().clone();
        let mut b = at("10.0.0.1");
        change(&mut b);
        w.change(&id, &b);
        let e = w.member.get(&id).unwrap();
        assert_eq!(
            (&e.host, e.port, &e.jump, e.kind),
            (&was.host, was.port, &was.jump, was.kind)
        );
        assert_eq!(w.member.ask(&id), Ask::Changed);
        assert!(w.member.reasons(&id).contains(&Reason::Place));
        // It says so also when `teams.json` is lost.
        w.member.state = State::default();
        assert_eq!(w.member.ask(&id), Ask::Changed);
    }
}

#[test]
fn the_usual_port_and_the_case_of_a_host_are_no_change() {
    let mut w = world();
    let id = w.known(&at("DB.example"));
    let mut b = at("db.example");
    b.port = Some(22);
    w.change(&id, &b);
    assert!(w.member.waiting().is_empty());
    assert_eq!(w.member.ask(&id), Ask::No);
}

#[test]
fn keep_stays_with_the_old_place_until_the_next_change() {
    let mut w = world();
    let id = w.known(&at("10.0.0.1"));
    w.change(&id, &at("10.0.0.2"));
    w.member.say(&id, Choice::Keep);
    assert_eq!(w.member.get(&id).unwrap().host, "10.0.0.1");
    assert_eq!(w.member.ask(&id), Ask::No);
    let t = w.member.t();
    let own = t.differs(
        w.member.get(&id).unwrap(),
        &t.sessions[&id],
        &w.member.labels,
    );
    assert_eq!(own, [Field::Host]);
    w.change(&id, &at("10.0.0.3"));
    assert_eq!(w.member.ask(&id), Ask::Changed);
    let r = w.member.reasons(&id);
    assert!(r.contains(&Reason::Mine(vec![Field::Host])), "{r:?}");
    w.member.say(&id, Choice::Take);
    assert_eq!(w.member.get(&id).unwrap().host, "10.0.0.3");
}

/// An answer is for the version that was shown.
#[test]
fn an_old_answer_is_no_answer() {
    let mut w = world();
    let id = w.known(&at("10.0.0.1"));
    w.change(&id, &at("10.0.0.2"));
    let seen = w.member.t().sessions[&id]
        .waiting
        .as_ref()
        .unwrap()
        .hash
        .clone();
    w.change(&id, &at("10.6.6.6"));
    let out = w.member.with(|s, team, ctx| {
        let r = s.decide(team, &id, Choice::Take, Some(&seen), ctx);
        (Changes::default(), r)
    });
    assert_eq!(out, Err(Stale));
}

/// A new session nobody has opened follows the team, unless something of the person's would go along.
/// What was worked out from a list that somebody has edited meanwhile isn't written, not even in part.
#[test]
fn an_edit_in_between_stops_the_whole_write() {
    let before = vec![entry("a", "a", "10.0.0.1"), entry("b", "b", "10.0.0.2")];
    let mut after = before.clone();
    after[0].host = "10.0.0.9".into();
    after[1].host = "10.0.0.8".into();
    after.push(entry("c", "c", "10.0.0.3"));
    let ch = Changes::between(&before, &after);
    assert_eq!((ch.len(), ch.rerouted().len(), ch.added().len()), (3, 2, 1));

    let mut same = before.clone();
    ch.apply(&mut same).unwrap();
    assert_eq!(same, after);

    // Edited, deleted, and an id that is there already.
    let mut edited = before.clone();
    edited[1].credential = Some("mine".into());
    let mut deleted = before.clone();
    deleted.pop();
    let mut there = before.clone();
    there.push(entry("c", "c", "192.0.2.7"));
    for list in [edited, deleted, there] {
        let mut now = list.clone();
        assert_eq!(ch.apply(&mut now), Err(Stale));
        assert_eq!(now, list, "nothing of it was written");
    }
}

#[test]
fn an_unopened_session_asks_once_not_twice() {
    let mut w = world();
    let id = w.ben.publish(&w.m, None, &at("10.0.0.1")).unwrap();
    w.member.pass(&w.m);
    w.change(&id, &at("10.0.0.2"));
    assert_eq!(w.member.get(&id).unwrap().host, "10.0.0.2");
    assert_eq!(w.member.ask(&id), Ask::New);
    w.member.edit(&id, |e| e.credential = Some("mine".into()));
    w.change(&id, &at("10.0.0.3"));
    assert_eq!(w.member.get(&id).unwrap().host, "10.0.0.2");
    assert!(w.member.reasons(&id).contains(&Reason::Place));
}

/// "Seen" is an answer to the first question only.
#[test]
fn seen_does_not_answer_a_changed_place() {
    let mut w = world();
    let id = w.known(&at("10.0.0.1"));
    w.change(&id, &at("10.0.0.2"));
    let r = w.member.with(|s, team, ctx| {
        (
            Changes::default(),
            s.decide(team, &id, Choice::Seen, None, ctx),
        )
    });
    assert_eq!(r, Err(Stale));
}

// --- REG-294: names (M3) ---

#[test]
fn a_new_session_with_a_known_name_waits() {
    // Removed and added anew under another id, in one pass and in two.
    for two in [false, true] {
        let mut w = world();
        let id = w.known(&at("10.0.0.1"));
        w.ben.item(&w.m, &Item::Remove(id.clone())).unwrap();
        if two {
            w.member.pass(&w.m);
            assert!(w.member.list.is_empty());
        }
        let new = w
            .ben
            .publish(&w.m, None, &shared("D B", "10.6.6.6"))
            .unwrap();
        w.member.pass(&w.m);
        assert!(w.member.get(&new).is_none(), "{two}");
        let r = w.member.reasons(&new);
        assert!(
            matches!(&r[..], [Reason::SameName(f)] if f.place.host == "10.0.0.1"),
            "{r:?}"
        );
        if !two {
            // The old one doesn't go while a wolf in its clothes waits.
            assert_eq!(w.member.reasons(&id), [Reason::Replaced]);
            assert!(w.member.get(&id).is_some());
        }
        w.member.say(&new, Choice::Take);
        assert_eq!(w.member.ask(&new), Ask::New);
        w.member.pass(&w.m);
        assert!(w.member.get(&id).is_none());
    }
}

#[test]
fn the_name_of_a_session_of_mine_or_of_another_team_waits() {
    let mut w = world();
    w.member.list.push(entry("own", "db", "192.0.2.9"));
    let id = w.ben.publish(&w.m, None, &at("10.0.0.1")).unwrap();
    let same = w
        .ben
        .publish(&w.m, None, &shared("DB", "192.0.2.9"))
        .unwrap();
    w.member.pass(&w.m);
    assert!(matches!(&w.member.reasons(&id)[..], [Reason::SameName(_)]));
    // The same place under the same name is nothing to worry about.
    assert!(w.member.get(&same).is_some());
}

#[test]
fn a_rename_onto_a_former_name_waits() {
    let mut w = world();
    let a = w.known(&at("10.0.0.1"));
    let b = w.known(&shared("test", "10.0.0.2"));
    w.change(&a, &shared("db-old", "10.0.0.1"));
    assert_eq!(w.member.get(&a).unwrap().name, "db-old");
    w.change(&b, &shared("db", "10.0.0.2"));
    assert_eq!(w.member.get(&b).unwrap().name, "test");
    assert!(matches!(&w.member.reasons(&b)[..], [Reason::SameName(_)]));
    // Names of a team that was left count as well.
    w.member
        .with(|s, team, ctx| (s.leave(team, false, ctx), ()));
    assert!(!w.member.state.former.is_empty());
}

#[test]
fn two_new_ones_with_one_name_do_not_stop_each_other() {
    let mut w = world();
    w.ben.publish(&w.m, None, &at("10.0.0.1")).unwrap();
    w.ben.publish(&w.m, None, &at("10.0.0.2")).unwrap();
    w.member.pass(&w.m);
    assert_eq!(w.member.list.len(), 2);
}

// --- REG-295: PROD and classes ---

fn staging() -> Shared {
    Shared {
        environment: Some("staging".into()),
        ..at("10.0.0.1")
    }
}

#[test]
fn prod_comes_as_prod_and_can_not_be_taken_off() {
    let mut w = world();
    let mut b = at("10.0.0.1");
    // A label of theirs that means nothing here.
    (b.environment, b.production) = (Some("core".into()), true);
    let id = w.known(&b);
    assert_eq!(
        w.member.get(&id).unwrap().environment.as_deref(),
        Some("prod")
    );
    w.member.edit(&id, |e| e.environment = Some("lab".into()));
    w.member.pass(&w.m);
    assert_eq!(
        w.member.get(&id).unwrap().environment.as_deref(),
        Some("prod")
    );
    // Losing the mark waits.
    w.change(&id, &staging());
    assert!(w.member.reasons(&id).contains(&Reason::Looser));
    assert_eq!(
        w.member.get(&id).unwrap().environment.as_deref(),
        Some("prod")
    );
}

#[test]
fn a_second_way_to_a_prod_host_is_prod() {
    let mut w = world();
    let mut own = entry("own", "billing", "10.0.0.1");
    own.environment = Some("prod".into());
    w.member.list.push(own);
    let id = w.ben.publish(&w.m, None, &at("10.0.0.1")).unwrap();
    w.member.pass(&w.m);
    assert_eq!(
        w.member.get(&id).unwrap().environment.as_deref(),
        Some("prod")
    );
}

#[test]
fn a_lab_class_waits() {
    let mut w = world();
    // The person has said that AI agents may do more in the lab.
    w.member.labels.set_lab_class("lab", true).unwrap();
    let lab = Shared {
        environment: Some("lab".into()),
        ..at("10.0.0.1")
    };
    let new = w.ben.publish(&w.m, None, &lab).unwrap();
    w.member.pass(&w.m);
    assert_eq!(w.member.reasons(&new), [Reason::Lab]);
    let id = w.known(&Shared {
        name: "web".into(),
        host: "10.0.0.7".into(),
        ..staging()
    });
    w.change(
        &id,
        &Shared {
            name: "web".into(),
            host: "10.0.0.7".into(),
            ..lab
        },
    );
    assert_eq!(w.member.reasons(&id), [Reason::Looser]);
}

// --- REG-296: what goes off (M4) ---

fn powerful(e: &mut Entry) {
    e.credential = Some("cred".into());
    e.identity_file = Some("key".into());
    e.ssh.x11 = true;
    e.ssh.x11_trusted = true;
    e.ssh.x11_own = Some(OwnXServer::Full);
    e.ssh.agent_forwarding = true;
    e.ssh.remote_command = Some("tmux".into());
    e.ssh.proxy_command = vec!["nc".into()];
    e.ssh.proxy = Some(Proxy {
        kind: ProxyKind::Http,
        host: "proxy".into(),
        port: 3128,
        username: Some("me".into()),
        credential: Some("proxy".into()),
    });
    e.ssh.legacy.sha1_kex = true;
    e.ssh.env = vec!["A=b".into()];
    e.ssh.forwards = vec![SessionForward {
        kind: ForwardKind::Remote,
        bind: "127.0.0.1".into(),
        port: 1,
        to_host: "h".into(),
        to_port: 2,
        network: true,
    }];
    let d = &mut e.desktop;
    (d.cert_tofu, d.blank_password, d.play_sound) = (true, true, true);
    d.gateway = Some(RdpGateway {
        host: "gw".into(),
        port: None,
        same_user: true,
        user: None,
        credential: Some("gw".into()),
    });
    d.shared_folders = vec![SharedFolder {
        path: "/x".into(),
        changes: true,
    }];
}

#[test]
fn after_a_new_place_nothing_of_mine_gives_it_power() {
    let mut w = world();
    let id = w.known(&at("10.0.0.1"));
    w.member.edit(&id, powerful);
    let was = w.member.get(&id).unwrap().clone();
    // Only the port: the credential may be for this host.
    let mut b = at("10.0.0.1");
    b.port = Some(2200);
    w.change(&id, &b);
    let shown = w.member.waiting()[0].off.clone();
    assert_eq!(
        w.member.get(&id).unwrap().credential.as_deref(),
        Some("cred")
    );
    w.member.say(&id, Choice::Take);
    let e = w.member.get(&id).unwrap().clone();
    assert_eq!(e.port, Some(2200));
    assert_eq!(adds(&e), [Add::KeyFile]);
    assert_eq!(shown.len(), adds(&was).len() - 1);
    assert!(!e.ssh.x11 && !e.ssh.agent_forwarding && e.ssh.legacy == SshLegacy::default());
    let d = &e.desktop;
    assert!(!d.cert_tofu && !d.blank_password && !d.play_sound);
    assert!(!d.gateway.as_ref().unwrap().same_user);
    assert_eq!(w.member.ask(&id), Ask::No);
    // One click puts it back, at the new place.
    w.member.say(&id, Choice::PutBack);
    let back = w.member.get(&id).unwrap().clone();
    assert_eq!(
        back,
        Entry {
            port: Some(2200),
            ..was
        }
    );
    let r = w.member.with(|s, team, ctx| {
        (
            Changes::default(),
            s.decide(team, &id, Choice::PutBack, None, ctx),
        )
    });
    assert_eq!(r, Err(Stale));
}

#[test]
fn use_the_teams_switches_off_too() {
    let mut w = world();
    let id = w.known(&at("10.0.0.1"));
    w.member.edit(&id, |e| {
        powerful(e);
        e.host = "10.0.0.9".into();
    });
    w.member.say(&id, Choice::Team);
    let e = w.member.get(&id).unwrap();
    assert_eq!(
        (e.host.as_str(), &adds(e)[..]),
        ("10.0.0.1", &[Add::KeyFile][..])
    );
}

/// Every field of a session, decided: which of them survive a new place. A new power has to be put into `powers`.
#[test]
fn what_a_new_place_switches_off_is_a_list() {
    let mut e = entry("x", "db", "h");
    powerful(&mut e);
    strip(&mut e);
    let json = serde_json::to_value(&e).unwrap();
    let text = json.to_string();
    for gone in ["cred", "tmux", "nc", "A=b", "/x", "\"gw\",\"same"] {
        assert!(!text.contains(gone), "{gone}: {text}");
    }
}

// --- Removals ---

#[test]
fn a_removal_waits_when_the_session_is_in_use() {
    type Use = (fn(&mut Pc, &str), fn(&Reason) -> bool);
    let uses: [Use; 4] = [
        (
            |p, id| p.edit(id, |e| e.credential = Some("c".into())),
            |r| matches!(r, Reason::InUse(_)),
        ),
        (
            |p, id| p.edit(id, |e| e.environment = Some("prod".into())),
            |r| *r == Reason::Production,
        ),
        (
            |p, id| p.edit(id, |e| e.name = "mine".into()),
            |r| matches!(r, Reason::Mine(_)),
        ),
        (
            |p, id| {
                let own = p.get(id).unwrap().id.clone();
                p.tunnels.insert(own, 1);
            },
            |r| matches!(r, Reason::InUse(a) if a[..] == [Add::Tunnels(1)]),
        ),
    ];
    for (n, (using, reason)) in uses.into_iter().enumerate() {
        let mut w = world();
        let id = w.known(&at("10.0.0.1"));
        using(&mut w.member, &id);
        w.ben.item(&w.m, &Item::Remove(id.clone())).unwrap();
        w.member.pass(&w.m);
        assert!(
            w.member.reasons(&id).iter().any(reason),
            "{n}: {:?}",
            w.member.reasons(&id)
        );
        w.member.say(&id, Choice::Keep);
        assert_eq!(w.member.list[0].team, None);
        w.member.pass(&w.m);
        assert_eq!(w.member.list.len(), 1, "{n}");
    }
}

#[test]
fn a_file_that_is_gone_is_no_removal() {
    let mut w = world();
    let id = w.known(&at("10.0.0.1"));
    w.m.remove(At::Sessions, &file_name(&id).unwrap());
    w.member.pass(&w.m);
    assert!(w.member.get(&id).is_some());
    assert_eq!(w.member.t().sessions[&id].standing, Standing::Missing);
    // An editor puts it back; nobody notices.
    w.ben.have(&id);
    w.ben.item(&w.m, &Item::Again(id.clone())).unwrap();
    w.member.pass(&w.m);
    assert_eq!(w.member.t().sessions[&id].standing, Standing::Fine);
    assert!(w.member.waiting().is_empty());
}

#[test]
fn many_at_once_wait() {
    let mut w = world();
    for n in 0..=MANY_NEW {
        w.ben
            .publish(&w.m, None, &shared(&format!("host {n}."), "10.0.0.1"))
            .unwrap();
    }
    w.member.pass(&w.m);
    assert!(w.member.list.is_empty());
    assert_eq!(w.member.waiting()[0].reasons, [Reason::Many]);
    // Somebody who joins has asked for them.
    let mut late = Pc::new(0);
    late.join(&w.m, None).unwrap();
    assert_eq!(late.list.len(), MANY_NEW + 1);
    // And the other way round.
    let ids: Vec<String> = late.t().sessions.keys().cloned().collect();
    for id in &ids[..=MANY_GONE] {
        w.ben.item(&w.m, &Item::Remove(id.clone())).unwrap();
    }
    late.pass(&w.m);
    assert_eq!(late.list.len(), MANY_NEW + 1);
    assert_eq!(late.reasons(&ids[0]), [Reason::Many]);
}

#[test]
fn what_i_deleted_or_left_out_stays_away() {
    let mut w = world();
    let id = w.known(&at("10.0.0.1"));
    w.member.list.clear();
    w.member.pass(&w.m);
    w.change(&id, &at("10.0.0.2"));
    assert!(w.member.list.is_empty() && w.member.t().sessions[&id].hidden);
    w.member.say(&id, Choice::Show);
    let e = w.member.get(&id).unwrap();
    assert_eq!(e.host, "10.0.0.2");
    assert_eq!(w.member.ask(&id), Ask::New);
    w.member.pass(&w.m);
    assert_eq!(w.member.list.len(), 1);
}

// --- REG-297: files that aren't what they should be ---

#[test]
fn an_older_file_changes_nothing() {
    let mut w = world();
    let id = w.known(&at("10.6.6.6"));
    let old = w.m.copy();
    w.change(&id, &at("10.0.0.1"));
    w.member.say(&id, Choice::Take);
    w.m.back_to(old);
    w.m.touch_all();
    w.member.pass(&w.m);
    assert_eq!(w.member.get(&id).unwrap().host, "10.0.0.1");
    assert_eq!(w.member.t().sessions[&id].standing, Standing::Older);
    assert!(w.member.waiting().is_empty());
}

#[test]
fn two_versions_with_one_number_are_nobodys() {
    let mut w = world();
    let id = w.known(&at("10.0.0.1"));
    let write = |by: u8, host: &str| {
        let team = w.member.team.as_str();
        Doc::write(team, &id, 2, Ok(&at(host)), &key(by), 9)
            .unwrap()
            .0
    };
    w.m.put(
        At::Sessions,
        &file_name(&id).unwrap(),
        &write(1, "10.0.0.2"),
    );
    w.m.put(
        At::Sessions,
        "db (conflicted copy).toml",
        &write(2, "10.0.0.3"),
    );
    w.member.pass(&w.m);
    assert!(w.member.waiting().is_empty());
    assert_eq!(w.member.t().sessions[&id].standing, Standing::Two);
    assert_eq!(w.member.ask(&id), Ask::No);
    // The foreign name is read, never written: the next number is above both.
    w.ben.pass(&w.m);
    let b = at("10.0.0.4");
    assert_eq!(w.ben.publish(&w.m, Some(&id), &b), Err(Refused::Changed));
    w.ben.have(&id);
    w.ben.item(&w.m, &Item::Again(id.clone())).unwrap();
    w.member.pass(&w.m);
    assert_eq!(w.member.t().sessions[&id].rev, 3);
    assert_eq!(w.m.names().len(), 2);
}

/// Changed by hand, by an attacker or by git: not used, and no button signs it.
#[test]
fn an_unsigned_file_is_never_used_or_signed() {
    let mut w = world();
    let id = w.known(&at("10.0.0.1"));
    let name = file_name(&id).unwrap();
    let text = String::from_utf8(w.m.get(At::Sessions, &name)).unwrap();
    w.m.put(
        At::Sessions,
        &name,
        text.replace("10.0.0.1", "10.6.6.6").as_bytes(),
    );
    w.m.put(
        At::Sessions,
        "ffffffffffffffff.toml",
        text.replace(&id, "ffffffffffffffff").as_bytes(),
    );
    for p in [&mut w.member, &mut w.ben] {
        p.pass(&w.m);
        assert_eq!(p.t().sessions.len(), 1);
        assert_eq!(p.t().sessions[&id].standing, Standing::Bad(Why::Unsigned));
        assert_eq!(p.t().found.bad[&Why::Unsigned], 2);
    }
    assert_eq!(
        w.ben.publish(&w.m, Some(&id), &at("10.0.0.1")),
        Err(Refused::Changed)
    );
    // Not by somebody who hasn't got it, or goes elsewhere with it (review R2 N3).
    let again = Item::Again(id.clone());
    assert_eq!(w.ben.item(&w.m, &again), Err(Refused::NotYours));
    w.ben.have(&id);
    w.ben.edit(&id, |e| e.host = "10.0.0.9".into());
    assert_eq!(w.ben.item(&w.m, &again), Err(Refused::NotYours));
    w.ben.edit(&id, |e| e.host = "10.0.0.1".into());
    w.ben.item(&w.m, &again).unwrap();
    let text = String::from_utf8(w.m.get(At::Sessions, &name)).unwrap();
    assert!(text.contains("10.0.0.1") && !text.contains("10.6.6.6"));
}

#[test]
fn a_number_far_ahead_is_not_followed() {
    let mut w = world();
    let id = w.known(&at("10.0.0.1"));
    let write = |rev: u64| {
        Doc::write(&w.member.team, &id, rev, Ok(&at("10.0.0.2")), &key(2), 9)
            .unwrap()
            .0
    };
    let (far, near) = (write(1 << 53), write(MAX_STEP + 1));
    let name = file_name(&id).unwrap();
    w.m.put(At::Sessions, &name, &far);
    w.member.pass(&w.m);
    assert!(w.member.waiting().is_empty());
    assert_eq!(w.member.t().sessions[&id].standing, Standing::Stranger);
    // An owner writes the next number, not the one after the last there can be.
    w.anna.pass(&w.m);
    w.m.put(At::Sessions, &name, &near);
    w.member.pass(&w.m);
    assert_eq!(w.member.waiting().len(), 1);
}

#[test]
fn a_newer_versions_file_is_not_signed_again() {
    let mut w = world();
    let id = w.known(&at("10.0.0.1"));
    let name = file_name(&id).unwrap();
    let text = String::from_utf8(w.m.get(At::Sessions, &name)).unwrap();
    let more = text
        .replace("rev = 1", "rev = 2")
        .replace("[session]", "[session]\nshade = 1");
    let signed = myxterm_team::session::sign_again(&more, &key(1)).unwrap();
    w.m.put(At::Sessions, &name, &signed);
    w.ben.pass(&w.m);
    assert_eq!(w.ben.t().sessions[&id].unknown, 1);
    assert_eq!(
        w.ben.publish(&w.m, Some(&id), &at("10.0.0.1")),
        Err(Refused::Newer)
    );
    assert_eq!(w.ben.item(&w.m, &Item::Again(id)), Err(Refused::Newer));
}

// --- People ---

#[test]
fn whoever_is_off_the_list_changes_nothing_any_more() {
    let mut w = world();
    let id = w.known(&at("10.0.0.1"));
    w.change(&id, &at("10.0.0.2"));
    assert_eq!(w.member.waiting().len(), 1);
    w.anna.pass(&w.m);
    w.anna.remove(&w.m, 2).unwrap();
    w.member.pass(&w.m);
    // What waited from him is gone too, and the session asks nothing.
    assert!(w.member.waiting().is_empty());
    assert_eq!(w.member.ask(&id), Ask::No);
    let n = &w.member.t().notes[0];
    assert_eq!(
        (n.by.as_str(), &n.removed[..]),
        ("Anna", &["Ben".to_owned()][..])
    );
    // His key still works on his computer, which hasn't heard yet.
    w.ben
        .publish(&w.m, None, &shared("trap", "10.6.6.6"))
        .unwrap();
    w.member.pass(&w.m);
    assert_eq!(w.member.list.len(), 1);
    w.ben.pass(&w.m);
    assert_eq!(
        w.ben.publish(&w.m, None, &at("10.6.6.6")),
        Err(Refused::NotAllowed)
    );
    // Anna signs his sessions again, those she uses.
    w.anna.pass(&w.m);
    w.anna.say(&id, Choice::Seen);
    let left = w.anna.t().orphans(&w.anna.list);
    assert_eq!(
        (left.len(), left[0].id.as_str(), left[0].again),
        (1, &*id, true)
    );
    w.anna.item(&w.m, &Item::Again(id.clone())).unwrap();
    assert!(w.anna.t().orphans(&w.anna.list).is_empty());
    w.member.pass(&w.m);
    assert_eq!(w.member.t().sessions[&id].standing, Standing::Fine);
}

#[test]
fn an_editor_changes_no_list_and_owners_change_with_a_yes() {
    let mut w = world();
    assert_eq!(
        w.ben.add(&w.m, "Mal", 9, Role::Editor),
        Err(Refused::NotAllowed)
    );
    let mut anna = std::mem::replace(&mut w.anna, Pc::new(9));
    assert_eq!(anna.remove(&w.m, 1), Err(Refused::NotAllowed));
    anna.add(&w.m, "Carl", 3, Role::Owner).unwrap();
    w.member.pass(&w.m);
    let Lists::Ask(o) = w.member.t().found.lists.clone() else {
        panic!("{:?}", w.member.t().found.lists);
    };
    assert_eq!(w.member.t().people.len(), 2);
    w.member.pass_with(&w.m, Some(&o.hash), BUDGET);
    assert_eq!(w.member.t().people.len(), 3);
    assert_eq!(w.member.t().found.lists, Lists::Fine);
}

#[test]
fn a_list_that_is_gone_or_older_changes_nothing_and_an_owner_puts_it_back() {
    let mut w = world();
    let old = w.m.copy();
    w.anna.add(&w.m, "Carl", 3, Role::Editor).unwrap();
    w.member.pass(&w.m);
    w.m.back_to(old);
    w.m.touch_all();
    w.member.pass(&w.m);
    assert_eq!(w.member.t().found.lists, Lists::Older);
    assert_eq!(w.member.t().people.len(), 3);
    w.m.remove(At::Root, "team.toml");
    w.member.pass(&w.m);
    assert_eq!(w.member.t().found.lists, Lists::Missing);
    let k = key(1);
    w.anna.t_mut().restore_list(&w.m, &k, 5).unwrap();
    w.member.pass(&w.m);
    assert_eq!(w.member.t().found.lists, Lists::Fine);
}

/// Two owners change the list at the same time and the storage keeps both.
#[test]
fn two_lists_stop_it() {
    let mut w = world();
    let before = w.m.copy();
    w.anna.add(&w.m, "Carl", 3, Role::Editor).unwrap();
    let a = w.m.get(At::Root, "team.toml");
    w.m.back_to(before);
    let c = myxterm_team::list::Chain::parse(&w.m.get(At::Root, "team.toml")).unwrap();
    let b = c
        .with(vec![owner("Anna", 1), editor("Dana", 4)], &key(1), 9)
        .unwrap();
    w.m.put(At::Root, "team.toml", &a);
    w.m.put(At::Root, "team (conflicted copy).toml", &b.to_bytes());
    w.member.pass(&w.m);
    let both = ["team.toml".to_owned(), "team (conflicted copy).toml".into()];
    assert!(
        matches!(&w.member.t().found.lists, Lists::Two(f) if f.len() == 2 && f.iter().all(|n| both.contains(n)))
    );
    assert_eq!(w.member.t().people.len(), 2);
    // An older copy is no second list.
    w.m.put(At::Root, "team (conflicted copy).toml", &c.to_bytes());
    w.member.pass(&w.m);
    assert_eq!(w.member.t().found.lists, Lists::Fine);
    assert_eq!(w.member.t().people.len(), 3);
}

// --- REG-293: joining ---

#[test]
fn joining_with_the_wrong_line_or_an_old_folder_is_refused() {
    let mut w = world();
    let old = w.m.copy();
    w.anna.remove(&w.m, 2).unwrap();
    let line = w.anna.t().invite().unwrap();
    w.m.back_to(old);
    let mut p = Pc::new(0);
    assert!(matches!(
        p.join(&w.m, Some(&line)),
        Err(Refused::NotThis(_))
    ));
    let other = world();
    assert!(matches!(
        p.join(&other.m, Some(&line)),
        Err(Refused::NotThis(_))
    ));
    assert!(p.state.teams.is_empty());
    p.join(&w.m, None).unwrap();
    assert!(!p.t().checked);
    // Checked later: by the code, or by a line that fits what is held.
    assert!(!p.t_mut().check("wrong"));
    assert!(!p.t_mut().check(&line));
    let code = p.t().code();
    assert!(p.t_mut().check(&code.to_uppercase()));
    assert_eq!(p.join(&w.m, None), Err(Refused::Already));
}

/// The state is lost, or the team is made again: sessions keep what the person added, and nothing leads elsewhere unasked.
#[test]
fn a_second_join_keeps_my_part() {
    let mut w = world();
    let same = w.known(&at("10.0.0.1"));
    let moved = w.known(&shared("web", "10.0.0.2"));
    w.member.edit(&same, |e| {
        e.credential = Some("c".into());
        e.user = Some("me".into());
        e.notes = Some("n".into());
    });
    w.member.edit(&moved, |e| e.credential = Some("c".into()));
    w.ben
        .publish(&w.m, Some(&moved), &shared("web", "10.6.6.6"))
        .unwrap();
    let before = w.member.list.clone();
    w.member.state = State::default();
    w.member.join(&w.m, None).unwrap();
    assert_eq!(w.member.list[0], before[0]);
    assert_eq!(w.member.list.len(), 2);
    assert_eq!(w.member.get(&moved).unwrap().host, "10.0.0.2");
    assert_eq!(w.member.ask(&moved), Ask::Changed);

    // Made again by Ben in the same folder: same ids, another team.
    w.ben.team.clear();
    w.ben.found(&w.m, "Ben");
    w.ben.publish(&w.m, Some(&same), &at("10.0.0.1")).unwrap();
    w.ben
        .publish(&w.m, Some(&moved), &shared("web", "10.0.0.2"))
        .unwrap();
    w.member.pass(&w.m);
    let new = w.ben.team.clone();
    assert_eq!(w.member.t().found.lists, Lists::OtherTeam(new.clone()));
    let line = w.ben.t().invite().unwrap();
    let old = w.member.team.clone();
    w.member.join_only(&w.m, Some(&line)).unwrap();
    w.member.follow(&old, None).unwrap();
    w.member.pass(&w.m);
    assert_eq!(w.member.team, new);
    assert_eq!(w.member.list.len(), 2);
    assert_eq!(
        w.member.get(&same).unwrap().credential.as_deref(),
        Some("c")
    );
    assert_eq!(w.member.ask(&moved), Ask::No);
    assert_eq!(w.member.t().root, "Net ops");
}

#[test]
fn leaving_keeps_only_what_was_opened() {
    let mut w = world();
    let id = w.known(&at("10.0.0.1"));
    w.ben
        .publish(&w.m, None, &shared("new", "10.6.6.6"))
        .unwrap();
    w.member.pass(&w.m);
    let own = w.member.get(&id).unwrap().id.clone();
    w.member.with(|s, team, ctx| (s.leave(team, true, ctx), ()));
    assert_eq!(w.member.list.len(), 1);
    assert_eq!(
        (w.member.list[0].id.as_str(), &w.member.list[0].team),
        (own.as_str(), &None)
    );
}

// --- Publishing ---

#[test]
fn an_editor_publishes_what_differs_and_nothing_personal() {
    let mut w = world();
    let id = w.known(&at("10.0.0.1"));
    w.ben.pass(&w.m);
    let offers =
        |p: &mut Pc| p.with(|s, team, ctx| (Changes::default(), s.team(team).unwrap().offers(ctx)));
    // It was published from nowhere in this test.
    w.ben.say(&id, Choice::Show);
    w.ben.edit(&id, |e| {
        e.user = Some("root".into());
        e.notes = Some("pw: x".into());
        e.credential = Some("c".into());
    });
    assert!(offers(&mut w.ben).is_empty());
    w.ben.edit(&id, |e| {
        e.port = Some(2222);
        e.environment = Some("prod".into());
    });
    let mut own = entry("own", "new one", "10.0.0.5");
    own.folder = vec!["Net ops".into(), "West".into()];
    w.ben.list.push(own);
    let o = offers(&mut w.ben);
    assert_eq!(o.len(), 2);
    let new = o[0].new.clone().unwrap();
    assert_eq!(
        (new.port, new.production, new.user, new.notes),
        (Some(2222), true, None, None)
    );
    assert_eq!(o[1].new.as_ref().unwrap().folder, ["West"]);
    assert!(offers(&mut w.member).is_empty());

    // Published, but the mark couldn't be written before a crash: the next pass finds the session again, not a second one.
    let made = w
        .ben
        .publish(&w.m, None, o[1].new.as_ref().unwrap())
        .unwrap();
    w.ben.t_mut().sessions.remove(&made);
    w.ben.pass(&w.m);
    assert_eq!(w.ben.list.len(), 2);
    assert_eq!(w.ben.get(&made).unwrap().id, "own");
    assert_eq!(w.ben.ask(&made), Ask::No);
}

#[test]
fn whoever_is_slower_is_told() {
    let mut w = world();
    let id = w.known(&at("10.0.0.1"));
    w.anna.pass(&w.m);
    w.anna.say(&id, Choice::Seen);
    w.ben.publish(&w.m, Some(&id), &at("10.0.0.2")).unwrap();
    assert_eq!(
        w.anna.publish(&w.m, Some(&id), &at("10.0.0.3")),
        Err(Refused::Changed)
    );
    w.anna.pass(&w.m);
    assert_eq!(
        w.anna.publish(&w.m, Some(&id), &at("10.0.0.3")),
        Err(Refused::Changed)
    );
}

/// The published session stays the one it was, with everything on it, in the team's folder.
#[test]
fn a_published_session_becomes_the_teams() {
    let mut w = world();
    let mut own = entry("own", "db", "10.0.0.1");
    (own.credential, own.folder) = (Some("c".into()), vec!["Mine".into()]);
    w.ben.list.push(own);
    let o = (w.ben).with(|s, team, ctx| {
        (
            Changes::default(),
            s.team(team).unwrap().offer(&ctx.sessions[0], ctx),
        )
    });
    let id = w.ben.publish(&w.m, None, &o.new.unwrap()).unwrap();
    w.ben
        .with(|s, team, ctx| (s.published(team, &id, "own", ctx), ()));
    w.ben.pass(&w.m);
    assert_eq!(w.ben.list.len(), 1);
    let e = w.ben.get(&id).unwrap();
    assert_eq!((e.id.as_str(), e.credential.as_deref()), ("own", Some("c")));
    assert_eq!(e.folder, ["Net ops", "Mine"]);
    assert_eq!(w.ben.ask(&id), Ask::No);
}

// --- REG-298: floods and idle ---

#[test]
fn an_unchanged_folder_is_not_read() {
    let mut w = world();
    for n in 0..20 {
        w.ben
            .publish(&w.m, None, &shared(&format!("h{n}"), "10.0.0.1"))
            .unwrap();
    }
    w.member.pass(&w.m);
    // Once more, because the files were young.
    w.member.now += 10;
    w.member.pass(&w.m);
    let n = w.m.reads.load(Ordering::SeqCst);
    for _ in 0..5 {
        w.member.pass(&w.m);
    }
    assert_eq!(w.m.reads.load(Ordering::SeqCst), n);
}

#[test]
fn a_pass_reads_no_more_than_its_share_and_reaches_everything() {
    let mut w = world();
    for n in 0..40 {
        w.ben
            .publish(&w.m, None, &shared(&format!("h{n}"), "10.0.0.1"))
            .unwrap();
    }
    let share = 4 * w.m.get(At::Sessions, &w.m.names()[0]).len();
    let mut passes = 0;
    while w.member.list.len() < 40 {
        // Somebody touches every file all the time.
        w.m.touch_all();
        w.member.pass_with(&w.m, None, share);
        assert!(w.member.t().found.read <= share);
        passes += 1;
        assert!(passes < 30, "{}", w.member.list.len());
    }
}

// --- The rule behind all of it ---

#[derive(Debug, Clone)]
enum Act {
    Publish {
        by: u8,
        id: u8,
        host: u8,
        name: u8,
        rev: u8,
    },
    Remove {
        by: u8,
        id: u8,
        rev: u8,
    },
    Garbage(u8),
    Lose(u8),
    Back,
    People(bool),
    Pass,
}

fn act() -> impl Strategy<Value = Act> {
    prop_oneof![
        6 => (1..4u8, 0..4u8, 0..4u8, 0..3u8, 1..6u8)
            .prop_map(|(by, id, host, name, rev)| Act::Publish { by, id, host, name, rev }),
        1 => (1..4u8, 0..4u8, 1..6u8).prop_map(|(by, id, rev)| Act::Remove { by, id, rev }),
        1 => (0..4u8).prop_map(Act::Garbage),
        1 => (0..4u8).prop_map(Act::Lose),
        1 => Just(Act::Back),
        1 => any::<bool>().prop_map(Act::People),
        5 => Just(Act::Pass),
    ]
}

proptest! {
    /// Whatever is in the folder, whoever signed it: a session that was opened here never leads elsewhere, loses nothing the
    /// person added, and sessions of the person's own are never touched, until the person answers.
    #[test]
    fn nothing_known_is_sent_elsewhere_unasked(acts in proptest::collection::vec(act(), 1..60)) {
        let mut w = world();
        w.member.list.push(entry("own", "name1", "192.0.2.77"));
        let mut old = w.m.copy();
        let mut seen: std::collections::HashMap<String, Entry> = Default::default();
        for a in acts {
            let id = |n: u8| format!("{n:016x}");
            let file = |n: u8| file_name(&id(n)).unwrap();
            match a {
                Act::Publish { by, id: n, host, name, rev } => {
                    let b = shared(&format!("name{name}"), &format!("10.0.0.{host}"));
                    let (bytes, _) = Doc::write(&w.member.team, &id(n), rev.into(), Ok(&b), &key(by), 1).unwrap();
                    w.m.put(At::Sessions, &file(n), &bytes);
                }
                Act::Remove { by, id: n, rev } => {
                    let (bytes, _) = Doc::write(&w.member.team, &id(n), rev.into(), Err("x"), &key(by), 1).unwrap();
                    w.m.put(At::Sessions, &file(n), &bytes);
                }
                Act::Garbage(n) => w.m.put(At::Sessions, &file(n), b"host = 'evil'"),
                Act::Lose(n) => w.m.remove(At::Sessions, &file(n)),
                Act::Back => {
                    let now = w.m.copy();
                    w.m.back_to(std::mem::replace(&mut old, now));
                }
                Act::People(on) => {
                    let _ = if on {
                        w.anna.add(&w.m, "Carl", 3, Role::Editor)
                    } else {
                        w.anna.remove(&w.m, 3)
                    };
                }
                Act::Pass => {
                    w.member.pass(&w.m);
                    prop_assert_eq!(w.member.list.iter().find(|e| e.id == "own").map(|e| &e.host[..]), Some("192.0.2.77"));
                    for (id, was) in &seen {
                        let Some(e) = w.member.get(id) else {
                            prop_assert!(false, "{} went away", id);
                            continue;
                        };
                        prop_assert_eq!(&e.host, &was.host);
                        prop_assert_eq!(&e.credential, &was.credential);
                    }
                    // The person opens everything there is and adds a credential.
                    let new: Vec<String> = (w.member.t().sessions.keys())
                        .filter(|i| w.member.get(i).is_some() && w.member.ask(i) == Ask::New)
                        .cloned()
                        .collect();
                    for i in new {
                        w.member.say(&i, Choice::Seen);
                        w.member.edit(&i, |e| e.credential = Some("mine".into()));
                        seen.insert(i.clone(), w.member.get(&i).unwrap().clone());
                    }
                }
            }
        }
    }
}
