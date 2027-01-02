//! Window tests of team folders (TEAM-001), each in a throw-away profile, with the keychain in memory. Anna is the rules
//! themselves: she has the folder, her key and her own state. The sessions are Telnet to TEST-NET addresses, whose streams
//! never open.

use super::super::hosts_ui_tests::{in_profile, open};
use super::super::teams_run::LOOKS;
use super::*;
use gpui::{Modifiers, TestAppContext, VisualTestContext};
use myxterm_team::keys::Private;
use myxterm_team::lines::Invite;
use myxterm_team::list::Chain;
use myxterm_team::publish::{Item, Me};
use myxterm_team::session::Shared;
use myxterm_team::state::State;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

const CHILD: &str = "workspace::teams_ask::tests::";

fn dir() -> PathBuf {
    let own = std::env::var_os("MYXTERM_TEST_PROFILE").expect("run by in_profile");
    let d = PathBuf::from(own).join("share");
    std::fs::create_dir_all(&d).expect("share");
    // As `choose` gives it: on a Mac the folder for temporary files is behind a link.
    d.canonicalize().expect("share")
}

struct Anna {
    state: State,
    key: Private,
    team: String,
    now: u64,
}

impl Anna {
    fn new() -> Anna {
        let key = Private::new().expect("key");
        let me = Me {
            name: "Anna".into(),
            now: 1_000,
            ..Me::default()
        };
        let mut state = State::default();
        let store = teams_disk::open(&dir().to_string_lossy()).expect("folder");
        let team = state
            .found(&store, "Net ops", &me, &key, "")
            .expect("a team");
        Anna {
            state,
            key,
            team,
            now: 1_000,
        }
    }

    fn put(&mut self, id: Option<&str>, name: &str, host: &str) -> String {
        let e = Entry {
            kind: Kind::Telnet,
            ..ssh(name, host)
        };
        self.share(id, &e)
    }

    fn share(&mut self, id: Option<&str>, e: &Entry) -> String {
        self.body(id, Shared::of(e, &[], e.is_prod()).expect("fits"))
    }

    fn body(&mut self, id: Option<&str>, body: Shared) -> String {
        self.now += 10;
        let store = teams_disk::open(&dir().to_string_lossy()).expect("folder");
        let item = Item::Session {
            id: id.map(str::to_owned),
            body: Box::new(body),
        };
        let (key, now) = (&self.key, self.now);
        let t = self.state.teams.iter_mut().find(|t| t.id == self.team);
        t.expect("team")
            .publish(&store, &item, &[], key, now)
            .expect("published")
    }

    fn line(&self) -> Invite {
        let t = self.state.team(&self.team).expect("team");
        Invite::of(&Chain::parse(t.chain.as_bytes()).expect("list"))
    }
}

fn ssh(name: &str, host: &str) -> Entry {
    Entry {
        name: name.into(),
        host: host.into(),
        ..Entry::default()
    }
}

fn forward() -> myxterm_sessions::SessionForward {
    myxterm_sessions::SessionForward {
        kind: myxterm_sessions::ForwardKind::Dynamic,
        bind: "127.0.0.1".into(),
        port: 1081,
        to_host: String::new(),
        to_port: 0,
        network: false,
    }
}

/// Joins Anna's team and takes what is there.
fn join(ws: &Entity<Workspace>, anna: &Anna, line: bool, cx: &mut VisualTestContext) {
    let invite = line.then(|| anna.line());
    ws.update(cx, |ws, cx| {
        ws.teams_job(
            cx,
            move |b| {
                let me = Me {
                    folder: dir().to_string_lossy().into_owned(),
                    now: b.now,
                    ..Me::default()
                };
                let store = teams_disk::open(&me.folder).expect("folder");
                b.state.join(&store, invite.as_ref(), &me, &[])
            },
            |_, done, _| drop(done.expect("joined")),
        );
    });
    cx.run_until_parked();
}

fn look(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    ws.update(cx, |ws, cx| ws.teams_look(false, cx));
    cx.run_until_parked();
    ws.read_with(cx, |ws, _| assert_eq!(ws.teams.trouble.len(), 0));
}

fn get(ws: &Entity<Workspace>, name: &str, cx: &mut VisualTestContext) -> Entry {
    ws.read_with(cx, |ws, _| {
        let e = ws.saved_entries().iter().find(|e| e.name == name);
        e.unwrap_or_else(|| panic!("no {name}")).clone()
    })
}

fn ask(e: &Entry) -> Option<Ask> {
    e.team.as_ref().map(|m| m.ask)
}

fn press(ws: &Entity<Workspace>, e: &Entry, force_new: bool, cx: &mut VisualTestContext) {
    let e = e.clone();
    ws.update_in(cx, |ws, window, cx| {
        ws.open_entry(&e, force_new, window, cx)
    });
    cx.run_until_parked();
}

