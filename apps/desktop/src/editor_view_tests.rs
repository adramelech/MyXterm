use super::*;
use crate::file_conn::TestTab;
use gpui::{TestAppContext, VisualTestContext};

const PATH: &str = "/srv/app/app.conf";

struct Open<'a> {
    v: Entity<EditorView>,
    fc: Option<Entity<FileConn>>,
    cx: &'a mut VisualTestContext,
    dir: PathBuf,
}

impl Drop for Open<'_> {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn a_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "myxterm-editor-{}-{}",
        std::process::id(),
        crate::edit_copy::random_hex().expect("random")
    ));
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn show(cx: &mut TestAppContext, dir: PathBuf, place: Place, path: String, look: bool) -> Open<'_> {
    cx.update(|cx| {
        crate::text_input::bind_keys(cx);
        cx.bind_keys(key_bindings());
    });
    let fc = match &place {
        Place::Remote(fc) => Some(fc.clone()),
        Place::Local => None,
    };
    let (v, cx) = cx.add_window_view(|window, cx| {
        let v = EditorView::new(place, path, look, cx);
        window.focus(&v.focus, cx);
        v
    });
    let mut o = Open { v, fc, cx, dir };
    o.rest();
    o
}

/// A tab that waits for a file of a server.
fn asking<'a>(cx: &'a mut TestAppContext, env: Option<&str>, look: bool) -> Open<'a> {
    let dir = a_dir();
    let root = dir.join("edit.noindex");
    let env = env.map(str::to_owned);
    let fc = cx.new(|_| FileConn::for_test("ops@files.example", env, Conn::Ready, root));
    show(cx, dir, Place::Remote(fc), PATH.into(), look)
}

/// `data` of a server open in a tab.
fn open<'a>(cx: &'a mut TestAppContext, env: Option<&str>, data: &[u8]) -> Open<'a> {
    let mut o = asking(cx, env, false);
    assert!(matches!(o.last(), TestTab::Read(p) if p == PATH));
    o.said(read_for_test(PATH, data));
    o
}

/// `data` in a file of this computer, open in a tab.
fn local<'a>(cx: &'a mut TestAppContext, data: &[u8]) -> Open<'a> {
    cx.executor().allow_parking();
    let dir = a_dir();
    let file = dir.join("app.conf");
    std::fs::write(&file, data).expect("write");
    let path = file.display().to_string();
    show(cx, dir, Place::Local, path, false)
}

impl Open<'_> {
    fn rest(&mut self) {
        self.cx.run_until_parked();
        self.cx.update(|w, _| w.refresh());
        self.cx.run_until_parked();
    }

    fn keys(&mut self, mac: &'static str, other: &'static str) {
        let keys = if crate::platform::IS_MAC { mac } else { other };
        for key in keys.split(' ') {
            self.cx.simulate_keystrokes(key);
            // A button is pressed when the key comes up again.
            let keystroke = gpui::Keystroke::parse(key).expect("a key");
            self.cx.simulate_event(gpui::KeyUpEvent { keystroke });
        }
        self.rest();
    }

    fn save(&mut self) {
        self.keys("cmd-s", "ctrl-s");
    }

    /// Saves, and agrees to what the card says.
    fn save_agreed(&mut self) {
        self.save();
        self.click("editor-save-now");
    }

    fn text(&self) -> String {
        self.v.read_with(self.cx, |v, _| {
            String::from_utf8(v.buffer().expect("open").bytes()).expect("UTF-8")
        })
    }

    fn unsaved(&self) -> bool {
        self.v.read_with(self.cx, |v, _| v.unsaved())
    }

    fn sees(&mut self, what: &'static str) -> bool {
        self.cx.debug_bounds(what).is_some()
    }

    fn click(&mut self, what: &'static str) {
        let at = self.cx.debug_bounds(what).expect(what).center();
        self.cx.simulate_click(at, gpui::Modifiers::none());
        self.rest();
    }

    fn conn(&self) -> Entity<FileConn> {
        self.fc.clone().expect("remote")
    }

    fn asked(&self) -> Vec<(u64, TestTab)> {
        self.conn()
            .read_with(self.cx, |c, _| c.test_tabs.borrow().clone())
    }

    fn last(&self) -> TestTab {
        self.asked().pop().expect("asked").1
    }

    /// The texts that were sent to be saved.
    fn sent(&self) -> Vec<Vec<u8>> {
        (self.asked().into_iter())
            .filter_map(|(_, t)| match t {
                TestTab::Save(c) => Some(c.bytes().to_vec()),
                _ => None,
            })
            .collect()
    }

    /// What the engine answers to the last read or save.
    fn said(&mut self, what: TabEdit) {
        let id = (self.asked().into_iter().rev())
            .find(|(_, t)| !matches!(t, TestTab::Answer(_) | TestTab::Part(..)))
            .expect("asked")
            .0;
        self.conn()
            .update(self.cx, |c, cx| c.tab_said(id, what, cx));
        self.rest();
    }

    /// The server's file was replaced by the text sent last.
    fn saved(&mut self) {
        let TabEdit::Read(EditRead::Whole { baseline, .. }) =
            read_for_test(PATH, self.sent().last().expect("sent"))
        else {
            unreachable!()
        };
        self.said(TabEdit::Saved(baseline, "checked".into()));
    }

    fn ends(&mut self) {
        let reason = "gone".to_owned();
        (self.conn()).update(self.cx, |c, cx| {
            c.handle(myxterm_files::Event::Unavailable { reason }, cx)
        });
        self.rest();
    }

    fn note(&self) -> String {
        (self.v).read_with(self.cx, |v, _| {
            v.note.as_ref().map(|n| n.0.clone()).unwrap_or_default()
        })
    }

    fn files(&self) -> Vec<PathBuf> {
        let mut all = Vec::new();
        let mut dirs = vec![self.dir.clone()];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(d).expect("read").flatten() {
                match e.path().is_dir() {
                    true => dirs.push(e.path()),
                    false => all.push(e.path()),
                }
            }
        }
        all
    }
}

