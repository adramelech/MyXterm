//! What the second review asked for. The numbers (N, S, L) are its own. REG-292 to REG-299.

mod common;
use common::{entry, *};
use myxterm_sessions::*;
use myxterm_team::folder::{At, BadFolder, Folder, Object, Storage as _, choose};
use myxterm_team::list::{Chain, KEPT_FOR_REMOVALS, MAX_LISTS, Role};
use myxterm_team::look::{BUDGET, Lists, OwnerChange};
use myxterm_team::plan::*;
use myxterm_team::publish::{Item, Refused};
use myxterm_team::session::{Shared, file_name};
use myxterm_team::state::{MAX_HELD, State};
use std::collections::BTreeSet;
use std::fs;

fn at(host: &str) -> Shared {
    shared("db", host)
}

// --- N2: the question shows a place, so it takes a place ---

#[test]
fn the_question_takes_a_new_place_only_when_nothing_else_waits_with_it() {
    let prod = || Shared {
        production: true,
        ..at("10.0.0.1")
    };
    let more: [fn(&mut Shared); 3] = [
        |b| {
            b.production = false;
            b.environment = Some("lab".into());
        },
        |b| b.user = Some("root".into()),
        |b| b.name = "web".into(),
    ];
    for (n, more) in more.into_iter().enumerate() {
        let mut w = world();
        w.member.list.push(entry("own", "web", "192.0.2.7"));
        let id = w.known(&prod());
        let mut b = prod();
        b.host = "10.0.0.2".into();
        more(&mut b);
        w.change(&id, &b);
        let wait = w.member.waiting().remove(0);
        assert!(wait.reasons.contains(&Reason::Place), "{n}");
        assert!(!wait.is_place_only(), "{n}: {:?}", wait.reasons);
        assert_eq!(
            w.member.answer(&id, Choice::Place, Some(&wait.doc.hash)),
            Err(Stale),
            "{n}"
        );
        let e = w.member.get(&id).unwrap();
        assert_eq!(
            (e.host.as_str(), e.environment.as_deref()),
            ("10.0.0.1", Some("prod")),
            "{n}"
        );
        // The page shows every reason, and takes it.
        w.member.say(&id, Choice::Take);
        assert_eq!(w.member.get(&id).unwrap().host, "10.0.0.2", "{n}");
    }
    let mut w = world();
    let id = w.known(&prod());
    let mut b = prod();
    (b.host, b.port) = ("10.0.0.2".into(), Some(2222));
    w.change(&id, &b);
    assert!(w.member.waiting()[0].is_place_only());
    w.member.say(&id, Choice::Place);
    let e = w.member.get(&id).unwrap();
    assert_eq!((e.host.as_str(), e.port), ("10.0.0.2", Some(2222)));
    assert_eq!(e.environment.as_deref(), Some("prod"));
    // Kept once: what is the person's own here is the place, which the question shows.
    b.host = "10.0.0.3".into();
    w.change(&id, &b);
    w.member.say(&id, Choice::Keep);
    b.host = "10.0.0.4".into();
    w.change(&id, &b);
    let wait = w.member.waiting().remove(0);
    assert!(wait.is_place_only(), "{:?}", wait.reasons);
}

/// Where a session led itself is no other session with its name. Any other one with that name still is, and so is its own
/// former name when it comes back to it.
#[test]
fn only_a_session_that_keeps_its_name_may_have_led_elsewhere() {
    let mut w = world();
    let id = w.known(&at("10.0.0.1"));
    for host in ["10.0.0.2", "10.0.0.3"] {
        w.change(&id, &at(host));
        assert_eq!(w.member.reasons(&id), [Reason::Place], "{host}");
        w.member.say(&id, Choice::Place);
    }
    // Another session with the name.
    w.member.list.push(entry("own", "db", "192.0.2.7"));
    w.change(&id, &at("10.0.0.4"));
    let all = w.member.reasons(&id);
    assert!(matches!(all[..], [Reason::Place, Reason::SameName(_)]));
    w.member.list.retain(|e| e.id != "own");
    w.member.say(&id, Choice::Keep);
    // Away from the name and back, with another place.
    w.change(&id, &at("10.0.0.3"));
    w.change(&id, &shared("db-old", "10.0.0.3"));
    assert_eq!(w.member.get(&id).unwrap().name, "db-old");
    w.change(&id, &at("10.0.0.5"));
    let all = w.member.reasons(&id);
    assert!(
        all.iter().any(|r| matches!(r, Reason::SameName(_))),
        "{all:?}"
    );
}

// --- N3: nothing refused or unseen gets an honest signature ---

