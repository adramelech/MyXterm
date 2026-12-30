//! The transfers under the files (SFTP-114): their height, and folded to their title row, in the real window.

use super::*;
use crate::commander::CommanderView;
use crate::file_conn::{Again, ConflictCard, FileConn, HISTORY_SHOWN};
use crate::file_list::{ListHost, Side};
use crate::transfers_pane::{Host as _, Kept, LEAST, Place, keep, kept};
use crate::workspace::panel_tests::Term;
use myxterm_files::FolderSummary;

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
const ARROW: &str = "transfers-arrow";
const TITLE: &str = "transfers-title";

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
            from: None,
            two_steps: false,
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

fn fail(fc: &Entity<FileConn>, id: u64, cx: &mut VisualTestContext) {
    fc.update(cx, |c, cx| {
        c.transfers.on_event(&myxterm_files::Event::TransferFailed {
            id,
            name: format!("copy-{id}"),
            message: "no space left".into(),
        });
        cx.notify();
    });
    cx.run_until_parked();
}

fn height(id: &'static str, cx: &mut VisualTestContext) -> f32 {
    f32::from(bounds(id, cx).size.height)
}

fn dock(cx: &mut VisualTestContext) -> Kept {
    cx.run_until_parked();
    cx.update(|_, cx| kept(Place::Dock, cx))
}

fn now(cx: &mut VisualTestContext) -> Option<f32> {
    dock(cx).height
}

/// Folds the list of the Files panels away, or shows it.
fn fold(folded: bool, cx: &mut VisualTestContext) {
    let to = Kept { folded, ..dock(cx) };
    cx.update(|_, cx| keep(Place::Dock, to, cx));
    cx.run_until_parked();
}

/// On the strip, beside its arrow.
fn on_line(cx: &mut VisualTestContext) -> Point<Pixels> {
    let b = bounds(HANDLE, cx);
    gpui::point(b.left() + px(60.0), b.center().y)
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
    pull(-170.0, cx, |_| {});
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
        keep(Place::Dock, Kept::default(), app);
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
    let none = Kept {
        height: Some(0.0),
        folded: false,
    };
    cx.update(|_, cx| keep(Place::Dock, none, cx));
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
    pull(-100.0, cx, |_| {});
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
    /// The Commander shows five that ended, and in a list that the user gave a height as many as the Files panel, with
    /// the number of the rest, for the keyboard as well.
    a_dragged_queue_shows_what_ended,
    ended_child
);

