//! Window tests of Settings > Teams, in a throw-away profile. This computer makes the team; the other one is the rules
//! themselves with a state of its own.

use super::super::hosts_ui_tests::{in_profile, open};
use super::super::settings_page::TEST_POLICY;
use super::*;
use gpui::{Modifiers, TestAppContext, VisualTestContext};
use myxterm_team::keys::Private;
use myxterm_team::look::BUDGET;

const CHILD: &str = "workspace::teams_page::tests::";

fn dir() -> PathBuf {
    let own = std::env::var_os("MYXTERM_TEST_PROFILE").expect("run by in_profile");
    let d = PathBuf::from(own).join("share");
    std::fs::create_dir_all(&d).expect("share");
    // As `choose` gives it: on a Mac the folder for temporary files is behind a link.
    d.canonicalize().expect("share")
}

fn click(id: &'static str, cx: &mut VisualTestContext) {
    let at = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("{id} is drawn"));
    cx.simulate_click(at.center(), Modifiers::none());
    cx.run_until_parked();
}

fn page(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    // Tall enough for every row.
    cx.simulate_resize(gpui::size(px(1100.0), px(3000.0)));
    ws.update_in(cx, |ws, window, cx| {
        ws.open_settings(window, cx);
        ws.show_settings_section("Teams", cx);
    });
    cx.run_until_parked();
}

fn pick(ws: &Entity<Workspace>, p: Pick, cx: &mut VisualTestContext) {
    ws.update(cx, |ws, cx| ws.teams_picked(p, dir(), cx));
    cx.run_until_parked();
}

fn put(
    ws: &Entity<Workspace>,
    f: impl Fn(&Inputs) -> &Entity<TextInput>,
    text: &str,
    cx: &mut VisualTestContext,
) {
    ws.update(cx, |ws, cx| {
        let i = f(ws.teams_page.inputs.as_ref().expect("inputs")).clone();
        i.update(cx, |i, cx| i.set_text(text, cx));
    });
}