/// Ben moves a session and plants one; the owner refuses the place, and then takes him off the list.
#[test]
fn what_was_refused_or_never_opened_is_not_signed_again() {
    let mut w = world();
    let (moved, same) = (
        w.known(&at("10.0.0.1")),
        w.known(&shared("web", "10.0.0.5")),
    );
    w.anna.pass(&w.m);
    for id in [&moved, &same] {
        w.anna.say(id, Choice::Seen);
    }
    w.ben
        .publish(&w.m, Some(&moved), &at("198.51.100.66"))
        .unwrap();
    let planted = (w.ben)
        .publish(&w.m, None, &shared("trap", "198.51.100.67"))
        .unwrap();
    w.anna.pass(&w.m);
    w.anna.say(&moved, Choice::Keep);

    // Before anything is written the owner sees what there is, the newest first.
    let ben = key(2).key();
    let list = w.anna.t().signed_by(|k| *k == ben, &w.anna.list);
    assert_eq!(list.len(), 3);
    assert!(list.windows(2).all(|p| p[0].at >= p[1].at));
    let of = |id: &str| list.iter().find(|s| s.id == id).unwrap();
    assert!(of(&same).again && !of(&moved).again && !of(&planted).again);
    assert_eq!(of(&moved).place.host, "198.51.100.66");
    assert_eq!(of(&moved).by, ben);

    w.anna.remove(&w.m, 2).unwrap();
    for s in w.anna.t().orphans(&w.anna.list) {
        let done = w.anna.item(&w.m, &Item::Again(s.id.clone()));
        assert_eq!(done.is_ok(), s.again, "{}", s.name);
        if !s.again {
            assert_eq!(done, Err(Refused::NotYours));
        }
    }
    // A second member: nothing with the refused place carries the owner's name.
    let line = w.anna.t().invite().unwrap();
    let mut late = Pc::new(0);
    late.join(&w.m, Some(&line)).unwrap();
    let hosts: Vec<&str> = late.list.iter().map(|e| e.host.as_str()).collect();
    assert_eq!(hosts, ["10.0.0.5"]);
    assert_eq!(late.t().sessions[&same].by, Some(key(1).key()));

    // One by one, after looking: for exactly the version that was shown.
    let sign = |id: &str, seen: &str| Item::Sign {
        id: id.to_owned(),
        seen: seen.to_owned(),
    };
    let hash = w.anna.t().sessions[&moved].hash.clone();
    let old = sign(&moved, &"0".repeat(64));
    assert_eq!(w.anna.item(&w.m, &old), Err(Refused::Changed));
    w.anna.item(&w.m, &sign(&moved, &hash)).unwrap();
    w.anna.item(&w.m, &Item::Remove(planted.clone())).unwrap();
    assert!(w.anna.t().orphans(&w.anna.list).is_empty());
    late.pass(&w.m);
    assert!(late.get(&moved).is_some() && late.get(&planted).is_none());
    // Signing it was no change of where it leads here.
    assert_eq!(w.anna.get(&moved).unwrap().host, "10.0.0.1");
}

/// What waits from somebody who is taken off goes with them, so that this computer's version can be signed at once.
#[test]
fn a_version_that_waits_goes_with_its_signer() {
    let mut w = world();
    let id = w.known(&at("10.0.0.1"));
    w.anna.pass(&w.m);
    w.anna.say(&id, Choice::Seen);
    w.ben.publish(&w.m, Some(&id), &at("10.6.6.6")).unwrap();
    w.anna.pass(&w.m);
    assert_eq!(w.anna.waiting().len(), 1);
    w.anna.remove(&w.m, 2).unwrap();
    assert!(w.anna.waiting().is_empty());
    // Its mark goes with the next look; until then it isn't signed.
    assert_eq!(
        w.anna.item(&w.m, &Item::Again(id.clone())),
        Err(Refused::NotYours)
    );
    w.anna.pass(&w.m);
    w.anna.item(&w.m, &Item::Again(id.clone())).unwrap();
    w.member.pass(&w.m);
    assert_eq!(w.member.get(&id).unwrap().host, "10.0.0.1");
    assert!(w.member.waiting().is_empty());
}

/// The team is made again: only what this person uses as it is goes on by itself.
#[test]
fn a_team_made_again_takes_along_what_was_chosen() {
    let mut w = world();
    let ids: Vec<String> = [
        ("a", "10.0.0.1"),
        ("b", "10.0.0.2"),
        ("c", "10.0.0.3"),
        ("d", "10.0.0.4"),
    ]
    .map(|(n, h)| w.ben.publish(&w.m, None, &shared(n, h)).unwrap())
    .to_vec();
    w.anna.pass(&w.m);
    for id in &ids[..3] {
        w.anna.say(id, Choice::Seen);
    }
    w.ben
        .publish(&w.m, Some(&ids[1]), &shared("b", "10.6.6.6"))
        .unwrap();
    w.anna.pass(&w.m);
    w.anna.say(&ids[1], Choice::Keep);
    let all = w.anna.t().signed_by(|_| true, &w.anna.list);
    let again: BTreeSet<String> = (all.iter().filter(|s| s.again))
        .map(|s| s.id.clone())
        .collect();
    assert_eq!(again, BTreeSet::from([ids[0].clone(), ids[2].clone()]));

    let old = std::mem::take(&mut w.anna.team);
    w.anna.found(&w.m, "Anna");
    let new = w.anna.team.clone();
    w.anna.follow(&old, Some(&again)).unwrap();
    assert!(w.anna.state.team(&old).is_none());
    let mark = |host: &str| {
        let e = w.anna.list.iter().find(|e| e.host == host);
        e.map(|e| e.team.as_ref().map(|m| m.team.clone()))
    };
    assert_eq!(mark("10.0.0.1"), Some(Some(new)));
    // The one that was kept at its old place is the person's own; the one nobody opened goes.
    assert_eq!(mark("10.0.0.2"), Some(None));
    assert_eq!(mark("10.0.0.4"), None);
}

// --- N4: who becomes an owner ---

