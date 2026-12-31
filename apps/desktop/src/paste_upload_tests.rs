//! The card of a pasted picture or file, on a pane with a made-up connection.

use super::*;
use crate::terminal_view::type_ahead_tests::{Wire, connected, pane, settle};
use gpui::{ExternalPaths, Image, ImageFormat, TestAppContext, VisualTestContext};
use myxterm_files::{Commit, Event, SourceAfter, TermFolder as Probe, Verified};

/// A 6×4 picture as macOS hands out a screenshot without a file format of its own.
fn picture() -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(6, 4, image::Rgba([10, 20, 30, 255]))
        .write_to(&mut out, image::ImageFormat::Png)
        .expect("encode");
    out.into_inner()
}

struct Open<'a> {
    term: Entity<TerminalView>,
    wire: Wire,
    fc: Entity<FileConn>,
    wanted: std::rc::Rc<std::cell::Cell<usize>>,
    dir: tempfile::TempDir,
    cx: &'a mut VisualTestContext,
    _tx: tokio::sync::mpsc::Sender<myxterm_sshterm::Request>,
}

/// A signed-in SSH pane; the file connection is Ready with `home`, and is handed over when the pane asks for it.
fn open<'a>(cx: &'a mut TestAppContext, home: &str) -> Open<'a> {
    let (term, wire, tx, cx) = pane(cx);
    tx.try_send(connected()).expect("queue");
    settle(cx);
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("edits");
    let home = home.to_string();
    let fc = cx.update(|_, cx| {
        cx.new(|_| {
            let mut c = FileConn::for_test("ops@127.0.0.1", None, Conn::Ready, root);
            c.home = home;
            c
        })
    });
    let wanted = std::rc::Rc::new(std::cell::Cell::new(0));
    let (n, give) = (wanted.clone(), fc.clone());
    cx.update(|_, cx| {
        cx.subscribe(&term, move |term, ev: &TerminalEvent, cx| {
            if matches!(ev, TerminalEvent::FilesWanted) {
                n.set(n.get() + 1);
                term.update(cx, |t, cx| t.upload_connection(give.clone(), cx));
            }
        })
        .detach()
    });
    Open {
        term,
        wire,
        fc,
        wanted,
        dir,
        cx,
        _tx: tx,
    }
}

impl Open<'_> {
    fn paste(&mut self, entries: Vec<ClipboardEntry>) {
        self.cx
            .update(|_, cx| cx.write_to_clipboard(ClipboardItem { entries }));
        self.cx.dispatch_action(super::super::Paste);
        settle(self.cx);
    }

    fn paste_picture(&mut self) {
        self.paste(vec![ClipboardEntry::Image(Image::from_bytes(
            ImageFormat::Png,
            picture(),
        ))]);
    }

    fn file(&self, name: &str) -> PathBuf {
        let p = self.dir.path().join(name);
        std::fs::write(&p, "text").expect("write");
        p
    }

    fn paste_file(&mut self, name: &str) {
        let p = self.file(name);
        self.paste(vec![
            ClipboardEntry::ExternalPaths(ExternalPaths([p].into_iter().collect())),
            ClipboardEntry::String(gpui::ClipboardString::new(name.into())),
        ]);
    }

    fn engine(&mut self, e: Event) {
        self.fc.update(self.cx, |c, cx| c.event_for_test(e, cx));
        settle(self.cx);
    }

    fn folder(&mut self) -> Option<String> {
        self.term.read_with(self.cx, |t, cx| {
            let f = t.upload.as_ref()?.folder.clone()?;
            Some(f.read(cx).text())
        })
    }

    fn uploads(&mut self) -> Vec<crate::file_conn::TestUpload> {
        self.fc
            .read_with(self.cx, |c, _| c.test_uploads.clone().expect("test"))
    }

    fn done(&mut self, id: u64, at: &str) {
        self.engine(Event::TransferDone {
            id,
            name: "x".into(),
            local_or_remote: at.into(),
            bytes: 1,
            verified: Verified::Sha256("0".into()),
            commit: Commit::Link,
            source: SourceAfter::Kept,
            continued: None,
            changed: false,
        });
    }

    /// What was offered to copy, and why.
    fn offer(&mut self) -> Option<(String, Why)> {
        self.term
            .read_with(self.cx, |t, _| match &t.upload.as_ref()?.step {
                Step::Offer(text, why) => Some((text.clone(), *why)),
                _ => None,
            })
    }

    fn refused(&mut self) -> Option<String> {
        self.term
            .read_with(self.cx, |t, _| match &t.upload.as_ref()?.step {
                Step::Refused(why) => Some(why.clone()),
                _ => None,
            })
    }

    fn has_card(&mut self) -> bool {
        self.term.read_with(self.cx, |t, _| t.upload.is_some())
    }

    fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        settle(self.cx);
    }
}

