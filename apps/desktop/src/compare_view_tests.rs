//! The comparison tab: both files read over their own connections, the rows, the words above them.

use super::*;
use gpui::{Entity, TestAppContext, VisualTestContext};

struct Open<'a> {
    v: Entity<CompareView>,
    one: Entity<FileConn>,
    two: Entity<FileConn>,
    cx: &'a mut VisualTestContext,
}

fn open(cx: &mut TestAppContext) -> Open<'_> {
    let conn = |cx: &mut TestAppContext, label: &str, env: Option<&str>| {
        let (label, env) = (label.to_owned(), env.map(str::to_owned));
        cx.new(|_| FileConn::for_test(&label, env, Conn::Ready, std::env::temp_dir()))
    };
    let one = conn(cx, "ops@web1:22", Some("lab"));
    let two = conn(cx, "ops@web2:22", Some("prod"));
    let files = [
        (Place::Remote(one.clone()), "/etc/app.conf".to_owned()),
        (Place::Remote(two.clone()), "/etc/app.conf".to_owned()),
    ];
    let (v, cx) = cx.add_window_view(|window, cx| {
        let v = CompareView::new(files, cx);
        window.focus(&v.focus, cx);
        v
    });
    Open { v, one, two, cx }
}

impl Open<'_> {
    fn answer(&mut self, second: bool, data: &[u8], complete: bool) {
        let fc = if second { &self.two } else { &self.one };
        let (path, generation) = fc.read_with(self.cx, |c, _| {
            c.test_previews.borrow().last().cloned().expect("asked")
        });
        let p = Preview {
            path,
            size: Some(data.len() as u64),
            mtime: None,
            data: data.to_vec(),
            complete,
        };
        fc.update(self.cx, |_, cx| {
            cx.emit(ConnEvent::Preview {
                generation,
                result: Ok(Arc::new(p)),
            })
        });
        self.cx.run_until_parked();
    }

    fn both(&mut self, a: &[u8], b: &[u8]) {
        self.answer(false, a, true);
        self.answer(true, b, true);
    }

    fn about(&mut self) -> String {
        self.v.read_with(self.cx, |v, _| v.about())
    }

    fn copied(&mut self) -> String {
        self.v
            .update_in(self.cx, |v, w, cx| v.copy(&crate::Copy, w, cx));
        (self.cx.read_from_clipboard().and_then(|c| c.text())).unwrap_or_default()
    }
}

#[gpui::test]
fn both_files_are_read_and_compared(cx: &mut TestAppContext) {
    let mut o = open(cx);
    o.answer(false, b"a\nport 22\nc\nd\n", true);
    assert!(
        o.v.read_with(o.cx, |v, _| v.outcome.is_none()),
        "waits for the other file"
    );
    o.answer(true, b"a\nport 2222\nc\nd\ne\n", true);
    assert_eq!(o.about(), "2 differences");
    // The first difference is shown at once; Tab goes to the other half.
    assert_eq!(o.v.read_with(o.cx, |v, _| v.picked), Some((0, 1, 1)));
    assert_eq!(o.copied(), "port 22");
    o.cx.simulate_keystrokes("tab");
    assert_eq!(o.copied(), "port 2222");
    o.cx.simulate_keystrokes("f7");
    assert_eq!(o.copied(), "e");
    o.cx.simulate_keystrokes("f7");
    assert!(o.v.read_with(o.cx, |v, _| v.note.is_some()), "the last one");
    o.cx.simulate_keystrokes("shift-f7");
    assert_eq!(o.copied(), "port 2222");
    let (title, env) = (o.v).read_with(o.cx, |v, _| (v.title(), v.environment()));
    assert_eq!(title, "Compare app.conf");
    assert_eq!(env.as_deref(), Some("prod"), "the more severe one");
}

/// The copy key of every system. On Windows and Linux the app-wide one is Ctrl+Shift+C.
#[gpui::test]
fn the_copy_key_copies(cx: &mut TestAppContext) {
    let mac = crate::platform::IS_MAC;
    let keys = if mac {
        [(true, "cmd-c"), (false, "ctrl-c")]
    } else {
        [(false, "ctrl-c"), (false, "ctrl-shift-c")]
    };
    for (macos, key) in keys {
        cx.update(|cx| {
            cx.clear_key_bindings();
            cx.bind_keys(crate::key_bindings_for(macos));
        });
        let mut o = open(cx);
        o.both(b"a\n", b"b\n");
        o.cx.write_to_clipboard(gpui::ClipboardItem::new_string(String::new()));
        o.cx.simulate_keystrokes(key);
        let text = o.cx.read_from_clipboard().and_then(|c| c.text());
        assert_eq!(text.as_deref(), Some("a"), "{key}");
    }
}

#[gpui::test]
fn only_the_differences_and_what_is_ignored(cx: &mut TestAppContext) {
    let mut o = open(cx);
    let lines: Vec<String> = (0..100).map(|i| format!("line {i}")).collect();
    let mut other = lines.clone();
    other[50] = "LINE  50".into();
    o.both(lines.join("\n").as_bytes(), other.join("\n").as_bytes());
    assert_eq!(o.v.read_with(o.cx, |v, _| v.rows().len()), 100);
    o.v.update(o.cx, |v, cx| {
        v.only_differences = true;
        v.compare(cx);
    });
    o.cx.run_until_parked();
    let rows = o.v.read_with(o.cx, |v, _| v.rows().to_vec());
    assert_eq!(rows.len(), 2 * AROUND + 3);
    assert_eq!(rows[0], Row::Hidden(47));
    o.v.update(o.cx, |v, cx| {
        v.ignore = Ignore {
            spaces: true,
            case: true,
        };
        v.compare(cx);
    });
    o.cx.run_until_parked();
    assert!(o.about().contains("what is ignored"), "{}", o.about());
}

#[gpui::test]
fn the_same_lines_arent_the_same_file(cx: &mut TestAppContext) {
    let mut o = open(cx);
    o.both(b"a\nb\n", b"a\nb\n");
    assert_eq!(o.about(), "The files are the same.");
    o.cx.simulate_keystrokes("f5");
    o.cx.run_until_parked();
    o.both(b"a\nb\n", b"a\r\nb\r\n");
    assert!(o.about().contains("line ends"), "{}", o.about());
}

#[gpui::test]
fn a_file_that_cant_be_compared_says_why(cx: &mut TestAppContext) {
    let mut o = open(cx);
    let failed = |o: &mut Open<'_>, i: usize| {
        o.v.read_with(o.cx, |v, _| match &v.halves[i].state {
            State::Failed(why) => why.clone(),
            _ => String::new(),
        })
    };
    o.answer(false, b"start of a big one", false);
    assert!(failed(&mut o, 0).contains("MiB"));
    o.two.update(o.cx, |c, cx| {
        c.conn = Conn::Unavailable("gone".into());
        cx.emit(ConnEvent::State);
    });
    o.cx.run_until_parked();
    assert!(failed(&mut o, 1).contains("ended"), "{}", failed(&mut o, 1));
}