fn said(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> (String, bool) {
    ws.read_with(cx, |ws, _| ws.teams_page.notice.clone().unwrap_or_default())
}

fn found(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    pick(ws, Pick::New, cx);
    put(ws, |i| &i.name, "Net ops", cx);
    put(ws, |i| &i.mine, "Anna", cx);
    click("teams-make", cx);
    ws.read_with(cx, |ws, _| {
        assert!(!ws.teams.writing);
        ws.teams.state.teams[0].id.clone()
    })
}

fn add(ws: &Entity<Workspace>, e: Entry, cx: &mut VisualTestContext) -> String {
    let id = ws.update(cx, |ws, cx| {
        let id = ws.store.as_mut().expect("store").add(e).expect("add");
        cx.notify();
        id
    });
    cx.run_until_parked();
    id
}

fn files() -> Vec<String> {
    let all = std::fs::read_dir(dir().join("sessions"));
    let mut out: Vec<String> = (all.into_iter().flatten())
        .map(|f| std::fs::read_to_string(f.expect("file").path()).expect("text"))
        .collect();
    out.sort();
    out
}

#[test]
fn a_team_is_made_and_a_session_published() {
    in_profile(&format!("{CHILD}publish_child"));
}

/// REG-290 through the page: what is personal goes out only when it is ticked, and each time anew.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_team_is_made_and_a_session_published"]
fn publish_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 2);
    page(&ws, cx);
    ws.read_with(cx, |ws, _| assert_eq!(ws.teams_status(), "Off"));
    assert!(cx.debug_bounds("teams-new").is_some(), "off by default");
    pick(&ws, Pick::Join, cx);
    assert!(said(&ws, cx).1, "an empty folder has no team");
    let team = found(&ws, cx);
    assert!(cx.debug_bounds("team-head").is_some());
    ws.read_with(cx, |ws, _| {
        assert_eq!(ws.teams.state.teams[0].root, "Net ops");
        let folders = ws.store.as_ref().unwrap().folders();
        assert!(folders.contains(&vec!["Net ops".to_owned()]));
        assert_eq!(ws.teams_facts()[&team].offers.len(), 0, "nothing by itself");
    });
    assert_eq!(files().len(), 0);

    let e = Entry {
        name: "core-sw".into(),
        host: "192.0.2.10".into(),
        kind: Kind::Telnet,
        user: Some("anna.admin".into()),
        notes: Some("rack 4".into()),
        credential: Some("c-secret-id".into()),
        folder: vec!["Net ops".into(), "West".into()],
        ..Entry::default()
    };
    let id = add(&ws, e, cx);
    assert_eq!(files().len(), 0, "nothing goes out before Publish");
    click("team-publish-0", cx);
    let all = files();
    assert_eq!(all.len(), 1, "{:?}", said(&ws, cx));
    assert!(all[0].contains("192.0.2.10") && all[0].contains("West"));
    for own in ["anna.admin", "rack 4", "c-secret-id"] {
        assert!(!all[0].contains(own), "{own}: {}", all[0]);
    }
    ws.read_with(cx, |ws, _| {
        let e = ws.entry_by_id(&id).unwrap();
        let m = e.team.as_ref().expect("the team's now");
        assert_eq!(
            (m.team.as_str(), m.ask),
            (&*team, myxterm_sessions::Ask::No)
        );
        assert_eq!(e.credential.as_deref(), Some("c-secret-id"), "stays here");
        assert_eq!(ws.teams_facts()[&team].offers.len(), 0);
    });

    // An edit is offered; the notes go along when they are ticked, and the tick is gone afterwards.
    ws.update(cx, |ws, cx| {
        let mut e = ws.entry_by_id(&id).unwrap().clone();
        e.port = Some(2323);
        ws.store.as_mut().unwrap().update(e).unwrap();
        cx.notify();
    });
    cx.run_until_parked();
    click("team-tick-notes-0", cx);
    click("team-publish-0", cx);
    let all = files();
    assert!(all[0].contains("2323") && all[0].contains("rack 4"));
    assert!(!all[0].contains("anna.admin"));
    ws.read_with(cx, |ws, _| assert!(ws.teams_page.ticks.is_empty()));

    // Leaving: the sessions become the person's own, the folder isn't touched.
    click("team-leave", cx);
    click("team-leave-keep", cx);
    ws.read_with(cx, |ws, _| {
        assert!(ws.teams.state.teams.is_empty());
        assert_eq!(ws.entry_by_id(&id).unwrap().team, None);
    });
    assert_eq!(files(), all);
}

#[test]
fn people_come_and_go() {
    in_profile(&format!("{CHILD}people_child"));
}

