//! Recording and replay in the real window (REC-001): the mark, what is in the file and what isn't, a session that
//! records every connection, the list with import and delete, and a played recording that can only draw.

use super::super::hosts_ui_tests::{in_profile, open};
use super::super::sidebar_monitor::tests::click;
use super::*;
use crate::terminal_view::TerminalView;
use gpui::{TestAppContext, VisualTestContext};
use myxterm_terminal::{Stream, StreamControl};
use std::io::{PipeWriter, Write as _};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const CHILD: &str = "workspace::recordings_ws::tests::";

/// The far end, held open.
struct Held(Mutex<Option<PipeWriter>>);

impl StreamControl for Held {
    fn close(&self) {
        self.0.lock().map(|mut w| w.take()).ok();
    }
}

/// The recorder, the player and the pane's reader are real threads.
fn settle(cx: &mut VisualTestContext) {
    for _ in 0..30 {
        std::thread::sleep(Duration::from_millis(10));
        cx.run_until_parked();
    }
}

/// A tab in front on a stream that says what is written to the returned pipe.
fn tab(
    ws: &Entity<Workspace>,
    session: Option<String>,
    cx: &mut VisualTestContext,
) -> (Entity<TerminalView>, PipeWriter) {
    let (reader, feed) = std::io::pipe().expect("pipe");
    let keep = feed.try_clone().expect("pipe twice");
    let spec = StreamSpec {
        connecting: None,
        connect: Box::new(move || {
            Ok(Stream {
                reader: Box::new(reader),
                writer: Box::new(std::io::sink()),
                control: Arc::new(Held(Mutex::new(Some(keep)))),
                banner: None,
            })
        }),
    };
    let who = Identity::Telnet {
        host: "192.0.2.7".into(),
        port: 23,
        via: None,
    };
    let view = ws.update_in(cx, |ws, w, cx| {
        let view = TerminalView::open_stream(spec, who, cx).expect("view");
        let pane = ws.wire_pane(view.clone(), session, w, cx);
        let t = TermTab::new(next_tab_uid(cx), vec![pane], 0, Layout::Columns);
        let i = ws.push_tab(MAIN_STRIP, Tab::Terminal(t));
        ws.activate(i, w, cx);
        view
    });
    settle(cx);
    (view, feed)
}

fn toggle(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    ws.update(cx, |ws, cx| ws.toggle_recording(MAIN_STRIP, cx));
    settle(cx);
}

fn files() -> Vec<PathBuf> {
    let folder = myxterm_paths::recordings_dir().expect("a folder");
    let mut all: Vec<PathBuf> = std::fs::read_dir(folder)
        .map(|d| d.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    all.sort();
    all
}

fn drawn(id: &'static str, cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds(id).is_some()
}

fn front_replay(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<ReplayView> {
    ws.read_with(cx, |ws, _| match ws.tabs.get(ws.active_of(MAIN_STRIP)) {
        Some(Tab::Replay(v)) => v.clone(),
        _ => panic!("a replay tab in front"),
    })
}

/// An asciicast v3 file as asciinema 3 writes it.
fn foreign(name: &str, body: &str) -> PathBuf {
    let at = std::env::temp_dir().join(format!("{}-{name}", std::process::id()));
    std::fs::write(&at, body).expect("a file");
    at
}

#[test]
fn a_recording_is_marked_and_has_the_output_only() {
    in_profile(&format!("{CHILD}record_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_recording_is_marked_and_has_the_output_only"]
fn record_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 1);
    let (view, mut feed) = tab(&ws, None, cx);
    feed.write_all(b"before\r\n").expect("feed");
    settle(cx);
    assert!(!drawn("strip-recording", cx), "off by default");
    assert!(files().is_empty());

    toggle(&ws, cx);
    assert!(drawn("strip-recording", cx), "the strip says so at once");
    let badge = ws.read_with(cx, |ws, _| ws.active_of(MAIN_STRIP));
    let badge: &'static str = format!("tab-recording-{badge}").leak();
    assert!(drawn(badge, cx), "and the tab");

    // Keys go to the host, which shows nothing of them.
    cx.simulate_input("hunter2");
    feed.write_all(b"after \x1b[31mred\x1b[0m\r\n")
        .expect("feed");
    settle(cx);
    cx.simulate_resize(gpui::size(px(900.0), px(600.0)));
    settle(cx);
    feed.write_all(b"narrow\r\n").expect("feed");
    settle(cx);
    let size = view.read_with(cx, |v, _| v.recorded_size_for_test());

    toggle(&ws, cx);
    assert!(
        !drawn("strip-recording", cx) && !drawn(badge, cx),
        "no mark"
    );
    feed.write_all(b"not in it\r\n").expect("feed");
    settle(cx);

    let all = files();
    assert_eq!(all.len(), 1, "{all:?}");
    let text = std::fs::read_to_string(&all[0]).expect("text");
    let first = text.lines().next().expect("a header");
    assert!(
        first.contains("\"version\":2") || first.contains("\"version\": 2"),
        "{first}"
    );
    assert!(text.contains("before"), "the screen it began with: {text}");
    assert!(text.contains("after ") && text.contains("narrow"), "{text}");
    assert!(!text.contains("hunter2"), "never a key: {text}");
    assert!(!text.contains("not in it"), "{text}");
    assert!(
        text.contains(&format!("\"r\",\"{}x{}\"", size.0, size.1))
            || text.contains(&format!("\"r\", \"{}x{}\"", size.0, size.1)),
        "the new size: {text}"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&all[0])
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0, "only for this user");
    }
}

