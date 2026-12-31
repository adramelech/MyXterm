//! Another server in the left half of the Commander (SFTP-112).

use super::*;
use crate::file_conn::TestRelay;
use gpui::{TestAppContext, VisualTestContext};
use myxterm_files::Event;

const LEFT: &str = "root@left.example";
const RIGHT: &str = "ops@right.example";

struct Two<'a> {
    v: Entity<CommanderView>,
    left: Entity<FileConn>,
    right: Entity<FileConn>,
    cx: &'a mut VisualTestContext,
}

fn entry(name: &str, is_dir: bool) -> FileEntry {
    FileEntry {
        name: name.into(),
        is_dir,
        is_symlink: false,
        size: 10,
        mtime: None,
        permissions: None,
    }
}

/// A Commander on `RIGHT` with `LEFT` in its left half, each in a folder with a file and a folder.
fn two<'a>(cx: &'a mut TestAppContext, left: Option<&str>, right: Option<&str>) -> Two<'a> {
    let root = std::env::temp_dir().join("myxterm-commander-guest-unused");
    let conn = |label: &str, env: Option<&str>, cx: &mut Context<CommanderView>| {
        let (label, env, root) = (label.to_owned(), env.map(str::to_owned), root.clone());
        cx.new(|_| FileConn::for_test(&label, env, Conn::Ready, root))
    };
    let mut conns = None;
    let (v, cx) = cx.add_window_view(|_, cx| {
        let (l, r) = (conn(LEFT, left, cx), conn(RIGHT, right, cx));
        let mut v = CommanderView::new(r.clone(), WeakEntity::new_invalid(), "tab".into(), cx);
        v.sync_state(cx);
        v.set_guest(
            l.clone(),
            WeakEntity::new_invalid(),
            "left tab".into(),
            true,
            cx,
        );
        conns = Some((l, r));
        v
    });
    let (left, right) = conns.expect("made");
    let t = Two { v, left, right, cx };
    t.v.update_in(t.cx, |v, window, cx| {
        for (side, dir) in [(Side::Local, "/srv/left"), (Side::Remote, "/srv/right")] {
            let list = &mut v.panel_mut(side).list;
            list.set_listing(
                dir.into(),
                vec![entry("logs", true), entry("app.conf", false)],
                None,
            );
            let row = list.position_of("app.conf").expect("listed");
            list.select(row);
        }
        v.set_active(Side::Local, window, cx);
    });
    t.cx.run_until_parked();
    t
}

impl Two<'_> {
    fn on(&mut self, side: Side) {
        self.v
            .update_in(self.cx, |v, window, cx| v.set_active(side, window, cx));
        self.cx.run_until_parked();
    }

    fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.cx.run_until_parked();
    }

    fn card(&self) -> Option<String> {
        self.v.read_with(self.cx, |v, _| v.card_text_for_test())
    }

    /// What was asked of each server: copies from the other one into it.
    fn relays(&self) -> [Vec<TestRelay>; 2] {
        [&self.left, &self.right].map(|c| c.read_with(self.cx, |c, _| c.test_relays.clone()))
    }
}

fn copied(from: &str, path: &str, into: &str) -> TestRelay {
    let item = (path.into(), "app.conf".into(), 10);
    (from.into(), vec![item], into.into())
}

#[gpui::test]
fn a_copy_goes_from_one_server_to_the_other_in_both_directions(cx: &mut TestAppContext) {
    let t = &mut two(cx, None, None);
    t.keys("f5");
    let card = t.card().expect("a question");
    assert!(card.contains(LEFT) && card.contains(RIGHT), "{card}");
    assert!(card.contains("never its disk"), "{card}");
    t.keys("enter");
    let right = copied(LEFT, "/srv/left/app.conf", "/srv/right");
    assert_eq!(t.relays(), [vec![], vec![right.clone()]]);

    t.on(Side::Remote);
    t.keys("f5 enter");
    let left = copied(RIGHT, "/srv/right/app.conf", "/srv/left");
    assert_eq!(t.relays(), [vec![left], vec![right]]);
    for c in [&t.left, &t.right] {
        t.cx.read(|cx| {
            let c = c.read(cx);
            assert!(c.test_downloads.is_empty(), "nothing for this computer");
        });
    }
}