#[gpui::test]
#[ignore = "child"]
fn ended_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "lab-a", cx);
    let f = with_files(&ws, &t, cx);
    run(&f.fc, 63, cx);
    f.fc.update(cx, |c, cx| {
        for id in 1..=63 {
            c.transfers.on_event(&myxterm_files::Event::TransferFailed {
                id,
                name: format!("copy-{id}"),
                message: "no space left".into(),
            });
        }
        for h in c.transfers.history.iter_mut() {
            h.again = Some(Again::Upload("/tmp/x".into(), "/srv".into()));
        }
        cx.notify();
    });
    let v = commander(&ws, &t, &f, cx);
    let rows = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        let ids = (1..=63).map(|id| -> &'static str { format!("cmd-done-{id}").leak() });
        ids.filter(|id| cx.debug_bounds(id).is_some()).count()
    };
    // How far the list is scrolled once the keyboard is on its last row.
    let end = |cx: &mut VisualTestContext| {
        in_main_window(&ws, cx, |_, window, cx| {
            let list = v.read(cx).focus_handle(cx);
            window.focus(&list, cx)
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("shift-tab end");
        cx.run_until_parked();
        v.read_with(cx, |v, _| -f32::from(v.pane().scroll.offset().y))
    };
    assert_eq!((rows(cx), end(cx)), (5, 0.0));
    assert!(cx.debug_bounds("cmd-older").is_none());
    pull(60.0, cx, |cx| {
        assert_eq!(rows(cx), HISTORY_SHOWN, "during the drag")
    });
    assert_eq!(rows(cx), HISTORY_SHOWN);
    assert!(cx.debug_bounds("cmd-older").is_some());
    assert!(end(cx) > 40.0 * 22.0);
    double_click(on_line(cx), cx);
    assert_eq!(rows(cx), 5);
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

/// A Commander on the connection of `f`, in front.
fn commander(
    ws: &Entity<Workspace>,
    t: &Term,
    f: &Files,
    cx: &mut VisualTestContext,
) -> Entity<CommanderView> {
    let v = in_main_window(ws, cx, |ws, window, cx| {
        let v =
            cx.new(|cx| CommanderView::new(f.fc.clone(), t.view.downgrade(), "lab-a".into(), cx));
        let i = ws.push_tab(MAIN_STRIP, Tab::Commander(v.clone()));
        ws.activate(i, window, cx);
        v
    });
    cx.run_until_parked();
    v
}

child!(
    /// The Commander's queue has a height of its own, by mouse and by command, also in a small window; its title row has
    /// the count and Pause.
    the_commander_has_a_height_of_its_own,
    commander_child
);

#[gpui::test]
#[ignore = "child"]
fn commander_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "lab-a", cx);
    let f = with_files(&ws, &t, cx);
    run(&f.fc, 40, cx);
    pull(50.0, cx, |_| {});
    let v = commander(&ws, &t, &f, cx);
    const QUEUE: &str = "cmd-queue";
    assert_eq!(height(QUEUE, cx), 140.0, "its own");
    pull(60.0, cx, |_| {});
    assert_eq!(height(QUEUE, cx), 200.0);
    cx.dispatch_action(crate::TallerTransfers);
    assert_eq!(height(QUEUE, cx), 240.0);
    let saved = crate::app_settings::load().0;
    assert_eq!(
        (saved.transfers_height, saved.commander_transfers_height),
        (Some(200), Some(240))
    );
    let (title, pause) = (bounds("transfers-pane", cx), bounds("transfers-pause", cx));
    assert!(
        pause.top() < title.top() + px(8.0 + 24.0),
        "in the title row"
    );
    // The queue scrolls, and the files keep their rows.
    pull(2000.0, cx, |_| {});
    assert!(height("transfers-pane", cx) < 900.0 - 180.0);
    cx.simulate_resize(gpui::size(px(700.0), px(360.0)));
    double_click(on_line(cx), cx);
    let kept = |cx: &mut VisualTestContext| cx.update(|_, cx| kept(Place::Commander, cx));
    assert_eq!(kept(cx).height, None);
    assert!(height(QUEUE, cx) >= LEAST);

    // Folded by its arrow, its list of files has the keyboard that the queue had; Shift+Tab unfolds it.
    cx.simulate_resize(gpui::size(px(1800.0), px(900.0)));
    let enter = |cx: &mut VisualTestContext| {
        in_main_window(&ws, cx, |_, window, cx| {
            v.update(cx, |v, cx| assert!(v.enter_queue_for_test(window, cx)))
        });
        cx.run_until_parked();
    };
    let keyboard = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, cx| v.read(cx).keyboard_for_test(window, cx))
    };
    enter(cx);
    assert_eq!(keyboard(cx), (true, false), "(the queue, the list)");
    press_arrow(ARROW, cx);
    assert!(kept(cx).folded && !shown(QUEUE, cx));
    assert_eq!(keyboard(cx), (false, true));
    enter(cx);
    assert!(shown(QUEUE, cx));
    assert_eq!(keyboard(cx), (true, false));
    // Its question has a card of its own on screen: the title row doesn't say it again. A failure it does say.
    ask(&f.fc, 1, cx);
    fail(&f.fc, 2, cx);
    cx.dispatch_action(crate::FoldTransfers);
    assert!(shown("transfers-failed", cx) && !shown("transfers-asks", cx));
}

child!(
    /// Dragged to the bottom, or by the arrow, only the title row is left; the height comes back, and the next start has it.
    the_transfers_are_folded_and_unfolded,
    fold_child
);

#[gpui::test]
#[ignore = "child"]
fn fold_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "lab-a", cx);
    let f = with_files(&ws, &t, cx);
    run(&f.fc, 40, cx);
    pull(70.0, cx, |_| {});
    // Two rows stay until half of them would be left; then only the title does, at once.
    pull(-300.0, cx, |cx| {
        assert!(!shown(ROWS, cx) && shown(TITLE, cx) && shown("transfers-pause", cx));
        assert!(!dock(cx).folded, "nothing holds yet");
    });
    let folded = Kept {
        height: Some(220.0),
        folded: true,
    };
    assert_eq!(dock(cx), folded);
    let saved = crate::app_settings::load().0;
    assert_eq!(
        (saved.transfers_height, saved.transfers_folded),
        (Some(220), true)
    );
    // A slip of the hand, and a double click on the strip: folded there is no height to take back.
    pull(3.0, cx, |_| {});
    double_click(on_line(cx), cx);
    assert_eq!(dock(cx), folded);
    let arrow = bounds(ARROW, cx);
    assert_eq!(
        arrow.size,
        gpui::size(px(24.0), px(24.0)),
        "a pointer target"
    );
    press_arrow(ARROW, cx);
    assert_eq!(height(ROWS, cx), 220.0);
    press_arrow(ARROW, cx);
    assert!(!shown(ROWS, cx));
    // Dragged up from the arrow, by command, and a step from the keyboard shows it first.
    let from = bounds(ARROW, cx).center();
    drag(from, from - at(0.0, 180.0), cx, |_| {});
    assert_eq!(height(ROWS, cx), 180.0);
    cx.dispatch_action(crate::FoldTransfers);
    assert!(!shown(ROWS, cx));
    cx.dispatch_action(crate::TallerTransfers);
    assert_eq!(height(ROWS, cx), 180.0);
    assert_eq!(t.types(cx), "k");
}