/// What is typed is only in the tab until it is saved, and nowhere on this computer's disk. A save that fails keeps the
/// text, and what is typed while a save runs isn't taken for saved.
#[gpui::test]
fn typed_text_is_never_lost(cx: &mut TestAppContext) {
    let o = &mut open(cx, None, b"a=1\r\nb=2\r\n");
    assert!(o.sees("editor-text") && !o.unsaved());
    o.keys("down end", "down end");
    o.cx.simulate_input("3");
    o.keys("enter", "enter");
    o.cx.simulate_input("c");
    o.rest();
    let text = "a=1\r\nb=23\r\nc\r\n";
    assert_eq!(o.text(), text);
    assert!(o.unsaved() && o.sent().is_empty());

    o.save();
    assert_eq!(o.sent(), [text.as_bytes()]);
    o.save();
    assert_eq!(o.sent().len(), 1, "one at a time");
    o.said(TabEdit::Failed("no room".into()));
    assert!(o.sees("editor-note") && o.unsaved());
    assert_eq!(o.text(), text);

    o.cx.simulate_input("!");
    o.save();
    o.cx.simulate_input("?");
    o.saved();
    assert!(o.unsaved(), "the last character isn't on the server");
    o.keys("cmd-z", "ctrl-z");
    assert!(!o.unsaved(), "back at what the server has");
    assert_eq!(o.files(), Vec::<PathBuf>::new(), "nothing on the disk");
}

/// The connection ends in the middle of a save, or before one: the text stays, and saving works again over another
/// connection to the same server. To the same address another way, or with another host key, it asks first, naming both.
#[gpui::test]
fn a_lost_connection_keeps_the_text(cx: &mut TestAppContext) {
    let o = &mut asking(cx, Some("lab"), false);
    (o.conn()).update(o.cx, |c, _| c.way_for_test("jump-a", "SHA256:aaa"));
    o.said(read_for_test(PATH, b"a=1\n"));
    o.cx.simulate_input("x");
    o.save();
    o.ends();
    assert!(o.sees("editor-note") && o.unsaved());
    assert!(o.note().contains("touched"), "{}", o.note());
    o.save();
    assert_eq!((o.sent().len(), o.text()), (1, "xa=1\n".into()));

    let other = |o: &mut Open, label: &str, env: Option<&str>, way: (&str, &str)| {
        let (label, env) = (label.to_owned(), env.map(str::to_owned));
        let root = o.dir.join("other");
        o.cx.new(|_| {
            let mut c = FileConn::for_test(&label, env, Conn::Ready, root);
            c.way_for_test(way.0, way.1);
            c
        })
    };
    let fits = |o: &mut Open, fc: &Entity<FileConn>| {
        let fc = fc.clone();
        o.v.read_with(o.cx, |v, cx| v.goes_to(fc.read(cx)))
    };
    let own = ("jump-a", "SHA256:aaa");
    let stranger = other(o, "ops@else.example", Some("lab"), own);
    assert!(!fits(o, &stranger), "another server");
    let marked = other(o, "ops@files.example", Some("prod"), own);
    assert!(!fits(o, &marked), "another environment");

    // The next save finds these, as the window gives them to it.
    let offer = |o: &mut Open, all: Vec<Entity<FileConn>>| {
        let subs = o.cx.update(|_, cx| {
            cx.subscribe(&o.v, move |v, _: &TextEvent, cx| {
                v.update(cx, |v, cx| v.offered(all.clone(), cx));
            })
        });
        o.save();
        drop(subs);
    };
    let address = "ops@files.example";
    let elsewhere = other(o, address, Some("lab"), ("jump-b", "SHA256:bbb"));
    offer(o, vec![elsewhere.clone()]);
    let asked =
        |c: &Entity<FileConn>, o: &Open| c.read_with(o.cx, |c, _| c.test_tabs.borrow().len());
    assert!(o.sees("editor-save-now") && asked(&elsewhere, o) == 0);
    let says = o.v.read_with(o.cx, |v, cx| {
        v.before_lines(v.before.as_ref().expect("asks"), "h", cx)
            .join("\n")
    });
    for part in [
        "via jump-a",
        "SHA256:aaa",
        "via jump-b",
        "SHA256:bbb",
        "another machine",
    ] {
        assert!(says.contains(part), "{part}: {says}");
    }
    // Neither the same key again nor Enter (Cancel has the keyboard) goes on.
    o.save();
    o.keys("enter", "enter");
    assert!(!o.sees("editor-save-now") && asked(&elsewhere, o) == 0);

    // What was agreed to is that way: it became another one meanwhile.
    offer(o, vec![elsewhere.clone()]);
    elsewhere.update(o.cx, |c, _| c.way_for_test("jump-c", "SHA256:ccc"));
    o.click("editor-save-now");
    assert_eq!(asked(&elsewhere, o), 0);

    let same = other(o, address, Some("lab"), own);
    offer(o, vec![elsewhere.clone(), same.clone()]);
    o.fc = Some(same);
    assert!(!o.sees("editor-save-now"));
    assert_eq!(o.sent(), [b"xa=1\n"]);
    o.saved();
    assert!(!o.unsaved());

    // Agreed once: from then on that is the way.
    o.cx.simulate_input("y");
    o.ends();
    offer(o, vec![elsewhere.clone()]);
    o.click("editor-save-now");
    o.fc = Some(elsewhere);
    assert_eq!(o.sent(), [b"xya=1\n"]);
    o.saved();
    o.cx.simulate_input("z");
    o.save();
    assert_eq!(o.sent().len(), 2);
}

