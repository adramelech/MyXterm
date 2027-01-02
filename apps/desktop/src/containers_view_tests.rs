//! The containers panel on a made-up host, and what a tab in a container is to the rest of the window.

use super::super::close_guard_ui_tests::live_tab_in;
use super::super::hosts_ui_tests::{in_profile, open};
use super::*;
use futures::future::BoxFuture;
use gpui::{AnyWindowHandle, Modifiers, TestAppContext, VisualTestContext};
use myxterm_files::{CommandOutput, OpenError, SftpIo};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

const CHILD: &str = "workspace::containers_view::tests::";
const WEB: &str = "1a00000000000000000000000000000000000000000000000000000000000001";
const OLD: &str = "2b00000000000000000000000000000000000000000000000000000000000002";

/// A host with podman: "nginx" runs, "migrate" doesn't.
#[derive(Default)]
struct Fake {
    /// Everything it was sent.
    asked: Mutex<Vec<String>>,
    /// The name "nginx" goes by when it is looked at again.
    renamed: Mutex<Option<&'static str>>,
    silent: AtomicBool,
    /// Its whole answer to the list, instead of its own.
    says: Mutex<Option<String>>,
}

fn row(id: &str, name: &str, status: &str) -> String {
    format!("{id}|{name}|registry.example.test/{name}:1|{status}|80/tcp\n")
}

fn answer(rows: &str) -> String {
    format!("MYXCONT1 engine podman\n{rows}MYXCONT1 rc 0\nMYXCONT1 end\n")
}

impl Fake {
    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }

    fn reply(&self, command: &str) -> String {
        let id = |s: &str| myxterm_containers::Id::new(s).unwrap();
        let web = row(WEB, "nginx", "Up 3 hours");
        let old = row(OLD, "migrate", "Exited (0) 2 days ago");
        if command == myxterm_containers::LIST {
            let says = self.says.lock().unwrap().clone();
            return says.unwrap_or_else(|| answer(&(web + &old)));
        }
        for (i, name, r) in [(WEB, "nginx", web), (OLD, "migrate", old)] {
            if command == myxterm_containers::look(Engine::Podman, &id(i)) {
                return match *self.renamed.lock().unwrap() {
                    Some(n) if name == "nginx" => answer(&row(i, n, "Up 3 hours")),
                    _ => answer(&r),
                };
            }
            for act in [Act::Start, Act::Stop, Act::Restart] {
                if command == myxterm_containers::act(act, Engine::Podman, &id(i)) {
                    return format!("{i}\nMYXCONT1 rc 0\n");
                }
            }
        }
        panic!("the host was sent something else: {command}");
    }
}

impl Channels for Fake {
    fn is_ready(&self) -> bool {
        true
    }
    fn ready(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn open_sftp(&self) -> BoxFuture<'_, Result<Box<dyn SftpIo>, OpenError>> {
        Box::pin(async { Err(OpenError::Failed("no".into())) })
    }
    fn exec(
        &self,
        _: Vec<String>,
        _: Vec<u8>,
        _: usize,
    ) -> BoxFuture<'_, Result<CommandOutput, String>> {
        Box::pin(async { Err("no".into()) })
    }
    fn closed(&self) -> BoxFuture<'static, String> {
        Box::pin(std::future::pending())
    }
    fn open_exec(&self, command: String) -> BoxFuture<'_, Result<Box<dyn SftpIo>, String>> {
        let said = self.reply(&command);
        self.asked.lock().unwrap().push(command);
        Box::pin(async move {
            use tokio::io::AsyncWriteExt as _;
            let (ours, mut theirs) = tokio::io::duplex(1 << 20);
            if self.silent.load(Ordering::Acquire) {
                std::mem::forget(theirs);
            } else {
                theirs.write_all(said.as_bytes()).await.expect("write");
            }
            Ok(Box::new(ours) as Box<dyn SftpIo>)
        })
    }
    fn server_software(&self) -> Option<String> {
        Some("SSH-2.0-OpenSSH_9.6".into())
    }
}

fn nginx(what: What) -> Place {
    Place {
        inside: Inside::Engine(Engine::Podman, myxterm_containers::Id::new(WEB).unwrap()),
        name: "nginx".into(),
        what,
    }
}