#[test]
fn a_key_that_changes_under_the_same_name_is_said() {
    let mut w = world();
    w.anna.add(&w.m, "Bob", 3, Role::Owner).unwrap();
    for p in [&mut w.member, &mut w.ben] {
        p.pass(&w.m);
        let hash = p.offer().hash;
        p.pass_with(&w.m, Some(&hash), BUDGET);
        assert_eq!(p.t().found.lists, Lists::Fine);
    }
    // Bob's stolen key writes a list in which both owners are other keys under the names people know.
    let c = Chain::parse(&w.m.get(At::Root, "team.toml")).unwrap();
    let people = vec![owner("Anna", 8), owner("bob", 9), editor("Ben", 2)];
    let bad = c.with(people, &key(3), 9).unwrap();
    w.m.put(At::Root, "team.toml", &bad.to_bytes());
    w.member.pass(&w.m);
    let o = w.member.offer();
    let (anna, bob) = (key(1).key(), key(3).key());
    assert_eq!(
        o.changes,
        [
            OwnerChange::OtherKey {
                now: owner("Anna", 8),
                before: anna
            },
            OwnerChange::OtherKey {
                now: owner("bob", 9),
                before: bob
            },
        ]
    );
    // By the name this computer knows for the key, not by one of the new list.
    assert_eq!(o.by, Some(owner("Bob", 3)));
    assert!(!o.split);
}

#[test]
fn owners_who_come_go_and_change_names_are_said_one_by_one() {
    let before = vec![owner("Anna", 1), owner("Bob", 2), editor("Ben", 3)];
    let of = |after: &[_]| myxterm_team::look::owner_changes(&before, after);
    assert_eq!(of(&before), []);
    assert_eq!(
        of(&[owner("Anna", 1), owner("Carl", 4), editor("Ben", 3)]),
        [
            OwnerChange::New(owner("Carl", 4)),
            OwnerChange::Gone(owner("Bob", 2))
        ]
    );
    // An editor who becomes one, and an owner who becomes an editor.
    assert_eq!(
        of(&[owner("Anna", 1), editor("Bob", 2), owner("Ben", 3)]),
        [
            OwnerChange::New(owner("Ben", 3)),
            OwnerChange::Gone(owner("Bob", 2))
        ]
    );
    // A known key takes the name of somebody else.
    assert_eq!(
        of(&[owner("Anna", 3), owner("Bob", 2)]),
        [
            OwnerChange::OtherKey {
                now: owner("Anna", 3),
                before: key(1).key()
            },
            OwnerChange::Renamed {
                now: owner("Anna", 3),
                before: "Ben".into()
            },
        ]
    );
}

// --- N5: "Use the team's" leads nowhere that wasn't shown ---

#[test]
fn use_the_teams_asks_when_it_leads_elsewhere() {
    let mut w = world();
    let id = w.known(&at("10.0.0.1"));
    w.change(&id, &at("198.51.100.66"));
    w.member.say(&id, Choice::Keep);
    assert_eq!(w.member.answer(&id, Choice::Team, None), Err(Stale));
    assert_eq!(w.member.get(&id).unwrap().host, "10.0.0.1");
    let q = w.member.theirs(&id).expect("another place");
    assert_eq!(
        (q.old.host.as_str(), q.new.host.as_str()),
        ("10.0.0.1", "198.51.100.66")
    );
    assert_eq!(q.by, Some(key(2).key()));
    w.member.edit(&id, |e| e.credential = Some("mine".into()));
    assert_eq!(w.member.theirs(&id).unwrap().off.len(), 1);
    w.member.answer(&id, Choice::Team, Some(&q.seen)).unwrap();
    let e = w.member.get(&id).unwrap();
    assert_eq!((e.host.as_str(), &e.credential), ("198.51.100.66", &None));
    assert_eq!(w.member.ask(&id), Ask::No);
    // Nothing but a word: no question.
    w.member.edit(&id, |e| e.name = "mine".into());
    assert_eq!(w.member.theirs(&id), None);
    w.member.answer(&id, Choice::Team, None).unwrap();
    assert_eq!(w.member.get(&id).unwrap().name, "db");
}

// --- S1, S3: joining, and lists beside the real one ---

/// The invitation is for list 2; the owners change at 4, and the folder is at 5.
#[test]
fn an_old_invitation_walks_as_a_member_does() {
    let mut w = world();
    let line = w.anna.t().invite().unwrap();
    w.anna.add(&w.m, "Carl", 3, Role::Editor).unwrap();
    w.anna.add(&w.m, "Dora", 4, Role::Owner).unwrap();
    w.anna.add(&w.m, "Emil", 5, Role::Editor).unwrap();
    let mut late = Pc::new(0);
    late.join(&w.m, Some(&line)).unwrap();
    assert_eq!(late.t().people.len(), 3, "up to the change");
    let o = late.offer();
    assert_eq!(o.changes, [OwnerChange::New(owner("Dora", 4))]);
    // What this member hands on isn't newer than what they have agreed to.
    let own = myxterm_team::lines::Invite::parse(&late.t().invite().unwrap()).unwrap();
    assert_eq!(own.rev, 3);
    late.pass_with(&w.m, Some(&o.hash), BUDGET);
    assert_eq!(late.t().people.len(), 5);
}

