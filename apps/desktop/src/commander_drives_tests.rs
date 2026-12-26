//! The Commander's list of drives in a real window, with drives that are made up: the same on every system.

use super::*;
use gpui::{Entity, TestAppContext, VisualTestContext};
use myxterm_files::drives::{DriveSource, Kind, PLACE};
use myxterm_files::local::{LocalError, LocalListing};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

fn bits(letters: &str) -> u32 {
    letters.bytes().fold(0, |m, l| m | 1 << (l - b'A'))
}

/// `C:` a disk with one folder and one file, `D:` an empty CD drive, `Z:` a network drive that never names itself.
struct Fake(AtomicU32);

impl DriveSource for Fake {
    fn letters(&self) -> u32 {
        self.0.load(Ordering::SeqCst)
    }
    fn kind(&self, letter: char) -> Kind {
        match letter {
            'C' => Kind::Disk,
            'D' => Kind::Cd,
            _ => Kind::Network,
        }
    }
    fn label(&self, letter: char) -> Option<String> {
        if letter == 'Z' {
            std::thread::sleep(Duration::from_secs(2));
        }
        (letter != 'D').then(|| "Data".into())
    }
    fn list_folder(&self, path: &Path) -> Result<LocalListing, LocalError> {
        let p = path.display().to_string();
        let gone = !myxterm_files::drives::letter_of(&p)
            .is_some_and(|l| self.letters() & bits(&l.to_string()) != 0);
        if gone || p.starts_with('D') {
            return Err(LocalError::Other(format!("{p}: not ready")));
        }
        let entry = |name: &str, is_dir| FileEntry {
            name: name.into(),
            is_dir,
            is_symlink: false,
            size: 0,
            mtime: None,
            permissions: None,
        };
        Ok(LocalListing {
            path: path.to_path_buf(),
            entries: vec![entry("work", true), entry("note.txt", false)],
            truncated: false,
            unnamed: 0,
        })
    }
}

struct Open<'a> {
    v: Entity<CommanderView>,
    fake: Arc<Fake>,
    cx: &'a mut VisualTestContext,
}

fn open(cx: &mut TestAppContext) -> Open<'_> {
    let fake = Arc::new(Fake(AtomicU32::new(bits("CDZ"))));
    let drives = Drives::new(fake.clone(), Duration::from_millis(50));
    let root = std::env::temp_dir().join("myxterm-drives-ui-unused");
    let (v, cx) = cx.add_window_view(|_, cx| {
        let fc = cx.new(|_| FileConn::for_test("ops@files.example", None, Conn::Ready, root));
        let mut v = CommanderView::new(fc, WeakEntity::new_invalid(), "tab".into(), cx);
        v.set_drives_for_test(drives);
        v.sync_state(cx);
        v
    });
    cx.run_until_parked();
    let h = v.read_with(cx, |v, _| v.local_focus_for_test());
    cx.update(|window, cx| window.focus(&h, cx));
    cx.run_until_parked();
    Open { v, fake, cx }
}

impl Open<'_> {
    fn go(&mut self, path: &str) {
        let path = PathBuf::from(path);
        self.v
            .update(self.cx, |v, cx| v.go_local_for_test(&path, cx));
        self.cx.run_until_parked();
    }
    fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.cx.run_until_parked();
    }
    fn path(&self) -> String {
        self.v.read_with(self.cx, |v, _| v.local.list.path.clone())
    }
    fn cursor(&self) -> Option<String> {
        self.v.read_with(self.cx, |v, _| {
            v.local.list.selected_entry().map(|e| e.name.clone())
        })
    }
    fn caption(&self, drive: &str) -> String {
        self.v.read_with(self.cx, |v, _| {
            v.local.list.captions.as_ref().expect("drives")[drive].clone()
        })
    }
    fn refused(&mut self) {
        self.v.update(self.cx, |v, _| {
            assert_eq!(v.notice.take().as_deref(), Some(drives_refusal()));
            assert!(v.card.is_none() && v.edit.is_none());
        });
    }
}

