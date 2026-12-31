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
    // The save that was cut off may have arrived: a look comes first.
    assert!(matches!(o.last(), TestTab::Look(None)) && o.sent().is_empty());
    o.said(TabEdit::Looked(myxterm_files::EditFound::Old));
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