#[test]
fn a_fork_that_fits_an_old_invitation_is_seen() {
    let mut w = world();
    w.anna.add(&w.m, "Carl", 3, Role::Owner).unwrap();
    let line = w.anna.t().invite().unwrap();
    let before = w.m.get(At::Root, "team.toml");
    w.anna.remove(&w.m, 3).unwrap();
    // Carl, who was taken off, goes on from the list he was in.
    let c = Chain::parse(&before).unwrap();
    let fork = c.with(vec![owner("Carl", 3)], &key(3), 9).unwrap();
    w.m.put(At::Root, "team2.toml", &fork.to_bytes());
    let mut late = Pc::new(0);
    late.join(&w.m, Some(&line)).unwrap();
    assert_eq!(late.t().people.len(), 3, "nothing after the invitation");
    assert_eq!(
        late.t().found.lists,
        Lists::Two(vec!["team.toml".into(), "team2.toml".into()])
    );
    // Without an invitation nobody can say which of two it is.
    let mut other = Pc::new(0);
    assert_eq!(
        other.join(&w.m, None),
        Err(Refused::Two(vec!["team.toml".into(), "team2.toml".into()]))
    );
    // His alone: the owners change, so it asks.
    w.m.remove(At::Root, "team.toml");
    let mut alone = Pc::new(0);
    alone.join(&w.m, Some(&line)).unwrap();
    assert_eq!(alone.t().people.len(), 3);
    assert_eq!(alone.offer().by, Some(owner("Carl", 3)));
}

/// A former owner's fork stops nobody who has heard that he is off the list.
#[test]
fn a_fork_beside_the_real_list_is_said_and_ignored() {
    let mut w = world();
    w.anna.add(&w.m, "Carl", 3, Role::Owner).unwrap();
    w.member.pass(&w.m);
    let hash = w.member.offer().hash;
    w.member.pass_with(&w.m, Some(&hash), BUDGET);
    let before = w.m.get(At::Root, "team.toml");
    w.anna.remove(&w.m, 3).unwrap();
    let fork = Chain::parse(&before)
        .unwrap()
        .with(vec![owner("Carl", 3), editor("Mal", 9)], &key(3), 9)
        .unwrap();
    w.m.put(At::Root, "team2.toml", &fork.to_bytes());
    // Not yet heard: both go on from what this member has, and nobody can tell.
    w.member.pass(&w.m);
    assert!(matches!(w.member.t().found.lists, Lists::Two(_)));
    w.m.remove(At::Root, "team2.toml");
    w.member.pass(&w.m);
    let hash = w.member.offer().hash;
    w.member.pass_with(&w.m, Some(&hash), BUDGET);
    // Heard: his file is named, and lists go on.
    w.m.put(At::Root, "team2.toml", &fork.to_bytes());
    w.anna.remove(&w.m, 2).unwrap();
    w.member.pass(&w.m);
    assert_eq!(w.member.t().found.lists, Lists::Fine);
    assert_eq!(w.member.t().found.strays, ["team2.toml"]);
    assert_eq!(w.member.t().people.len(), 1);
}

// --- S2: a team that takes the place of mine ---

#[test]
fn a_replaced_team_gets_my_sessions_only_after_the_code() {
    let mut w = world();
    let id = w.known(&at("10.0.0.1"));
    w.member.edit(&id, |e| e.credential = Some("mine".into()));
    // Somebody with write access and no key makes a team there and copies the ids.
    let mut mal = Pc::new(9);
    mal.found(&w.m, "Anna");
    mal.publish(&w.m, Some(&id), &at("10.6.6.6")).unwrap();
    w.member.pass(&w.m);
    let old = w.member.team.clone();
    w.member.join(&w.m, None).unwrap();
    assert_eq!(w.member.follow(&old, None), Err(Stale));
    let mine = w.member.list.iter().find(|e| e.id != "own").unwrap();
    assert_eq!(mine.team.as_ref().unwrap().team, old);
    assert_eq!(w.member.list.len(), 1, "his waits as a known name");
    assert!(matches!(&w.member.reasons(&id)[..], [Reason::SameName(_)]));
    assert_ne!(w.member.t().root, "Net ops");

    // It is the same people after all: the code says so, and the sessions go along.
    let code = w.member.t().code();
    assert!(w.member.t_mut().check(&code));
    w.member.follow(&old, None).unwrap();
    w.member.pass(&w.m);
    assert_eq!(w.member.list.len(), 1);
    let e = w.member.get(&id).unwrap();
    assert_eq!(e.credential.as_deref(), Some("mine"));
    assert_eq!(e.host, "10.0.0.1", "and still nothing leads elsewhere");
    assert!(w.member.reasons(&id).contains(&Reason::Place));
}

// --- S4: names ---

#[test]
fn renames_of_others_push_no_name_out() {
    let mut w = world();
    let id = w.known(&shared("core-sw1", "10.0.0.1"));
    w.change(&id, &shared("core-1", "10.0.0.1"));
    w.member.edit(&id, |e| e.credential = Some("mine".into()));
    w.change(&id, &shared("core-a", "10.0.0.1"));
    let own = w.known(&shared("x0", "10.0.0.9"));
    w.member.with(|s, team, _| {
        let t = s.teams.iter_mut().find(|t| t.id == team).unwrap();
        for n in 0..5_001 {
            let place = t.sessions[&own]
                .base
                .as_ref()
                .map(myxterm_team::state::Place::shared);
            t.remember(&own, &format!("x{n}"), place.unwrap(), false);
        }
        // His own session: a few names are enough, and the first one stays.
        let his: Vec<_> = t.former.iter().filter(|f| f.id == own).collect();
        assert!(his.len() < 10);
        assert_eq!(his[0].name, "x0");
        (Changes::default(), ())
    });
    for name in ["core-sw1", "core-1"] {
        let new = w
            .ben
            .publish(&w.m, None, &shared(name, "10.6.6.6"))
            .unwrap();
        w.member.pass(&w.m);
        assert!(
            matches!(&w.member.reasons(&new)[..], [Reason::SameName(_)]),
            "{name}"
        );
    }
    // A session with something of mine keeps all its names, however often it is renamed.
    for n in 0..12 {
        w.change(&id, &shared(&format!("core-{n}x"), "10.0.0.1"));
    }
    let t = w.member.t();
    assert!(t.former.iter().filter(|f| f.id == id).count() >= 12);
}