/// The whole way of a screenshot: nothing goes out by itself; the card names a private folder; the file is 0600 there;
/// the path comes to the prompt without Enter and the copy on this computer is gone.
#[gpui::test]
fn a_picture_goes_to_a_private_folder_and_its_path_to_the_prompt(cx: &mut TestAppContext) {
    let mut o = open(cx, "/home/ops");
    o.paste_picture();
    assert_eq!(o.wanted.get(), 1);
    assert!(o.cx.debug_bounds("paste-upload-card").is_some());
    assert_eq!(o.folder(), None, "the host is still asked");
    o.keys("enter");
    assert!(o.uploads().is_empty(), "nowhere to send it yet");
    o.engine(Event::TermFolder(Probe::Unknown));
    o.engine(Event::TempFolder(Some("/tmp".into())));
    let folder = o.folder().expect("a folder");
    assert!(folder.starts_with("/tmp/myxterm-"), "{folder}");
    assert!(o.uploads().is_empty(), "never by itself");
    o.keys("enter");
    let sent = o.uploads();
    let (paths, dir, how) = &sent[0];
    assert_eq!((sent.len(), dir), (1, &folder));
    assert_eq!(
        *how,
        Fresh {
            mode: Some(0o600),
            private_folder: true
        }
    );
    let staged = paths[0].clone();
    assert_eq!(std::fs::read(&staged).expect("staged"), picture());
    assert_eq!(o.wire.text(), "");
    let at = format!("{folder}/picture-1.png");
    o.done(1000, &at);
    assert_eq!(o.wire.text(), at, "typed, without Enter");
    assert!(!o.has_card());
    assert!(!staged.exists(), "the copy here is gone");
}

/// Files win over the names a file manager puts beside them; the folder the shell reported is taken; odd names arrive
/// quoted.
#[gpui::test]
fn a_file_goes_to_the_folder_of_the_shell(cx: &mut TestAppContext) {
    let mut o = open(cx, "/home/ops");
    o.term.update(o.cx, |t, _| {
        t.cwd = Some(myxterm_terminal::WorkingDir {
            host: "127.0.0.1".into(),
            path: "/srv/my app".into(),
        })
    });
    o.paste_file("a b.txt");
    assert_eq!(o.folder().as_deref(), Some("/srv/my app"));
    o.keys("enter");
    let sent = o.uploads();
    assert_eq!(sent[0].1, "/srv/my app");
    assert_eq!(sent[0].2, Fresh::default());
    o.done(1000, "/srv/my app/a b (1).txt");
    assert_eq!(o.wire.text(), "'/srv/my app/a b (1).txt'");
}

/// Text stays text, and wins over a picture of it.
#[gpui::test]
fn text_is_pasted_as_before(cx: &mut TestAppContext) {
    let mut o = open(cx, "/home/ops");
    o.paste(vec![
        ClipboardEntry::Image(Image::from_bytes(ImageFormat::Png, picture())),
        ClipboardEntry::String(gpui::ClipboardString::new("uptime".into())),
    ]);
    assert_eq!(o.wire.text(), "uptime");
    assert!(!o.has_card());
    assert_eq!(o.wanted.get(), 0);
}

/// Something typed meanwhile, or another session in the pane: the path is only offered, with the reason.
#[gpui::test]
fn a_path_is_not_typed_into_something_else(cx: &mut TestAppContext) {
    let mut o = open(cx, "/home/ops");
    o.paste_file("a.txt");
    o.engine(Event::TermFolder(Probe::Here("/srv".into())));
    o.keys("enter");
    o.term.update(o.cx, |t, cx| {
        t.typed(b"ls".to_vec(), myxterm_terminal::kitty::Typed::Text, cx)
    });
    o.done(1000, "/srv/a.txt");
    assert_eq!(o.wire.text(), "ls");
    assert_eq!(o.offer(), Some(("/srv/a.txt".into(), Why::Typed)));
    let copy = o.cx.debug_bounds("pu-copy").expect("copy button").center();
    o.cx.simulate_click(copy, gpui::Modifiers::none());
    settle(o.cx);
    let clip =
        o.cx.update(|_, cx| cx.read_from_clipboard().and_then(|i| i.text()));
    assert_eq!(clip.as_deref(), Some("/srv/a.txt"));
    assert!(!o.has_card());

    o.paste_file("a.txt");
    o.engine(Event::TermFolder(Probe::Here("/srv".into())));
    o.keys("enter");
    o.term.update(o.cx, |t, _| t.sessions += 1);
    o.done(2000, "/srv/a (1).txt");
    assert_eq!(o.offer().map(|(_, w)| w), Some(Why::Reconnected));
    assert_eq!(o.wire.text(), "ls");
}