/// Somebody asks to edit, publishes, a change of place waits in the page, and their name goes off the list (REG-292, 299).
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by people_come_and_go"]
fn people_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    page(&ws, cx);
    let team = found(&ws, cx);
    let ben = Private::new().expect("key");
    put(&ws, |i| &i.line, "myxterm-editor:1:broken", cx);
    click("team-add", cx);
    assert!(said(&ws, cx).1);
    put(&ws, |i| &i.line, &editor_line("Ben", &ben.key()), cx);
    assert!(cx.debug_bounds("team-add-editor").is_none());
    click("team-add", cx);
    // Review R2 S6: the name and the key are looked at before anything is signed.
    assert!(cx.debug_bounds("team-add-who").is_some());
    ws.read_with(cx, |ws, _| {
        assert_eq!(ws.teams.state.teams[0].people.len(), 1);
        assert!(ws.teams_page.ask == Some(Ask::Add("Ben".into(), ben.key())));
    });
    click("team-add-editor", cx);
    assert!(!said(&ws, cx).1, "{:?}", said(&ws, cx));
    assert!(cx.debug_bounds("team-person-1").is_some());

    // Ben's computer.
    let store = teams_disk::open(&dir().to_string_lossy()).unwrap();
    let invite = ws.read_with(cx, |ws, _| ws.teams.state.teams[0].invite().unwrap());
    let mut state = State::default();
    let me = Me {
        name: "Ben".into(),
        now: 10,
        ..Me::default()
    };
    let line = Invite::parse(&invite).unwrap();
    state.join(&store, Some(&line), &me, &[]).unwrap();
    let t = &mut state.teams[0];
    t.me = Some(ben.key());
    t.look(&store, None, BUDGET, 20).unwrap();
    let body = |host: &str| Shared {
        name: "db".into(),
        host: host.into(),
        kind: Kind::Telnet,
        ..Shared::default()
    };
    let item = |id: Option<String>, host: &str| Item::Session {
        id,
        body: Box::new(body(host)),
    };
    let id = t
        .publish(&store, &item(None, "192.0.2.10"), &[], &ben, 30)
        .unwrap();
    click("team-look", cx);
    let what = [(team.clone(), id.clone(), Choice::Seen, None)];
    ws.update(cx, |ws, cx| ws.teams_answer(&what, cx));
    t.publish(
        &store,
        &item(Some(id.clone()), "198.51.100.9"),
        &[],
        &ben,
        40,
    )
    .unwrap();
    click("team-look", cx);
    assert!(cx.debug_bounds("team-wait-0").is_some());
    assert!(cx.debug_bounds("teams-indicator").is_some());
    let host =
        |cx: &mut VisualTestContext| ws.read_with(cx, |ws, _| ws.saved_entries()[0].host.clone());
    assert_eq!(host(cx), "192.0.2.10");
    click("team-take-0", cx);
    assert_eq!(host(cx), "198.51.100.9", "{:?}", said(&ws, cx));
    assert!(cx.debug_bounds("teams-indicator").is_none());

    // Off the list: what is here is signed again, and Ben's next change counts for nothing.
    click("team-off-1", cx);
    click("team-off-yes", cx);
    ws.read_with(cx, |ws, _| {
        let t = &ws.teams.state.teams[0];
        assert_eq!(t.people.len(), 1);
        assert_eq!(
            t.orphans(ws.saved_entries()).len(),
            0,
            "{:?}",
            ws.teams_page.notice
        );
    });
    let _ = t.publish(&store, &item(Some(id), "203.0.113.5"), &[], &ben, 50);
    click("team-look", cx);
    assert_eq!(host(cx), "198.51.100.9");
    ws.read_with(cx, |ws, _| assert_eq!(ws.teams_waiting(), 0));
}

#[test]
fn a_team_made_again_keeps_the_sessions_and_my_part() {
    in_profile(&format!("{CHILD}again_child"));
}

/// Review S13: the owners' keys are lost, so the team is made again in the same folder.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_team_made_again_keeps_the_sessions_and_my_part"]
fn again_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    page(&ws, cx);
    let old = found(&ws, cx);
    let e = Entry {
        name: "core-sw".into(),
        host: "192.0.2.10".into(),
        kind: Kind::Telnet,
        credential: Some("mine".into()),
        folder: vec!["Net ops".into()],
        ..Entry::default()
    };
    let id = add(&ws, e, cx);
    click("team-publish-0", cx);
    assert_eq!(files().len(), 1, "{:?}", said(&ws, cx));

    pick(&ws, Pick::New, cx);
    ws.read_with(cx, |ws, _| match &ws.teams_page.setup {
        Setup::New { there, .. } => assert_eq!(there.as_deref(), Some("Net ops")),
        _ => panic!("{:?}", ws.teams_page.notice),
    });
    put(&ws, |i| &i.name, "Net ops", cx);
    put(&ws, |i| &i.mine, "Anna", cx);
    click("teams-make", cx);
    let new = ws.read_with(cx, |ws, _| {
        assert_eq!(ws.teams.state.teams.len(), 1, "{:?}", ws.teams_page.notice);
        ws.teams.state.teams[0].id.clone()
    });
    assert_ne!(new, old);
    ws.read_with(cx, |ws, _| {
        let e = ws.entry_by_id(&id).expect("still here");
        assert_eq!(e.credential.as_deref(), Some("mine"));
        assert_eq!(e.team.as_ref().map(|m| m.team.as_str()), Some(&*new));
        assert_eq!(ws.saved_entries().len(), 1, "no double");
    });
    let all = files();
    assert_eq!(all.len(), 1, "under the same id");
    assert!(all[0].contains(&new) && !all[0].contains(&old));
}