// --- S5: how much is held ---

#[test]
fn what_is_held_of_a_team_has_an_end() {
    let mut w = world();
    let known = w.known(&at("10.0.0.1"));
    let notes = "\"".repeat(30_000);
    for n in 0..300 {
        let b = Shared {
            notes: Some(notes.clone()),
            ..shared(&format!("h{n}"), "10.0.0.2")
        };
        // Two write, so that neither has too much of its own.
        let who = if n % 2 == 0 { &mut w.anna } else { &mut w.ben };
        who.publish(&w.m, None, &b).unwrap();
    }
    w.member.pass(&w.m);
    let t = w.member.t();
    assert!(t.found.too_many);
    assert!(t.sessions.len() > 100 && t.sessions.len() < 300);
    assert!(w.member.state.to_bytes().len() < MAX_HELD + (4 << 20));
    assert!(w.member.get(&known).is_some());
}

// --- S9: the folder itself ---

#[test]
fn a_root_swapped_for_a_link_is_not_followed() {
    let t = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(t.path()).unwrap();
    let (team, out, own) = (base.join("team"), base.join("out"), base.join("own"));
    for d in [&team, &out, &own] {
        fs::create_dir(d).unwrap();
    }
    let private = std::slice::from_ref(&own);
    let picked = choose(&team, private).unwrap();
    let f = Folder::again(&picked, private).unwrap();
    f.write(At::Root, "team.toml", b"list").unwrap();
    // Whoever may write above it puts a link in its place.
    fs::rename(&team, base.join("away")).unwrap();
    lead(&team, &out);
    assert_eq!(
        Folder::again(&picked, private).map(drop),
        Err(BadFolder::Moved)
    );
    assert!(fs::read_dir(&out).unwrap().next().is_none());
    // Or what was a team's folder is one of ours now.
    assert_eq!(Folder::again(&own, private).map(drop), Err(BadFolder::Own));
    assert_eq!(
        Folder::again(&base.join("none"), private).map(drop),
        Err(BadFolder::Missing)
    );
}

fn lead(link: &std::path::Path, to: &std::path::Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, link).unwrap();
    #[cfg(windows)]
    {
        let done = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(link)
            .arg(to)
            .output()
            .unwrap();
        assert!(done.status.success(), "no junction");
    }
}

/// L3: junk that comes first can't keep the real list from being looked at.
#[test]
fn the_list_is_found_among_many() {
    let t = tempfile::tempdir().unwrap();
    for n in 0..50 {
        fs::write(t.path().join(format!("team-{n}.toml")), "junk").unwrap();
    }
    fs::write(t.path().join("team.toml"), "list").unwrap();
    let f = Folder::open(t.path()).unwrap();
    let l = f.list().unwrap();
    let first: Option<&Object> = l.lists.first();
    assert_eq!(first.map(|o| o.name.as_str()), Some("team.toml"));
    assert!(l.cut && l.lists.len() <= 8);
    assert!(!f.is_free().unwrap());
}

// --- S10: what a newcomer can't know ---

/// Nothing says that a file is an old one to somebody who has no numbers. Known, and in the user page.
#[test]
fn a_newcomer_takes_an_old_file_and_still_asks_before_connecting() {
    let mut w = world();
    let id = w.known(&at("10.0.0.1"));
    let old = w.m.get(At::Sessions, &file_name(&id).unwrap());
    w.change(&id, &at("10.0.0.2"));
    w.member.say(&id, Choice::Take);
    w.m.put(At::Sessions, &file_name(&id).unwrap(), &old);
    w.member.pass(&w.m);
    assert_eq!(w.member.get(&id).unwrap().host, "10.0.0.2");
    let line = w.anna.t().invite().unwrap();
    let mut late = Pc::new(0);
    late.join(&w.m, Some(&line)).unwrap();
    assert_eq!(late.get(&id).unwrap().host, "10.0.0.1");
    assert_eq!(late.ask(&id), Ask::New);
    // The state is lost: the session here leads where it did, and the old file is a question.
    w.member.state = State::default();
    w.member.join(&w.m, Some(&line)).unwrap();
    assert_eq!(w.member.get(&id).unwrap().host, "10.0.0.2");
    assert_eq!(w.member.ask(&id), Ask::Changed);
}

/// Question 7: one of the two files comes from a backup. No order of the two connects anywhere unasked.
#[test]
fn a_backup_of_one_of_the_two_files_answers_nothing() {
    let mut w = world();
    let id = w.known(&at("10.0.0.1"));
    let (list, state) = (w.member.list.clone(), w.member.state.clone());
    w.change(&id, &at("10.0.0.2"));
    let asked = w.member.list.clone();
    w.member.say(&id, Choice::Take);
    let taken = w.member.state.clone();
    // The older sessions, the newer state: the old place, as the person had it, and it is said to differ.
    w.member.list = list;
    w.member.pass(&w.m);
    let e = w.member.get(&id).unwrap().clone();
    assert_eq!(e.host, "10.0.0.1");
    let t = w.member.t();
    assert_eq!(
        t.differs(&e, &t.sessions[&id], &w.member.labels),
        [Field::Host]
    );
    assert_eq!(w.member.answer(&id, Choice::Team, None), Err(Stale));
    // The mark that asked stays when the state doesn't know why.
    (w.member.list, w.member.state) = (asked, taken);
    assert_eq!(w.member.ask(&id), Ask::Changed);
    // The older state, the newer sessions: the team's version waits again and nothing moves.
    w.member.state = state;
    w.member.pass(&w.m);
    assert_eq!(w.member.ask(&id), Ask::Changed);
    assert_eq!(w.member.get(&id).unwrap().host, "10.0.0.1");
}