/// The shell sits in `ssh` or a container: the file goes to the bound host, and its path never to the other one.
#[gpui::test]
fn a_shell_on_another_machine_only_gets_an_offer(cx: &mut TestAppContext) {
    let mut o = open(cx, "/home/ops");
    o.paste_file("a.txt");
    o.engine(Event::TermFolder(Probe::Elsewhere("ssh".into())));
    o.engine(Event::TempFolder(None));
    assert_eq!(
        o.folder().as_deref(),
        Some("/home/ops"),
        "no temporary folder"
    );
    o.keys("enter");
    assert!(!o.uploads()[0].2.private_folder);
    o.done(1000, "/home/ops/a.txt");
    assert_eq!(o.wire.text(), "");
    assert_eq!(o.offer().map(|(_, w)| w), Some(Why::Elsewhere));
}

/// A Windows host: its start folder, its spelling, no guessing about the shell.
#[gpui::test]
fn a_windows_host_gets_its_own_spelling(cx: &mut TestAppContext) {
    let mut o = open(cx, "/C:/Users/ops");
    o.paste_picture();
    assert_eq!(o.folder().as_deref(), Some(r"C:\Users\ops"));
    o.keys("enter");
    let sent = o.uploads();
    assert_eq!(sent[0].1, "/C:/Users/ops");
    assert_eq!(sent[0].2, Fresh::default());
    o.done(1000, "/C:/Users/ops/a b.png");
    assert_eq!(
        o.offer(),
        Some(("\"C:\\Users\\ops\\a b.png\"".into(), Why::WindowsHost))
    );
    assert_eq!(o.wire.text(), "");
}

/// PROD: Enter does nothing, the first U only arms, a second one at once is no answer, and a changed folder starts over.
#[gpui::test]
fn prod_needs_two_presses_and_never_enter(cx: &mut TestAppContext) {
    let mut o = open(cx, "/home/ops");
    o.term
        .update(o.cx, |t, _| t.link.bind(Some("s".into()), true));
    o.paste_file("a.txt");
    o.engine(Event::TermFolder(Probe::Here("/srv".into())));
    o.keys("enter");
    let armed = |o: &mut Open| {
        o.term.read_with(o.cx, |t, _| {
            t.upload.as_ref().is_some_and(|u| u.armed.is_some())
        })
    };
    assert!(!armed(&mut o));
    o.keys("u");
    assert!(armed(&mut o) && o.uploads().is_empty());
    // The arming ages by the real clock: from just now, so that a slow machine doesn't wait it out.
    o.term.update(o.cx, |t, _| {
        t.upload.as_mut().expect("card").armed = Some(Instant::now());
    });
    o.cx.simulate_keystrokes("u");
    assert!(o.uploads().is_empty(), "too soon");
    let field = o.term.read_with(o.cx, |t, _| {
        t.upload.as_ref().and_then(|u| u.folder.clone())
    });
    field.expect("field").update(o.cx, |f, cx| {
        f.set_text("/srv/other", cx);
        cx.emit(InputEvent::Changed);
    });
    settle(o.cx);
    assert!(!armed(&mut o), "another folder, another question");
    o.keys("u");
    let long_ago = Instant::now().checked_sub(ARM * 2);
    o.term.update(o.cx, |t, _| {
        t.upload.as_mut().expect("card").armed = long_ago;
    });
    o.keys("u");
    assert_eq!(o.uploads()[0].1, "/srv/other");
}

/// While the card asks, keys and pastes stay out of the shell; Esc leaves nothing behind.
#[gpui::test]
fn the_card_keeps_the_keys_and_esc_drops_it(cx: &mut TestAppContext) {
    let mut o = open(cx, "/home/ops");
    o.paste_picture();
    o.engine(Event::TermFolder(Probe::Here("/srv".into())));
    let staged = o
        .term
        .read_with(o.cx, |t, _| match &t.upload.as_ref().expect("card").what {
            What::Picture(s) => s.staged.as_ref().map(|s| s.path().to_path_buf()),
            _ => None,
        });
    let staged = staged.expect("staged");
    assert!(staged.exists());
    o.keys("x");
    o.paste(vec![ClipboardEntry::String(gpui::ClipboardString::new(
        "rm x".into(),
    ))]);
    o.keys("f");
    let in_field = |o: &mut Open| {
        let f = o.term.read_with(o.cx, |t, cx| {
            let f = t.upload.as_ref()?.folder.as_ref()?;
            Some(f.focus_handle(cx))
        });
        o.cx.update(|w, _| f.is_some_and(|f| f.is_focused(w)))
    };
    assert!(in_field(&mut o), "F: the folder");
    o.keys("escape");
    assert!(!in_field(&mut o) && o.has_card(), "back on the terminal");
    o.keys("escape");
    assert!(!o.has_card() && !staged.exists());
    assert!(o.uploads().is_empty());
    assert_eq!(o.wire.text(), "");
}