child!(
    /// Folded, the title row says that a question waits and what went wrong. The question takes no key that nobody sees
    /// arrive; a click on the word shows it, and it gives the keyboard back when it is folded away.
    a_folded_list_says_what_happened,
    folded_child
);

#[gpui::test]
#[ignore = "child"]
fn folded_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "lab-a", cx);
    let f = with_files(&ws, &t, cx);
    run(&f.fc, 4, cx);
    press_arrow(ARROW, cx);
    assert!(!shown("transfers-asks", cx) && !shown("transfers-failed", cx));
    // A folder of which some files didn't arrive is no success.
    f.fc.update(cx, |c, cx| {
        c.transfers.started(
            vec![(9, "site".into(), 10)],
            true,
            myxterm_files::Mode::Copy,
            "/srv".into(),
        );
        cx.notify();
    });
    let before = f.fc.read_with(cx, |c, _| c.transfers.clone());
    let ends = |summary: FolderSummary, cx: &mut VisualTestContext| {
        f.fc.update(cx, |c, cx| {
            let done = myxterm_files::Event::FolderDone {
                id: 9,
                name: "site".into(),
                upload: true,
                at: "/srv/site".into(),
                summary,
            };
            c.transfers.clone_from(&before);
            c.transfers.on_event(&done);
            cx.notify();
        });
        (
            shown("transfers-failed", cx),
            shown("transfers-changed", cx),
        )
    };
    let link = FolderSummary {
        files: 3,
        links_skipped: 1,
        ..Default::default()
    };
    assert_eq!(ends(link, cx), (false, false), "only a link was left out");
    let grew = FolderSummary {
        files: 3,
        changed: 1,
        ..Default::default()
    };
    assert_eq!(ends(grew, cx), (false, true));
    let lost = FolderSummary {
        files: 3,
        failed: 1,
        ..Default::default()
    };
    assert_eq!(ends(lost, cx), (true, false));
    press(bounds("files-dock-0", cx).center(), MouseButton::Left, cx);
    ask(&f.fc, 1, cx);
    assert!(shown("transfers-asks", cx) && !shown(ROWS, cx) && !shown("transfers-question", cx));
    let keyboard = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, cx| f.panel.read(cx).keyboard_for_test(window))
    };
    assert_eq!(keyboard(cx), (true, false), "stays in the list");
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(5));
    cx.simulate_keystrokes("tab enter");
    let waits = |cx: &mut VisualTestContext| f.fc.read_with(cx, |c, _| c.transfers.conflicts.len());
    assert_eq!(waits(cx), 1, "not answered unseen");
    press_arrow("transfers-asks", cx);
    assert!(shown("transfers-question", cx) && !shown("transfers-asks", cx));
    assert_eq!(
        keyboard(cx),
        (false, true),
        "it takes the keyboard as always"
    );
    press_arrow(ARROW, cx);
    assert_eq!(keyboard(cx), (true, false));
    assert_eq!(waits(cx), 1);
}

child!(
    /// Files dropped on the panel or on a folder in it, and chosen with Upload, are the user's own act: a question about
    /// them is shown, also when the list was folded. One that comes by itself stays a word of the title row.
    a_question_about_the_users_uploads_unfolds_the_list,
    uploaded_child
);

#[gpui::test]
#[ignore = "child"]
fn uploaded_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "lab-a", cx);
    let f = with_files(&ws, &t, cx);
    run(&f.fc, 2, cx);
    fold(true, cx);
    ask(&f.fc, 1, cx);
    assert!(dock(cx).folded, "by itself");
    f.fc.update(cx, |c, _| c.transfers.conflicts.clear());
    let position = bounds("files-dock-0", cx).center();
    let paths = gpui::ExternalPaths(vec![std::path::PathBuf::from("/tmp/copy-2")].into());
    cx.simulate_event(gpui::FileDropEvent::Entered { position, paths });
    cx.simulate_event(gpui::FileDropEvent::Submit { position });
    cx.run_until_parked();
    assert!(dock(cx).folded, "nothing to ask yet");
    ask(&f.fc, 2, cx);
    assert!(!dock(cx).folded && shown("transfers-question", cx));
    // On a folder's row; the dialog of Upload goes the same way.
    f.fc.update(cx, |c, _| c.transfers.conflicts.clear());
    fold(true, cx);
    f.panel.update(cx, |p, cx| {
        p.external_drop(Side::Remote, "logs".into(), vec!["/tmp/copy-2".into()], cx)
    });
    ask(&f.fc, 2, cx);
    assert!(!dock(cx).folded && shown("transfers-question", cx));
}

