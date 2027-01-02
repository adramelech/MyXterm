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