/// The connection ended after the save had reached the file: nothing is said about it before a look at it.
#[gpui::test]
fn after_a_lost_save_the_server_is_looked_at(cx: &mut TestAppContext) {
    use myxterm_files::{EditFound, EditStep};
    let o = &mut open(cx, None, b"a=1\n");
    let back = |o: &mut Open| {
        (o.conn()).update(o.cx, |c, cx| {
            c.conn = Conn::Ready;
            cx.notify();
        });
        o.rest();
    };
    let lost = |o: &mut Open, step: EditStep| {
        o.save();
        o.said(TabEdit::Begins(step));
        o.ends();
    };
    let old = "/srv/app/.app.conf.old";
    o.cx.simulate_input("x");
    lost(o, EditStep::Aside(old.into()));
    assert!(
        o.note().contains(old) && o.note().contains("missing"),
        "{}",
        o.note()
    );
    assert!(o.unsaved());
    back(o);
    assert!(matches!(o.last(), TestTab::Look(Some(a)) if a == old));
    let aside = Some(old.into());
    o.said(TabEdit::Looked(EditFound::Missing { aside }));
    assert!(o.sees("editor-aside") && o.unsaved());
    let n = o.sent().len();
    o.save();
    assert_eq!(o.sent().len(), n, "the question first");
    o.click("editor-put-back");
    assert!(matches!(o.last(), TestTab::PutBack(a) if a == old));
    o.said(TabEdit::Looked(EditFound::Old));
    assert!(!o.sees("editor-aside") && o.unsaved());

    // It had arrived: that is the file now, and the next save doesn't take it for somebody else's.
    lost(o, EditStep::Replace);
    o.cx.simulate_input("y");
    back(o);
    let TabEdit::Read(EditRead::Whole { baseline, .. }) = read_for_test(PATH, b"xa=1\n") else {
        unreachable!()
    };
    o.said(TabEdit::Looked(EditFound::Ours(baseline)));
    assert!(o.unsaved(), "y isn't there");
    o.keys("cmd-z", "ctrl-z");
    assert!(!o.unsaved());

    // The look fails: the next save looks again before it writes.
    o.cx.simulate_input("z");
    lost(o, EditStep::InPlace);
    assert!(o.note().contains("part old"), "{}", o.note());
    back(o);
    o.said(TabEdit::Failed("no".into()));
    let n = o.sent().len();
    o.save();
    assert!(matches!(o.last(), TestTab::Look(None)));
    o.said(TabEdit::Looked(EditFound::Other));
    assert_eq!(o.sent().len(), n + 1);
}

/// PROD, and a file that became empty: saving only asks, and neither the same key again nor Enter goes on. The button does.
#[gpui::test]
fn production_and_an_emptied_file_take_the_button(cx: &mut TestAppContext) {
    let o = &mut open(cx, Some("prod"), b"a=1\n");
    o.cx.simulate_input("x");
    o.save();
    assert!(o.sees("editor-save-now") && o.sent().is_empty());
    o.save();
    assert!(o.sees("editor-save-now") && o.sent().is_empty());
    o.keys("enter", "enter");
    assert!(!o.sees("editor-save-now") && o.sent().is_empty());
    o.save();
    o.keys("escape", "escape");
    assert!(!o.sees("editor-save-now"));
    o.save();
    // Tab, which the workspace binds.
    o.cx.update(|w, cx| w.focus_next(cx));
    o.keys("enter", "enter");
    assert_eq!(o.sent().len(), 1);
}

#[gpui::test]
fn an_emptied_file_takes_the_button(cx: &mut TestAppContext) {
    let o = &mut open(cx, None, b"a=1\n");
    o.keys("cmd-a backspace", "ctrl-a backspace");
    assert_eq!(o.text(), "");
    o.save();
    assert!(o.sees("editor-save-now") && o.sent().is_empty());
    o.click("editor-save-now");
    assert_eq!(o.sent(), [b""]);
}

/// What the server can't keep is said before anything is written, with the file itself as the other way.
#[gpui::test]
fn the_file_itself_is_the_other_way(cx: &mut TestAppContext) {
    let o = &mut open(cx, Some("prod"), b"a=1\n");
    o.cx.simulate_input("x");
    o.save_agreed();
    let ask = |o: &mut Open, kind: EditQuestionKind| {
        o.said(TabEdit::Asks(EditAsk {
            id: o.asked().pop().expect("asked").0,
            kind,
            path: PATH.into(),
            detail: String::new(),
        }));
    };
    ask(o, EditQuestionKind::TwoSteps);
    assert!(o.sees("editor-go-on") && o.sees("editor-into"));
    let n = o.asked().len();
    // PROD: each button for itself.
    o.click("editor-go-on");
    o.click("editor-into");
    assert_eq!(o.asked().len(), n);
    o.click("editor-into");
    assert!(matches!(o.last(), TestTab::Answer(EditAnswer::InPlace)));
    o.saved();
    o.cx.simulate_input("y");
    o.save_agreed();
    ask(o, EditQuestionKind::OnlyInPlace);
    assert!(!o.sees("editor-go-on") && o.sees("editor-into"));
}