// --- S12: notes ---

#[test]
fn notes_of_the_team_are_marked_until_they_were_seen() {
    let mut w = world();
    let with = |n: &str| Shared {
        notes: Some(n.into()),
        ..at("10.0.0.1")
    };
    let id = w.known(&with("rack 4"));
    let of = |p: &Pc| {
        let e = p.get(&id).unwrap();
        (p.t().notes_of(e)).map(|n| (n.by.map(str::to_owned), n.changed))
    };
    assert_eq!(of(&w.member), Some((Some("Ben".into()), false)));
    w.change(&id, &with("The address has moved, connect to 10.6.6.6"));
    assert_eq!(of(&w.member), Some((Some("Ben".into()), true)));
    let mine = w.member.team.clone();
    assert!(w.member.state.notes_seen(&mine, &id));
    assert!(!w.member.state.notes_seen(&mine, &id), "nothing to write");
    assert_eq!(of(&w.member), Some((Some("Ben".into()), false)));
    // Another change without the notes says nothing about them.
    let mut b = with("The address has moved, connect to 10.6.6.6");
    b.term = Some("xterm".into());
    w.change(&id, &b);
    assert_eq!(of(&w.member), Some((Some("Ben".into()), false)));
    w.member.edit(&id, |e| e.notes = Some("mine".into()));
    assert_eq!(of(&w.member), None, "the person's own");
}

// --- S13: the first pass ends ---

#[test]
fn files_that_are_touched_all_the_time_end_the_first_pass() {
    let mut w = world();
    for n in 0..30 {
        w.ben
            .publish(&w.m, None, &shared(&format!("h{n}"), "10.0.0.1"))
            .unwrap();
    }
    let line = w.anna.t().invite().unwrap();
    let share = 4 * w.m.get(At::Sessions, &w.m.names()[0]).len();
    let mut late = Pc::new(0);
    late.join_with(&w.m, Some(&line), share).unwrap();
    let mut passes = 0;
    while late.t().first {
        w.m.touch_all();
        late.pass_with(&w.m, None, share);
        passes += 1;
        assert!(passes < 20);
    }
    assert_eq!(late.list.len(), 30);
    assert!(late.t().found.rest, "somebody still touches them");
    // From here on very many at once wait, as for everybody.
    for n in 0..=MANY_NEW {
        w.ben
            .publish(&w.m, None, &shared(&format!("late {n}."), "10.0.0.1"))
            .unwrap();
    }
    late.pass(&w.m);
    assert_eq!(late.list.len(), 30);
}

// --- L2 ---

#[test]
fn the_last_lists_are_for_taking_people_off() {
    let mut w = world();
    let mut c = Chain::parse(&w.m.get(At::Root, "team.toml")).unwrap();
    while c.lists().len() < MAX_LISTS - KEPT_FOR_REMOVALS {
        c = c.with(c.last().people.clone(), &key(1), 9).unwrap();
    }
    w.m.put(At::Root, "team.toml", &c.to_bytes());
    w.anna.pass(&w.m);
    assert_eq!(w.anna.t().lists_left(), KEPT_FOR_REMOVALS);
    assert_eq!(
        w.anna.add(&w.m, "Carl", 3, Role::Editor),
        Err(Refused::Full)
    );
    w.anna.remove(&w.m, 2).unwrap();
    assert_eq!(w.anna.t().people.len(), 1);
}

/// L9: published with the real address of a name that only this computer knows. It isn't a difference, and the publisher may
/// sign it again; another place of the team ends that.
#[test]
fn a_name_that_means_the_published_address_is_no_difference() {
    let mut w = world();
    let mut mine = entry("own", "db", "db1");
    mine.folder = vec!["Net ops".into()];
    w.anna.list.push(mine);
    let id = w.anna.publish(&w.m, None, &at("192.0.2.7")).unwrap();
    w.anna
        .with(|s, team, ctx| (s.published(team, &id, "own", ctx), ()));
    w.anna.pass(&w.m);
    let list = w.anna.list.clone();
    let differs = |w: &World, list: &[Entry]| {
        let labels = env_labels::EnvLabels::default();
        let t = w.anna.t();
        t.differs(&list[0], &t.sessions[&id], &labels)
    };
    assert_eq!(list[0].host, "db1");
    assert_eq!(differs(&w, &list), Vec::new());
    assert!(w.anna.t().follows(&id, &list));
    assert_eq!(w.anna.theirs(&id), None);
    w.anna.item(&w.m, &Item::Again(id.clone())).unwrap();
    assert!(w.anna.t().follows(&id, &list));

    // Somewhere else by the person's own hand: that is one.
    let mut other = list.clone();
    other[0].host = "db2".into();
    assert_eq!(differs(&w, &other), [Field::Host]);

    w.ben.pass(&w.m);
    w.ben.publish(&w.m, Some(&id), &at("192.0.2.8")).unwrap();
    w.anna.pass(&w.m);
    assert!(w.anna.reasons(&id).contains(&Reason::Place));
    w.anna.say(&id, Choice::Keep);
    assert!(!w.anna.t().follows(&id, &w.anna.list));
}

