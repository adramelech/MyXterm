//! Panels that close, and windows without one: who has the keyboard then, and how much room there is.

use super::hosts_ui_tests::{in_profile, open};
use super::tab_window::ui_tests::{Capture, Script, in_main_window};
use super::*;
use gpui::{Bounds, Modifiers, Pixels, TestAppContext, VisualTestContext};
use myxterm_terminal::{Size, Stream, StreamControl, StreamSpec};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};

const CHILD: &str = "workspace::panel_tests::";

/// Every window change the remote end is told.
#[derive(Clone, Default)]
pub(super) struct Sizes(pub(super) Arc<Mutex<Vec<(u16, u16)>>>);

impl StreamControl for Sizes {
    fn resize(&self, s: Size) {
        self.0.lock().expect("sizes").push((s.cols, s.rows));
    }
}

/// A terminal whose remote end is the test.
pub(super) struct Term {
    pub(super) view: Entity<TerminalView>,
    pub(super) tx: Sender<Vec<u8>>,
    pub(super) written: Arc<Mutex<Vec<u8>>>,
    pub(super) sizes: Sizes,
}

impl Term {
    /// What the host got since the last time.
    pub(super) fn sent(&self) -> String {
        let bytes = std::mem::take(&mut *self.written.lock().expect("sent"));
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// What reaches the terminal when "k" is typed.
    pub(super) fn types(&self, cx: &mut VisualTestContext) -> String {
        self.written.lock().expect("typed").clear();
        cx.simulate_input("k");
        settle(cx);
        String::from_utf8_lossy(&self.written.lock().expect("typed")).into_owned()
    }
}

/// A terminal tab for `ops@host`, in front, with the keyboard.
pub(super) fn ssh_tab(ws: &Entity<Workspace>, host: &str, cx: &mut VisualTestContext) -> Term {
    tab_as(ws, Identity::Ssh(target(host)), cx)
}

pub(super) fn tab_as(
    ws: &Entity<Workspace>,
    identity: Identity,
    cx: &mut VisualTestContext,
) -> Term {
    let (tx, rx) = channel::<Vec<u8>>();
    let (written, sizes) = (Arc::new(Mutex::new(Vec::new())), Sizes::default());
    let (w, sz) = (written.clone(), sizes.clone());
    let spec = StreamSpec {
        connecting: None,
        connect: Box::new(move || {
            Ok(Stream {
                reader: Box::new(Script(rx, Vec::new())),
                writer: Box::new(Capture(w)),
                control: Arc::new(sz),
                banner: None,
            })
        }),
    };
    let view = in_main_window(ws, cx, |ws, window, cx| {
        let view = TerminalView::open_stream(spec, identity, cx).expect("view");
        let pane = ws.wire_pane(view.clone(), None, window, cx);
        let i = ws.push_tab(MAIN_STRIP, Tab::Terminal(TermTab::single(pane, cx)));
        ws.activate(i, window, cx);
        view
    });
    cx.run_until_parked();
    Term {
        view,
        tx,
        written,
        sizes,
    }
}

fn target(host: &str) -> SshTarget {
    SshTarget {
        host: host.into(),
        user: Some("ops".into()),
        ..Default::default()
    }
}

/// Gives the pane of `t` a Files panel that is connected.
pub(super) fn files_of(ws: &Entity<Workspace>, t: &Term, cx: &mut VisualTestContext) {
    use crate::file_conn::{Conn, FileConn};
    let dir = myxterm_sessions::data_dir().expect("the throw-away profile");
    in_main_window(ws, cx, |ws, _, cx| {
        let conn = cx.new(|_| FileConn::for_test("ops@lab-a", None, Conn::Ready, dir));
        let panel = cx.new(|cx| FilesPanel::new(conn.clone(), &target("lab-a"), cx));
        let i = tab_of(ws, t);
        if let Some(Tab::Terminal(tab)) = ws.tabs.get_mut(i) {
            (tab.panes[0].conn, tab.panes[0].files) = (Some(conn), Some(panel.clone()));
        }
        ws.wire_files(&t.view, &panel, cx);
        cx.notify();
    });
    cx.run_until_parked();
}

pub(super) fn tab_of(ws: &Workspace, t: &Term) -> usize {
    (0..ws.tabs.len())
        .find(|i| matches!(&ws.tabs[*i], Tab::Terminal(tab) if tab.panes[0].view == t.view))
        .expect("open")
}

/// Nothing opens the Files panel by itself.
fn start(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 3);
    cx.simulate_resize(gpui::size(px(1400.0), px(800.0)));
    cx.update(|window, _| window.activate_window());
    ws.update(cx, |ws, cx| {
        (ws.sidebar_open, ws.files_auto, ws.files_open) = (true, false, false);
        cx.notify();
    });
    cx.run_until_parked();
    (ws, cx)
}