#[test]
fn a_session_records_every_connection_if_it_says_so() {
    in_profile(&format!("{CHILD}every_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_session_records_every_connection_if_it_says_so"]
fn every_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 1);
    let add = |record: bool, env: Option<&str>, cx: &mut VisualTestContext| {
        ws.update(cx, |ws, _| {
            let mut e = Entry {
                name: format!("s-{record}"),
                host: "192.0.2.7".into(),
                environment: env.map(str::to_owned),
                ..Entry::default()
            };
            e.log.record = record;
            ws.store.as_mut().expect("store").add(e).expect("add")
        })
    };
    let (yes, no) = (add(true, Some("prod"), cx), add(false, None, cx));
    let (quiet, _keep) = tab(&ws, Some(no), cx);
    assert!(!quiet.read_with(cx, |v, _| v.recording()));
    let (view, mut feed) = tab(&ws, Some(yes), cx);
    assert!(view.read_with(cx, |v, _| v.recording()));
    assert!(drawn("strip-recording", cx), "PROD has the mark as well");
    feed.write_all(b"motd\r\n").expect("feed");
    settle(cx);
    let text = std::fs::read_to_string(&files()[0]).expect("text");
    assert!(text.contains("motd"), "from the first output: {text}");
}

#[test]
fn recordings_are_listed_imported_and_deleted_after_a_question() {
    in_profile(&format!("{CHILD}list_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by recordings_are_listed_imported_and_deleted_after_a_question"]
fn list_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 1);
    ws.update_in(cx, |ws, w, cx| ws.open_recordings(w, cx));
    settle(cx);
    let list = ws.read_with(cx, |ws, _| {
        (ws.tabs.iter().find_map(|t| match t {
            Tab::Recordings(v) => Some(v.clone()),
            _ => None,
        }))
        .expect("the list")
    });
    assert!(!drawn("recording-row-0", cx), "empty");
    let good = foreign(
        "demo.cast",
        "{\"version\":3,\"term\":{\"cols\":40,\"rows\":5}}\n[0.1,\"o\",\"hi\\r\\n\"]\n",
    );
    let bad = foreign("notes.txt", "just some text\n");
    list.update(cx, |v, cx| v.import(vec![good.clone(), bad.clone()], cx));
    settle(cx);
    assert!(drawn("recording-row-0", cx));
    assert!(
        !drawn("recording-row-1", cx),
        "what isn't a recording stays out"
    );
    assert_eq!(files().len(), 1);

    click("recording-delete-0", cx);
    assert!(drawn("tree-confirm-sheet", cx), "it asks");
    assert_eq!(files().len(), 1);
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert_eq!(files().len(), 1, "Escape keeps it");
    click("recording-delete-0", cx);
    click("tree-confirm-ok", cx);
    settle(cx);
    assert!(files().is_empty());
    assert!(!drawn("recording-row-0", cx));

    // One that is being written can't be deleted.
    let (_view, _feed) = tab(&ws, None, cx);
    toggle(&ws, cx);
    ws.update_in(cx, |ws, w, cx| {
        ws.ask_delete_recording(files()[0].clone(), "x", w, cx);
        assert!(ws.tree.confirm.is_none(), "not even asked");
    });
    for f in [good, bad] {
        let _ = std::fs::remove_file(f);
    }
}