fn sheet(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Entity<Sheet>> {
    ws.read_with(cx, |ws, _| ws.teams.ask.as_ref().map(|o| o.sheet.clone()))
}

fn wait(cx: &mut VisualTestContext) {
    cx.executor()
        .advance_clock(TYPE_AHEAD_GRACE + Duration::from_millis(10));
    cx.run_until_parked();
}

fn click(what: &'static str, cx: &mut VisualTestContext) {
    let at = cx.debug_bounds(what).expect(what).center();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

/// Where each terminal tab leads.
fn tabs(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
    ws.read_with(cx, |ws, cx| {
        (ws.tabs.iter())
            .filter_map(|t| match t {
                Tab::Terminal(t) => Some(format!("{:?}", t.pane().view.read(cx).identity())),
                _ => None,
            })
            .collect()
    })
}

/// REG-294: a new session of the team connects only after a person has seen where it leads, and nothing is preselected.
#[test]
fn a_new_session_asks_once() {
    in_profile(&format!("{CHILD}new_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_new_session_asks_once"]
fn new_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let mut anna = Anna::new();
    let id = anna.put(None, "core-sw", "192.0.2.10");
    join(&ws, &anna, true, cx);
    look(&ws, cx);
    let e = get(&ws, "core-sw", cx);
    assert_eq!(ask(&e), Some(Ask::New));
    assert_eq!(e.folder, ["Net ops"]);

    press(&ws, &e, false, cx);
    assert!(cx.debug_bounds("team-ask").is_some());
    assert_eq!(tabs(&ws, cx), Vec::<String>::new());
    // BUG-276: it is one of the sheets that keep the keyboard, so no tab changes behind it.
    ws.update_in(cx, |ws, window, cx| {
        assert!(ws.asks_in(window));
        ws.refocus_active(window, cx);
        let ask = ws.teams.ask.as_ref().expect("open");
        assert!(ask.sheet.focus_handle(cx).contains_focused(window, cx));
    });
    // The Enter that opened it, or one more: nothing is chosen, so nothing happens.
    cx.simulate_keystrokes("enter space");
    wait(cx);
    cx.simulate_keystrokes("enter");
    assert!(sheet(&ws, cx).is_some());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(sheet(&ws, cx).is_none());
    assert_eq!(ask(&get(&ws, "core-sw", cx)), Some(Ask::New));

    // Who signed it was taken off the team since: the question says so.
    let people = ws.update(cx, |ws, _| {
        std::mem::take(&mut Arc::make_mut(&mut ws.teams.state).teams[0].people)
    });
    press(&ws, &e, false, cx);
    let said = says(&ws, cx);
    assert!(said.contains("somebody who isn't in the team"), "{said}");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    ws.update(cx, |ws, _| {
        Arc::make_mut(&mut ws.teams.state).teams[0].people = people
    });

    // A click that was on its way when the question came up doesn't count.
    press(&ws, &e, false, cx);
    click("team-ask-connect", cx);
    assert_eq!(tabs(&ws, cx).len(), 0);
    wait(cx);
    // Somebody faster: what is shown isn't what would be opened, so the question comes again.
    anna.put(Some(&id), "core-sw", "192.0.2.11");
    look(&ws, cx);
    click("team-ask-connect", cx);
    assert_eq!(tabs(&ws, cx).len(), 0);
    let s = sheet(&ws, cx).expect("asked again");
    s.read_with(cx, |s, _| {
        assert!(s.failed.is_some());
        assert!(s.facts.iter().any(|f| f.now == "192.0.2.11"));
    });
    wait(cx);
    cx.simulate_keystrokes("tab enter");
    cx.run_until_parked();
    assert_eq!(tabs(&ws, cx).len(), 1);
    let e = get(&ws, "core-sw", cx);
    assert_eq!(ask(&e), Some(Ask::No));
    press(&ws, &e, true, cx);
    assert_eq!(tabs(&ws, cx).len(), 2, "asked once");
}

/// REG-294: a place the team has changed waits, whatever opens the session.
#[test]
fn a_moved_session_asks_every_way_it_is_opened() {
    in_profile(&format!("{CHILD}moved_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_moved_session_asks_every_way_it_is_opened"]
fn moved_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let mut anna = Anna::new();
    let id = anna.put(None, "core-sw", "192.0.2.10");
    join(&ws, &anna, true, cx);
    look(&ws, cx);
    let e = get(&ws, "core-sw", cx);
    press(&ws, &e, false, cx);
    wait(cx);
    click("team-ask-connect", cx);
    assert_eq!(tabs(&ws, cx).len(), 1);

    anna.put(Some(&id), "core-sw", "198.51.100.9");
    look(&ws, cx);
    let e = get(&ws, "core-sw", cx);
    assert_eq!(
        (e.host.as_str(), ask(&e)),
        ("192.0.2.10", Some(Ask::Changed))
    );
    // The open tab is shown and stays where it was; a new connection asks.
    press(&ws, &e, false, cx);
    assert!(sheet(&ws, cx).is_none());
    press(&ws, &e, true, cx);
    let s = sheet(&ws, cx).expect("a question");
    s.read_with(cx, |s, _| {
        let host = s.facts.iter().find(|f| f.now == "192.0.2.10").unwrap();
        assert_eq!(host.then.as_deref(), Some("198.51.100.9"));
        assert_eq!(
            s.buttons,
            [Press::New, Press::Old, Press::Keep, Press::Cancel]
        );
        assert_eq!(s.at, None);
    });
    wait(cx);
    click("team-ask-old", cx);
    let open_to = tabs(&ws, cx);
    assert_eq!(open_to.len(), 2);
    assert!(
        open_to.iter().all(|t| t.contains("192.0.2.10")),
        "{open_to:?}"
    );
    // The old one is no answer for the next time.
    press(&ws, &e, true, cx);
    assert!(sheet(&ws, cx).is_some());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    // "Open all", a saved workspace and the start: its tab waits, and the bar says why.
    ws.update_in(cx, |ws, window, cx| {
        for i in (0..ws.tabs.len()).rev() {
            if matches!(ws.tabs[i], Tab::Terminal(_)) {
                ws.remove_tab(i);
            }
        }
        ws.open_many(std::slice::from_ref(&e.id), window, cx);
    });
    wait(cx);
    assert_eq!(tabs(&ws, cx).len(), 0);
    ws.update_in(cx, |ws, window, cx| {
        let i = (ws.tabs.iter())
            .position(|t| matches!(t, Tab::Cold(_)))
            .expect("a tab that waits");
        let Tab::Cold(t) = &ws.tabs[i] else {
            unreachable!()
        };
        assert_eq!(ws.cold_exclusion(t), Some(cold::Exclusion::Team));
        assert!(!ws.connect_cold(i, workspaces_view::Why::Queue, window, cx));
        assert!(ws.teams.ask.is_none(), "nothing in the background asks");
        // Its own Connect is a person.
        assert!(!ws.connect_cold(i, workspaces_view::Why::Asked, window, cx));
    });
    cx.run_until_parked();
    wait(cx);
    click("team-ask-new", cx);
    let e = get(&ws, "core-sw", cx);
    assert_eq!((e.host.as_str(), ask(&e)), ("198.51.100.9", Some(Ask::No)));
    let open_to = tabs(&ws, cx);
    assert_eq!(open_to.len(), 1, "the tab that waited connects");
    assert!(open_to[0].contains("198.51.100.9"), "{open_to:?}");
}

fn telnet(name: &str, host: &str) -> Entry {
    Entry {
        kind: Kind::Telnet,
        ..ssh(name, host)
    }
}

/// Opens the new session `name` and answers its first question. Its tab is left open.
fn first(ws: &Entity<Workspace>, name: &str, cx: &mut VisualTestContext) -> Entry {
    let e = get(ws, name, cx);
    press(ws, &e, false, cx);
    wait(cx);
    click("team-ask-connect", cx);
    get(ws, name, cx)
}

fn buttons(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<Press> {
    let s = sheet(ws, cx).expect("a question");
    s.read_with(cx, |s, _| s.buttons.clone())
}

/// Everything the question says.
fn says(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    let s = sheet(ws, cx).expect("a question");
    s.read_with(cx, |s, _| {
        let all: Vec<&str> = s.says.iter().map(|(_, t)| t.as_str()).collect();
        all.join("\n")
    })
}

/// REG-295, review R2 N2: with a new place comes the loss of PROD, another user or a known name. The question that shows a
/// place gives no yes to that.
#[test]
fn the_question_takes_no_more_than_it_shows() {
    in_profile(&format!("{CHILD}shows_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_question_takes_no_more_than_it_shows"]
fn shows_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let mut anna = Anna::new();
    let prod = Entry {
        environment: Some("prod".into()),
        ..telnet("db", "192.0.2.11")
    };
    let db = anna.share(None, &prod);
    let web = anna.put(None, "web", "192.0.2.20");
    join(&ws, &anna, true, cx);
    look(&ws, cx);
    let e = first(&ws, "db", cx);
    first(&ws, "web", cx);
    let open_tabs = tabs(&ws, cx).len();

    // One digit, and no PROD any more.
    let lab = Entry {
        environment: Some("lab".into()),
        ..telnet("db", "192.0.2.111")
    };
    anna.share(Some(&db), &lab);
    look(&ws, cx);
    press(&ws, &e, true, cx);
    assert_eq!(buttons(&ws, cx), [Press::Old, Press::Page, Press::Cancel]);
    let text = says(&ws, cx);
    let looser = teams_words::reason(&Reason::Looser);
    assert!(text.contains(&looser), "{text}");
    assert!(cx.debug_bounds("team-ask-new").is_none());
    // Also when somebody presses it all the same.
    let s = sheet(&ws, cx).unwrap();
    wait(cx);
    s.update(cx, |_, cx| cx.emit(Answer(Press::New)));
    cx.run_until_parked();
    let now = get(&ws, "db", cx);
    assert_eq!(now.host, "192.0.2.11");
    assert_eq!(now.environment.as_deref(), Some("prod"));
    assert_eq!(tabs(&ws, cx).len(), open_tabs);
    // The way to the page is open at once, and nothing connects.
    click("team-ask-page", cx);
    ws.read_with(cx, |ws, _| {
        assert!(ws.teams.ask.is_none());
        assert_eq!(ws.teams_page_team(), Some(anna.team.clone()));
    });
    assert_eq!(tabs(&ws, cx).len(), open_tabs);
    assert_eq!(ask(&get(&ws, "db", cx)), Some(Ask::Changed));

    // Another user with the place.
    let mut body = Shared::of(&telnet("web", "192.0.2.21"), &[], false).unwrap();
    body.user = Some("root".into());
    anna.body(Some(&web), body);
    look(&ws, cx);
    let e = get(&ws, "web", cx);
    press(&ws, &e, true, cx);
    assert!(!buttons(&ws, cx).contains(&Press::New));
    assert!(says(&ws, cx).contains(&teams_words::reason(&Reason::User)));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    // And a new place under a name that led elsewhere.
    anna.put(Some(&web), "db", "192.0.2.22");
    look(&ws, cx);
    press(&ws, &e, true, cx);
    assert!(!buttons(&ws, cx).contains(&Press::New));
}

/// REG-294, review R2 N5 and section 4: "Keep the old place" ends the question; "Use the team's" later is one again, never a
/// move. What is said of tunnels and of the saved password (S8, S11).
#[test]
fn a_refused_place_is_never_taken_unseen() {
    in_profile(&format!("{CHILD}refused_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_refused_place_is_never_taken_unseen"]
fn refused_child(cx: &mut TestAppContext) {
    use myxterm_tunnels::{Tunnel, TunnelStore, Via};
    let (ws, cx) = open(cx, 0);
    let mut anna = Anna::new();
    let id = anna.put(None, "core-sw", "192.0.2.10");
    join(&ws, &anna, true, cx);
    look(&ws, cx);
    let mut e = first(&ws, "core-sw", cx);
    e.credential = Some("c-1".into());
    ws.update(cx, |ws, cx| {
        ws.store.as_mut().unwrap().update(e.clone()).unwrap();
        cx.notify();
    });
    let path = TunnelStore::default_path().expect("path");
    let mut store = TunnelStore::load(path).expect("tunnels");
    let via = Via::Session(e.id.clone());
    let kind = myxterm_tunnels::Kind::Dynamic;
    store.add(Tunnel::new("web", kind, 18_092, via)).unwrap();

    anna.put(Some(&id), "core-sw", "198.51.100.9");
    look(&ws, cx);
    press(&ws, &e, true, cx);
    let text = says(&ws, cx);
    for part in [
        "1 tunnel goes through it",
        "Your saved password won't be used there",
        "No other session of yours",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(!text.contains("puts it back"), "{text}");
    wait(cx);
    let before = tabs(&ws, cx).len();
    click("team-ask-keep", cx);
    let e = get(&ws, "core-sw", cx);
    assert_eq!((e.host.as_str(), ask(&e)), ("192.0.2.10", Some(Ask::No)));
    let open_to = tabs(&ws, cx);
    assert_eq!(open_to.len(), before + 1, "it connects to the old one");
    assert!(open_to.iter().all(|t| t.contains("192.0.2.10")));
    press(&ws, &e, true, cx);
    assert!(sheet(&ws, cx).is_none(), "settled");

    // A week later, on the page.
    cx.simulate_resize(gpui::size(px(1100.0), px(3000.0)));
    ws.update_in(cx, |ws, window, cx| {
        ws.open_settings(window, cx);
        ws.show_settings_section("Teams", cx);
    });
    cx.run_until_parked();
    let before = tabs(&ws, cx).len();
    click("team-theirs-0", cx);
    assert_eq!(get(&ws, "core-sw", cx).host, "192.0.2.10");
    let s = sheet(&ws, cx).expect("a question, not a move");
    s.read_with(cx, |s, _| {
        let host = s.facts.iter().find(|f| f.now == "192.0.2.10").unwrap();
        assert_eq!(host.then.as_deref(), Some("198.51.100.9"));
        assert_eq!(s.buttons, [Press::New, Press::Cancel]);
    });
    click("team-ask-cancel", cx);
    assert!(sheet(&ws, cx).is_none());
    assert_eq!(get(&ws, "core-sw", cx).host, "192.0.2.10");
    // The team says something else meanwhile: the answer was for another version.
    click("team-theirs-0", cx);
    wait(cx);
    ws.update(cx, |ws, _| {
        let t = &mut Arc::make_mut(&mut ws.teams.state).teams[0];
        t.sessions.get_mut(&id).unwrap().hash = "0".repeat(64);
    });
    click("team-ask-new", cx);
    assert_eq!(get(&ws, "core-sw", cx).host, "192.0.2.10");
    let s = sheet(&ws, cx).expect("asked again");
    s.read_with(cx, |s, _| assert!(s.failed.is_some()));
    wait(cx);
    click("team-ask-new", cx);
    let e = get(&ws, "core-sw", cx);
    assert_eq!((e.host.as_str(), ask(&e)), ("198.51.100.9", Some(Ask::No)));
    assert_eq!(e.credential, None);
    assert_eq!(
        tabs(&ws, cx).len(),
        before,
        "nothing connects from the page"
    );
    ws.read_with(cx, |ws, _| assert!(ws.teams.ask.is_none()));
}

/// REG-294, review R2 test 13: a copy of a tab, and a tab of a session that nobody has opened, ask like any other way.
#[test]
fn a_copy_of_a_tab_asks_too() {
    in_profile(&format!("{CHILD}copy_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_copy_of_a_tab_asks_too"]
fn copy_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let mut anna = Anna::new();
    let id = anna.put(None, "core-sw", "192.0.2.10");
    join(&ws, &anna, true, cx);
    look(&ws, cx);
    let new = get(&ws, "core-sw", cx);
    // No copy of a session whose question is open: the copy would ask nothing.
    ws.update(cx, |ws, cx| ws.duplicate_session(&new.id, cx));
    ws.read_with(cx, |ws, _| {
        assert_eq!(ws.saved_entries().len(), 1);
        assert!(ws.banner.is_some());
    });
    first(&ws, "core-sw", cx);
    anna.put(Some(&id), "core-sw", "198.51.100.9");
    look(&ws, cx);
    ws.update_in(cx, |ws, window, cx| {
        let i = (ws.tabs.iter())
            .position(|t| matches!(t, Tab::Terminal(_)))
            .expect("the tab");
        ws.duplicate_tab(i, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(tabs(&ws, cx).len(), 1);
    assert!(buttons(&ws, cx).contains(&Press::New));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    ws.update(cx, |ws, cx| ws.duplicate_session(&new.id, cx));
    ws.read_with(cx, |ws, _| assert_eq!(ws.saved_entries().len(), 1));
}

/// REG-298, review R2 S5: `teams.json` that can't be read or is too large is said, and never written over.
#[test]
fn a_state_that_cant_be_read_is_kept() {
    in_profile(&format!("{CHILD}unreadable_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_state_that_cant_be_read_is_kept"]
fn unreadable_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let mut anna = Anna::new();
    let id = anna.put(None, "core-sw", "192.0.2.10");
    join(&ws, &anna, true, cx);
    look(&ws, cx);
    let file = myxterm_sessions::data_dir().unwrap().join("teams.json");
    let good = std::fs::read(&file).unwrap();
    let sheet_of = |cx: &mut VisualTestContext| {
        cx.simulate_resize(gpui::size(px(1100.0), px(2000.0)));
        ws.update_in(cx, |ws, window, cx| {
            ws.open_settings(window, cx);
            ws.show_settings_section("Teams", cx);
        });
        cx.run_until_parked();
    };
    let large = 257u64 << 20;
    for what in ["damaged", "too large"] {
        if what == "damaged" {
            std::fs::write(&file, "{ no json").unwrap();
        } else {
            // Holes: nothing of this size is written.
            let f = std::fs::File::options().write(true).open(&file).unwrap();
            f.set_len(large).unwrap();
        }
        let len = std::fs::metadata(&file).unwrap().len();
        ws.update(cx, |ws, cx| {
            assert!(ws.teams_fresh().is_err(), "{what}");
            ws.teams_look(true, cx);
            let what = [(anna.team.clone(), id.clone(), Choice::Seen, None)];
            assert!(ws.teams_decide(&what, cx).is_err());
        });
        let invite = anna.line();
        ws.update(cx, |ws, cx| {
            ws.teams_job(
                cx,
                move |b| {
                    let me = Me {
                        folder: dir().to_string_lossy().into_owned(),
                        ..Me::default()
                    };
                    let store = teams_run::folder(&me.folder)?;
                    b.state.join(&store, Some(&invite), &me, &[])
                },
                |_, done, _| assert!(done.is_err()),
            );
        });
        cx.run_until_parked();
        assert_eq!(std::fs::metadata(&file).unwrap().len(), len, "{what}");
        sheet_of(cx);
        assert!(cx.debug_bounds("teams-broken").is_some(), "{what}");
        assert!(cx.debug_bounds("teams-new").is_none());
        // The mark in the session holds without it.
        assert_eq!(ask(&get(&ws, "core-sw", cx)), Some(Ask::New));
    }
    // Held for a moment by another program: the file is the same afterwards, also in size and time (review R3 S3).
    std::fs::write(&file, vec![b'x'; good.len()]).unwrap();
    ws.update(cx, |ws, _| assert!(ws.teams_fresh().is_err()));
    let time = std::fs::metadata(&file).unwrap().modified().unwrap();
    std::fs::write(&file, &good).unwrap();
    let f = std::fs::File::options().write(true).open(&file).unwrap();
    f.set_modified(time).unwrap();
    drop(f);
    ws.update(cx, |ws, cx| {
        ws.teams_activated(cx);
        assert!(ws.teams.broken().is_none());
        assert_eq!(ws.teams.state.teams.len(), 1);
    });
    cx.run_until_parked();
    // Put back, it is there again without a restart.
    std::fs::write(&file, good).unwrap();
    ws.update(cx, |ws, cx| {
        assert!(ws.teams_fresh().is_ok());
        assert_eq!(ws.teams.state.teams.len(), 1);
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("teams-broken").is_none());
}

/// REG-298, review R2 S9: the folder was swapped for a link. Nothing is read or written there.
#[cfg(unix)]
#[test]
fn a_folder_that_became_a_link_is_left_alone() {
    in_profile(&format!("{CHILD}link_child"));
}

#[cfg(unix)]
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_folder_that_became_a_link_is_left_alone"]
fn link_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let mut anna = Anna::new();
    anna.put(None, "core-sw", "192.0.2.10");
    join(&ws, &anna, true, cx);
    look(&ws, cx);
    let (share, other) = (dir(), dir().with_file_name("other"));
    std::fs::rename(&share, &other).unwrap();
    std::os::unix::fs::symlink(&other, &share).unwrap();
    ws.update(cx, |ws, cx| ws.teams_look(true, cx));
    cx.run_until_parked();
    ws.read_with(cx, |ws, _| {
        let said = &ws.teams.trouble[&anna.team];
        let moved = teams_words::bad_folder(&myxterm_team::folder::BadFolder::Moved);
        assert_eq!(*said, moved);
        assert_eq!(ws.saved_entries().len(), 1, "the sessions are untouched");
    });
}

/// Review R2 S12: notes are the team's until the person writes their own, and a change is marked until it was seen. L7: a
/// session that the team has removed and an older file has brought back is marked too.
#[test]
fn notes_and_removed_sessions_are_marked() {
    in_profile(&format!("{CHILD}notes_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by notes_and_removed_sessions_are_marked"]
fn notes_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let mut anna = Anna::new();
    let body = |notes: &str| Shared {
        notes: Some(notes.into()),
        ..Shared::of(&telnet("core-sw", "192.0.2.10"), &[], false).unwrap()
    };
    let id = anna.body(None, body("rack 4"));
    join(&ws, &anna, true, cx);
    look(&ws, cx);
    let e = first(&ws, "core-sw", cx);
    let text = |cx: &mut VisualTestContext| {
        let e = get(&ws, "core-sw", cx);
        ws.read_with(cx, |ws, _| ws.team_notes_text(&e))
    };
    let (said, changed) = text(cx).expect("the team's");
    assert!(said.contains("Anna") && !changed, "{said}");
    anna.body(Some(&id), body("it has moved, connect to 198.51.100.9"));
    look(&ws, cx);
    let (_, changed) = text(cx).unwrap();
    assert!(changed);
    // The details below the session list say it, too.
    ws.update(cx, |ws, cx| {
        ws.set_cursor(Some(crate::session_tree::Key::Session(e.id.clone())));
        ws.toggle_session_details(cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("detail-team").is_some());
    ws.update(cx, |ws, cx| ws.toggle_session_details(cx));
    let marked = |cx: &mut VisualTestContext| {
        let e = get(&ws, "core-sw", cx);
        ws.read_with(cx, |ws, _| ws.team_mark(&e).is_some())
    };
    assert!(marked(cx));
    // When there is a question anyway, it says so.
    let moved = Shared {
        host: "192.0.2.66".into(),
        ..body("it has moved, connect to 198.51.100.9")
    };
    anna.body(Some(&id), moved);
    look(&ws, cx);
    let asks = get(&ws, "core-sw", cx);
    assert_eq!(ask(&asks), Some(Ask::Changed));
    press(&ws, &asks, true, cx);
    let said = says(&ws, cx);
    assert!(said.contains("has changed its notes"), "{said}");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    anna.body(Some(&id), body("it has moved, connect to 198.51.100.9"));
    look(&ws, cx);
    assert_eq!(ask(&get(&ws, "core-sw", cx)), Some(Ask::No));
    assert!(marked(cx));
    // Opening it says so in no question, so the editor is where it is seen: only on the page with the notes.
    let edit = |notes: bool, cx: &mut VisualTestContext| {
        ws.update_in(cx, |ws, window, cx| {
            ws.open_editor(Some(e.id.clone()), Vec::new(), window, cx);
            let ed = ws.editor.clone().expect("the editor");
            ed.update(cx, |ed, cx| ed.show_notes_for_test(notes, cx));
        });
        cx.run_until_parked();
        let shown = cx.debug_bounds("editor-team-notes").is_some();
        ws.update_in(cx, |ws, window, cx| ws.close_editor(window, cx));
        cx.run_until_parked();
        shown
    };
    assert!(!edit(false, cx));
    assert!(marked(cx));
    assert!(edit(true, cx));
    assert!(!marked(cx));

    let old = get(&ws, "core-sw", cx);
    let store = teams_disk::open(&dir().to_string_lossy()).unwrap();
    let t = &mut anna.state.teams[0];
    t.publish(&store, &Item::Remove(id), &[], &anna.key, 2_000)
        .unwrap();
    look(&ws, cx);
    ws.update(cx, |ws, cx| {
        assert!(ws.saved_entries().is_empty(), "nothing of mine was in it");
        let s = ws.store.as_mut().unwrap();
        s.rewrite(|list, _, _| list.push(old.clone())).unwrap();
        cx.notify();
    });
    look(&ws, cx);
    let e = get(&ws, "core-sw", cx);
    ws.read_with(cx, |ws, _| {
        assert!(ws.team_removed(&e));
        assert!(ws.team_mark(&e).is_some());
    });
}

/// L9, gap 4: Undo gives the team's folder its old name back, for new sessions too.
#[test]
fn undo_of_a_rename_is_the_teams_too() {
    in_profile(&format!("{CHILD}undo_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by undo_of_a_rename_is_the_teams_too"]
fn undo_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let mut anna = Anna::new();
    anna.put(None, "core-sw", "192.0.2.10");
    join(&ws, &anna, true, cx);
    look(&ws, cx);
    let root =
        |cx: &mut VisualTestContext| ws.read_with(cx, |ws, _| ws.teams.state.teams[0].root.clone());
    let from = vec!["Net ops".to_owned()];
    ws.update(cx, |ws, cx| {
        let op = myxterm_sessions::Op::RenameFolder {
            path: from.clone(),
            name: "Work".into(),
        };
        ws.tree_apply(op, String::new(), cx).unwrap();
        ws.teams_folder_renamed(&from, "Work");
    });
    assert_eq!(root(cx), "Work");
    ws.update(cx, |ws, cx| ws.tree_undo(None, cx));
    assert_eq!(root(cx), "Net ops");
    anna.put(None, "edge", "192.0.2.11");
    look(&ws, cx);
    assert_eq!(get(&ws, "edge", cx).folder, ["Net ops"]);
    assert_eq!(get(&ws, "core-sw", cx).folder, ["Net ops"]);
}

/// Review R2 S7: what the person can compare a place with.
#[test]
fn the_question_says_what_is_known_of_the_host() {
    let names = |n: usize| (0..n).map(|i| format!("s{i}")).collect::<Vec<_>>();
    assert!(known_as(&[]).starts_with("No other session"));
    assert!(known_as(&names(2)).ends_with("\u{201c}s0\u{201d}, \u{201c}s1\u{201d}."));
    assert!(known_as(&names(7)).contains("and 2 more"));
    let asked = teams_config::Asked {
        adds: vec![("db1".into(), "RemoteCommand tmux".into())],
        ..Default::default()
    };
    let said = config_says(Some(&asked), Some(false));
    assert_eq!(said.len(), 2);
    assert!(said[0].0 && said[0].1.contains("RemoteCommand tmux"));
    assert!(!said[1].0 && said[1].1.contains("no host key"));
    assert_eq!(config_says(None, None).len(), 1, "unknown isn't silence");
}

/// REG-294: what connects without a tab refuses by itself, also when somebody forgets the question.
#[test]
fn whatever_resolves_a_session_refuses_one_that_asks() {
    let with = |kind, ask| {
        let mut e = ssh("db", "192.0.2.1");
        e.kind = kind;
        e.team = Some(myxterm_sessions::TeamMark {
            team: "t".into(),
            id: "i".into(),
            ask,
        });
        e.web.url = "https://192.0.2.1/".into();
        e
    };
    for ask in [Ask::New, Ask::Changed] {
        assert!(connect::team_settled(&with(Kind::Ssh, ask)).is_err());
    }
    let new = |k| with(k, Ask::New);
    assert!(connect::from_entry(&new(Kind::Ssh)).is_err());
    assert!(crate::mosh_tab::identity(&new(Kind::Mosh)).is_err());
    assert!(crate::remote_desktop::target(&new(Kind::Rdp)).is_err());
    assert!(crate::remote_desktop::target(&new(Kind::Vnc)).is_err());
    assert!(crate::web_session::ready(&new(Kind::Web)).is_err());
    assert!(crate::telnet_via::of(&new(Kind::Telnet), &[]).is_err());
    // The session it goes through is one of the team that nobody here has opened.
    let mut via = with(Kind::Telnet, Ask::No);
    assert!(crate::telnet_via::of(&via, &[]).is_ok());
    via.desktop.tunnel_via = Some("jump".into());
    let jump = |ask| {
        let mut j = with(Kind::Ssh, ask);
        j.id = "jump".into();
        [j]
    };
    assert!(crate::telnet_via::of(&via, &jump(Ask::New)).is_err());
    assert!(crate::telnet_via::of(&via, &jump(Ask::No)).is_ok());
    // The editor shows it all the same, and an answered one connects.
    assert!(connect::checked(&new(Kind::Ssh)).is_ok());
    assert!(connect::from_entry(&with(Kind::Ssh, Ask::No)).is_ok());
}

/// REG-296: the ssh config of the person turns nothing on for a host that somebody else chose.
#[test]
#[cfg_attr(
    feature = "mac-app-store",
    ignore = "the system's ssh, which reads the config, is not started in this edition"
)]
fn the_ssh_config_forwards_nothing_to_a_teams_host() {
    let ssh_program = std::path::Path::new("/usr/bin/ssh");
    if !ssh_program.exists() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("myxterm-team-fwd-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("config");
    let text = "Host *\n  ForwardAgent yes\n  ForwardX11 yes\n  RemoteForward 2222 localhost:22\n  LocalForward 8080 localhost:80\n  GSSAPIDelegateCredentials yes\n  Tunnel yes\n";
    std::fs::write(&file, text).unwrap();
    let resolved = |e: &Entry| {
        let args = connect::from_entry(e).unwrap().command().args;
        let out = std::process::Command::new(ssh_program)
            .arg("-G")
            .arg("-F")
            .arg(&file)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let mut e = ssh("db", "192.0.2.1");
    let own = resolved(&e);
    assert!(own.contains("forwardagent yes") && own.contains("remoteforward 2222"));
    e.team = Some(myxterm_sessions::TeamMark {
        team: "t".into(),
        id: "i".into(),
        ask: Ask::No,
    });
    let out = resolved(&e);
    for line in [
        "forwardagent no",
        "forwardx11 no",
        "clearallforwardings yes",
        "tunnel false",
    ] {
        assert!(out.contains(line), "{line}: {out}");
    }
    assert!(!out.contains("gssapidelegatecredentials yes"), "{out}");
    // What the person switched on in this session stays on.
    e.ssh.agent_forwarding = true;
    assert!(resolved(&e).contains("forwardagent yes"));
    // Review R2 N1: with a forward of the session's own nothing can be cleared, so the connection is refused by name.
    e.ssh.forwards = vec![forward()];
    let target = connect::from_entry(&e).unwrap();
    let ask = |t: &connect::SshTarget| {
        let mut args = vec!["-F".to_owned(), file.to_string_lossy().into_owned()];
        args.extend(t.command().args);
        myxterm_tunnels::config_check::check(ssh_program, &args, &[], &t.allowed().unwrap())
    };
    let said = crate::teams_gate::refused(&ask(&target).unwrap_err());
    assert!(
        said.contains("RemoteForward 2222") || said.contains("LocalForward 8080"),
        "{said}"
    );
    assert!(said.contains("built-in engine"), "{said}");
    // The terminal in a folder and Files carry no forwards, so nothing comes along with them.
    let clear = |args: &[String]| args.iter().any(|a| a == "ClearAllForwardings=yes");
    assert!(!clear(&target.command().args));
    assert!(clear(&target.command_in_dir("/srv").unwrap().args));
    if let Some(files) = target.files_remote() {
        assert!(clear(&files.options));
    }
    std::fs::write(&file, "Host *\n  ForwardX11 yes\n  Tunnel yes\n").unwrap();
    assert_eq!(ask(&target), Ok(()), "switched off by name");
    let _ = std::fs::remove_dir_all(&dir);
}

/// REG-296: mosh starts an ssh of its own, with the same config.
#[test]
fn mosh_forwards_nothing_to_a_teams_host_either() {
    let all = "--ssh=ssh -oForwardAgent=no -oForwardX11=no -oClearAllForwardings=yes -oGSSAPIDelegateCredentials=no -oTunnel=no";
    let mut e = ssh("db", "192.0.2.1");
    e.kind = Kind::Mosh;
    let ssh_of = |e: &Entry| {
        let mosh = std::path::Path::new("/usr/bin/mosh");
        let c = connect::mosh_command(e, mosh, "ssh", None, &[]).unwrap();
        c.args[0].clone()
    };
    assert_eq!(ssh_of(&e), "--ssh=ssh");
    e.team = Some(myxterm_sessions::TeamMark {
        team: "t".into(),
        id: "i".into(),
        ask: Ask::No,
    });
    assert_eq!(ssh_of(&e), all);
    // Forwards that the session kept from when it was an SSH session: mosh has none, so the config's are still cleared.
    e.ssh.forwards = vec![forward()];
    assert!(ssh_of(&e).contains(" -oClearAllForwardings=yes"));
}

/// REG-296: taking a new place switches off what this computer has added, for good and in every store.
#[test]
fn a_new_place_gets_nothing_of_mine() {
    in_profile(&format!("{CHILD}off_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_new_place_gets_nothing_of_mine"]
fn off_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let mut anna = Anna::new();
    let id = anna.share(None, &ssh("db", "192.0.2.10"));
    join(&ws, &anna, true, cx);
    look(&ws, cx);
    let team = anna.team.clone();
    let decide = |choice, seen: Option<String>, cx: &mut VisualTestContext| {
        let what = [(team.clone(), id.clone(), choice, seen)];
        ws.update(cx, |ws, cx| ws.teams_decide(&what, cx))
    };
    decide(Choice::Seen, None, cx).unwrap();
    ws.update(cx, |ws, cx| {
        let mut e = ws.saved_entries()[0].clone();
        e.credential = Some("c-1".into());
        e.ssh.agent_forwarding = true;
        e.ssh.remote_command = Some("sudo -i".into());
        ws.store.as_mut().unwrap().update(e).unwrap();
        cx.notify();
    });
    anna.share(Some(&id), &ssh("db", "198.51.100.9"));
    look(&ws, cx);
    let e = get(&ws, "db", cx);
    assert_eq!(e.credential.as_deref(), Some("c-1"), "nothing before a yes");
    // An answer to another version than the one that waits is none.
    assert!(decide(Choice::Take, Some("0".repeat(64)), cx).is_err());
    let hash = ws.read_with(cx, |ws, _| {
        let t = ws.teams.state.team(&team).unwrap();
        t.sessions[&id].waiting.as_ref().unwrap().hash.clone()
    });
    decide(Choice::Take, Some(hash), cx).unwrap();
    let e = get(&ws, "db", cx);
    assert_eq!(e.host, "198.51.100.9");
    assert_eq!((e.credential, e.ssh.agent_forwarding), (None, false));
    assert_eq!(e.ssh.remote_command, None);
    // On the disk as well, and so is the way back.
    let read = myxterm_sessions::Store::load(
        ws.read_with(cx, |ws, _| ws.store.as_ref().unwrap().path().to_owned()),
    );
    assert_eq!(read.unwrap().entries()[0].credential, None);
    let kept = teams_disk::Disk::here().unwrap().state().unwrap().unwrap();
    assert!(kept.team(&team).unwrap().sessions[&id].off.is_some());
    decide(Choice::PutBack, None, cx).unwrap();
    let e = get(&ws, "db", cx);
    assert_eq!(e.credential.as_deref(), Some("c-1"));
    assert_eq!(e.host, "198.51.100.9");
}

/// REG-299: agents get a session of a team only when a person has checked the team, opened the session, and nothing waits.
/// REG-298: at rest nothing is read, and a decision beats a look that runs.
#[test]
fn agents_and_idle() {
    in_profile(&format!("{CHILD}agents_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by agents_and_idle"]
fn agents_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let mut anna = Anna::new();
    let id = anna.share(None, &ssh("db", "192.0.2.10"));
    // Without the invitation: nobody has compared anything.
    join(&ws, &anna, false, cx);
    look(&ws, cx);
    let e = get(&ws, "db", cx);
    ws.read_with(cx, |ws, _| assert!(!ws.team_lets_agents(&e)));
    ws.update(cx, |ws, _| {
        let code = ws.teams.state.teams[0].code();
        let t = &mut Arc::make_mut(&mut ws.teams.state).teams[0];
        assert!(!t.check("AAAA-BBBB"));
        assert!(t.check(&code));
    });
    ws.read_with(cx, |ws, _| assert!(ws.team_lets_agents(&e)));
    #[cfg(feature = "agents")]
    let live = |e: &Entry| {
        let labels = myxterm_sessions::env_labels::EnvLabels::default();
        let state = myxterm_sessions::LabelState::of(&labels, false);
        crate::agents_profiles::live_profile(e, state, Some("ops")).is_ok()
    };
    #[cfg(feature = "agents")]
    {
        let mut seen = e.clone();
        // The only engine agents have: what is refused below is refused for the team's question.
        seen.ssh.engine = Some(myxterm_sessions::Engine::Builtin);
        assert_eq!(ask(&seen), Some(Ask::New));
        assert!(!live(&seen), "new");
        seen.team.as_mut().unwrap().ask = Ask::Changed;
        assert!(!live(&seen), "moved");
        seen.team.as_mut().unwrap().ask = Ask::No;
        seen.user = Some("ops".into());
        assert!(live(&seen));
    }

    let before = LOOKS.load(Ordering::SeqCst);
    cx.executor().advance_clock(Duration::from_secs(3600));
    cx.run_until_parked();
    assert_eq!(LOOKS.load(Ordering::SeqCst), before, "no polling");

    // Decided while a look runs: the look's answer is thrown away and it looks again.
    ws.update(cx, |ws, cx| {
        ws.teams_look(false, cx);
        let what = [(anna.team.clone(), id.clone(), Choice::Seen, None)];
        ws.teams_decide(&what, cx).unwrap();
    });
    cx.run_until_parked();
    assert_eq!(ask(&get(&ws, "db", cx)), Some(Ask::No));
    assert_eq!(LOOKS.load(Ordering::SeqCst), before + 2);
}

/// REG-297: a look works on another thread. What a person, another MyXterm or a label changed meanwhile isn't written over, also
/// when the other MyXterm writes between our reading and our lock.
#[test]
fn nothing_decided_meanwhile_is_lost() {
    in_profile(&format!("{CHILD}meanwhile_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by nothing_decided_meanwhile_is_lost"]
fn meanwhile_child(cx: &mut TestAppContext) {
    use super::super::teams_run::MEANWHILE;
    let saved = || {
        let disk = teams_disk::Disk::here().unwrap();
        disk.state().unwrap().expect("teams.json")
    };
    // Another MyXterm on this profile, which compares the code.
    let other = |yes: bool| {
        move || {
            let mut s = saved();
            s.teams[0].checked = yes;
            teams_disk::Disk::here().unwrap().save(&s).unwrap();
        }
    };
    let (ws, cx) = open(cx, 0);
    let mut anna = Anna::new();
    let id = anna.put(None, "db", "192.0.2.10");
    join(&ws, &anna, false, cx);
    look(&ws, cx);
    assert!(!saved().teams[0].checked);

    // An answer.
    MEANWHILE.set(Some(Box::new(other(true))));
    ws.update(cx, |ws, cx| {
        let what = [(anna.team.clone(), id.clone(), Choice::Seen, None)];
        ws.teams_decide(&what, cx).unwrap();
        assert!(ws.teams.state.teams[0].checked);
    });
    assert!(saved().teams[0].checked, "the answer has kept the other's");
    assert_eq!(ask(&get(&ws, "db", cx)), Some(Ask::No));

    // A look with something new to write: it is thrown away and made again.
    anna.put(None, "web", "192.0.2.11");
    let before = LOOKS.load(Ordering::SeqCst);
    MEANWHILE.set(Some(Box::new(other(false))));
    look(&ws, cx);
    assert!(!saved().teams[0].checked, "the look has kept the other's");
    assert_eq!(ask(&get(&ws, "web", cx)), Some(Ask::New));
    assert_eq!(LOOKS.load(Ordering::SeqCst), before + 2);

    // A job.
    MEANWHILE.set(Some(Box::new(other(true))));
    ws.update(cx, |ws, cx| {
        ws.teams_job(cx, |_| Ok(()), |_, done, _| done.expect("done"));
    });
    cx.run_until_parked();
    assert!(saved().teams[0].checked, "the job has kept the other's");

    // The person edits a session while a look runs that has another place for it.
    anna.put(Some(&id), "db", "192.0.2.66");
    let before = LOOKS.load(Ordering::SeqCst);
    let mut mine = get(&ws, "db", cx);
    mine.notes = Some("mine".into());
    ws.update(cx, |ws, cx| {
        ws.teams_look(false, cx);
        ws.store.as_mut().unwrap().update(mine).unwrap();
    });
    cx.run_until_parked();
    let e = get(&ws, "db", cx);
    assert_eq!(e.notes.as_deref(), Some("mine"));
    assert_eq!(e.host, "192.0.2.10");
    assert_eq!(ask(&e), Some(Ask::Changed));
    assert_eq!(LOOKS.load(Ordering::SeqCst), before + 2);

    // A label is made one like PROD while a look runs: what it judged by the old ones doesn't count.
    anna.put(None, "app", "192.0.2.12");
    let before = LOOKS.load(Ordering::SeqCst);
    ws.update(cx, |ws, cx| {
        ws.teams_look(false, cx);
        myxterm_sessions::env_labels::install(Default::default());
    });
    cx.run_until_parked();
    assert_eq!(ask(&get(&ws, "app", cx)), Some(Ask::New));
    assert_eq!(LOOKS.load(Ordering::SeqCst), before + 2);
}