child!(
    /// An upload that asked nothing is over: a question that comes later, about a copy from a Commander for example, is not
    /// about the user's upload and stays a word of the title row.
    a_later_question_leaves_the_list_folded,
    later_child
);

#[gpui::test]
#[ignore = "child"]
fn later_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "lab-a", cx);
    let f = with_files(&ws, &t, cx);
    fold(true, cx);
    f.panel.update(cx, |p, cx| {
        p.external_drop(Side::Remote, "logs".into(), vec!["/tmp/copy-1".into()], cx)
    });
    run(&f.fc, 2, cx);
    fail(&f.fc, 1, cx);
    ask(&f.fc, 2, cx);
    assert!(!dock(cx).folded, "one of them still runs");
    f.fc.update(cx, |c, _| c.transfers.conflicts.clear());
    fold(true, cx);
    f.panel.update(cx, |p, cx| {
        p.external_drop(Side::Remote, "logs".into(), vec!["/tmp/copy-2".into()], cx)
    });
    fail(&f.fc, 2, cx);
    f.fc.update(cx, |c, cx| {
        let (items, copy) = (vec![(9, "copy-9".into(), 10)], myxterm_files::Mode::Copy);
        c.transfers.started(items, true, copy, "/srv".into());
        cx.notify();
    });
    ask(&f.fc, 9, cx);
    assert!(dock(cx).folded && shown("transfers-asks", cx));
}

child!(
    /// The fold is one for all Files panels. Folded in one window, here or in another, while a row of the list has the
    /// keyboard, the files there get it; also when the strip is dragged down.
    the_keyboard_leaves_rows_that_another_window_folds,
    two_windows_child
);

#[gpui::test]
#[ignore = "child"]
fn two_windows_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let (a, b) = (ssh_tab(&ws, "lab-a", cx), ssh_tab(&ws, "lab-b", cx));
    let there = with_files(&ws, &b, cx);
    run(&there.fc, 1, cx);
    in_main_window(&ws, cx, |ws, window, cx| {
        ws.move_tab_to_new_window(tab_of(ws, &b), window, cx);
        ws.activate(tab_of(ws, &a), window, cx);
    });
    let here = with_files(&ws, &a, cx);
    run(&here.fc, 1, cx);
    fail(&here.fc, 1, cx);
    here.fc.update(cx, |c, cx| {
        c.transfers.history[0].again = Some(Again::Upload("/tmp/x".into(), "/srv".into()));
        cx.notify();
    });
    let mut other = window_of_last(&ws, cx);
    for by in ["another window", "command", "drag"] {
        // Pressed, not clicked: the link has the keyboard, and nothing is copied again.
        let link = bounds("transfer-retry-1", cx).center();
        cx.simulate_mouse_move(link, None, Modifiers::none());
        cx.simulate_mouse_down(link, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at(900.0, 400.0), MouseButton::Left, Modifiers::none());
        let keyboard = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| here.panel.read(cx).keyboard_for_test(window))
        };
        assert_eq!((keyboard(cx), a.types(cx).as_str()), ((false, false), ""));
        match by {
            "another window" => other.dispatch_action(crate::FoldTransfers),
            "command" => cx.dispatch_action(crate::FoldTransfers),
            _ => pull(-200.0, cx, |_| {}),
        }
        assert!(dock(cx).folded && !shown(ROWS, cx));
        assert_eq!(keyboard(cx), (true, false), "the files have it: {by}");
        fold(false, cx);
    }
}

child!(
    /// In a low panel the question scrolls, and the arrow keys bring the button they choose into sight: Enter takes none
    /// that nobody sees. The next question is seen from its start again.
    the_chosen_button_of_a_low_question_is_in_sight,
    chosen_child
);