#[test]
fn a_policy_turns_teams_off_and_small_windows_hold_the_page() {
    in_profile(&format!("{CHILD}policy_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_policy_turns_teams_off_and_small_windows_hold_the_page"]
fn policy_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    page(&ws, cx);
    let long = "A team with a name that is as long as it may be, and then some";
    pick(&ws, Pick::New, cx);
    put(&ws, |i| &i.name, &long[..60], cx);
    put(&ws, |i| &i.mine, "Anna", cx);
    click("teams-make", cx);
    // The narrowest window: every row stays inside the card.
    cx.simulate_resize(gpui::size(px(640.0), px(3000.0)));
    cx.run_until_parked();
    let card = cx.debug_bounds("teams-card").expect("card");
    for id in ["team-head", "team-person-0", "team-leave", "team-add"] {
        let b = cx.debug_bounds(id).expect(id);
        assert!(
            b.left() >= card.left() && b.right() <= card.right(),
            "{id}: {b:?} {card:?}"
        );
    }
    TEST_POLICY.with(|p| {
        *p.borrow_mut() = Some(("test", vec![(teams_disk::POLICY, "Set by your company")]));
    });
    ws.update(cx, |ws, cx| {
        assert_eq!(unavailable().as_deref(), Some("Set by your company"));
        assert_eq!(ws.teams_status(), "Off");
        ws.teams_look(true, cx);
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("team-head").is_none());
    TEST_POLICY.with(|p| *p.borrow_mut() = None);
}

/// Another computer, with a state of its own.
struct Other {
    state: State,
    key: Private,
    now: u64,
}

impl Other {
    fn new() -> Other {
        Other {
            state: State::default(),
            key: Private::new().expect("key"),
            now: 100,
        }
    }

    fn me(name: &str) -> Me {
        Me {
            name: name.into(),
            now: 10,
            ..Me::default()
        }
    }

    fn store(&self) -> myxterm_team::folder::Folder {
        teams_disk::open(&dir().to_string_lossy()).expect("folder")
    }

    fn team(&mut self) -> &mut Team {
        self.state.teams.last_mut().expect("a team")
    }

    /// Joins with `invite` as somebody who edits.
    fn join(&mut self, invite: &str) {
        let line = Invite::parse(invite).expect("line");
        let store = self.store();
        let me = Other::me("Ben");
        (self.state.join(&store, Some(&line), &me, &[])).expect("joined");
        let key = self.key.key();
        self.team().me = Some(key);
        self.team().look(&store, None, BUDGET, 20).expect("look");
    }

    fn found(&mut self) -> String {
        let store = self.store();
        let me = Other::me("Anna");
        (self.state.found(&store, "Net ops", &me, &self.key, "")).expect("a team")
    }

    fn put(&mut self, id: Option<&str>, name: &str, host: &str) -> String {
        self.body(
            id,
            Shared {
                name: name.into(),
                host: host.into(),
                kind: Kind::Telnet,
                ..Shared::default()
            },
        )
    }

    fn body(&mut self, id: Option<&str>, body: Shared) -> String {
        self.now += 10;
        let item = Item::Session {
            id: id.map(str::to_owned),
            body: Box::new(body),
        };
        let (store, now) = (self.store(), self.now);
        let t = self.state.teams.last_mut().expect("a team");
        (t.publish(&store, &item, &[], &self.key, now)).expect("published")
    }
}

#[test]
fn nothing_is_signed_that_i_have_refused_or_never_opened() {
    in_profile(&format!("{CHILD}signed_child"));
}

/// REG-296, review R2 N3: the thief's place and his new session get no signature of the owner's: not by taking him off the
/// list, and not by making the team again.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by nothing_is_signed_that_i_have_refused_or_never_opened"]
fn signed_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    page(&ws, cx);
    let team = found(&ws, cx);
    let mut ben = Other::new();
    put(&ws, |i| &i.line, &editor_line("Ben", &ben.key.key()), cx);
    click("team-add", cx);
    click("team-add-editor", cx);
    let invite = ws.read_with(cx, |ws, _| ws.teams.state.teams[0].invite().unwrap());
    ben.join(&invite);
    let used = ben.put(None, "used", "192.0.2.10");
    let refused = ben.put(None, "refused", "192.0.2.11");
    let planted = ben.put(None, "planted", "203.0.113.66");
    click("team-look", cx);
    let answer = |id: &str, choice, seen, cx: &mut VisualTestContext| {
        let what = [(team.clone(), id.to_owned(), choice, seen)];
        ws.update(cx, |ws, cx| ws.teams_answer(&what, cx));
        assert_eq!(said(&ws, cx), Default::default());
    };
    answer(&used, Choice::Seen, None, cx);
    answer(&refused, Choice::Seen, None, cx);
    ben.put(Some(&refused), "refused", "203.0.113.67");
    click("team-look", cx);
    let hash = ws.read_with(cx, |ws, _| {
        let h = &ws.teams.state.teams[0].sessions[&refused];
        h.waiting.as_ref().unwrap().hash.clone()
    });
    answer(&refused, Choice::Keep, Some(hash), cx);

    // The list comes before the removal: with the place, and nothing is signed yet.
    click("team-off-1", cx);
    for id in ["team-signed-0", "team-signed-1"] {
        assert!(cx.debug_bounds(id).is_some(), "{id}");
    }
    assert!(cx.debug_bounds("team-signed-2").is_none());
    let signer = |id: &str, cx: &mut VisualTestContext| {
        ws.read_with(cx, |ws, _| ws.teams.state.teams[0].sessions[id].by.unwrap())
    };
    let ben_key = ben.key.key();
    assert_eq!(signer(&used, cx), ben_key);
    click("team-off-yes", cx);
    assert_ne!(signer(&used, cx), ben_key);
    assert_eq!(signer(&refused, cx), ben_key);
    assert_eq!(signer(&planted, cx), ben_key);
    // The same in the files: only the used one carries the owner's key.
    let mine: Vec<String> = (files().into_iter())
        .filter(|f| !f.contains(&ben_key.to_string()))
        .collect();
    assert_eq!(mine.len(), 1);
    assert!(mine[0].contains("192.0.2.10"), "{}", mine[0]);
    // The person looks at them one by one afterwards; the newest is the first.
    assert!(cx.debug_bounds("team-left").is_some());
    click("team-unsign-0", cx);
    assert!(cx.debug_bounds("team-signed-1").is_none());

    // Made again: what is still theirs stays out unless it is ticked.
    pick(&ws, Pick::New, cx);
    assert!(cx.debug_bounds("teams-old-rest").is_some());
    put(&ws, |i| &i.name, "Net ops", cx);
    put(&ws, |i| &i.mine, "Anna", cx);
    click("teams-make", cx);
    ws.read_with(cx, |ws, _| {
        assert_eq!(ws.teams.state.teams.len(), 1, "{:?}", ws.teams_page.notice);
        let t = &ws.teams.state.teams[0];
        assert_ne!(t.id, team);
        assert_eq!(t.sessions.keys().collect::<Vec<_>>(), [&used]);
    });
    let new = ws.read_with(cx, |ws, _| ws.teams.state.teams[0].id.clone());
    let of_new: Vec<String> = files().into_iter().filter(|f| f.contains(&new)).collect();
    assert_eq!(of_new.len(), 1, "{of_new:?}");
}

#[test]
fn a_team_put_in_the_place_of_mine_gets_nothing_without_its_code() {
    in_profile(&format!("{CHILD}replaced_child"));
}

/// REG-293, review R2 S2 and L1: joined without the line, the new team is a team of its own; with the code it takes over.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_team_put_in_the_place_of_mine_gets_nothing_without_its_code"]
fn replaced_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    page(&ws, cx);
    let old = found(&ws, cx);
    let e = Entry {
        name: "core-sw".into(),
        host: "192.0.2.10".into(),
        kind: Kind::Telnet,
        folder: vec!["Net ops".into()],
        ..Entry::default()
    };
    let id = add(&ws, e, cx);
    click("team-publish-0", cx);
    let mut anna = Other::new();
    let new = anna.found();
    let code = anna.team().code();
    let of = |cx: &mut VisualTestContext| {
        ws.read_with(cx, |ws, _| {
            let m = ws.entry_by_id(&id).unwrap().team.clone();
            m.expect("a team's").team
        })
    };
    pick(&ws, Pick::Join, cx);
    // The code that is in the folder isn't shown: whoever is asked for it must have it from an owner.
    assert!(cx.debug_bounds("teams-found").is_some());
    click("teams-join-now", cx);
    ws.read_with(cx, |ws, _| {
        assert_eq!(ws.teams.state.teams.len(), 2, "{:?}", ws.teams_page.notice);
        assert!(!ws.teams.state.team(&new).unwrap().checked);
    });
    assert_eq!(of(cx), old);
    // A wrong code changes nothing, the right one hands the sessions over.
    put(&ws, |i| &i.line, "AAAA-BBBB-CCCC", cx);
    click("team-check", cx);
    assert!(said(&ws, cx).1);
    assert_eq!(of(cx), old);
    put(&ws, |i| &i.line, &code, cx);
    click("team-check", cx);
    assert!(!said(&ws, cx).1, "{:?}", said(&ws, cx));
    assert_eq!(of(cx), new);
    ws.read_with(cx, |ws, _| assert_eq!(ws.teams.state.teams.len(), 1));
}