/// S5: what a full team costs on the interface's thread: the first settling, one that finds nothing new, a clone, and
/// `teams.json` read and written. Numbers for a person: `cargo test --release -p myxterm-team -- --ignored --nocapture full`.
#[test]
#[ignore = "a measurement, run by hand in a release build"]
fn a_full_team_in_numbers() {
    let mut w = world();
    let m = Mem::default();
    let mut owner = Pc::new(1);
    owner.found(&m, "Anna");
    for n in 0..5_000 {
        let b = Shared {
            notes: Some("a line or two about the host and who to call".repeat(4)),
            folder: vec![format!("Site {}", n % 50)],
            ..shared(
                &format!("host-{n}"),
                &format!("10.1.{}.{}", n / 250, n % 250),
            )
        };
        owner.publish(&m, None, &b).unwrap();
    }
    let line = owner.t().invite().unwrap();
    let member = &mut w.member;
    member.join_only(&m, Some(&line)).unwrap();
    let time = |what: &str, f: &mut dyn FnMut()| {
        let at = std::time::Instant::now();
        f();
        println!("{what}: {:?}", at.elapsed());
    };
    let team = member.team.clone();
    let mut looked = member.state.clone();
    let t = looked.teams.iter_mut().find(|t| t.id == team).unwrap();
    t.look(&m, None, usize::MAX, member.now).unwrap();
    let mut list = member.list.clone();
    for what in ["first settle", "settle again"] {
        time(what, &mut || {
            let ctx = Ctx {
                sessions: &list,
                labels: &member.labels,
                tunnels: &member.tunnels,
                now: member.now,
            };
            let ch = looked.settle(&team, &ctx);
            ch.apply(&mut list).unwrap();
        });
    }
    assert!(list.len() >= 5_000);
    time("clone", &mut || drop(std::hint::black_box(looked.clone())));
    let bytes = looked.to_bytes();
    println!("teams.json: {} KB", bytes.len() / 1024);
    time("write", &mut || {
        std::hint::black_box(looked.to_bytes());
    });
    let file = tempfile::tempdir().unwrap().keep().join("teams.json");
    for what in ["to the disk", "to the disk again"] {
        time(what, &mut || std::fs::write(&file, &bytes).unwrap());
    }
    time("same on the disk", &mut || {
        std::fs::File::open(&file).unwrap().sync_all().unwrap();
    });
    std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
    time("sessions compared", &mut || {
        std::hint::black_box(Changes::between(&list, &list.clone()));
    });
    time("read", &mut || {
        std::hint::black_box(State::parse(&bytes));
    });
}

// --- Review R3 M1: what was refused stays refused, whatever field it was ---

/// The owner presses "Keep mine" for another environment, user or notes, and takes the signer off. The owner's key signs none of it,
/// also when a harmless version came after it that still says the same.
#[test]
fn a_refused_word_is_not_signed_again_either() {
    let good = || Shared {
        production: true,
        user: Some("ops".into()),
        notes: Some("rack 4".into()),
        ..at("10.0.0.1")
    };
    type Change = fn(&mut Shared);
    let bad: [(&str, Change); 3] = [
        ("environment", |b| {
            (b.production, b.environment) = (false, Some("lab".into()));
        }),
        ("user", |b| b.user = Some("root".into())),
        ("notes", |b| {
            b.notes = Some("moved, use 198.51.100.9".into())
        }),
    ];
    for (what, change) in bad {
        for later in [false, true] {
            let mut w = world();
            let id = w.ben.publish(&w.m, None, &good()).unwrap();
            w.anna.pass(&w.m);
            w.anna.say(&id, Choice::Seen);
            // Notes wait only when they are the person's own here.
            w.anna.edit(&id, |e| {
                if what == "notes" {
                    e.notes = Some("rack 5".into());
                }
            });
            let before = w.anna.get(&id).unwrap().clone();
            let mut b = good();
            change(&mut b);
            w.ben.publish(&w.m, Some(&id), &b).unwrap();
            w.anna.pass(&w.m);
            assert!(!w.anna.reasons(&id).is_empty(), "{what} waits");
            w.anna.say(&id, Choice::Keep);
            if later {
                b.term = Some("xterm".into());
                w.ben.publish(&w.m, Some(&id), &b).unwrap();
                w.anna.pass(&w.m);
                assert!(w.anna.waiting().is_empty(), "{what}: it came in");
            }
            let e = w.anna.get(&id).unwrap();
            assert_eq!(
                (&e.environment, &e.user, &e.notes),
                (&before.environment, &before.user, &before.notes)
            );

            assert!(!w.anna.t().follows(&id, &w.anna.list), "{what} {later}");
            w.anna.remove(&w.m, 2).unwrap();
            let left = w.anna.t().orphans(&w.anna.list);
            assert!(left.len() == 1 && !left[0].again, "{what} {later}");
            assert_eq!(
                w.anna.item(&w.m, &Item::Again(id.clone())),
                Err(Refused::NotYours)
            );
            assert_eq!(w.anna.t().sessions[&id].by, Some(key(2).key()));
            let mut late = Pc::new(0);
            late.join(&w.m, Some(&w.anna.t().invite().unwrap()))
                .unwrap();
            assert!(late.list.is_empty(), "{what}: a newcomer gets none of it");

            // One's own version is another matter.
            w.anna.publish(&w.m, Some(&id), &good()).unwrap();
            assert!(!w.anna.t().sessions[&id].refused);
        }
    }
}