#[gpui::test]
fn up_from_a_drive_root_leads_to_the_drives(cx: &mut TestAppContext) {
    let mut o = open(cx);
    o.go(r"C:\");
    assert!(
        o.v.read_with(o.cx, |v, _| v.local.list.has_parent),
        "a root has an up row"
    );
    o.keys("backspace");
    assert_eq!(o.path(), PLACE);
    assert_eq!(o.cursor().as_deref(), Some("C:"));
    assert_eq!(o.v.read_with(o.cx, |v, _| v.local_names()).len(), 3);
    assert_eq!(o.caption("C:"), "Data · Local disk");
    assert_eq!(o.caption("D:"), "CD or DVD drive");
    assert_eq!(o.caption("Z:"), "Network drive", "not waited for");
    o.keys("backspace");
    assert_eq!(o.path(), PLACE, "nothing above");
    o.keys("enter");
    assert_eq!(o.path(), r"C:\");
    assert_eq!(
        o.v.read_with(o.cx, |v, _| v.local_path_crumbs()[0].1.clone()),
        PLACE
    );
    // A share's root too, with the cursor on the drive one came from.
    o.keys("backspace");
    o.keys("z enter");
    assert_eq!(o.path(), r"Z:\");
    o.v.update(o.cx, |v, _| v.local.list.path = r"\\nas\share\".into());
    o.keys("backspace");
    assert_eq!(o.path(), PLACE);
    assert_eq!(o.cursor().as_deref(), Some("Z:"));
}

#[gpui::test]
fn nothing_acts_on_the_list_of_drives(cx: &mut TestAppContext) {
    let mut o = open(cx);
    o.go(PLACE);
    for key in ["f5", "f6", "f7", "f8", "f2", "space", "shift-f2"] {
        o.keys(key);
        o.refused();
    }
    // As a target: from the server's side.
    o.v.update_in(o.cx, |v, window, cx| {
        let e = FileEntry {
            name: "a.txt".into(),
            is_dir: false,
            is_symlink: false,
            size: 1,
            mtime: None,
            permissions: None,
        };
        v.remote
            .list
            .set_listing("/srv".into(), vec![e.clone()], None);
        v.begin_transfer(
            OpKind::Copy,
            Side::Remote,
            vec![e.clone()],
            None,
            window,
            cx,
        );
    });
    o.refused();
    o.v.update_in(o.cx, |v, window, cx| {
        let files = DraggedFiles {
            side: Side::Remote,
            dir: "/srv".into(),
            names: vec!["a.txt".into()],
        };
        v.drop_files(Side::Local, Some("C:".into()), &files, window, cx);
    });
    o.refused();
    o.v.update(o.cx, |v, cx| {
        v.active = Side::Local;
        assert!(!v.draggable(Side::Local));
        for cmd in [Cmd::Copy, Cmd::Move, Cmd::MakeDir, Cmd::Delete] {
            assert_eq!(v.bar_refusal(cmd, cx), Some(drives_refusal()), "{cmd:?}");
        }
    });
}

#[gpui::test]
fn a_drive_that_cant_be_read_leads_back_to_the_list(cx: &mut TestAppContext) {
    let mut o = open(cx);
    o.go(PLACE);
    o.keys("d enter");
    assert_eq!(o.path(), PLACE);
    assert_eq!(o.cursor().as_deref(), Some("D:"));
    assert_eq!(
        o.v.read_with(o.cx, |v, _| v.notice_text()).as_deref(),
        Some(r"D:\: not ready")
    );
    // A drive that vanishes while one of its folders is shown.
    o.keys("z enter");
    assert_eq!(o.path(), r"Z:\");
    o.fake.0.store(bits("CD"), Ordering::SeqCst);
    o.go(r"Z:\work");
    assert_eq!(o.path(), PLACE);
    assert_eq!(o.v.read_with(o.cx, |v, _| v.local_names()), ["C:", "D:"]);
}

#[gpui::test]
fn the_path_field_takes_a_drive(cx: &mut TestAppContext) {
    let mut o = open(cx);
    for typed in ["c:", r"C:\"] {
        o.go(PLACE);
        o.v.update_in(o.cx, |v, window, cx| {
            let f = Field::new(typed, "", cx);
            v.begin_edit(Edit::Path(Side::Local, f), window, cx);
        });
        o.keys("enter");
        assert_eq!(o.path(), r"C:\", "{typed}");
    }
}

/// SFTP-103: the marks are what F5 then copies; hidden items get none, and a cut list is refused.
#[gpui::test]
fn comparing_marks_what_the_other_side_lacks_and_copies_nothing(cx: &mut TestAppContext) {
    let mut o = open(cx);
    let file = |name: &str, size, mtime| FileEntry {
        name: name.into(),
        is_dir: false,
        is_symlink: false,
        size,
        mtime: Some(mtime),
        permissions: None,
    };
    o.v.update(o.cx, |v, _| {
        let here = vec![file("a", 1, 10), file("b", 1, 90), file(".c", 1, 1)];
        let there = vec![file("b", 1, 10), file("d", 1, 1)];
        for (p, list) in [(&mut v.local, here), (&mut v.remote, there)] {
            (p.loading, p.error, p.note) = (false, None, None);
            p.list.set_listing("/x".into(), list, None);
            p.list.captions = None;
        }
    });
    o.keys("shift-f2");
    let marks = |v: &CommanderView| {
        [&v.local, &v.remote].map(|p| {
            let mut m: Vec<_> = p.list.marked.iter().cloned().collect();
            m.sort();
            m
        })
    };
    o.v.update(o.cx, |v, _| {
        assert_eq!(marks(v), [vec!["a", "b"], vec!["d"]]);
        assert!(v.card.is_none(), "nothing is copied");
        let said = v.notice.take().expect("said");
        assert!(said.contains("2 here, 1 on the server"), "{said}");
        v.local.list.marked.clear();
        v.remote.note = Some("Only the first 10 items are shown.".into());
    });
    o.keys("shift-f2");
    o.v.update(o.cx, |v, _| {
        assert!(marks(v)[0].is_empty());
        let said = v.notice.take().expect("said");
        assert!(said.contains("can't be compared"), "{said}");
    });
}

/// REG-304: in the Mac App Store edition a folder macOS doesn't open is an offer to choose one, not a bare error; the
/// other editions show the error as before.
#[gpui::test]
fn a_closed_local_folder_offers_the_panel_in_the_store_edition(cx: &mut TestAppContext) {
    let mut o = open(cx);
    // As on a Mac: no drives to lead back to. A folder that isn't there can't be read, on every system.
    o.v.update(o.cx, |v, _| v.drives = None);
    let gone = std::env::temp_dir().join("myxterm-no-such-folder/inside");
    o.go(&gone.display().to_string());
    assert!(o.v.read_with(o.cx, |v, _| v.local.error.is_some()));
    let drawn = |o: &mut Open| {
        o.cx.update(|window, _| window.refresh());
        o.cx.run_until_parked();
        o.cx.debug_bounds("cmd-choose-local").is_some()
    };
    o.v.update(o.cx, |v, cx| {
        v.store = false;
        cx.notify();
    });
    assert!(!drawn(&mut o), "only the store edition");
    o.v.update(o.cx, |v, cx| {
        v.store = true;
        cx.notify();
    });
    assert!(drawn(&mut o));
    let at = o.cx.debug_bounds("cmd-choose-local").unwrap().center();
    o.cx.simulate_click(at, gpui::Modifiers::none());
    o.cx.run_until_parked();
    assert!(
        o.cx.did_prompt_for_paths(),
        "the button opens the system's panel"
    );
    let picked = tempfile::tempdir().expect("folder");
    let given = picked.path().to_path_buf();
    o.cx.simulate_path_prompt_response(move |asked| {
        assert!(asked.directories && !asked.files && !asked.multiple);
        Some(vec![given.clone()])
    });
    o.cx.run_until_parked();
    let real = std::fs::canonicalize(picked.path()).expect("real");
    assert_eq!(std::fs::canonicalize(o.path()).expect("shown"), real);
    assert!(!drawn(&mut o));
}

/// BUG-302, REG-308: the App Store edition opens no folder unasked (macOS would ask the user first, and the read hangs until
/// then), and the button that chooses one is there from the start, also while a read hangs.
#[gpui::test]
fn the_store_edition_offers_a_folder_while_none_is_open(cx: &mut TestAppContext) {
    let mut o = open(cx);
    let start = |o: &mut Open, last: Option<PathBuf>| {
        o.v.update(o.cx, |v, cx| {
            v.store = true;
            v.drives = None;
            v.local = Panel::new(cx);
            v.start_in_last_folder(move || last, cx);
            cx.notify();
        });
        o.cx.run_until_parked();
    };
    let drawn = |o: &mut Open, what: &'static str| {
        o.cx.update(|window, _| window.refresh());
        o.cx.run_until_parked();
        o.cx.debug_bounds(what)
    };
    start(&mut o, None);
    o.v.read_with(o.cx, |v, _| {
        assert!(
            !v.local.loading && v.local.requested.is_empty(),
            "nothing is opened unasked"
        );
    });
    assert!(drawn(&mut o, "cmd-choose-local").is_some());
    assert!(drawn(&mut o, "cmd-open-downloads").is_some());

    // Nothing is done in a folder that isn't there, and it is said.
    o.v.update(o.cx, |v, cx| {
        assert!(v.bar_refusal(Cmd::Copy, cx).is_some());
        v.active = Side::Local;
        assert!(v.bar_refusal(Cmd::MakeDir, cx).is_some());
        v.compare(cx);
        assert!(v.notice.take().expect("said").contains("Choose a folder"));
        assert!(v.refused_on_drives(Side::Local) && !v.refused_on_drives(Side::Remote));
        v.notice = None;
    });

    // A read that doesn't come back, as while macOS asks: the way out stays, and what is chosen wins over it.
    o.v.update(o.cx, |v, cx| {
        v.local.generation += 1;
        v.local.loading = true;
        cx.notify();
    });
    let at = drawn(&mut o, "cmd-choose-local")
        .expect("while it waits")
        .center();
    assert!(drawn(&mut o, "cmd-open-downloads").is_none());
    o.cx.simulate_click(at, gpui::Modifiers::none());
    o.cx.run_until_parked();
    let picked = tempfile::tempdir().expect("folder");
    let given = picked.path().to_path_buf();
    o.cx.simulate_path_prompt_response(move |_| Some(vec![given.clone()]));
    o.cx.run_until_parked();
    let real = std::fs::canonicalize(picked.path()).expect("real");
    assert_eq!(std::fs::canonicalize(o.path()).expect("shown"), real);
    assert!(drawn(&mut o, "cmd-choose-local").is_none());

    // The next start is in the folder chosen last.
    start(&mut o, Some(picked.path().to_path_buf()));
    assert_eq!(std::fs::canonicalize(o.path()).expect("shown"), real);
}