#[test]
fn new_owners_are_shown_key_by_key() {
    in_profile(&format!("{CHILD}owners_child"));
}

/// REG-292, review R2 N4: with a stolen owner's key another "Anna" comes on the list. The question says that it is another key.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by new_owners_are_shown_key_by_key"]
fn owners_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    page(&ws, cx);
    let mut thief = Other::new();
    thief.found();
    let old = thief.key.key();
    let invite = thief.team().invite().expect("a line");
    pick(&ws, Pick::Join, cx);
    put(&ws, |i| &i.line, &invite, cx);
    click("teams-join-now", cx);
    ws.read_with(cx, |ws, _| assert!(ws.teams.state.teams[0].checked));

    let new = Private::new().expect("key").key();
    let chain = myxterm_team::list::Chain::parse(thief.team().chain.as_bytes()).unwrap();
    let anna = Person {
        name: "Anna".into(),
        key: new,
        role: Role::Owner,
    };
    let next = chain.with(vec![anna.clone()], &thief.key, 200).unwrap();
    std::fs::write(dir().join("team.toml"), next.to_bytes()).unwrap();
    click("team-look", cx);
    assert!(cx.debug_bounds("team-owners").is_some());
    ws.read_with(cx, |ws, _| {
        let t = &ws.teams.state.teams[0];
        assert_eq!(t.people[0].key, old, "nothing before a yes");
        let Lists::Ask(o) = &t.found.lists else {
            panic!("{:?}", t.found.lists);
        };
        let text: Vec<String> = o.changes.iter().map(say::owner_change).collect();
        let text = text.join(" ");
        for part in ["another key", "Anna", &new.code(), &old.code()] {
            assert!(text.contains(part), "{part}: {text}");
        }
        assert!(owners_by(o.by.as_ref()).contains(&old.code()));
    });
    click("team-agree", cx);
    ws.read_with(cx, |ws, _| {
        assert_eq!(ws.teams.state.teams[0].people, [anna]);
    });
}