/// A failed upload asks again with the reason; a wrong folder never reaches the queue; a lost connection says so.
#[gpui::test]
fn failures_are_said_and_nothing_is_typed(cx: &mut TestAppContext) {
    let mut o = open(cx, "/home/ops");
    o.paste_file("a.txt");
    o.engine(Event::TermFolder(Probe::Here("/etc".into())));
    o.keys("enter");
    o.engine(Event::TransferFailed {
        id: 1000,
        name: "a.txt".into(),
        message: "permission denied".into(),
    });
    let note = |o: &mut Open| {
        o.term
            .read_with(o.cx, |t, _| t.upload.as_ref().and_then(|u| u.note.clone()))
    };
    assert_eq!(note(&mut o).as_deref(), Some("permission denied"));
    let field = o.term.read_with(o.cx, |t, _| {
        t.upload.as_ref().and_then(|u| u.folder.clone())
    });
    field
        .expect("field")
        .update(o.cx, |f, cx| f.set_text("srv", cx));
    o.keys("enter");
    assert_eq!(o.uploads().len(), 1, "not a folder: not sent");
    assert!(note(&mut o).is_some());
    let field = o.term.read_with(o.cx, |t, _| {
        t.upload.as_ref().and_then(|u| u.folder.clone())
    });
    field
        .expect("field")
        .update(o.cx, |f, cx| f.set_text("~/in", cx));
    o.keys("enter");
    assert_eq!(o.uploads()[1].1, "/home/ops/in");
    o.engine(Event::Unavailable {
        reason: "gone".into(),
    });
    assert!(o.refused().is_some());
    assert_eq!(o.wire.text(), "");
}

/// Where no file can go, the card says so and nothing is started.
#[gpui::test]
fn hosts_without_a_file_channel_say_so(cx: &mut TestAppContext) {
    let mut o = open(cx, "/home/ops");
    o.fc.update(o.cx, |c, _| c.conn = Conn::Scp("no sftp".into()));
    o.paste_file("a.txt");
    assert!(o.refused().expect("words").contains("SCP"));
    o.keys("escape");
    assert!(!o.has_card());
    o.fc.update(o.cx, |c, _| c.conn = Conn::NoSftp("switch".into()));
    o.paste_file("a.txt");
    assert!(o.refused().expect("words").contains("switch"));
    o.term.update(o.cx, |t, _| {
        t.identity = Identity::Telnet {
            host: "127.0.0.1".into(),
            port: 23,
            via: None,
        }
    });
    o.paste_file("a.txt");
    assert!(o.refused().expect("words").contains("Telnet"));
    assert_eq!(
        o.wanted.get(),
        2,
        "telnet has no file connection to ask for"
    );
    assert!(o.uploads().is_empty());
    assert_eq!(o.wire.text(), "");
}

/// A local shell gets the path itself, quoted, at once; a picture is saved here first, after the card.
#[gpui::test]
fn a_local_shell_gets_the_local_path(cx: &mut TestAppContext) {
    let mut o = open(cx, "/home/ops");
    o.term.update(o.cx, |t, _| {
        t.identity = Identity::Local {
            shell: if cfg!(windows) { "PowerShell 7" } else { "zsh" }.into(),
        }
    });
    let path = o.file("a b.txt");
    o.paste_file("a b.txt");
    assert_eq!(o.wire.text(), format!("'{}'", path.display()));
    assert!(!o.has_card());
    o.paste_picture();
    assert!(o.has_card(), "never by itself");
    o.keys("enter");
    let text = o.wire.text();
    let at = text.rsplit("txt'").next().expect("path").trim_matches('\'');
    assert_eq!(std::fs::read(at).expect("saved"), picture());
    let _ = std::fs::remove_file(at);
    let _ = std::path::Path::new(at).parent().map(std::fs::remove_dir);
    assert_eq!(o.wanted.get(), 0);
}

/// A dropped file opens the same card.
#[gpui::test]
fn a_drop_opens_the_card(cx: &mut TestAppContext) {
    let mut o = open(cx, "/home/ops");
    let path = o.file("a.txt");
    let at = o
        .term
        .read_with(o.cx, |t, _| t.bounds.expect("laid out").center());
    let paths = ExternalPaths([path].into_iter().collect());
    o.cx.simulate_event(gpui::FileDropEvent::Entered {
        position: at,
        paths,
    });
    o.cx.simulate_event(gpui::FileDropEvent::Submit { position: at });
    settle(o.cx);
    assert!(o.has_card());
    assert_eq!(o.wanted.get(), 1);
}