fn act_command(act: Act, id: &str) -> String {
    myxterm_containers::act(
        act,
        Engine::Podman,
        &myxterm_containers::Id::new(id).unwrap(),
    )
}

/// A tab of a new session "web-1" in front, the panel open over it.
fn start(ws: &Entity<Workspace>, env: Option<&str>, cx: &mut VisualTestContext) -> Arc<Fake> {
    let host = Arc::new(Fake::default());
    let link: Arc<dyn Channels> = host.clone();
    ws.update_in(cx, |ws, window, cx| {
        let key = live_tab_in(ws, "web-1", env, None, cx);
        ws.containers_fake = Some(link);
        ws.activate(ws.tab_index(key).expect("tab"), window, cx);
    });
    cx.run_until_parked();
    ws.update_in(cx, |ws, window, cx| ws.open_containers(window, cx));
    cx.run_until_parked();
    host
}

fn panel(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Entity<Panel>> {
    ws.read_with(cx, |ws, _| ws.containers.as_ref().map(|p| p.panel.clone()))
}

/// Past the first moment, in which a question takes no answer.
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

#[test]
fn the_list_is_asked_once_and_used_from_the_keyboard() {
    in_profile(&format!("{CHILD}list_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_list_is_asked_once_and_used_from_the_keyboard"]
fn list_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let host = start(&ws, None, cx);
    let p = panel(&ws, cx).expect("open");
    assert_eq!(host.asked(), [myxterm_containers::LIST]);
    cx.executor().advance_clock(Duration::from_secs(600));
    cx.run_until_parked();
    assert_eq!(host.asked(), [""; 0], "no polling");
    p.read_with(cx, |p, _| {
        assert_eq!(p.host, "ops@web-1.example.test");
        assert_eq!(p.highlighted().unwrap().name, "nginx");
        assert_eq!(p.notes(), []);
    });
    let mark = |cx: &mut VisualTestContext| p.read_with(cx, |p, _| p.mark);

    // Tab goes round the buttons this container has and Refresh, and back to the search.
    let mut seen = Vec::new();
    for _ in 0..7 {
        cx.simulate_keystrokes("tab");
        seen.push(mark(cx));
    }
    assert_eq!(
        seen,
        [
            Some(Press::Shell),
            Some(Press::Logs),
            Some(Press::Restart),
            Some(Press::Stop),
            Some(Press::Stock),
            Some(Press::Refresh),
            None
        ]
    );
    cx.simulate_keystrokes("shift-tab enter");
    cx.run_until_parked();
    assert_eq!(host.asked(), [myxterm_containers::LIST], "Refresh");

    // The search narrows the list; the one that doesn't run gets no shell, and Enter starts nothing.
    cx.simulate_input("migr");
    p.read_with(cx, |p, _| {
        assert_eq!(p.highlighted().unwrap().name, "migrate");
        assert_eq!(p.offered(), [Press::Logs, Press::Start]);
    });
    cx.simulate_keystrokes("enter");
    assert_eq!(mark(cx), Some(Press::Logs), "only marked");
    assert!(panel(&ws, cx).is_some());
    assert_eq!(host.asked(), [""; 0]);
    cx.simulate_input("x");
    p.read_with(cx, |p, _| {
        assert!(p.highlighted().is_none() && p.offered().is_empty());
        assert_eq!(p.notes().len(), 1, "says that nothing matches");
    });

    // Esc closes and gives the keyboard back to the terminal.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(panel(&ws, cx).is_none());
    ws.update_in(cx, |ws, window, cx| {
        let Some(Tab::Terminal(t)) = ws.tabs.last() else {
            panic!("tab")
        };
        assert!(t.panes[0].view.focus_handle(cx).is_focused(window));
        // What a shell opens: the same host and session, the container by type.
        let view = t.panes[0].view.clone();
        let (target, session, _) = ws
            .container_target(&view, nginx(What::Shell), cx)
            .expect("target");
        assert_eq!(target.place(), "ops@web-1.example.test \u{203a} nginx");
        assert_eq!(target.label(), "ops@web-1.example.test");
        assert_eq!(session, t.panes[0].session);
        assert!(target.options.remote_command.is_none());
    });
}

#[test]
fn a_host_without_an_answer_says_why() {
    in_profile(&format!("{CHILD}states_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_host_without_an_answer_says_why"]
fn states_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let host = start(&ws, None, cx);
    let p = panel(&ws, cx).expect("open");
    let says = |text: &str, cx: &mut VisualTestContext| {
        *host.says.lock().unwrap() = Some(text.into());
        p.update(cx, |p, cx| p.refresh(cx));
        cx.run_until_parked();
        p.read_with(cx, |p, _| {
            assert!(p.offered().is_empty(), "nothing to act on");
            p.notes()
                .into_iter()
                .map(|(_, t)| t)
                .collect::<Vec<_>>()
                .join(" / ")
        })
    };
    let said = says("MYXCONT1 end\n", cx);
    assert!(said.contains("neither docker nor podman"), "{said}");
    let said = says("% Invalid input\n", cx);
    assert!(said.contains("doesn't run commands"), "{said}");
    let said = says(&answer(""), cx);
    assert!(
        said.contains("no containers") && said.contains("account that signed in"),
        "{said}"
    );
    let said = says(
        "MYXCONT1 engine docker\npermission denied while trying to connect to the docker API at unix:///var/run/docker.sock\nMYXCONT1 rc 1\n\
         MYXCONT1 engine podman\nMYXCONT1 elsewhere ssh://x@other.example.test\nMYXCONT1 end\n",
        cx,
    );
    assert!(
        said.contains("docker: this account may not use it")
            && said
                .contains("podman is set to manage another machine (ssh://x@other.example.test)"),
        "{said}"
    );
    // More, and longer, than there is room for: bounded, said, and everything stays in the panel.
    let many: String = (0..600)
        .map(|i| {
            row(
                &format!("{i:064x}"),
                &format!("{}-{i}", "worker".repeat(30)),
                "Up 3 hours",
            )
        })
        .collect();
    *host.says.lock().unwrap() = Some(answer(&many));
    p.update(cx, |p, cx| p.refresh(cx));
    cx.run_until_parked();
    p.read_with(cx, |p, _| {
        assert_eq!(p.shown.len(), myxterm_containers::MAX_CONTAINERS);
        assert!(p.notes().iter().any(|(_, t)| t.contains("more containers")));
    });
    let whole = cx.debug_bounds("containers").expect("panel");
    for part in [
        "container-row-0",
        "container-ports-0",
        "containers-shell",
        "containers-stop",
        "containers-refresh",
    ] {
        let b = cx.debug_bounds(part).expect(part);
        assert!(
            whole.contains(&b.origin) && b.right() <= whole.right() && b.bottom() <= whole.bottom(),
            "{part}: {b:?} in {whole:?}"
        );
        assert!(b.size.width > px(40.0), "{part}: {b:?}");
    }
    // Silent: the wait ends.
    host.silent.store(true, Ordering::Release);
    p.update(cx, |p, cx| p.refresh(cx));
    cx.executor().advance_clock(ANSWER + Duration::from_secs(1));
    cx.run_until_parked();
    p.read_with(cx, |p, _| {
        assert_eq!(p.notes(), [(true, "The host didn't answer.".to_string())])
    });
}

#[test]
fn stop_asks_first_and_checks_again() {
    in_profile(&format!("{CHILD}stop_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by stop_asks_first_and_checks_again"]
fn stop_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let host = start(&ws, None, cx);
    let p = panel(&ws, cx).expect("open");
    host.asked();
    let look = myxterm_containers::look(Engine::Podman, &myxterm_containers::Id::new(WEB).unwrap());
    let at = |cx: &mut VisualTestContext| p.read_with(cx, |p, _| p.question.as_ref().map(|q| q.at));

    // Cancel has the keyboard: Enter changes nothing.
    click("containers-stop", cx);
    assert_eq!(host.asked(), std::slice::from_ref(&look), "looked at again");
    assert_eq!(at(cx), Some(At::Cancel));
    cx.simulate_keystrokes("enter");
    assert_eq!(at(cx), None);
    assert!(panel(&ws, cx).is_some());

    // Not in its first moment; then yes, and the list is read again.
    click("containers-stop", cx);
    host.asked();
    click("containers-do", cx);
    assert_eq!(at(cx), Some(At::Cancel), "too soon");
    wait(cx);
    cx.simulate_keystrokes("tab enter");
    cx.run_until_parked();
    assert_eq!(
        host.asked(),
        [
            act_command(Act::Stop, WEB),
            myxterm_containers::LIST.to_string()
        ]
    );
    p.read_with(cx, |p, _| {
        let said = p.said.clone().expect("said");
        assert!(
            !said.0 && said.1 == "\u{201c}nginx\u{201d} on ops@web-1.example.test was stopped.",
            "{said:?}"
        );
        assert!(p.busy.is_none());
    });

    // Another container took the name's place: nothing can be done from this question.
    *host.renamed.lock().unwrap() = Some("nginx-old");
    click("containers-stop", cx);
    wait(cx);
    host.asked();
    click("containers-do", cx);
    assert_eq!(at(cx), Some(At::Cancel));
    assert_eq!(host.asked(), [""; 0]);
    cx.simulate_keystrokes("escape");
    *host.renamed.lock().unwrap() = None;

    // Closed while it runs: the result is said in the window.
    click("containers-restart", cx);
    wait(cx);
    host.silent.store(true, Ordering::Release);
    click("containers-do", cx);
    assert_eq!(host.asked().last(), Some(&act_command(Act::Restart, WEB)));
    assert!(p.read_with(cx, |p, _| p.busy.is_some() && p.offered().is_empty()));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(panel(&ws, cx).is_none());
    cx.executor().advance_clock(ACT + Duration::from_secs(1));
    cx.run_until_parked();
    let banner = ws.read_with(cx, |ws, _| ws.banner.clone()).expect("banner");
    assert!(
        banner.contains("nginx") && banner.contains("ops@web-1.example.test"),
        "{banner}"
    );
}

#[test]
fn a_prod_host_wants_the_name_typed() {
    in_profile(&format!("{CHILD}prod_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_prod_host_wants_the_name_typed"]
fn prod_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let host = start(&ws, Some("prod"), cx);
    let p = panel(&ws, cx).expect("open");
    let at = |cx: &mut VisualTestContext| p.read_with(cx, |p, _| p.question.as_ref().map(|q| q.at));
    click("containers-stop", cx);
    wait(cx);
    host.asked();
    assert_eq!(at(cx), Some(At::Name));
    // Without the whole name nothing happens, by mouse or keyboard; Enter in the field never answers.
    cx.simulate_input("ngin");
    click("containers-do", cx);
    cx.simulate_keystrokes("enter");
    assert!(at(cx).is_some());
    cx.simulate_input("x");
    p.read_with(cx, |p, cx| assert!(p.may_do(cx)));
    cx.simulate_keystrokes("enter");
    assert_eq!(at(cx), Some(At::Name));
    assert_eq!(host.asked(), [""; 0]);
    cx.simulate_keystrokes("tab tab enter");
    cx.run_until_parked();
    assert_eq!(host.asked()[0], act_command(Act::Stop, WEB));

    // Start on PROD: the plain question, no name.
    cx.simulate_input("migr");
    click("containers-start", cx);
    assert_eq!(at(cx), Some(At::Cancel));
    cx.simulate_keystrokes("escape escape");
    cx.run_until_parked();

    // A host that becomes PROD while the question stands needs the name from then on.
    let host = start(&ws, None, cx);
    let p = panel(&ws, cx).expect("open");
    click("containers-restart", cx);
    wait(cx);
    host.asked();
    p.read_with(cx, |p, cx| assert!(p.may_do(cx)));
    let view = p.read_with(cx, |p, _| p.view.clone());
    view.update(cx, |v, cx| v.rebind_safety(true, Some("prod".into()), cx));
    click("containers-do", cx);
    assert_eq!(host.asked(), [""; 0]);
    p.read_with(cx, |p, cx| assert!(p.question.is_some() && !p.may_do(cx)));
}

#[test]
fn a_detached_window_has_the_panel_and_gets_its_keyboard_back() {
    in_profile(&format!("{CHILD}detached_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_detached_window_has_the_panel_and_gets_its_keyboard_back"]
fn detached_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    start(&ws, None, cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    let i = ws.read_with(cx, |ws, _| ws.tabs.len() - 1);
    ws.update_in(cx, |ws, window, cx| {
        ws.move_tab_to_new_window(i, window, cx)
    });
    cx.run_until_parked();
    let (win, handle): (_, AnyWindowHandle) = ws.read_with(cx, |ws, _| {
        let s = ws.strips.last().expect("strip");
        (s.win, s.handle.expect("window"))
    });
    let mut there = VisualTestContext::from_window(handle, cx);
    let cx = &mut there;
    cx.update(|window, app| ws.update(app, |ws, cx| ws.open_containers(window, cx)));
    cx.run_until_parked();
    assert_eq!(
        ws.read_with(cx, |ws, _| ws.containers.as_ref().map(|p| p.win)),
        Some(win)
    );
    assert!(cx.debug_bounds("containers").is_some(), "drawn there");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(panel(&ws, cx).is_none());
    let view = ws.read_with(cx, |ws, _| match ws.tabs.last() {
        Some(Tab::Terminal(t)) => t.panes[0].view.clone(),
        _ => panic!("tab"),
    });
    assert!(cx.update(|window, app| view.focus_handle(app).is_focused(window)));
}

#[test]
fn a_container_tab_is_never_taken_for_its_host() {
    in_profile(&format!("{CHILD}tab_child"));
}

/// CONTAINERS_R1 M3, M4, S3, S4: titles, logs, multi-input, reconnect, workspaces, and the session's own tab.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_container_tab_is_never_taken_for_its_host"]
fn tab_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    ws.update_in(cx, |ws, window, cx| {
        let key = live_tab_in(ws, "web-1", None, Some(nginx(What::Shell)), cx);
        let i = ws.tab_index(key).expect("tab");
        ws.activate(i, window, cx);
        assert_eq!(ws.tab_title(&ws.tabs[i], cx), "web-1 \u{203a} nginx");
        assert_eq!(ws.tabs[i].icon(cx), "dev-container");
        let host = "ops@web-1.example.test";
        let whole = format!("{host} \u{203a} nginx");
        assert_eq!(ws.tab_host_only(&ws.tabs[i], cx), whole);
        let Tab::Terminal(t) = &ws.tabs[i] else {
            panic!("tab")
        };
        let (pane, id) = (&t.panes[0], t.panes[0].session.clone().expect("saved"));
        let view = pane.view.clone();
        let address = |p: crate::close_sheet::LivePane| p.remote.expect("remote").address;
        assert_eq!(address(ws.closing_pane(pane, cx)), whole);
        let e = ws.entry_by_id(&id).cloned();
        let identity = view.read(cx).identity().clone();
        assert_eq!(
            crate::session_log::names_for(&identity, e.as_ref(), "").host,
            "web-1.example.test+nginx"
        );
        let (source, label, _) = ws.history_source(&view, cx);
        assert!(*source != *id && *label == *"web-1 \u{203a} nginx");
        // It says where it is, instead of its command.
        let words = view.read_with(cx, |v, cx| v.identity_words(cx));
        assert!(
            words.contains("PODMAN") && words.contains(&whole),
            "{words}"
        );

        // It isn't the session's open terminal, and it isn't saved.
        assert_eq!(ws.tab_to_show(&id, cx), None);
        assert!(matches!(
            ws.already_open(&id, cx),
            crate::cold::AlreadyOpen::No
        ));
        assert!(ws.movable_pane(&id, cx).is_none());
        assert!(ws.saved_tab_of(&ws.tabs[i], true, cx).is_none());
        assert_eq!(ws.containers_left_out(cx), 1);
        let closed = ws.closed_tabs();
        ws.remember_closed_tab(i, cx);
        assert_eq!(ws.closed_tabs(), closed);

        // Never by itself again.
        assert!(ws.auto_facts(&view, cx).0.remote_command);

        // Beside its host in multi-input it receives only when it is included.
        let host_key = live_tab_in(ws, "web-1", None, None, cx);
        let j = ws.tab_index(host_key).expect("tab");
        let Tab::Terminal(mut h) = ws.remove_tab(j) else {
            panic!("tab")
        };
        let Some(Tab::Terminal(t)) = ws.tabs.get_mut(i) else {
            panic!("tab")
        };
        t.panes.push(h.panes.remove(0));
        ws.start_multi_input(i, cx);
        let Some(Tab::Terminal(t)) = ws.tabs.get(i) else {
            panic!("tab")
        };
        assert_ne!(t.panes[0].member.why(), None, "the container is out");
        assert_eq!(
            t.panes[0].member.why() == Some(Why::Container),
            t.panes[1].member.is_in(),
            "out for that reason when the host is in"
        );
    });
}

/// The click that closes the panel chooses the pane: that one has the keyboard.
#[test]
fn a_click_into_another_pane_closes_the_panel_and_types_there() {
    in_profile(&format!("{CHILD}other_pane_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_click_into_another_pane_closes_the_panel_and_types_there"]
fn other_pane_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    cx.simulate_resize(gpui::size(px(1800.0), px(900.0)));
    start(&ws, Some("prod"), cx);
    let other = ws.update_in(cx, |ws, window, cx| {
        let pane = super::super::admin_ui_tests::local_pane(ws, false, window, cx);
        let other = pane.view.clone();
        let i = ws.tabs.len() - 1;
        let Some(Tab::Terminal(t)) = ws.tabs.get_mut(i) else {
            panic!("a terminal tab")
        };
        t.panes.push(pane);
        t.layout = Layout::Columns;
        t.fit_splits();
        cx.notify();
        other
    });
    cx.run_until_parked();
    let b = other.read_with(cx, |v, _| v.test_bounds());
    let b = b.expect("laid out");
    let at = gpui::point(b.right() - px(80.0), b.center().y);
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
    assert!(panel(&ws, cx).is_none(), "closed by the click");
    assert!(cx.update(|window, app| other.focus_handle(app).is_focused(window)));
}

/// CONTAINERS_R1 M3, S3: reconnecting goes to the same container, and a plan that lost it is refused.
#[test]
fn a_reconnect_stays_in_the_container() {
    let host = crate::connect::parse("ops@web-1.example.test").expect("target");
    let mut inside = host.clone();
    inside.container = Some(Box::new(nginx(What::Shell)));
    assert!(!crate::reconnect::same_destination(
        &Identity::Ssh(host.clone()),
        &Identity::Ssh(inside.clone())
    ));
    // Made anew from the saved session, which has a command of its own.
    let mut again = host.clone();
    again.options.remote_command = Some("sudo -i".into());
    again.stay_in(&inside);
    assert!(crate::reconnect::same_destination(
        &Identity::Ssh(again.clone()),
        &Identity::Ssh(inside.clone())
    ));
    again.options.engine = Some(myxterm_sessions::Engine::Builtin);
    let command = again.builtin(Some("me")).expect("target").command;
    assert_eq!(command, Some(nginx(What::Shell).command()));
    // A tmux tab stays in its tmux session (SSH-108).
    let mut tmux = host.clone();
    tmux.options.remote_command = myxterm_tmux::attach(&myxterm_tmux::Target::Name("main".into()));
    let mut again = host.clone();
    again.stay_in(&tmux);
    assert_eq!(again.options.remote_command, tmux.options.remote_command);
    // One of Screen too (TERM-149), also a new one: it is found again by its name.
    use myxterm_tmux::screen;
    for t in [
        screen::Target::Running {
            pid: 12,
            name: Some("web".into()),
        },
        screen::Target::Named("main".into()),
    ] {
        let mut tab = host.clone();
        tab.options.remote_command = screen::open(&t);
        let mut again = host.clone();
        again.stay_in(&tab);
        assert!(again.options.remote_command.is_some());
        assert_eq!(again.options.remote_command, tab.options.remote_command);
    }
    // The session's own command isn't carried over from what the tab ran before the session was edited.
    let mut plain = host.clone();
    plain.options.remote_command = Some("sudo -i".into());
    let mut again = host;
    again.stay_in(&plain);
    assert_eq!(again.options.remote_command, None);
}

/// CONTAINERS_R1 S7: an agent's grant names a host; nothing of the agents' code looks at which tabs are in a container,
/// so it can't reach one through them.
#[cfg(feature = "agents")]
#[test]
fn agents_do_not_know_container_tabs() {
    for src in [
        include_str!("agents_grant.rs"),
        include_str!("agents_page.rs"),
    ] {
        assert!(!src.contains(".container") && !src.contains("myxterm_containers"));
    }
}