/// Review M5: a name that only this ssh config knows is replaced by what it stands for, on every hop.
#[test]
fn the_real_address_replaces_a_name_of_the_ssh_config() {
    let r = |name: &str, host: &str, port: &str, through: Option<&str>| Rewritten {
        name: name.into(),
        to: crate::teams_config::Resolved {
            host: host.into(),
            port: port.into(),
            user: String::new(),
            through: through.map(str::to_owned),
            adds: Vec::new(),
        },
        host: true,
        port: port != "22",
    };
    let b = Shared {
        name: "db".into(),
        host: "db1".into(),
        jump: Some("gate,other:2200".into()),
        ..Shared::default()
    };
    let all = [
        r("gate", "192.0.2.1", "2222", None),
        r("db1", "2001:db8::1", "22", None),
    ];
    let to = real_address(b.clone(), &all).unwrap();
    assert_eq!(to.jump.as_deref(), Some("192.0.2.1:2222,other:2200"));
    assert_eq!((to.host.as_str(), to.port), ("2001:db8::1", None));
    assert!(real_address(b, &[r("db1", "db1", "22", Some("gate"))]).is_none());
}

#[test]
fn a_refused_environment_is_neither_signed_nor_taken_with_one_click() {
    in_profile(&format!("{CHILD}lab_child"));
}

