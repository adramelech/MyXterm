//! The transfers under the files (SFTP-114): their height, in the real window.

use super::*;
use crate::file_conn::{ConflictCard, FileConn};
use crate::transfers_pane::{LEAST, keep, kept};
use crate::workspace::panel_tests::Term;

macro_rules! child {
    ($(#[$doc:meta])* $name:ident, $child:ident) => {
        $(#[$doc])*
        #[test]
        fn $name() {
            in_profile(concat!("workspace::side_handle_tests::transfers::", stringify!($child)));
        }
    };
}

const HANDLE: &str = "transfers-handle";
const ROWS: &str = "transfers-list";

struct Files {
    panel: Entity<FilesPanel>,
    fc: Entity<FileConn>,
}

/// The tab of `t` has a Files panel with sixty files, which is open; the terminal has the keyboard.
fn with_files(ws: &Entity<Workspace>, t: &Term, cx: &mut VisualTestContext) -> Files {
    files_of(ws, t, cx);
    let files = in_main_window(ws, cx, |ws, window, cx| {
        let Tab::Terminal(tab) = &ws.tabs[tab_of(ws, t)] else {
            unreachable!()
        };
        let pane = &tab.panes[0];
        let files = Files {
            panel: pane.files.clone().expect("files"),
            fc: pane.conn.clone().expect("a connection"),
        };
        ws.files_open = true;
        let names: Vec<String> = (0..60).map(|n| format!("file-{n:02}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        (files.panel).update(cx, |p, _| p.test_listing("/srv", &names, &[]));
        window.focus(&t.view.focus_handle(cx), cx);
        cx.notify();
        files
    });
    cx.run_until_parked();
    files
}

fn ask(fc: &Entity<FileConn>, id: u64, cx: &mut VisualTestContext) {
    fc.update(cx, |c, cx| {
        c.transfers.conflicts.push(ConflictCard {
            id,
            name: format!("copy-{id}"),
            upload: true,
            target: format!("/srv/copy-{id}"),
            local: (1, None),
            remote: (2, None),
            folder: None,
        });
        cx.notify();
    });
    cx.run_until_parked();
}

/// `n` running transfers.
fn run(fc: &Entity<FileConn>, n: u64, cx: &mut VisualTestContext) {
    fc.update(cx, |c, cx| {
        let items = (1..=n).map(|id| (id, format!("copy-{id}"), 10)).collect();
        let copy = myxterm_files::Mode::Copy;
        c.transfers.started(items, true, copy, "/srv".into());
        cx.notify();
    });
    cx.run_until_parked();
}

fn height(id: &'static str, cx: &mut VisualTestContext) -> f32 {
    f32::from(bounds(id, cx).size.height)
}

fn now(cx: &mut VisualTestContext) -> Option<f32> {
    cx.run_until_parked();
    cx.update(|_, cx| kept(cx))
}

/// On the strip, left of its middle.
fn on_line(cx: &mut VisualTestContext) -> Point<Pixels> {
    let b = bounds(HANDLE, cx);
    gpui::point(b.left() + px(20.0), b.center().y)
}

/// Takes the strip so far that the rows get `by` px higher; `see` looks before the button comes up.
fn pull(by: f32, cx: &mut VisualTestContext, see: impl FnOnce(&mut VisualTestContext)) {
    let from = on_line(cx);
    drag(from, from - at(0.0, by), cx, see)
}

child!(
    /// Drag, limits, the commands, the usual height, and the next start.
    the_transfers_have_the_height_the_user_gives_them,
    drag_child
);

#[gpui::test]
#[ignore = "child"]
fn drag_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "lab-a", cx);
    cx.dispatch_action(crate::TallerTransfers);
    assert_eq!(now(cx), None, "there are none");
    let f = with_files(&ws, &t, cx);
    assert!(!shown(HANDLE, cx), "nothing to show");
    run(&f.fc, 1, cx);
    assert!(height(ROWS, cx) < 60.0, "as high as it needs");
    cx.dispatch_action(crate::ShorterTransfers);
    assert_eq!(now(cx), None, "it can't be lower");
    f.fc.update(cx, |c, _| c.transfers.active.clear());
    run(&f.fc, 40, cx);
    assert_eq!(height(ROWS, cx), 150.0, "and no higher");
    let saved = || crate::app_settings::load().0.transfers_height;
    pull(70.0, cx, |cx| {
        assert_eq!(height(ROWS, cx), 220.0);
        assert_eq!(saved(), None, "not yet");
    });
    assert_eq!((now(cx), saved()), (Some(220.0), Some(220)));
    // Two transfers stay, and four files.
    pull(-400.0, cx, |_| {});
    assert_eq!(height(ROWS, cx), LEAST);
    pull(2000.0, cx, |_| {});
    let list = f.panel.read_with(cx, |p, _| p.list_scroll_for_test());
    let files = f32::from(list.bounds().size.height);
    assert!((96.0..=100.0).contains(&files), "{files}");
    // From the keyboard, in steps.
    let most = height(ROWS, cx);
    cx.dispatch_action(crate::ShorterTransfers);
    assert_eq!(height(ROWS, cx), most - 40.0);
    cx.dispatch_action(crate::TallerTransfers);
    assert_eq!(height(ROWS, cx), most);
    // A double click on the strip: as high as it needs.
    double_click(on_line(cx), cx);
    assert_eq!((now(cx), height(ROWS, cx)), (None, 150.0));
    // All of it by mouse, and the terminal has the keyboard.
    assert_eq!(t.types(cx), "k");
    // The next start.
    pull(50.0, cx, |_| {});
    let next = cx.update(|_, app| {
        keep(None, app);
        app.open_window(gpui::WindowOptions::default(), |window, cx| {
            cx.new(|cx| Workspace::new(window, cx))
        })
    });
    next.expect("a second one");
    assert_eq!(now(cx), Some(200.0));
}

child!(
    /// Heights from a settings file that somebody wrote by hand, and a window that gets low: two transfers and some files
    /// stay in sight, and nothing is drawn over the rest.
    odd_heights_and_low_windows_leave_room,
    odd_child
);

#[gpui::test]
#[ignore = "child"]
fn odd_child(cx: &mut TestAppContext) {
    let dir = myxterm_sessions::data_dir().expect("the throw-away profile");
    std::fs::create_dir_all(&dir).expect("its folder");
    std::fs::write(dir.join("settings.toml"), "transfers_height = 65535\n").expect("settings");
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "lab-a", cx);
    let f = with_files(&ws, &t, cx);
    run(&f.fc, 40, cx);
    let list = f.panel.read_with(cx, |p, _| p.list_scroll_for_test());
    for h in [900.0, 600.0, 480.0] {
        cx.simulate_resize(gpui::size(px(1800.0), px(h)));
        cx.run_until_parked();
        let (dock, pane) = (bounds("files-dock-0", cx), bounds("transfers-pane", cx));
        let files = list.bounds();
        assert!(files.size.height >= px(90.0), "{h}: {files:?}");
        assert!(height(ROWS, cx) >= LEAST, "{h}");
        assert!(
            files.bottom() <= pane.top() && pane.bottom() <= dock.bottom(),
            "{h}"
        );
    }
    // One step from what is seen, not from the number in the file.
    let seen = height(ROWS, cx);
    cx.dispatch_action(crate::ShorterTransfers);
    assert_eq!(now(cx), Some((seen - 40.0).max(LEAST).round()));
    cx.simulate_resize(gpui::size(px(1800.0), px(900.0)));
    cx.update(|_, cx| keep(Some(0.0), cx));
    assert_eq!(height(ROWS, cx), LEAST);
}

child!(
    /// A question lies between the title and the rows: whole in a low list, too.
    a_question_is_whole_above_a_low_list,
    question_child
);

#[gpui::test]
#[ignore = "child"]
fn question_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "lab-a", cx);
    let f = with_files(&ws, &t, cx);
    run(&f.fc, 40, cx);
    pull(-400.0, cx, |_| {});
    ask(&f.fc, 1, cx);
    let (question, last) = (
        bounds("transfers-question", cx),
        bounds("card-button-3", cx),
    );
    assert!(last.bottom() <= question.bottom(), "{last:?} {question:?}");
    assert!(question.bottom() <= bounds(ROWS, cx).top());
    assert_eq!(height(ROWS, cx), LEAST);
    // The strip moves the rows, not the question.
    pull(60.0, cx, |_| {});
    assert_eq!(height(ROWS, cx), LEAST + 60.0);
}