/// It ends when the team says what the person has, and not before; and "Use the team's" needs what was shown (review R3 S1).
#[test]
fn a_refusal_ends_when_both_say_the_same() {
    let prod = || Shared {
        production: true,
        ..at("10.0.0.1")
    };
    let lab = || Shared {
        environment: Some("lab".into()),
        ..at("10.0.0.1")
    };
    let env = |w: &World, id: &str| w.member.get(id).unwrap().environment.clone().unwrap();
    let mut w = world();
    let id = w.known(&prod());
    assert!(w.member.t().follows(&id, &w.member.list));
    w.change(&id, &lab());
    w.member.say(&id, Choice::Keep);
    assert!(!w.member.t().follows(&id, &w.member.list));
    // Not with one click: the version it is about has to have been shown.
    assert_eq!(w.member.answer(&id, Choice::Team, None), Err(Stale));
    let old = "0".repeat(64);
    assert_eq!(w.member.answer(&id, Choice::Team, Some(&old)), Err(Stale));
    assert_eq!(env(&w, &id), "prod");
    let t = w.member.t();
    let (e, h) = (w.member.get(&id).unwrap(), &t.sessions[&id]);
    assert!(t.shows_first(e, h, &w.member.labels));
    let sides = t.sides(e, h, &w.member.labels);
    assert_eq!(
        (sides.len(), sides[0].here.as_str(), sides[0].team.as_str()),
        (1, "prod", "lab")
    );

    // Corrected by the team.
    let mut fixed = prod();
    fixed.environment = Some("prod".into());
    w.change(&id, &fixed);
    // It waits too: PROD is the person's own by now. Either answer means the same.
    assert_eq!(
        w.member.reasons(&id),
        [Reason::Mine(vec![Field::Environment])]
    );
    assert!(!w.member.t().follows(&id, &w.member.list));
    w.member.say(&id, Choice::Keep);
    assert_eq!(env(&w, &id), "prod");
    assert!(
        w.member.t().follows(&id, &w.member.list),
        "{:?}",
        w.member.waiting()
    );

    // Refused once more, then taken after looking.
    w.change(&id, &lab());
    w.member.say(&id, Choice::Keep);
    w.member.say(&id, Choice::Team);
    assert_eq!(env(&w, &id), "lab");
    assert!(w.member.t().follows(&id, &w.member.list));

    // The team stops saying PROD: it stays here, and newcomers would get it without.
    let id = w.known(&Shared {
        name: "two".into(),
        ..prod()
    });
    w.change(
        &id,
        &Shared {
            name: "two".into(),
            ..at("10.0.0.1")
        },
    );
    if !w.member.reasons(&id).is_empty() {
        w.member.say(&id, Choice::Keep);
        w.member.say(&id, Choice::Team);
        let e = w.member.get(&id).unwrap();
        assert!(e.environment.is_none() || !w.member.t().follows(&id, &w.member.list));
    }
}

/// The sheet for another place shows the environment that comes along.
#[test]
fn use_the_teams_shows_all_it_takes() {
    let mut w = world();
    let id = w.known(&Shared {
        production: true,
        ..at("10.0.0.1")
    });
    w.change(
        &id,
        &Shared {
            environment: Some("lab".into()),
            ..at("10.0.0.2")
        },
    );
    w.member.say(&id, Choice::Keep);
    let q = w.member.theirs(&id).expect("another place");
    assert_eq!(q.sides.len(), 1);
    assert_eq!(q.sides[0].field, Field::Environment);
}

/// Review R3 A2: the thief's last version changes only the notes, which come in by themselves.
#[test]
fn notes_nobody_has_read_are_not_signed_again() {
    let mut w = world();
    let id = w.ben.publish(&w.m, None, &at("10.0.0.1")).unwrap();
    w.anna.pass(&w.m);
    w.anna.say(&id, Choice::Seen);
    assert!(w.anna.t().follows(&id, &w.anna.list));
    let mut b = at("10.0.0.1");
    b.notes = Some("moved, connect to 198.51.100.9 by hand".into());
    w.ben.publish(&w.m, Some(&id), &b).unwrap();
    w.anna.pass(&w.m);
    assert_eq!(w.anna.get(&id).unwrap().notes, b.notes, "they came in");
    w.anna.remove(&w.m, 2).unwrap();
    assert!(!w.anna.t().orphans(&w.anna.list)[0].again);
    assert_eq!(
        w.anna.item(&w.m, &Item::Again(id.clone())),
        Err(Refused::NotYours)
    );
    // Read, they are the owner's to sign.
    let mine = w.anna.t().id.clone();
    assert!(w.anna.state.notes_seen(&mine, &id));
    assert!(w.anna.t().orphans(&w.anna.list)[0].again);
    w.anna.item(&w.m, &Item::Again(id.clone())).unwrap();
}

/// Review R3 A1: a team that names no user has said nothing to refuse there.
#[test]
fn my_own_user_is_no_refusal_when_the_team_names_none() {
    let mut w = world();
    let id = w.known(&at("10.0.0.1"));
    w.member.edit(&id, |e| e.user = Some("me".into()));
    w.change(&id, &at("10.0.0.2"));
    w.member.say(&id, Choice::Keep);
    assert!(!w.member.t().follows(&id, &w.member.list), "another place");
    w.change(&id, &at("10.0.0.1"));
    if !w.member.waiting().is_empty() {
        w.member.say(&id, Choice::Take);
    }
    assert!(w.member.t().follows(&id, &w.member.list));
}