/// REG-295, REG-296, review R3 M1 and S1: a PROD session that somebody made a lab one, at the same address.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_refused_environment_is_neither_signed_nor_taken_with_one_click"]
fn lab_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    page(&ws, cx);
    let team = found(&ws, cx);
    let mut ben = Other::new();
    put(&ws, |i| &i.line, &editor_line("Ben", &ben.key.key()), cx);
    click("team-add", cx);
    click("team-add-editor", cx);
    let invite = ws.read_with(cx, |ws, _| ws.teams.state.teams[0].invite().unwrap());
    ben.join(&invite);
    let body = |lab: bool| Shared {
        name: "db".into(),
        host: "192.0.2.10".into(),
        kind: Kind::Telnet,
        production: !lab,
        environment: lab.then(|| "lab".to_owned()),
        ..Shared::default()
    };
    let id = ben.body(None, body(false));
    click("team-look", cx);
    let answer = |choice, seen, cx: &mut VisualTestContext| {
        let what = [(team.clone(), id.clone(), choice, seen)];
        ws.update(cx, |ws, cx| ws.teams_answer(&what, cx));
        assert_eq!(said(&ws, cx), Default::default());
    };
    answer(Choice::Seen, None, cx);
    ben.body(Some(&id), body(true));
    click("team-look", cx);
    let hash = ws.read_with(cx, |ws, _| {
        let h = &ws.teams.state.teams[0].sessions[&id];
        h.waiting.as_ref().expect("it waits").hash.clone()
    });
    answer(Choice::Keep, Some(hash), cx);

    click("team-off-1", cx);
    click("team-off-yes", cx);
    ws.read_with(cx, |ws, _| {
        let t = &ws.teams.state.teams[0];
        assert_eq!(t.people.len(), 1);
        assert_eq!(t.sessions[&id].by, Some(ben.key.key()));
    });
    let key = ben.key.key().to_string();
    assert!(
        files().iter().all(|f| f.contains(&key)),
        "no other signature"
    );

    let env = |cx: &mut VisualTestContext| {
        ws.read_with(cx, |ws, _| ws.saved_entries()[0].environment.clone())
    };
    assert_eq!(env(cx).as_deref(), Some("prod"));
    click("team-theirs-0", cx);
    assert_eq!(env(cx).as_deref(), Some("prod"), "one click shows it");
    click("team-theirs-yes-0", cx);
    assert_eq!(env(cx).as_deref(), Some("lab"));
}

#[test]
fn a_folder_is_shown_as_people_write_it() {
    for (is, shown) in [
        (r"\\?\C:\team-test\share", r"C:\team-test\share"),
        (r"\\?\UNC\server\share\ops", r"\\server\share\ops"),
        (r"\\server\share", r"\\server\share"),
        ("/Volumes/ops", "/Volumes/ops"),
    ] {
        assert_eq!(say::folder(is), shown);
    }
}