#[gpui::test]
#[ignore = "child"]
fn chosen_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "lab-a", cx);
    let f = with_files(&ws, &t, cx);
    run(&f.fc, 40, cx);
    ws.update(cx, |ws, cx| {
        ws.files_width = Some(246.0);
        cx.notify();
    });
    cx.simulate_resize(gpui::size(px(1800.0), px(420.0)));
    press(bounds("files-dock-0", cx).center(), MouseButton::Left, cx);
    ask(&f.fc, 1, cx);
    ask(&f.fc, 2, cx);
    let button = |i: usize| -> &'static str { format!("card-button-{i}").leak() };
    // The whole button is in what is drawn of the question.
    let seen = |i: usize, cx: &mut VisualTestContext| {
        let (q, b) = (bounds("transfers-question", cx), bounds(button(i), cx));
        b.top() >= q.top() && b.bottom() <= q.bottom()
    };
    assert!(height("transfers-question", cx) < 80.0, "low");
    assert!(!seen(3, cx));
    let top = bounds(button(0), cx).top();
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(5));
    for (key, i) in [
        ("right", 1),
        ("right", 2),
        ("right", 3),
        ("right", 0),
        ("left", 3),
    ] {
        cx.simulate_keystrokes(key);
        assert!(seen(i, cx), "{key} {i}");
    }
    f.fc.update(cx, |c, cx| {
        c.transfers.conflicts.remove(0);
        cx.notify();
    });
    assert_eq!(bounds(button(0), cx).top(), top, "from its start");
}

child!(
    /// A question over the window lies over the arrow, too, which gets no press through it.
    the_arrow_lies_below_what_covers_the_window,
    covered_child
);

#[gpui::test]
#[ignore = "child"]
fn covered_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "lab-a", cx);
    let f = with_files(&ws, &t, cx);
    run(&f.fc, 2, cx);
    in_main_window(&ws, cx, |ws, window, cx| {
        ws.request_close(vec![tab_of(ws, &t)], window, cx)
    });
    cx.run_until_parked();
    assert!(
        ws.read_with(cx, |ws, _| ws.pending_close.is_some()),
        "it asks"
    );
    let at = [ARROW, FILES_ARROW, LIST_ARROW].map(|id| bounds(id, cx).center());
    for p in at {
        press(p, MouseButton::Left, cx);
    }
    assert!(!dock(cx).folded);
    let now = state(&ws, cx);
    assert_eq!((now.0, now.2), (true, true));
}

child!(
    /// A double click on "1 QUESTION" shows the question once, one on the arrow folds the rows once. What comes under the
    /// pointer then, the question that nobody has read or the files, gets nothing of the second press.
    the_second_press_of_a_double_click_is_for_nothing,
    double_child
);

#[gpui::test]
#[ignore = "child"]
fn double_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "lab-a", cx);
    let f = with_files(&ws, &t, cx);
    run(&f.fc, 1, cx);
    ask(&f.fc, 1, cx);
    fold(true, cx);
    double_click(bounds("transfers-asks", cx).center(), cx);
    assert!(shown("transfers-question", cx));
    let waits = (f.fc).read_with(cx, |c, _| c.transfers.conflicts.len());
    assert_eq!((waits, t.types(cx).as_str()), (1, "k"));
    for folded in [true, false] {
        double_click(bounds(ARROW, cx).center(), cx);
        assert_eq!(dock(cx).folded, folded, "once");
        assert_eq!(t.types(cx), "k");
    }
}

child!(
    /// Folded, the title row still has Pause in reach, whatever it says besides.
    the_folded_title_row_keeps_pause_in_reach,
    title_child
);

#[gpui::test]
#[ignore = "child"]
fn title_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "lab-a", cx);
    let f = with_files(&ws, &t, cx);
    run(&f.fc, 6, cx);
    for id in [5, 6] {
        fail(&f.fc, id, cx);
    }
    f.fc.update(cx, |c, cx| {
        for h in c.transfers.history.iter_mut() {
            h.again = Some(Again::Upload("/tmp/x".into(), "/srv".into()));
        }
        cx.notify();
    });
    ask(&f.fc, 1, cx);
    fold(true, cx);
    for width in [380.0, 246.0] {
        ws.update(cx, |ws, cx| {
            ws.files_width = Some(width);
            cx.notify();
        });
        let (dock, pause) = (bounds("files-dock-0", cx), bounds("transfers-pause", cx));
        assert!(pause.right() <= dock.right(), "{width}");
        assert!(pause.bottom() <= dock.bottom(), "{width}");
        let arrow = bounds(ARROW, cx);
        for id in [
            "transfers-pause",
            "transfers-retry",
            "transfers-clear",
            "transfers-asks",
            "transfers-failed",
        ] {
            assert!(!bounds(id, cx).intersects(&arrow), "{width}: {id}");
        }
    }
}