/// PROD on either side is named; into PROD nothing runs on the first press.
#[gpui::test]
fn into_prod_it_takes_two_presses_and_both_servers_are_named(cx: &mut TestAppContext) {
    let t = &mut two(cx, Some("lab"), Some("prod"));
    t.keys("f5");
    let card = t.card().expect("a question");
    assert!(card.contains(LEFT) && card.contains(RIGHT), "{card}");
    t.keys("enter");
    assert!(t.card().is_some(), "Enter has no default on PROD");
    t.keys("tab tab enter");
    assert!(t.card().is_some(), "the first press only arms");
    assert_eq!(t.relays(), [vec![], vec![]]);
    t.keys("enter");
    assert_eq!(t.relays()[1].len(), 1);
    assert!(t.v.read_with(t.cx, |v, _| v.is_prod()), "the tab is PROD");
}

#[gpui::test]
fn a_prod_server_on_the_left_makes_the_tab_prod(cx: &mut TestAppContext) {
    let t = &mut two(cx, Some("prod"), Some("lab"));
    let env = t.v.read_with(t.cx, |v, _| v.environment());
    assert!(env.is_some_and(|e| myxterm_sessions::is_prod_env(&e)));
}

#[gpui::test]
fn moving_between_servers_is_refused_with_the_reason(cx: &mut TestAppContext) {
    let t = &mut two(cx, None, None);
    t.keys("f6");
    assert!(t.card().is_none());
    let notice = t.v.read_with(t.cx, |v, _| v.notice_text());
    assert!(notice.is_some_and(|n| n.contains("copy")));
}

/// The left half works on its own server, never on this computer.
#[gpui::test]
fn the_left_half_looks_and_edits_on_its_own_server(cx: &mut TestAppContext) {
    let t = &mut two(cx, None, None);
    let (left, seen) = (t.left.clone(), Rc::new(Cell::new(0)));
    let count = seen.clone();
    t.cx.update(|_, cx| {
        cx.subscribe(&t.v, move |_, ev: &CommanderEvent, _| {
            let (CommanderEvent::Look(place, path) | CommanderEvent::Edit(place, path)) = ev else {
                panic!("asked for something else")
            };
            assert!(matches!(place, FilePlace::Remote(fc) if *fc == left));
            assert_eq!(path, "/srv/left/app.conf");
            count.set(count.get() + 1);
        })
        .detach();
    });
    t.keys("f3");
    t.on(Side::Local);
    t.keys("f4");
    assert_eq!(seen.get(), 2);
    t.keys("f8");
    let card = t.card().expect("a question");
    assert!(card.contains(LEFT) && !card.contains("Trash"), "{card}");
}

#[gpui::test]
fn this_computer_comes_back_with_its_folder(cx: &mut TestAppContext) {
    let t = &mut two(cx, None, None);
    let v = &t.v;
    assert_eq!(
        v.read_with(t.cx, |v, _| v.label_for_test(Side::Local)),
        LEFT
    );
    let title = v.read_with(t.cx, |v, _| v.title());
    assert!(title.contains(LEFT) && title.contains(RIGHT), "{title}");
    t.keys("f5");
    assert!(t.card().is_some());
    t.v.update(t.cx, |v, cx| v.show_this_computer(cx));
    t.cx.run_until_parked();
    assert!(t.card().is_none(), "its question went with it");
    t.v.read_with(t.cx, |v, _| {
        assert_eq!(v.label_for_test(Side::Local), this_computer());
        assert!(v.guest().is_none());
        assert_ne!(v.local.list.path, "/srv/left");
    });
}

/// The two servers count their transfers apart: a question of the left one is answered there, and names both.
#[gpui::test]
fn a_question_is_answered_on_the_server_it_is_about(cx: &mut TestAppContext) {
    let t = &mut two(cx, None, None);
    let ask = |id| Event::Conflict {
        id,
        name: "f".into(),
        upload: true,
        target: "/srv/left/f".into(),
        local_size: 1,
        local_mtime: None,
        remote_size: 2,
        remote_mtime: None,
        folder: None,
        two_steps: false,
    };
    for c in [t.left.clone(), t.right.clone()] {
        c.update(t.cx, |c, cx| {
            let m = &mut c.transfers;
            m.started(vec![(1, "f".into(), 1)], true, Mode::Copy, "/srv".into());
            m.on_event(&ask(1));
            cx.notify();
        });
    }
    t.cx.run_until_parked();
    let first = t.v.read_with(t.cx, |v, _| v.ask_of);
    let open = |t: &mut Two| {
        [&t.left, &t.right].map(|c| c.read_with(t.cx, |c, _| c.transfers.conflicts.len()))
    };
    assert_eq!(open(t), [1, 1]);
    // A key that comes with the question was meant for something else.
    t.keys("escape");
    assert_eq!(open(t), [1, 1]);
    (t.cx.executor()).advance_clock(2 * crate::auth_card::TYPE_AHEAD_GRACE);
    t.keys("escape");
    let left_over = open(t);
    assert_eq!(
        left_over.iter().sum::<usize>(),
        1,
        "one question, one answer"
    );
    let answered = usize::from(first == Side::Remote);
    assert_eq!(left_over[answered], 0);
    t.cx.run_until_parked();
    let now = t.v.read_with(t.cx, |v, _| v.ask_of);
    assert_eq!(now, first.other(), "then the other server's");
}