/// Gives the sessions' threads (real ones) time.
pub(super) fn settle(cx: &mut VisualTestContext) {
    for _ in 0..15 {
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    cx.run_until_parked();
}

fn bounds(id: &str, cx: &mut VisualTestContext) -> Option<Bounds<Pixels>> {
    cx.run_until_parked();
    cx.debug_bounds(id.to_string().leak())
}

/// A click into the Files panel of the main window: its list has the keyboard.
fn click_files(cx: &mut VisualTestContext) {
    cx.simulate_click(gpui::point(px(1300.0), px(500.0)), Modifiers::none());
    cx.run_until_parked();
}

/// The window that was opened last.
pub(super) fn window_of_last(
    ws: &Entity<Workspace>,
    cx: &mut VisualTestContext,
) -> VisualTestContext {
    let handle = ws.read_with(cx, |ws, _| ws.strips.last().and_then(|s| s.handle));
    VisualTestContext::from_window(handle.expect("a window"), cx)
}

#[test]
fn the_keyboard_leaves_a_panel_that_closes() {
    in_profile(&format!("{CHILD}keyboard_child"));
}

/// The sidebar, the panel under its list and the Files panel close with the keyboard in them: the terminal in front has
/// it. A field that is still there keeps it.
#[gpui::test]
#[ignore = "a child: run by the test above in a throw-away profile"]
fn keyboard_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "lab-a", cx);
    files_of(&ws, &t, cx);
    let into = |what: &str, cx: &mut VisualTestContext| {
        in_main_window(&ws, cx, |ws, window, cx| {
            (ws.sidebar_open, ws.files_open, ws.history.on) = (true, true, true);
            ws.history.side = sidebar_history::Side::Commands;
            match what {
                "under the list" => ws.focus_history_filter(window, cx),
                _ => window.focus(&ws.tree.focus, cx),
            }
            cx.notify();
        });
        cx.run_until_parked();
        if what == "files" {
            click_files(cx);
        }
        assert_eq!(t.types(cx), "", "{what} has the keyboard");
    };
    into("list", cx);
    cx.dispatch_action(ToggleSidebar);
    assert_eq!(t.types(cx), "k", "the sidebar");
    into("under the list", cx);
    cx.dispatch_action(ToggleHistoryPanel);
    assert_eq!(t.types(cx), "k", "the panel under the list");
    into("files", cx);
    cx.dispatch_action(ToggleFiles);
    assert_eq!(t.types(cx), "k", "the Files panel");
    into("list", cx);
    cx.dispatch_action(ToggleFiles);
    assert_eq!(t.types(cx), "", "the list is still there");
    // A panel that had opened by itself closes with the setting.
    ws.update(cx, |ws, _| {
        ws.files_auto = true;
        let i = tab_of(ws, &t);
        if let Some(Tab::Terminal(tab)) = ws.tabs.get_mut(i) {
            (tab.panes[0].dock, tab.panes[0].auto_dock) = (None, true);
        }
    });
    into("files", cx);
    ws.update(cx, |ws, _| ws.files_open = false);
    cx.dispatch_action(ToggleFilesAuto);
    assert!(!ws.read_with(cx, |ws, cx| ws.dock_visible(MAIN_STRIP, cx)));
    assert_eq!(t.types(cx), "k", "Open Files automatically");

    // Closed in a window of its own, it goes in the main window, too.
    let b = ssh_tab(&ws, "lab-b", cx);
    in_main_window(&ws, cx, |ws, window, cx| {
        ws.files_open = true;
        ws.move_tab_to_new_window(tab_of(ws, &b), window, cx);
        ws.activate(tab_of(ws, &t), window, cx);
    });
    cx.run_until_parked();
    click_files(cx);
    assert_eq!(t.types(cx), "");
    let mut there = window_of_last(&ws, cx);
    there.update(|window, _| window.activate_window());
    there.dispatch_action(ToggleFiles);
    there.run_until_parked();
    cx.update(|window, _| window.activate_window());
    assert_eq!(t.types(cx), "k", "closed from another window");
}

#[test]
fn a_window_of_its_own_doesnt_count_the_sidebar() {
    in_profile(&format!("{CHILD}width_child"));
}

/// It has none: its status bar has the whole width for its hints, and its tabs aren't folded away for a sidebar that is in
/// the main window.
#[gpui::test]
#[ignore = "a child: run by the test above in a throw-away profile"]
fn width_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let tabs = ["lab-a", "lab-b", "lab-c"].map(|host| ssh_tab(&ws, host, cx));
    in_main_window(&ws, cx, |ws, window, cx| {
        ws.move_tab_to_new_window(tab_of(ws, &tabs[0]), window, cx)
    });
    cx.run_until_parked();
    for t in &tabs[1..] {
        in_main_window(&ws, cx, |ws, _, cx| {
            let (i, last) = (tab_of(ws, t), ws.strips.len() - 1);
            let tab = ws.remove_tab(i);
            ws.push_tab(last, tab);
            cx.notify();
        });
    }
    let mut there = window_of_last(&ws, cx);
    let cx = &mut there;
    cx.simulate_resize(gpui::size(px(620.0), px(500.0)));
    cx.run_until_parked();
    let (all, width) = cx.update(|window, app| {
        let ws = ws.read(app);
        (ws.sidebar_open, ws.main_width(window, app))
    });
    assert_eq!((all, width), (true, 620.0));
    for t in &tabs {
        let i = ws.read_with(cx, |ws, _| tab_of(ws, t));
        assert!(bounds(&format!("tab-pill-{i}"), cx).is_some(), "tab {i}");
    }
}

/// Puts `b` beside `a` in one tab, `a` with the keyboard.
fn beside(ws: &Entity<Workspace>, a: &Term, b: &Term, cx: &mut VisualTestContext) {
    in_main_window(ws, cx, |ws, window, cx| {
        let j = tab_of(ws, b);
        let Tab::Terminal(mut moved) = ws.remove_tab(j) else {
            panic!("a terminal")
        };
        let i = tab_of(ws, a);
        let Some(Tab::Terminal(t)) = ws.tabs.get_mut(i) else {
            panic!("a terminal")
        };
        t.panes.push(moved.panes.remove(0));
        t.layout = Layout::Columns;
        t.fit_splits();
        ws.activate(i, window, cx);
    });
    cx.run_until_parked();
}