child!(
    /// Where a question needs room, the height that the user gave the list goes first, then files, and the second row of
    /// the buttons above them last.
    a_question_takes_its_room_from_the_list_first,
    room_child
);

#[gpui::test]
#[ignore = "child"]
fn room_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "lab-a", cx);
    let f = with_files(&ws, &t, cx);
    run(&f.fc, 40, cx);
    ws.update(cx, |ws, cx| {
        ws.files_width = Some(246.0);
        cx.notify();
    });
    cx.run_until_parked();
    let bar = height("files-toolbar", cx);
    assert!(bar > 40.0, "two rows: {bar}");
    pull(168.0, cx, |_| {});
    assert_eq!(height(ROWS, cx), 318.0);
    let list = f.panel.read_with(cx, |p, _| p.list_scroll_for_test());
    let files = |h: f32, cx: &mut VisualTestContext| {
        cx.simulate_resize(gpui::size(px(1800.0), px(h)));
        cx.run_until_parked();
        assert_eq!(height("files-toolbar", cx), bar, "{h}");
        f32::from(list.bounds().size.height)
    };
    ask(&f.fc, 1, cx);
    assert!(files(760.0, cx) >= 96.0);
    let (question, last) = (
        bounds("transfers-question", cx),
        bounds("card-button-3", cx),
    );
    assert!(last.bottom() <= question.bottom(), "whole");
    assert!(height(ROWS, cx) < 318.0);
    // Lower still: some files go, one stays.
    let left = files(440.0, cx);
    assert!((24.0..96.0).contains(&left), "{left}");
}

child!(
    /// Nothing is drawn while nobody touches them.
    idle_transfers_draw_nothing,
    idle_child
);

#[gpui::test]
#[ignore = "child"]
fn idle_child(cx: &mut TestAppContext) {
    use crate::workspace::tab_window::hooks::renders;
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "lab-a", cx);
    let f = with_files(&ws, &t, cx);
    run(&f.fc, 40, cx);
    let main = ws.read_with(cx, |ws, _| ws.main).window_id();
    let mut pass = || {
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(20));
        settle(cx);
        let panel = f.panel.read_with(cx, |p, _| p.renders_for_test());
        (renders(main), panel)
    };
    let before = pass();
    assert_eq!(pass(), before);
}