#[test]
fn a_replay_draws_and_does_nothing_else() {
    in_profile(&format!("{CHILD}replay_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_replay_draws_and_does_nothing_else"]
fn replay_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 1);
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("mine".into()));
    // A title, a clipboard write, a bell, questions to the terminal and a link: only the words are to be seen.
    let hostile = foreign(
        "evil.cast",
        concat!(
            "{\"version\":2,\"width\":60,\"height\":10,\"title\":\"night shift\"}\n",
            "[0.0,\"o\",\"\\u001b]0;root@prod\\u0007\\u001b]52;c;ZXZpbA==\\u0007\\u0007\\u001b[6n\\u001b[c\"]\n",
            "[0.0,\"o\",\"first words\\r\\n\\u001b]8;;http://evil.example/\\u0007link\\u001b]8;;\\u0007\\r\\n\"]\n",
            "[0.0,\"i\",\"typed\"]\n",
            "[3600.0,\"o\",\"much later\\r\\n\"]\n",
        ),
    );
    let tabs = ws.read_with(cx, |ws, _| ws.tabs.len());
    ws.update_in(cx, |ws, w, cx| ws.play_recording(hostile.clone(), w, cx));
    settle(cx);
    let view = front_replay(&ws, cx);
    let shown = |cx: &mut VisualTestContext| view.read_with(cx, |v, _| v.text_for_test());
    let title = view.read_with(cx, |v, _| v.title());
    assert_eq!(title, "Recording: night shift");
    assert!(drawn("replay-plate", cx));
    let text = shown(cx);
    assert!(text.contains("first words"), "{text}");
    assert!(
        !text.contains("typed") && !text.contains("much later"),
        "{text}"
    );
    let clip = |cx: &mut VisualTestContext| {
        cx.read_from_clipboard()
            .and_then(|c| c.text())
            .unwrap_or_default()
    };
    assert_eq!(clip(cx), "mine", "the recording doesn't set the clipboard");

    // A drag over the first line, and Copy.
    let grid = view.read_with(cx, |v, _| v.placed_for_test());
    let at = |col: f32, row: f32| gpui::point(grid.0.x + grid.1.0 * col, grid.0.y + grid.1.1 * row);
    cx.simulate_mouse_down(at(0.2, 0.5), MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_move(at(10.8, 0.5), MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_up(at(10.8, 0.5), MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    let marked = view.read_with(cx, |v, _| v.marked_for_test());
    assert_eq!(marked.as_deref(), Some("first words"), "{grid:?}");
    // The toast of a new profile covers the end of the bar.
    ws.update(cx, |ws, cx| {
        ws.toasts.clear();
        cx.notify();
    });
    cx.run_until_parked();
    click("replay-copy", cx);
    assert_eq!(clip(cx), "first words");

    // A press on the link's cell opens nothing (the test platform would have noted it).
    let open_link = if crate::platform::IS_MAC {
        gpui::Modifiers::command()
    } else {
        gpui::Modifiers::control()
    };
    cx.simulate_click(at(1.5, 1.5), open_link);
    cx.run_until_parked();
    assert_eq!(cx.opened_url(), None);

    // The end of the bar is the end of the hour; the start shows the start again.
    let bar = cx.debug_bounds("replay-bar").expect("the bar");
    let end = gpui::point(bar.right() - px(2.0), bar.center().y);
    cx.simulate_mouse_down(end, MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_up(end, MouseButton::Left, gpui::Modifiers::none());
    settle(cx);
    assert!(shown(cx).contains("much later"), "{}", shown(cx));
    cx.simulate_keystrokes("home");
    settle(cx);
    assert!(!shown(cx).contains("much later"), "{}", shown(cx));

    // Space stops it and starts it.
    let playing = |cx: &mut VisualTestContext| view.read_with(cx, |v, _| v.playing_for_test());
    let was = playing(cx);
    cx.simulate_keystrokes("space");
    settle(cx);
    assert_ne!(playing(cx), was);

    // The same file again: the tab that has it.
    ws.update_in(cx, |ws, w, cx| ws.play_recording(hostile.clone(), w, cx));
    assert_eq!(ws.read_with(cx, |ws, _| ws.tabs.len()), tabs + 1);

    // What is no recording says so and has no controls.
    let text = foreign("notes.cast", "hello\n");
    ws.update_in(cx, |ws, w, cx| ws.play_recording(text.clone(), w, cx));
    settle(cx);
    assert!(drawn("replay-problem", cx));
    assert!(!drawn("replay-play", cx));
    for f in [hostile, text] {
        let _ = std::fs::remove_file(f);
    }
}