/// The grid of a pane.
fn grid_of(t: &Term, cx: &mut VisualTestContext) -> Bounds<Pixels> {
    cx.run_until_parked();
    (t.view.read_with(cx, |v, _| v.test_bounds())).expect("laid out")
}

/// What reaches `a` and `b` when "k" is typed, and which pane of the tab is marked.
fn typed(
    ws: &Entity<Workspace>,
    a: &Term,
    b: &Term,
    cx: &mut VisualTestContext,
) -> (String, String, usize) {
    b.written.lock().expect("typed").clear();
    let to_a = a.types(cx);
    let to_b = String::from_utf8_lossy(&b.written.lock().expect("typed")).into_owned();
    let marked = ws.read_with(cx, |ws, _| match &ws.tabs[tab_of(ws, a)] {
        Tab::Terminal(t) => t.focused,
        _ => panic!("a terminal"),
    });
    (to_a, to_b, marked)
}

const KEY: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIIM8/1OxuVJfoJwfOegTJmVYKog1p11Ojnp0PmCJDhdF";

/// What a sign-in to `ops@lab-b` asks.
fn question(kind: myxterm_ssh::PromptKind) -> myxterm_sshterm::Ask {
    myxterm_sshterm::Ask::Ssh(Box::new(myxterm_ssh::Prompt {
        hop: myxterm_ssh::HopLabel {
            index: 0,
            count: 1,
            host: "lab-b.example.test".into(),
            port: 22,
            user: "ops".into(),
        },
        kind,
        attempt: 1,
        host_key: myxterm_ssh::HostKey::from_openssh(KEY).expect("test key"),
        host_key_status: None,
        host_key_first_use: false,
        after_partial_success: false,
    }))
}

/// A pane beside `a` that signs in: its cards come from the test. `a` keeps the keyboard.
fn card_pane(
    ws: &Entity<Workspace>,
    a: &Term,
    cx: &mut VisualTestContext,
) -> (
    Entity<TerminalView>,
    tokio::sync::mpsc::Sender<myxterm_sshterm::Request>,
) {
    let (tx, rx) = tokio::sync::mpsc::channel(8);
    let spec = StreamSpec {
        connecting: None,
        connect: Box::new(|| {
            loop {
                std::thread::park();
            }
        }),
    };
    let view = in_main_window(ws, cx, |ws, window, cx| {
        let who = Identity::Ssh(target("lab-b"));
        let view = TerminalView::open_engine(spec, who, rx, false, cx).expect("view");
        let pane = ws.wire_pane(view.clone(), None, window, cx);
        let i = tab_of(ws, a);
        let Some(Tab::Terminal(t)) = ws.tabs.get_mut(i) else {
            panic!("a terminal")
        };
        t.panes.push(pane);
        t.layout = Layout::Columns;
        t.fit_splits();
        ws.activate(i, window, cx);
        view
    });
    (view, tx)
}

#[test]
fn a_click_beside_the_field_of_a_sign_in_card_types_into_the_card() {
    in_profile(&format!("{CHILD}card_child"));
}

