//! F3 and F4 in the Commander (SFTP-111): which file, of which side, or why not.

use super::*;
use gpui::{TestAppContext, VisualTestContext};
use std::cell::RefCell;

struct Open<'a> {
    v: Entity<CommanderView>,
    asked: Rc<RefCell<Vec<String>>>,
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

fn open(cx: &mut TestAppContext, conn: Conn) -> Open<'_> {
    let root = std::env::temp_dir().join("myxterm-commander-files-unused");
    let (v, cx) = cx.add_window_view(|_, cx| {
        let fc = cx.new(|_| FileConn::for_test("ops@files.example", None, conn, root));
        let mut v = CommanderView::new(fc, WeakEntity::new_invalid(), "tab".into(), cx);
        v.sync_state(cx);
        v
    });
    let asked = Rc::new(RefCell::new(Vec::new()));
    let seen = asked.clone();
    cx.update(|_, cx| {
        cx.subscribe(&v, move |_, ev: &CommanderEvent, _| {
            let (what, place, path) = match ev {
                CommanderEvent::PickServer => {
                    return seen.borrow_mut().push("pick".into());
                }
                CommanderEvent::Compare(files) => {
                    let two = files.each_ref().map(|(p, path)| match p {
                        FilePlace::Local => format!("here {path}"),
                        FilePlace::Remote(_) => format!("there {path}"),
                    });
                    return seen.borrow_mut().push(two.join(" | "));
                }
                CommanderEvent::Look(p, path) => ("look", p, path),
                CommanderEvent::Edit(p, path) => ("edit", p, path),
            };
            let place = match place {
                FilePlace::Local => "local",
                FilePlace::Remote(_) => "remote",
            };
            seen.borrow_mut().push(format!("{what} {place} {path}"));
        })
        .detach();
    });
    cx.run_until_parked();
    Open { v, asked, cx }
}

impl Open<'_> {
    /// `key` with the cursor on `name` in a folder of `side`: what was asked for, and what the Commander says.
    fn press(&mut self, side: Side, name: &str, key: &str) -> (Vec<String>, Option<String>) {
        let dir = match side {
            Side::Local if cfg!(windows) => "C:\\work",
            _ => "/srv",
        };
        self.v.update_in(self.cx, |v, window, cx| {
            let list = &mut v.panel_mut(side).list;
            list.set_listing(
                dir.into(),
                vec![entry("logs", true), entry("app.conf", false)],
                None,
            );
            let row = list.position_of(name).expect("listed");
            list.select(row);
            v.set_active(side, window, cx);
        });
        self.cx.run_until_parked();
        self.cx.simulate_keystrokes(key);
        self.cx.run_until_parked();
        let notice = self.v.read_with(self.cx, |v, _| v.notice.clone());
        (self.asked.take(), notice)
    }
}

#[gpui::test]
fn f3_and_f4_take_the_file_of_the_side_with_the_keyboard(cx: &mut TestAppContext) {
    let o = &mut open(cx, Conn::Ready);
    let here = Path::new(if cfg!(windows) { "C:\\work" } else { "/srv" }).join("app.conf");
    for (key, what) in [("f3", "look"), ("f4", "edit")] {
        let there = format!("{what} remote /srv/app.conf");
        assert_eq!(o.press(Side::Remote, "app.conf", key), (vec![there], None));
        let here = format!("{what} local {}", here.display());
        assert_eq!(o.press(Side::Local, "app.conf", key), (vec![here], None));
        let (asked, notice) = o.press(Side::Remote, "logs", key);
        assert!(asked.is_empty() && notice.is_some(), "a folder");
    }
}

/// Without SFTP a file can't be replaced safely: it can only be looked at.
#[gpui::test]
fn over_scp_a_file_is_only_looked_at(cx: &mut TestAppContext) {
    let o = &mut open(cx, Conn::Scp("no SFTP".into()));
    assert_eq!(o.press(Side::Remote, "app.conf", "f3").0.len(), 1);
    let (asked, notice) = o.press(Side::Remote, "app.conf", "f4");
    assert!(asked.is_empty() && notice.is_some_and(|n| n.contains("SFTP")));
    assert_eq!(o.press(Side::Local, "app.conf", "f4").0.len(), 1);
}

/// Shift+F3 compares with the file of the same name in the other half; without one, with the one selected there.
#[gpui::test]
fn two_files_are_compared_the_left_half_on_the_left(cx: &mut TestAppContext) {
    let mut o = open(cx, Conn::Ready);
    let dir = if cfg!(windows) { "C:\\work" } else { "/work" };
    let here = |name: &str| (Path::new(dir).join(name)).display().to_string();
    let left = |o: &mut Open<'_>, names: &[&str], on: usize| {
        let files: Vec<FileEntry> = names.iter().map(|n| entry(n, false)).collect();
        o.v.update(o.cx, |v, _| {
            v.local.list.set_listing(dir.into(), files, None);
            if let Some(row) = names.get(on).and_then(|n| v.local.list.position_of(n)) {
                v.local.list.select(row);
            }
        });
    };
    left(&mut o, &["a.txt", "app.conf"], 0);
    let (asked, notice) = o.press(Side::Remote, "app.conf", "shift-f3");
    let twin = format!("here {} | there /srv/app.conf", here("app.conf"));
    assert_eq!((asked, notice), (vec![twin], None));
    left(&mut o, &["other.conf"], 0);
    let (asked, _) = o.press(Side::Remote, "app.conf", "shift-f3");
    let other = format!("here {} | there /srv/app.conf", here("other.conf"));
    assert_eq!(asked, vec![other]);
    // Nothing to compare with: it says so, and names the file.
    left(&mut o, &[], 0);
    let (asked, notice) = o.press(Side::Remote, "app.conf", "shift-f3");
    assert!(asked.is_empty());
    assert!(notice.is_some_and(|n| n.contains("app.conf")));
}