/// Somebody else changed the file: the tab asks, and Esc writes nothing. On PROD the answer takes a second press.
#[gpui::test]
fn a_change_on_the_server_is_asked_in_the_tab(cx: &mut TestAppContext) {
    let o = &mut open(cx, Some("prod"), b"a=1\n");
    o.cx.simulate_input("x");
    let ask = |o: &mut Open| {
        o.save_agreed();
        o.said(TabEdit::Asks(EditAsk {
            id: o.asked().pop().expect("asked").0,
            kind: EditQuestionKind::Missing,
            path: PATH.into(),
            detail: String::new(),
        }));
    };
    ask(o);
    assert!(o.sees("editor-question") && o.sees("editor-keep") && o.sees("editor-go-on"));
    o.save();
    assert_eq!(o.sent().len(), 1, "answered first");
    o.keys("escape", "escape");
    assert!(matches!(o.last(), TestTab::Answer(EditAnswer::Keep)));
    o.said(TabEdit::Kept);
    assert!(!o.sees("editor-question") && o.unsaved());
    ask(o);
    let n = o.asked().len();
    o.click("editor-go-on");
    assert_eq!(o.asked().len(), n, "PROD: once more");
    o.click("editor-go-on");
    assert!(matches!(o.last(), TestTab::Answer(EditAnswer::Proceed)));
    o.saved();
    assert!(!o.unsaved());
}

/// Bytes that aren't UTF-8 go back as they were, and a character the file can't hold isn't lost silently.
#[gpui::test]
fn a_file_in_another_encoding_stays_in_it(cx: &mut TestAppContext) {
    let o = &mut open(cx, None, b"caf\xe9\n");
    o.cx.simulate_input("\u{fc}");
    o.cx.simulate_input("\u{436}");
    o.rest();
    o.save();
    assert_eq!(o.sent(), [b"\xfccaf\xe9\n"]);
    o.saved();
    // What it was read as was a guess: written as UTF-8 only when somebody has said that it is right.
    o.cx.simulate_input("\u{436}");
    o.rest();
    assert!(!o.sees("editor-utf8") && o.sees("editor-encodings"));
    o.click("editor-read-as-windows-1252");
    o.cx.simulate_input("\u{436}");
    o.rest();
    o.click("editor-utf8");
    o.cx.simulate_input("\u{436}");
    o.rest();
    assert_eq!(o.text(), "\u{fc}\u{436}caf\u{e9}\n");
}

/// One wrong byte in a UTF-8 file: read-only until somebody chose, and it stays that byte.
#[gpui::test]
fn a_wrong_byte_makes_it_read_only_first(cx: &mut TestAppContext) {
    let data = b"# \xd0\x9f\xd1\x80\xd0\xb8 \xff\n";
    let o = &mut open(cx, None, data);
    assert!(o.sees("editor-wrong") && !o.sees("editor-save"));
    o.cx.simulate_input("x");
    o.rest();
    assert!(!o.unsaved());
    o.click("editor-wrong-edit");
    o.cx.simulate_input("\u{436}");
    o.rest();
    o.save();
    assert_eq!(o.sent(), [[&b"\xd0\xb6"[..], data].concat()]);
}

/// Another encoding is chosen from the list; not over unsaved changes.
#[gpui::test]
fn the_encoding_can_be_chosen(cx: &mut TestAppContext) {
    let o = &mut open(cx, None, b"\xef\xf0\xe8\n");
    o.click("editor-encoding");
    assert!(o.sees("editor-encodings"));
    o.click("editor-read-as-windows-1251");
    assert!(!o.sees("editor-encodings") && !o.unsaved());
    let line = |o: &mut Open| {
        o.v.read_with(o.cx, |v, _| v.buffer().expect("open").line(0).to_owned())
    };
    assert_eq!(line(o), "\u{43f}\u{440}\u{438}");
    o.cx.simulate_input("\u{436}");
    o.click("editor-encoding");
    o.click("editor-read-as-UTF-8");
    assert_eq!(line(o), "\u{436}\u{43f}\u{440}\u{438}");
    o.save();
    assert_eq!(o.sent(), [b"\xe6\xef\xf0\xe8\n"]);
}

#[gpui::test]
fn what_is_no_text_is_said(cx: &mut TestAppContext) {
    let o = &mut open(cx, None, b"\x7fELF\0\0\0");
    assert!(!o.sees("editor-text") && !o.sees("editor-save"));
}

/// Opened to look at it: nothing changes the text until "Edit".
#[gpui::test]
fn looking_changes_nothing(cx: &mut TestAppContext) {
    let o = &mut asking(cx, None, true);
    o.said(read_for_test(PATH, b"a=1\nb=2\n"));
    o.cx.simulate_input("x");
    o.keys(
        "enter backspace delete cmd-x",
        "enter backspace delete ctrl-x",
    );
    o.save();
    assert!(o.text() == "a=1\nb=2\n" && o.sent().is_empty() && !o.sees("editor-save"));
    o.click("editor-edit");
    o.cx.simulate_input("x");
    o.rest();
    assert_eq!(o.text(), "xa=1\nb=2\n");
}

/// A file too big to edit comes a part at a time, and "Find" goes on through the parts.
#[gpui::test]
fn a_big_file_is_shown_in_parts(cx: &mut TestAppContext) {
    let o = &mut asking(cx, None, false);
    let line = |i: usize| format!("line {i:09}\n");
    let whole: String = (0..600_000).map(line).collect();
    let whole = whole.into_bytes();
    let size = whole.len() as u64;
    let answer = |o: &mut Open| {
        let (n, TestTab::Part(path, from, len)) = o.asked().pop().expect("asked") else {
            panic!("a part");
        };
        assert_eq!(path, PATH);
        let from = from as usize;
        let data = whole[from..(from + len).min(whole.len())].to_vec();
        let result = Ok(Arc::new(myxterm_files::Preview {
            path: path.clone(),
            data,
            size: Some(size),
            mtime: None,
            complete: false,
        }));
        let ev = ConnEvent::Preview {
            generation: n,
            result,
        };
        o.conn().update(o.cx, |_, cx| cx.emit(ev));
        o.rest();
    };
    let first = |o: &mut Open| {
        let b =
            o.v.read_with(o.cx, |v, _| v.buffer().expect("open").line(0).to_owned());
        b[5..].parse::<usize>().expect("a whole line")
    };
    o.said(TabEdit::Read(EditRead::TooLarge {
        path: PATH.into(),
        size,
    }));
    answer(o);
    assert_eq!(first(o), 0);
    assert!(!o.sees("editor-save") && !o.unsaved());
    o.cx.simulate_input("x");
    o.rest();
    assert!(!o.unsaved(), "read-only");
    o.click("editor-after");
    answer(o);
    let second = first(o);
    assert!(second > 0);
    o.click("editor-before");
    answer(o);
    assert_eq!(first(o), 0);
    o.click("editor-last");
    answer(o);
    assert!(first(o) > second);
    o.click("editor-first");
    answer(o);

    o.keys("cmd-f", "ctrl-f");
    o.cx.simulate_input("000590000");
    o.rest();
    let before = o.asked().len();
    o.keys("enter", "enter");
    let mut n = 0;
    while o.v.read_with(o.cx, |v, _| v.seeks.is_some()) {
        answer(o);
        n += 1;
        assert!(n < 20);
    }
    assert!(n > 1 && o.asked().len() == before + n);
    let picked =
        o.v.read_with(o.cx, |v, _| v.buffer().expect("open").selected());
    assert_eq!(picked, "000590000");
}