/// The card of the pane beside it: the password must not reach the session that had the keyboard.
#[gpui::test]
#[ignore = "a child: run by the test above in a throw-away profile"]
fn card_child(cx: &mut TestAppContext) {
    use myxterm_ssh::{Answer, PromptKind};
    use myxterm_sshterm::{Card, RememberOffer, Reply, Request};
    cx.update(crate::text_input::bind_keys);
    let (ws, cx) = start(cx);
    let a = ssh_tab(&ws, "lab-a", cx);
    let (view, tx) = card_pane(&ws, &a, cx);
    let ask = || question(PromptKind::Password);
    let (card, mut reply) = Card::for_test(ask(), None, RememberOffer::None);
    assert!(tx.try_send(Request::Card(card)).is_ok());
    settle(cx);
    assert_eq!(a.types(cx), "k", "the card doesn't take the keyboard");
    // Its pane has the Files column, the other one hasn't.
    in_main_window(&ws, cx, |ws, _, cx| {
        ws.files_auto = true;
        let i = tab_of(ws, &a);
        if let Some(Tab::Terminal(t)) = ws.tabs.get_mut(i) {
            (t.panes[0].dock, t.panes[1].dock) = (Some(false), Some(true));
        }
        cx.notify();
    });
    let dock = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        ws.read_with(cx, |ws, cx| ws.dock_visible(MAIN_STRIP, cx))
    };
    let later = |cx: &mut VisualTestContext| {
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(2));
        cx.run_until_parked();
    };
    later(cx);
    // On the text of its header, and the mouse slips a little: that marks a letter, and is a click all the same.
    let head = bounds("auth-card-header", cx).expect("the card");
    let head = gpui::point(head.left() + px(40.0), head.center().y);
    cx.simulate_mouse_down(head, MouseButton::Left, Modifiers::none());
    assert!(!dock(cx), "nothing moves under the button");
    // Typed before the button is let go.
    assert_eq!(a.types(cx), "");
    let slip = head + gpui::point(px(3.0), px(0.0));
    cx.simulate_mouse_move(slip, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(slip, MouseButton::Left, Modifiers::none());
    assert!(dock(cx), "now it is the marked one");
    assert_eq!(a.types(cx), "");
    later(cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let answer = reply.try_recv();
    let typed = |r: &Reply| matches!(r, Reply::Answer(Answer::Secret(s)) if s.expose() == "kk");
    assert!(answer.as_ref().is_ok_and(typed), "typed into its field");
    let marked = ws.read_with(cx, |ws, _| match &ws.tabs[tab_of(ws, &a)] {
        Tab::Terminal(t) => t.pane().view == view,
        _ => false,
    });
    assert!(marked, "its pane is the marked one");
    let back = |cx: &mut VisualTestContext| {
        settle(cx);
        in_main_window(&ws, cx, |ws, window, cx| ws.focus_pane(1, window, cx));
        cx.run_until_parked();
        assert_eq!(a.types(cx), "k");
    };
    // The right button in its field opens a menu, with the keyboard there: its pane is the marked one, too.
    let (card, mut reply) = Card::for_test(ask(), None, RememberOffer::None);
    assert!(tx.try_send(Request::Card(card)).is_ok());
    back(cx);
    assert!(!dock(cx));
    let foot = bounds("auth-card-footer", cx).expect("the card");
    let field = gpui::point(foot.center().x, foot.top() - px(24.0));
    cx.simulate_mouse_down(field, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(field, MouseButton::Right, Modifiers::none());
    assert!(bounds("secure-input-paste", cx).is_some(), "on the field");
    assert!(dock(cx), "marked");
    cx.simulate_keystrokes("escape");
    // The same click closes a menu or list of the other pane, which gives the keyboard back to that one: the card takes
    // it all the same, also with the right button.
    let was = cx.update(|window, _| window.viewport_size());
    // So wide that no list covers the card.
    cx.simulate_resize(gpui::size(px(2600.0), px(900.0)));
    let mut wrong = Vec::new();
    for open in ["nothing"]
        .into_iter()
        .chain(MENUS)
        .chain(LISTS)
        .chain(["move"])
    {
        for button in [MouseButton::Left, MouseButton::Right] {
            for (place, x) in [("header", 40.0), ("edge", -4.0)] {
                back(cx);
                match open {
                    "nothing" => {}
                    what if MENUS.contains(&what) => open_menu(&ws, what, &a, cx),
                    what => open_list(&ws, what, &a, cx),
                }
                let head = bounds("auth-card-header", cx).expect("the card");
                let at = gpui::point(head.left() + px(x), head.center().y);
                cx.simulate_mouse_down(at, button, Modifiers::none());
                cx.simulate_mouse_up(at, button, Modifiers::none());
                cx.run_until_parked();
                let closed = in_main_window(&ws, cx, |ws, window, _| {
                    ws.menu.is_none() && !ws.asks_in(window)
                });
                assert!(closed, "{open} is closed by the click");
                let typed = a.types(cx);
                let in_card = view.update_in(cx, |v, window, cx| {
                    v.focus_handle(cx).contains_focused(window, cx)
                });
                if !typed.is_empty() || !in_card || !dock(cx) {
                    wrong.push((open, button, place, typed, in_card));
                }
                // The menu of its text, if there is one.
                cx.simulate_click(at, Modifiers::none());
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
    // So low that the card scrolls: its scroll bar takes the press for itself.
    cx.simulate_resize(gpui::size(px(2600.0), px(335.0)));
    for open in ["nothing", "pane menu"] {
        back(cx);
        if open != "nothing" {
            open_menu(&ws, open, &a, cx);
        }
        let auth = view.read_with(cx, |v, _| v.auth_for_test()).expect("card");
        let bar = auth.read_with(cx, |p, _| p.bar_for_test());
        let bar = bar.expect("the card scrolls");
        cx.simulate_click(bar, Modifiers::none());
        assert!(ws.read_with(cx, |ws, _| ws.menu.is_none()));
        assert_eq!(a.types(cx), "", "{open}");
    }
    cx.simulate_resize(was);
    // A button does what it says, although the Files column comes with its pane.
    back(cx);
    later(cx);
    let cancel = bounds("pw-cancel", cx).expect("Cancel").center();
    cx.simulate_mouse_down(cancel, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_mouse_up(cancel, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert!(reply.try_recv().is_ok(), "Cancel");
    assert!(dock(cx));
    // The card of a sign-in that failed has no field: what is typed is for its pane all the same.
    let failed = myxterm_sshterm::Failure::Other {
        message: "connection refused".into(),
        kind: myxterm_ssh::ErrorKind::Network,
        unreachable: true,
        agent_waiting: false,
    };
    let steps = myxterm_ssh::timeline::Recorder::of(crate::conn_details::tests::refused());
    assert!(tx.try_send(Request::Timeline(steps)).is_ok());
    assert!(tx.try_send(Request::Failed(failed)).is_ok());
    back(cx);
    let card = bounds("auth-card", cx).expect("the card");
    let edge = gpui::point(card.right() - px(30.0), card.top() + px(24.0));
    // The right button is for copying the error: the Enter after it is for the other pane, and reconnects nothing here.
    let details = bounds("failure-details", cx).expect("Details").center();
    for at in [edge, details] {
        for button in [MouseButton::Right, MouseButton::Middle] {
            cx.simulate_mouse_down(at, button, Modifiers::none());
            cx.simulate_mouse_up(at, button, Modifiers::none());
            later(cx);
            assert_eq!(enters(&a, cx), "\r", "{button:?} at {at:?}");
        }
    }
    cx.simulate_click(edge, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(a.types(cx), "");
    // Its "Details" hang over both panes. Closed, they give the keyboard back to the pane they are about.
    back(cx);
    let details = bounds("failure-details", cx).expect("Details").center();
    cx.simulate_click(details, Modifiers::none());
    cx.run_until_parked();
    assert!(ws.read_with(cx, |ws, _| ws.conn_details.is_some()));
    for keys in ["escape", "enter"] {
        a.written.lock().expect("typed").clear();
        cx.simulate_keystrokes(keys);
        settle(cx);
        assert!(a.written.lock().expect("typed").is_empty(), "{keys}");
    }
    assert!(ws.read_with(cx, |ws, _| ws.conn_details.is_none()));
    let marked = ws.read_with(cx, |ws, _| match &ws.tabs[tab_of(ws, &a)] {
        Tab::Terminal(t) => t.pane().view == view,
        _ => false,
    });
    assert!(marked);
}

#[test]
fn a_right_click_on_the_card_of_a_new_host_key_leaves_the_keyboard() {
    in_profile(&format!("{CHILD}trust_child"));
}

/// Enter on that card is "Trust and save" after a second. The right button is for copying the fingerprint, and the Enter
/// after it is for the command line of the other pane, also when the press has closed that one's menu.
#[gpui::test]
#[ignore = "a child: run by the test above in a throw-away profile"]
fn trust_child(cx: &mut TestAppContext) {
    use myxterm_sshterm::{Card, RememberOffer, Reply, Request};
    let (ws, cx) = start(cx);
    cx.simulate_resize(gpui::size(px(1900.0), px(900.0)));
    cx.update(|window, _| window.activate_window());
    let a = ssh_tab(&ws, "lab-a", cx);
    let (_view, tx) = card_pane(&ws, &a, cx);
    let key = myxterm_ssh::HostKey::from_openssh(KEY).expect("test key");
    let kind = myxterm_ssh::PromptKind::HostKey {
        algorithm: key.algorithm(),
        fingerprint: key.fingerprint(),
        authority: None,
    };
    let (card, mut reply) = Card::for_test(question(kind), None, RememberOffer::None);
    assert!(tx.try_send(Request::Card(card)).is_ok());
    settle(cx);
    let later = |cx: &mut VisualTestContext| {
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(2));
        cx.run_until_parked();
    };
    later(cx);
    let head = bounds("auth-card-header", cx).expect("the card");
    for open in ["nothing", "pane menu"] {
        // The first of its lines under the pointer.
        let mut y = 0.0;
        let all = loop {
            if open != "nothing" {
                open_menu(&ws, open, &a, cx);
            }
            let at = head.bottom_left() + gpui::point(px(60.0), px(y));
            cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
            cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
            cx.run_until_parked();
            assert!(ws.read_with(cx, |ws, _| ws.menu.is_none()));
            if let Some(all) = bounds("st-copy-all", cx) {
                break all;
            }
            y += 8.0;
            assert!(y < 300.0, "text");
        };
        cx.simulate_click(all.center(), Modifiers::none());
        later(cx);
        a.written.lock().expect("typed").clear();
        cx.simulate_keystrokes("enter");
        settle(cx);
        assert!(reply.try_recv().is_err(), "nothing is trusted: {open}");
        assert_eq!(*a.written.lock().expect("typed"), b"\r", "{open}");
    }
    // The left button chooses the card.
    cx.simulate_click(head.center(), Modifiers::none());
    later(cx);
    cx.simulate_keystrokes("enter");
    assert!(matches!(reply.try_recv(), Ok(Reply::TrustAndSave)));
}

/// What reaches the terminal when Enter is pressed and let go: a button that has the keyboard is pressed by that.
fn enters(t: &Term, cx: &mut VisualTestContext) -> String {
    t.written.lock().expect("typed").clear();
    cx.simulate_keystrokes("enter");
    cx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").expect("a key"),
    });
    settle(cx);
    String::from_utf8_lossy(&t.written.lock().expect("typed")).into_owned()
}

#[test]
fn only_the_left_button_presses_a_button_of_a_sign_in_card() {
    in_profile(&format!("{CHILD}buttons_child"));
}

/// The right or middle button on "Trust and save" or "Send stored password", and then an Enter for the command line of
/// the other pane: nothing is trusted or sent.
#[gpui::test]
#[ignore = "a child: run by the test above in a throw-away profile"]
fn buttons_child(cx: &mut TestAppContext) {
    use myxterm_sshterm::{Ask, Card, RememberOffer, Request};
    let (ws, cx) = start(cx);
    cx.simulate_resize(gpui::size(px(1900.0), px(900.0)));
    cx.update(|window, _| window.activate_window());
    let a = ssh_tab(&ws, "lab-a", cx);
    let (_view, tx) = card_pane(&ws, &a, cx);
    let key = myxterm_ssh::HostKey::from_openssh(KEY).expect("test key");
    let trust = question(myxterm_ssh::PromptKind::HostKey {
        algorithm: key.algorithm(),
        fingerprint: key.fingerprint(),
        authority: None,
    });
    let Ask::Ssh(p) = &trust else { unreachable!() };
    let send = Ask::ConfirmRelease {
        hop: p.hop.clone(),
        credential: "lab ops".into(),
        unproven: false,
        becomes_own: false,
    };
    let later = |cx: &mut VisualTestContext| {
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(2));
        cx.run_until_parked();
    };
    for (ask, buttons) in [
        (trust, ["hk-save", "hk-once", "hk-cancel"].as_slice()),
        (send, &["cr-send", "cr-type"]),
    ] {
        let (card, mut reply) = Card::for_test(ask, None, RememberOffer::None);
        assert!(tx.try_send(Request::Card(card)).is_ok());
        settle(cx);
        later(cx);
        for id in buttons {
            for button in [MouseButton::Right, MouseButton::Middle] {
                let at = bounds(id, cx).expect(id).center();
                cx.simulate_mouse_down(at, button, Modifiers::none());
                cx.simulate_mouse_up(at, button, Modifiers::none());
                later(cx);
                let got = enters(&a, cx);
                assert!(reply.try_recv().is_err(), "{button:?} on {id}");
                assert_eq!(got, "\r", "{button:?} on {id}");
            }
        }
        // The left one does what it says; the keyboard goes back to the first pane for the next card.
        let last = bounds(buttons[buttons.len() - 1], cx).expect("a button");
        cx.simulate_click(last.center(), Modifiers::none());
        assert!(reply.try_recv().is_ok());
        in_main_window(&ws, cx, |ws, window, cx| {
            if let Some(Tab::Terminal(t)) = ws.tabs.get_mut(tab_of(ws, &a)) {
                t.focused = 0;
            }
            window.focus(&a.view.focus_handle(cx), cx);
        });
    }
}

#[test]
fn a_click_that_closes_a_list_over_the_tabs_chooses_who_has_the_keyboard() {
    in_profile(&format!("{CHILD}list_closes_child"));
}

/// Opened from the left pane, closed by a click into the right one: that one has the keyboard. Closed by Escape, the pane
/// it was opened from has it again.
#[gpui::test]
#[ignore = "a child: run by the test above in a throw-away profile"]
fn list_closes_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    cx.simulate_resize(gpui::size(px(1900.0), px(800.0)));
    let (a, b) = (ssh_tab(&ws, "lab-a", cx), ssh_tab(&ws, "lab-b", cx));
    beside(&ws, &a, &b, cx);
    let g = grid_of(&b, cx);
    let there = gpui::point(g.right() - px(80.0), g.center().y);
    let mut wrong = Vec::new();
    for what in LISTS {
        // `inside`: before that something in the list was clicked that is no field.
        for (click, inside) in [(false, false), (true, false), (false, true)] {
            in_main_window(&ws, cx, |ws, window, cx| {
                window.focus(&a.view.focus_handle(cx), cx);
                if let Some(Tab::Terminal(t)) = ws.tabs.get_mut(tab_of(ws, &a)) {
                    t.focused = 0;
                }
            });
            open_list(&ws, what, &a, cx);
            assert_eq!(a.types(cx), "", "{what} has the keyboard");
            if what == "details" {
                // To its button.
                cx.simulate_keystrokes("tab");
            }
            if inside {
                let at = gpui::point(px(950.0), px(150.0));
                cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
                // Let go beside it: no row is chosen.
                cx.simulate_mouse_up(there, MouseButton::Left, Modifiers::none());
                cx.run_until_parked();
            }
            if click {
                cx.simulate_click(there, Modifiers::none());
            } else {
                // The first may empty its filter.
                cx.simulate_keystrokes("escape");
                if in_main_window(&ws, cx, |ws, window, _| ws.asks_in(window)) {
                    cx.simulate_keystrokes("escape");
                }
            }
            cx.run_until_parked();
            assert!(!in_main_window(&ws, cx, |ws, window, _| ws.asks_in(window)));
            let k = || "k".to_string();
            let want = match click {
                true => (String::new(), k(), 1),
                false => (k(), String::new(), 0),
            };
            let got = typed(&ws, &a, &b, cx);
            if got != want {
                wrong.push((what, click, inside, got));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
    // A press on the title of the other pane selects its text and takes no keyboard: the pane the list was opened from has it
    // again, so Ctrl+C after a double click there copies, and interrupts nothing in a PROD session.
    b.view
        .update(cx, |v, cx| v.rebind_safety(true, Some("prod".into()), cx));
    for what in ["details", "paste"] {
        in_main_window(&ws, cx, |ws, window, cx| {
            if let Some(Tab::Terminal(t)) = ws.tabs.get_mut(tab_of(ws, &a)) {
                t.focused = 0;
            }
            window.focus(&a.view.focus_handle(cx), cx);
        });
        open_list(&ws, what, &a, cx);
        let name = grid_of(&b, cx).origin + gpui::point(px(100.0), px(-16.0));
        for click_count in [1, 2] {
            let (button, modifiers) = (MouseButton::Left, Modifiers::none());
            cx.simulate_event(MouseDownEvent {
                position: name,
                button,
                modifiers,
                click_count,
                first_mouse: false,
            });
            cx.run_until_parked();
            cx.simulate_event(gpui::MouseUpEvent {
                position: name,
                button,
                modifiers,
                click_count,
            });
            cx.run_until_parked();
        }
        assert!(!in_main_window(&ws, cx, |ws, window, _| ws.asks_in(window)));
        b.written.lock().expect("typed").clear();
        cx.simulate_keystrokes(crate::platform::key("cmd-c", "ctrl-c"));
        settle(cx);
        assert_eq!(*b.written.lock().expect("typed"), b"", "{what}");
        let got = typed(&ws, &a, &b, cx);
        assert_eq!((got.0.as_str(), got.1.as_str()), ("k", ""), "{what}");
    }
    // "Change icon" belongs to the session list, which has the keyboard after Escape, not after a click elsewhere.
    for click in [false, true] {
        open_list(&ws, "icon", &a, cx);
        if click {
            cx.simulate_click(there, Modifiers::none());
        } else {
            cx.simulate_keystrokes("escape");
        }
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.tree.icon_pick.is_none()));
        let to_b = if click { "k" } else { "" };
        assert_eq!(typed(&ws, &a, &b, cx).1, to_b, "clicked: {click}");
    }
}

#[test]
fn a_click_that_closes_a_menu_chooses_who_has_the_keyboard() {
    in_profile(&format!("{CHILD}menu_closes_child"));
}

/// A menu of the left pane is closed by a click into the right one, with any button: what is typed next goes there.
#[gpui::test]
#[ignore = "a child: run by the test above in a throw-away profile"]
fn menu_closes_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    cx.simulate_resize(gpui::size(px(1900.0), px(800.0)));
    let (a, b) = (ssh_tab(&ws, "lab-a", cx), ssh_tab(&ws, "lab-b", cx));
    beside(&ws, &a, &b, cx);
    let g = grid_of(&b, cx);
    let there = gpui::point(g.right() - px(80.0), g.center().y);
    let mut wrong = Vec::new();
    for what in MENUS {
        for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
            in_main_window(&ws, cx, |ws, window, cx| {
                window.focus(&a.view.focus_handle(cx), cx);
                if let Some(Tab::Terminal(t)) = ws.tabs.get_mut(tab_of(ws, &a)) {
                    t.focused = 0;
                }
            });
            open_menu(&ws, what, &a, cx);
            cx.simulate_mouse_down(there, button, Modifiers::none());
            cx.simulate_mouse_up(there, button, Modifiers::none());
            cx.run_until_parked();
            // The right button has opened that pane's own menu.
            let own = ws.read_with(cx, |ws, _| ws.menu.is_some());
            assert_eq!(own, button == MouseButton::Right, "{what}");
            if own {
                cx.simulate_keystrokes("escape");
                cx.run_until_parked();
            }
            let got = typed(&ws, &a, &b, cx);
            if got != (String::new(), "k".to_string(), 1) {
                wrong.push((what, button, got));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

/// Menus that are open while a pane has, or had, the keyboard.
const MENUS: [&str; 3] = ["pane menu", "tab menu", "menus"];

/// Opens one at the left edge of the window, over no pane's middle.
fn open_menu(ws: &Entity<Workspace>, what: &str, t: &Term, cx: &mut VisualTestContext) {
    let at = gpui::point(px(4.0), px(60.0));
    in_main_window(ws, cx, |ws, window, cx| match what {
        "pane menu" => ws.open_pane_menu(t.view.entity_id(), at, false, window, cx),
        "tab menu" => {
            let key = ws.tabs[tab_of(ws, t)].key();
            ws.open_tab_menu(MenuTarget::Tab(key), at, false, window, cx)
        }
        "menus" => ws.open_menu(MenuTarget::Menus, at, cx),
        _ => panic!("{what}"),
    });
    cx.run_until_parked();
    assert!(ws.read_with(cx, |ws, _| ws.menu.is_some()), "{what}");
}

/// Lists that hang over the tabs.
const LISTS: [&str; 3] = ["details", "colours", "paste"];

fn open_list(ws: &Entity<Workspace>, what: &str, t: &Term, cx: &mut VisualTestContext) {
    in_main_window(ws, cx, |ws, window, cx| match what {
        "details" => ws.open_conn_details_of(&t.view, window, cx),
        "colours" => ws.open_scheme_float(window, cx),
        "paste" => ws.open_paste_history(window, cx),
        "servers" => {
            let root = std::env::temp_dir().join("myxterm-panel-servers-unused");
            let ready = crate::file_conn::Conn::Ready;
            let conn = cx
                .new(|_| crate::file_conn::FileConn::for_test("files.example", None, ready, root));
            let from = t.view.downgrade();
            let v =
                cx.new(|cx| crate::commander::CommanderView::new(conn, from, "files".into(), cx));
            ws.open_server_picker(&v, window, cx)
        }
        "name" => ws.open_name_sheet(workspaces_view::NameMode::SaveWorkspace, window, cx),
        "close" => {
            let i = tab_of(ws, t);
            ws.pending_close = Some(ws.keys_of(&[i]));
            ws.sheet_win = strips::WinId::MAIN;
            window.focus(&ws.close_focus, cx);
        }
        "move" | "icon" => {
            let id = ws.saved_entries()[0].id.clone();
            ws.set_cursor(Some(crate::session_tree::Key::Session(id)));
            if what == "move" {
                ws.open_move_picker(window, cx)
            } else {
                ws.open_icon_picker(false, window, cx)
            }
        }
        _ => panic!("{what}"),
    });
    cx.run_until_parked();
    let open = in_main_window(ws, cx, |ws, window, _| ws.asks_in(window));
    assert!(open, "{what} is open");
}

#[test]
fn a_list_over_the_tabs_keeps_the_keyboard() {
    in_profile(&format!("{CHILD}list_keeps_child"));
}

/// The tab in front ends by itself and the one beside it comes to the front: what is typed on goes to the open list, and
/// when that closes, to the tab in front.
#[gpui::test]
#[ignore = "a child: run by the test above in a throw-away profile"]
fn list_keeps_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let mut wrong = Vec::new();
    for what in (LISTS.into_iter()).chain(["servers", "name", "close", "move", "icon"]) {
        let (a, b) = (ssh_tab(&ws, "lab-a", cx), ssh_tab(&ws, "lab-b", cx));
        open_list(&ws, what, &b, cx);
        in_main_window(&ws, cx, |ws, window, cx| {
            ws.activate(tab_of(ws, &a), window, cx)
        });
        cx.run_until_parked();
        assert!(
            in_main_window(&ws, cx, |ws, window, _| ws.asks_in(window)),
            "{what} stays"
        );
        let over = a.types(cx);
        for _ in 0..2 {
            if in_main_window(&ws, cx, |ws, window, _| ws.asks_in(window)) {
                cx.simulate_keystrokes("escape");
                cx.run_until_parked();
            }
        }
        b.written.lock().expect("typed").clear();
        let front = a.types(cx);
        let behind = String::from_utf8_lossy(&b.written.lock().expect("typed")).into_owned();
        // The last two belong to the session list, not to a terminal.
        let ours = matches!(what, "move" | "icon") || front == "k";
        if !(over.is_empty() && ours && behind.is_empty()) {
            wrong.push((what, over, front, behind));
        }
        in_main_window(&ws, cx, |ws, window, cx| {
            (ws.tree.picker, ws.tree.icon_pick) = (None, None);
            (ws.conn_details, ws.paste_pick, ws.server_pick) = (None, None, None);
            ws.term_ui.float = None;
            window.focus(&ws.tree.focus, cx);
        });
    }
    assert!(
        wrong.is_empty(),
        "(the list, the tab in front over it and after it, the other tab): {wrong:?}"
    );
}

#[test]
fn a_command_put_into_a_terminal_brings_it_to_the_front() {
    in_profile(&format!("{CHILD}front_child"));
}

/// Another tab came to the front while a command was chosen in the history or a snippet was filled in. It goes into the
/// terminal it was asked for, so the Enter that runs it has to go there, too.
#[gpui::test]
#[ignore = "a child: run by the test above in a throw-away profile"]
fn front_child(cx: &mut TestAppContext) {
    cx.update(crate::text_input::bind_keys);
    let (ws, cx) = start(cx);
    let mut wrong = Vec::new();
    for what in ["history", "snippet", "paste"] {
        let (a, b) = (ssh_tab(&ws, "lab-a", cx), ssh_tab(&ws, "lab-b", cx));
        in_main_window(&ws, cx, |ws, window, cx| match what {
            "history" => {
                let (source, label, prod) = ws.history_source(&b.view, cx);
                crate::cmd_history::record("uptime", source, label, prod, None, cx);
                ws.open_history(window, cx);
            }
            "snippet" => {
                let id = ws.snippets().expect("store").add("Up", "up{{what}}");
                ws.use_snippet(&id.expect("add"), window, cx);
            }
            _ => {
                let kept = cx.default_global::<crate::terminal_view::Kept>();
                kept.0.keep("uptime".into());
                ws.open_paste_history(window, cx);
            }
        });
        cx.run_until_parked();
        if what == "snippet" {
            cx.simulate_input("time");
        }
        in_main_window(&ws, cx, |ws, window, cx| {
            assert!(ws.asks_in(window), "{what} is open");
            ws.activate(tab_of(ws, &a), window, cx)
        });
        cx.run_until_parked();
        for t in [&a, &b] {
            t.written.lock().expect("typed").clear();
        }
        let choose = match what {
            "history" => "enter",
            "snippet" => crate::platform::key("cmd-enter", "ctrl-enter"),
            _ => "enter",
        };
        for keys in [choose, "enter"] {
            cx.simulate_keystrokes(keys);
            settle(cx);
            // Let go.
            let keystroke = gpui::Keystroke::parse("enter").expect("key");
            cx.simulate_event(gpui::KeyUpEvent { keystroke });
            settle(cx);
        }
        let got =
            |t: &Term| String::from_utf8_lossy(&t.written.lock().expect("typed")).into_owned();
        let got = (got(&a), got(&b));
        if got != (String::new(), "uptime\r".into()) {
            wrong.push((what, got));
        }
    }
    assert!(
        wrong.is_empty(),
        "(the box, in front, asked for): {wrong:?}"
    );
    // Into the terminal that is in front, nothing else changes: the Files column doesn't open, although its rule says now
    // that it would.
    let t = ssh_tab(&ws, "lab-c", cx);
    in_main_window(&ws, cx, |ws, window, cx| {
        ws.files_auto = true;
        let id = ws.saved_entries()[0].id.clone();
        let i = tab_of(ws, &t);
        if let Some(Tab::Terminal(tab)) = ws.tabs.get_mut(i) {
            tab.panes[0].session = Some(id.clone());
            (tab.panes[0].dock, tab.panes[0].auto_dock) = (None, false);
        }
        ws.files_seen.push(id);
        ws.open_paste_history(window, cx);
    });
    cx.run_until_parked();
    let dock =
        |cx: &mut VisualTestContext| ws.read_with(cx, |ws, cx| ws.dock_visible(MAIN_STRIP, cx));
    assert!(!dock(cx));
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(!dock(cx), "it opened");
    assert_eq!(t.types(cx), "k");
}