/// A drag of a server's files out of the window (SFTP-108) downloads from the server of the half it started in, also when
/// that half shows something else by the time the system asks.
#[gpui::test]
fn a_drag_out_belongs_to_the_server_of_its_half(cx: &mut TestAppContext) {
    use crate::drag_host::fake::FakeOs;
    use crate::drag_out::{Answer, DragOutBackend, OsEvent};
    use gpui::point;
    use std::cell::RefCell;

    let t = &mut two(cx, None, None);
    let os = Rc::new(FakeOs {
        hands_off: true,
        ..FakeOs::default()
    });
    let backend: Rc<dyn DragOutBackend> = os.clone();
    let outside = point(px(-30.0), px(120.0));
    t.v.update_in(t.cx, |v, window, cx| {
        v.out.backend = backend;
        let drag = DraggedFiles {
            side: Side::Local,
            dir: "/srv/left".into(),
            names: vec!["app.conf".into()],
        };
        v.dragged(&drag, window, cx);
        v.drag_moved(outside, window, cx);
        v.show_this_computer(cx);
    });
    assert_eq!(os.begun.borrow().len(), 1);
    assert_eq!(os.begun.borrow()[0][0].remote_name, "app.conf");
    let answer: Rc<RefCell<Option<Answer>>> = Rc::default();
    let told = answer.clone();
    let here = std::env::temp_dir();
    (os.tx.borrow().as_ref().expect("a drag"))
        .unbounded_send(OsEvent::Write {
            index: 0,
            dir: here.clone(),
            done: Box::new(move |a| *told.borrow_mut() = Some(a)),
        })
        .expect("sent");
    t.cx.run_until_parked();
    let downloads = |fc: &Entity<FileConn>, cx: &VisualTestContext| {
        fc.read_with(cx, |c, _| c.test_downloads.clone())
    };
    let asked = downloads(&t.left, t.cx);
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].0[0].0, "/srv/left/app.conf");
    assert_eq!(asked[0].1, here);
    assert!(downloads(&t.right, t.cx).is_empty());
    // The left half shows this computer by now; the end of the download is heard all the same.
    t.left.update(t.cx, |_, cx| {
        cx.emit(ConnEvent::TransferEnded(crate::file_conn::Ended {
            id: 10_001,
            upload: false,
            dir: String::new(),
            last_into_dir: false,
            ok: true,
            error: None,
            cancelled: false,
        }))
    });
    t.cx.run_until_parked();
    assert_eq!(*answer.borrow(), Some(Answer::Done));
}

/// Files of this computer stay in the Commander; a release outside that nobody took says how to copy instead.
#[gpui::test]
fn a_drag_nobody_takes_says_how_to_copy(cx: &mut TestAppContext) {
    use crate::drag_out::{DragOutBackend, NoOsDrag};
    use gpui::point;

    let t = &mut two(cx, None, None);
    let backend: Rc<dyn DragOutBackend> = Rc::new(NoOsDrag);
    t.v.update(t.cx, |v, _| v.out.backend = backend);
    // Drawn last, so these are the rows of the right half: 0 `..`, 1 logs, 2 app.conf.
    let at = (t.cx.debug_bounds("file-row-2").expect("drawn")).center();
    t.cx.simulate_mouse_move(at, None, Modifiers::none());
    t.cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    let moved = point(at.x + px(12.0), at.y + px(3.0));
    t.cx.simulate_mouse_move(moved, MouseButton::Left, Modifiers::none());
    let outside = point(px(-30.0), px(120.0));
    t.cx.simulate_mouse_move(outside, MouseButton::Left, Modifiers::none());
    t.cx.simulate_mouse_up(outside, MouseButton::Left, Modifiers::none());
    t.cx.run_until_parked();
    let notice =
        t.v.read_with(t.cx, |v, _| v.notice.clone())
            .expect("a notice");
    assert!(notice.contains("F5 copies"), "{notice}");

    t.v.update_in(t.cx, |v, window, cx| {
        v.show_this_computer(cx);
        let drag = DraggedFiles {
            side: Side::Local,
            dir: v.local.list.path.clone(),
            names: vec!["x".into()],
        };
        v.dragged(&drag, window, cx);
        assert!(v.out.gesture.is_none(), "this computer's files don't leave");
    });
}