/// A file of this computer: saved in place, and asked about when another program changed it.
#[gpui::test]
fn a_file_of_this_computer(cx: &mut TestAppContext) {
    let o = &mut local(cx, b"a=1\r\n");
    let file = o.dir.join("app.conf");
    let wait = |o: &mut Open, what: &str, f: &dyn Fn(&mut Open) -> bool| {
        for _ in 0..1000 {
            o.rest();
            if f(o) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("never: {what}");
    };
    wait(o, "open", &|o| o.sees("editor-text"));
    o.cx.simulate_input("x");
    o.save();
    wait(o, "saved", &|o| !o.unsaved());
    assert_eq!(std::fs::read(&file).expect("read"), b"xa=1\r\n");
    assert_eq!(o.files().len(), 1, "nothing beside it");

    std::fs::write(&file, b"theirs").expect("write");
    o.cx.simulate_input("y");
    o.save();
    wait(o, "asks", &|o| o.sees("editor-question"));
    o.keys("escape", "escape");
    assert_eq!(std::fs::read(&file).expect("read"), b"theirs");
    assert!(o.unsaved());
    o.save();
    wait(o, "asks again", &|o| o.sees("editor-question"));
    o.click("editor-go-on");
    wait(o, "written over", &|o| !o.unsaved());
    assert_eq!(std::fs::read(&file).expect("read"), b"xya=1\r\n");
}

/// Find, replace one, replace all, and Undo takes that back in one step.
#[gpui::test]
fn find_and_replace(cx: &mut TestAppContext) {
    let o = &mut open(cx, None, b"port 1\nport 2\nport 3\n");
    o.keys("cmd-f", "ctrl-f");
    o.cx.simulate_input("port");
    o.rest();
    let picked = |o: &mut Open| {
        o.v.read_with(o.cx, |v, _| {
            let b = v.buffer().expect("open");
            (b.sel.start().line, b.selected())
        })
    };
    assert_eq!(picked(o), (0, "port".into()));
    o.keys("enter", "enter");
    assert_eq!(picked(o), (1, "port".into()));
    o.keys("shift-enter", "shift-enter");
    assert_eq!(picked(o), (0, "port".into()));
    o.v.update(o.cx, |v, cx| {
        let with = v.find.as_ref().expect("open").with.clone();
        with.update(cx, |f, cx| f.set_text("p", cx));
    });
    let click = |o: &mut Open, what: &'static str| {
        let at = o.cx.debug_bounds(what).expect("drawn").center();
        o.cx.simulate_click(at, gpui::Modifiers::none());
        o.rest();
    };
    click(o, "editor-replace");
    assert_eq!(o.text(), "p 1\nport 2\nport 3\n");
    click(o, "editor-replace-all");
    assert_eq!(o.text(), "p 1\np 2\np 3\n");
    o.v.update_in(o.cx, |v, w, cx| w.focus(&v.focus, cx));
    o.keys("cmd-z", "ctrl-z");
    assert_eq!(o.text(), "p 1\nport 2\nport 3\n");
}

/// A click and a drag select what is under them, also far down in a long file; only what is seen is drawn.
#[gpui::test]
fn the_mouse_finds_its_place_in_a_long_file(cx: &mut TestAppContext) {
    let text: String = (0..50_000).map(|i| format!("line {i}\n")).collect();
    let o = &mut open(cx, None, text.as_bytes());
    o.keys("cmd-down", "ctrl-end");
    let sel = |o: &mut Open| o.v.read_with(o.cx, |v, _| v.buffer().expect("open").sel);
    assert_eq!(sel(o).head, Pos::new(50_000, 0));
    let area = o.cx.debug_bounds("editor-text").expect("drawn");
    let low = point(area.left() + px(75.0), area.bottom() - px(ROW_H * 1.5));
    o.cx.simulate_click(low, gpui::Modifiers::none());
    o.rest();
    let at = sel(o).head;
    assert!((49_990..50_000).contains(&at.line), "{at:?}");
    let bounds = o.v.update_in(o.cx, |v, w, cx| {
        let all = Bounds::default();
        v.bounds_for_range(at.col..at.col, all, w, cx)
            .expect("on the screen")
    });
    assert!(
        bounds.top() <= low.y && low.y <= bounds.bottom(),
        "{bounds:?} {low:?}"
    );
}

// Drafts (EDIT-103).

mod drafts_kept {
    use super::*;
    use crate::drafts::{self, Keep};

    /// A keychain for each test: they run beside each other, and one that switches drafts off forgets the key.
    fn chain() -> Box<dyn myxterm_vault::SecretStore> {
        thread_local! {
            static MEM: std::sync::Arc<myxterm_vault::MemoryStore> = std::sync::Arc::default();
        }
        Box::new(MEM.with(Clone::clone))
    }

    fn on(cx: &mut TestAppContext, keep: Keep) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("dir");
        again(cx, keep, &dir);
        dir
    }

    /// As another start of MyXterm on that folder.
    fn again(cx: &mut TestAppContext, keep: Keep, dir: &tempfile::TempDir) {
        let at = dir.path().join("drafts");
        if keep != Keep::Never {
            std::fs::create_dir_all(&at).expect("chosen on this computer");
        }
        cx.update(|cx| drafts::start_in(keep, Some(at), chain, cx));
        cx.run_until_parked();
    }

    fn files(dir: &tempfile::TempDir) -> usize {
        let Ok(all) = std::fs::read_dir(dir.path().join("drafts")) else {
            return 0;
        };
        (all.map(|e| e.expect("entry").file_name()))
            .filter(|n| is_draft(&n.to_string_lossy()))
            .count()
    }

    fn is_draft(name: &str) -> bool {
        name.ends_with(".draft")
    }

    impl Open<'_> {
        fn wait(&mut self, secs: u64) {
            self.cx
                .executor()
                .advance_clock(std::time::Duration::from_secs(secs));
            self.rest();
        }

        /// The connection has a host key, as the built-in engine's do.
        fn keyed(&mut self) {
            let fc = self.conn();
            fc.update(self.cx, |c, _| c.way_for_test("jump", "key-1"));
        }
    }

    fn open_at<'a>(
        cx: &'a mut TestAppContext,
        env: Option<&str>,
        path: &str,
        data: &[u8],
    ) -> Open<'a> {
        let dir = a_dir();
        let root = dir.join("edit.noindex");
        let env = env.map(str::to_owned);
        let fc = cx.new(|_| FileConn::for_test("ops@files.example", env, Conn::Ready, root));
        let mut o = show(cx, dir, Place::Remote(fc), path.into(), false);
        o.keyed();
        o.said(read_for_test(path, data));
        o
    }

    #[gpui::test]
    fn off_nothing_is_written(cx: &mut TestAppContext) {
        let dir = on(cx, Keep::Never);
        let mut o = open_at(cx, None, PATH, b"a\n");
        o.cx.simulate_input("typed ");
        o.wait(60);
        assert!(!dir.path().join("drafts").exists());
        assert!(!o.sees("editor-draft"));
    }

    #[gpui::test]
    fn a_draft_goes_with_the_text(cx: &mut TestAppContext) {
        let dir = on(cx, Keep::NotProd);
        let mut o = open_at(cx, Some("Test"), PATH, b"a\n");
        o.cx.simulate_input("typed ");
        assert_eq!(files(&dir), 0);
        o.wait(3);
        assert_eq!(files(&dir), 1);
        let mut read = 0;
        for e in std::fs::read_dir(dir.path().join("drafts")).expect("dir") {
            let path = e.expect("entry").path();
            let name = path.file_name().expect("name").to_string_lossy();
            let mut says = name.to_string();
            // Not the lock file of this run: Windows lets nobody read what is locked. It is empty ([`drafts`]).
            if is_draft(&name) {
                says.push_str(&String::from_utf8_lossy(
                    &std::fs::read(&path).expect("read"),
                ));
                read += 1;
            } else {
                assert!(name.ends_with(".run"), "{name}");
                assert_eq!(std::fs::metadata(&path).expect("meta").len(), 0, "{name}");
            }
            for secret in ["typed", "app.conf", "example"] {
                assert!(!says.contains(secret), "{secret} in {name}");
            }
        }
        assert_eq!(read, 1);
        // Undone: nothing is unsaved.
        o.keys("cmd-z", "ctrl-z");
        assert_eq!(files(&dir), 0);
        o.cx.simulate_input("more ");
        o.wait(3);
        assert_eq!(files(&dir), 1);
        o.save();
        o.saved();
        assert!(!o.unsaved());
        assert_eq!(files(&dir), 0);
        // Closed.
        o.cx.simulate_input("x");
        o.wait(3);
        assert_eq!(files(&dir), 1);
        let v = o.v.downgrade();
        o.cx.update(|w, _| w.remove_window());
        drop(o);
        // It is let go with the next change of anything.
        cx.update(|_| {});
        cx.run_until_parked();
        assert!(v.upgrade().is_none());
        assert_eq!(files(&dir), 0);
    }

    #[gpui::test]
    fn a_secret_gets_one_only_when_asked(cx: &mut TestAppContext) {
        let dir = on(cx, Keep::Always);
        let mut o = open_at(cx, None, "/srv/app/.env", b"A=1\n");
        o.cx.simulate_input("B=2 ");
        o.wait(10);
        assert_eq!(files(&dir), 0);
        o.click("editor-draft");
        o.wait(3);
        assert_eq!(files(&dir), 1);
        o.click("editor-draft");
        assert_eq!(files(&dir), 0, "and not any more");
        o.wait(10);
        assert_eq!(files(&dir), 0);
    }

    #[gpui::test]
    fn a_text_that_becomes_a_secret_loses_its_draft(cx: &mut TestAppContext) {
        let dir = on(cx, Keep::Always);
        let mut o = open_at(cx, None, PATH, b"a\n");
        o.cx.simulate_input("typed ");
        o.wait(3);
        assert_eq!(files(&dir), 1);
        assert!(!o.sees("editor-draft"));
        o.cx.simulate_input("-----BEGIN PRIVATE KEY-----");
        o.wait(3);
        assert_eq!(files(&dir), 0);
        assert!(o.sees("editor-draft"));
    }

    #[gpui::test]
    fn production_needs_always(cx: &mut TestAppContext) {
        let dir = on(cx, Keep::NotProd);
        let mut o = open_at(cx, Some("PROD"), PATH, b"a\n");
        o.cx.simulate_input("typed ");
        o.wait(10);
        assert_eq!(files(&dir), 0);
        assert!(o.sees("editor-draft"));
        assert!(o.cx.update(|_, cx| drafts::choose(Keep::Always, cx)));
        o.rest();
        o.wait(3);
        assert_eq!(files(&dir), 1);
        // Narrowed again: it goes, the text stays.
        assert!(o.cx.update(|_, cx| drafts::choose(Keep::NotProd, cx)));
        o.rest();
        assert_eq!(files(&dir), 0);
        assert!(o.unsaved());
        assert!(o.cx.update(|_, cx| drafts::choose(Keep::Never, cx)));
        o.rest();
        assert!(!dir.path().join("drafts").exists());
    }

    #[gpui::test]
    fn a_server_without_an_environment_needs_always(cx: &mut TestAppContext) {
        let dir = on(cx, Keep::NotProd);
        let mut o = open_at(cx, None, PATH, b"a\n");
        o.cx.simulate_input("typed ");
        o.wait(10);
        assert_eq!(files(&dir), 0);
        assert!(o.sees("editor-draft"), "and it says why");
        assert!(o.cx.update(|_, cx| drafts::choose(Keep::Always, cx)));
        o.rest();
        o.wait(3);
        assert_eq!(files(&dir), 1);
    }

    /// One draft of `PATH` that a crash left. `base`: the checksum of the file then; the tests' server says none.
    fn crashed(cx: &mut TestAppContext, dir: &tempfile::TempDir, key: &str, base: &str) {
        crashed_by(cx, dir, "jump", key, base);
    }

    fn crashed_by(
        cx: &mut TestAppContext,
        dir: &tempfile::TempDir,
        via: &str,
        key: &str,
        base: &str,
    ) {
        use myxterm_drafts::{About, Key, Store, Whose};
        let key_of = Key::get_or_make(&*chain(), &dir.path().join("drafts")).expect("key");
        let s = Store::open(&dir.path().join("drafts"), key_of).expect("opens");
        let about = About {
            whose: Whose::Server {
                label: "ops@files.example".into(),
                keys: Some(vec![key.into()]),
                way: format!("ops@files.example via {via}"),
                words: format!("ops@files.example via {via}"),
            },
            path: PATH.into(),
            environment: Some("Test".into()),
            encoding: "UTF-8".into(),
            base: base.into(),
            older: false,
            at: drafts::now() - 60,
        };
        s.put(&s.id(), &about, "lost and found\n").expect("put");
        drop(s);
        again(cx, Keep::Always, dir);
    }

    #[gpui::test]
    fn what_a_crash_left_is_offered_for_the_same_file(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("dir");
        crashed(cx, &dir, "key-1", "");
        assert_eq!(cx.update(|cx| drafts::told(cx)), 1);
        // It can't be switched off by a click while that is there.
        assert!(!cx.update(|cx| drafts::choose(Keep::Never, cx)));
        assert_eq!(files(&dir), 1);

        let mut o = open_at(cx, None, PATH, b"a\n");
        assert!(o.sees("editor-draft-card"));
        assert_eq!(o.text(), "a\n", "nothing by itself");
        let lines = o.v.read_with(o.cx, |v, _| v.draft_lines()).expect("a card");
        assert_eq!(lines.len(), 3);
        assert!(lines[1].contains("ops@files.example via jump") && lines[1].contains("Test"));
        o.click("editor-draft-in");
        assert_eq!(o.text(), "lost and found\n");
        assert!(o.unsaved() && !o.sees("editor-draft-card"));
        assert_eq!(files(&dir), 1, "until this one has its own");
        o.wait(3);
        assert_eq!(files(&dir), 2);
        o.keys("cmd-z", "ctrl-z");
        assert_eq!(o.text(), "a\n");
        assert_eq!(files(&dir), 1, "the old one is still there");
        o.keys("cmd-shift-z", "ctrl-y");
        o.save();
        o.saved();
        assert_eq!(files(&dir), 0);
        assert!(o.cx.update(|_, cx| drafts::choose(Keep::Never, cx)));
    }

    #[gpui::test]
    fn another_server_at_that_address_gets_no_offer(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("dir");
        crashed(cx, &dir, "key-of-another", "");
        {
            let mut o = open_at(cx, None, PATH, b"a\n");
            assert!(!o.sees("editor-draft-card"));
        }
        // Two machines of one image, each behind its own jump host.
        crashed_by(cx, &dir, "another jump", "key-1", "");
        let mut o = open_at(cx, None, PATH, b"a\n");
        assert!(!o.sees("editor-draft-card"));
        assert_eq!(files(&dir), 2);
    }

    /// The colleague's version is on the server: only the card says that the text doesn't have it.
    #[gpui::test]
    fn a_draft_put_in_over_a_changed_file_still_says_so_after_the_next_crash(
        cx: &mut TestAppContext,
    ) {
        let changed = |o: &Open| {
            let lines = o.v.read_with(o.cx, |v, _| v.draft_lines()).expect("a card");
            lines.iter().any(|l| l.contains("has changed since"))
        };
        let dir = tempfile::tempdir().expect("dir");
        crashed(cx, &dir, "key-1", "of an older file");
        for round in 1..=2 {
            let mut o = open_at(cx, None, PATH, b"theirs\n");
            assert!(changed(&o), "round {round}");
            o.click("editor-draft-in");
            o.cx.simulate_input("more ");
            o.wait(3);
            assert_eq!(files(&dir), round + 1);
            // The next crash: the folder as it is now.
            let kept = tempfile::tempdir().expect("dir");
            let all = std::fs::read_dir(dir.path().join("drafts")).expect("dir");
            for e in all {
                let e = e.expect("entry");
                std::fs::copy(e.path(), kept.path().join(e.file_name())).expect("copy");
            }
            o.cx.update(|w, _| w.remove_window());
            drop(o);
            cx.update(|_| {});
            cx.run_until_parked();
            cx.update(|cx| cx.remove_global::<drafts::Drafts>());
            std::fs::create_dir_all(dir.path().join("drafts")).expect("dir");
            for e in std::fs::read_dir(kept.path()).expect("dir") {
                let e = e.expect("entry");
                std::fs::copy(e.path(), dir.path().join("drafts").join(e.file_name()))
                    .expect("copy");
            }
            again(cx, Keep::Always, &dir);
        }
        // Saved: the file has the text now, and what is typed then is typed over it.
        let mut o = open_at(cx, None, PATH, b"theirs\n");
        o.click("editor-draft-in");
        o.save();
        o.saved();
        assert!(o.v.read_with(o.cx, |v, _| !v.drafting.older));
    }

    #[gpui::test]
    fn a_put_in_text_that_becomes_a_secret_loses_its_draft(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("dir");
        crashed(cx, &dir, "key-1", "");
        let mut o = open_at(cx, None, PATH, b"a\n");
        o.click("editor-draft-in");
        o.wait(3);
        assert_eq!(files(&dir), 2, "the old one and its own");
        assert!(!o.sees("editor-draft"));
        o.cx.simulate_input("-----BEGIN PRIVATE KEY-----");
        o.wait(3);
        assert_eq!(files(&dir), 1, "only the old one, without the key");
        assert!(o.sees("editor-draft"), "and it says so");
    }

    fn has_key(dir: &tempfile::TempDir) -> bool {
        let key = myxterm_drafts::Key::get(&*chain(), &dir.path().join("drafts"));
        key.expect("keychain").is_some()
    }

    /// Settings that were damaged by the same power cut, reset, or come from another computer.
    #[gpui::test]
    fn a_start_with_never_deletes_nothing_by_itself(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("dir");
        crashed(cx, &dir, "key-1", "");
        again(cx, Keep::Never, &dir);
        assert_eq!((files(&dir), cx.update(|cx| drafts::told(cx))), (1, 1));
        assert!(has_key(&dir));
        let mut o = open_at(cx, None, PATH, b"a\n");
        o.click("editor-draft-in");
        assert_eq!(o.text(), "lost and found\n");
        o.wait(10);
        assert_eq!(files(&dir), 1, "no new ones are written");
        o.save();
        o.saved();
        assert!(!dir.path().join("drafts").exists(), "the last one is gone");
        assert!(!has_key(&dir));
    }

    #[gpui::test]
    fn all_go_with_one_confirmed_press(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("dir");
        crashed(cx, &dir, "key-1", "");
        cx.update(drafts::delete_all);
        cx.run_until_parked();
        assert!(!dir.path().join("drafts").exists() && !has_key(&dir));
        assert_eq!(cx.update(|cx| drafts::keep(cx)), Keep::Never);
    }

    /// The settings may roam, the choice doesn't.
    #[gpui::test]
    fn settings_of_another_computer_turn_nothing_on(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("dir");
        let at = dir.path().join("drafts");
        let place = Some(at.clone());
        cx.update(|cx| drafts::start_in(Keep::Always, place, chain, cx));
        cx.run_until_parked();
        assert!(!at.exists() && !has_key(&dir));
        assert!(cx.update(|cx| drafts::note(cx).is_some()));
        assert!(cx.update(|cx| drafts::choose(Keep::Always, cx)));
        cx.run_until_parked();
        assert!(at.exists() && cx.update(|cx| drafts::store(cx).is_some()));
    }

    #[gpui::test]
    fn drafts_whose_key_is_lost_are_told(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("dir");
        crashed(cx, &dir, "key-1", "");
        myxterm_drafts::Key::forget(&*chain(), &dir.path().join("drafts")).expect("gone");
        again(cx, Keep::Always, &dir);
        assert_eq!(cx.update(|cx| drafts::unread(cx)), 1);
        assert!(!has_key(&dir), "no new one over them");
        assert!(cx.update(|cx| drafts::store(cx).is_none()));
        cx.update(drafts::delete_unread);
        cx.run_until_parked();
        assert_eq!(files(&dir), 0);
        assert!(has_key(&dir) && cx.update(|cx| drafts::store(cx).is_some()));
    }

    #[gpui::test]
    fn an_offer_can_wait_or_go(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("dir");
        crashed(cx, &dir, "key-1", "of an older file");
        {
            let mut o = open_at(cx, None, PATH, b"a\n");
            let lines = o.v.read_with(o.cx, |v, _| v.draft_lines());
            assert_eq!(
                lines.expect("a card").len(),
                4,
                "it says that the file changed"
            );
            o.click("editor-draft-not");
            assert!(!o.sees("editor-draft-card"));
            o.cx.update(|w, _| w.remove_window());
        }
        cx.run_until_parked();
        assert_eq!(files(&dir), 1);
        let mut o = open_at(cx, None, PATH, b"a\n");
        o.click("editor-draft-delete");
        assert_eq!(files(&dir), 1, "the first press asks");
        o.click("editor-draft-delete");
        assert_eq!(files(&dir), 0);
        assert!(!o.sees("editor-draft-card"));
    }

    #[gpui::test]
    fn quitting_leaves_none(cx: &mut TestAppContext) {
        let dir = on(cx, Keep::Always);
        let mut o = open_at(cx, None, PATH, b"a\n");
        o.cx.simulate_input("typed ");
        o.wait(3);
        assert_eq!(files(&dir), 1);
        o.cx.update(|_, cx| drafts::end(cx));
        assert_eq!(files(&dir), 0);
        o.cx.simulate_input("late ");
        o.wait(10);
        assert_eq!(files(&dir), 0);
    }
}
