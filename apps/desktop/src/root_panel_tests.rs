//! Files as root (SFTP-101) in the panel: what starts it, what shows it, what it refuses, and what is left after its end.

use super::edit_ui_tests::{Open, entry, open, press, top};
use super::*;
use crate::edit_copy::Origin;
use gpui::TestAppContext;
use myxterm_files::root::{Lost, RootStop};
use myxterm_files::{EditBaseline, Event};
use std::path::PathBuf;

fn redraw(o: &mut Open) {
    o.cx.run_until_parked();
    o.cx.update(|window, _| window.refresh());
    o.cx.run_until_parked();
}

/// Files as root, on: as after the engine said it is ready, with /etc listed.
fn root_on(o: &mut Open) -> (Entity<FilesPanel>, Entity<FileConn>) {
    let (panel, fc) = (o.panel.clone(), o.fc.clone());
    let root = o.cx.update(|window, cx| {
        let c = cx.new(|cx| {
            let mut c = FileConn::as_root(&fc, cx);
            c.conn = Conn::Ready;
            c
        });
        panel.update(cx, |p, cx| p.show_root(c.clone(), window, cx));
        c
    });
    let shown = o.cx.update(|_, cx| FilesPanel::shown(&panel, cx));
    assert_ne!(shown, panel);
    shown.update(o.cx, |p, cx| {
        p.conn = Conn::Ready;
        let entries = vec![entry("app.conf", false, 4), entry("ssh", true, 0)];
        p.list.set_listing("/etc".into(), entries, None);
        cx.notify();
    });
    redraw(o);
    (shown, root)
}

/// A copy of /etc/app.conf on this computer; changed in the editor if `changed`.
fn copy_of(o: &mut Open, fc: &Entity<FileConn>, changed: bool) -> (u64, PathBuf) {
    fc.update(o.cx, |c, _| {
        let origin = Origin {
            host: c.label.clone(),
            server_name: None,
        };
        let t = c
            .edits
            .start("/etc/app.conf", "app.conf", origin)
            .expect("copy dir");
        std::fs::write(t.file(), b"a=1\n").expect("write copy");
        let sha = crate::edit_copy::sha256_file(t.file()).expect("hash");
        t.downloaded(EditBaseline {
            path: "/etc/app.conf".into(),
            size: 4,
            mtime: Some(1_700_000_000),
            sha256: sha,
            uid: Some(0),
            gid: Some(0),
            permissions: Some(0o100600),
        });
        let made = (t.key, t.file().to_path_buf());
        if changed {
            std::fs::write(&made.1, b"a=2 more\n").expect("save");
        }
        made
    })
}

fn end(o: &mut Open) {
    let panel = o.panel.clone();
    panel.update(o.cx, |p, cx| p.root_end("Files as root ended.".into(), cx));
    redraw(o);
}

/// The toolbar and the palette only show a card. Without the terminal's own connection there isn't even that, and a
/// press on the card's button starts nothing.
#[gpui::test]
fn it_starts_only_from_the_card_and_only_over_the_terminals_connection(cx: &mut TestAppContext) {
    let o = &mut open(cx, true);
    let panel = o.panel.clone();
    panel.update(o.cx, |p, cx| p.ask_root(cx));
    redraw(o);
    let (card, notice) = panel.read_with(o.cx, |p, _| (p.root_card, p.notice.clone()));
    assert!(!card);
    assert!(notice.is_some_and(|n| n.contains("built-in SSH engine")));

    panel.update(o.cx, |p, cx| {
        p.root_card = true;
        cx.notify();
    });
    redraw(o);
    assert!(o.cx.debug_bounds("files-root-card").is_some());
    assert_eq!(top(o), Some(CardId::RootStart));
    // Production: the first press only arms.
    press(o, CardAction::RootStart);
    assert!(panel.read_with(o.cx, |p, _| p.root_card));
    press(o, CardAction::RootStart);
    let (card, root, notice) = panel.read_with(o.cx, |p, _| {
        (p.root_card, p.root.is_some(), p.notice.clone())
    });
    assert!(!card && !root, "no connection to start it on");
    assert!(notice.is_some());
    // The safe button is first, and it closes the card.
    assert_eq!(card_actions(CardId::RootStart)[0], CardAction::Cancel);
    panel.update(o.cx, |p, cx| {
        p.root_card = true;
        cx.notify();
    });
    redraw(o);
    press(o, CardAction::Cancel);
    assert!(!panel.read_with(o.cx, |p, _| p.root_card));
}

/// A tab in a container has no Files as root: the host's files are not the container's.
#[gpui::test]
fn a_container_tab_has_none(cx: &mut TestAppContext) {
    let o = &mut open(cx, false);
    let panel = o.panel.clone();
    panel.update(o.cx, |p, cx| {
        p.container = Some("nginx".into());
        assert!(p.root_blocked(cx).is_some_and(|w| w.contains("container")));
    });
}

/// The mark is there from the first frame at any width, and gone with the mode; the normal panel is back then.
#[gpui::test]
fn the_mark_stays_as_long_as_it_is_on(cx: &mut TestAppContext) {
    let o = &mut open(cx, false);
    assert!(o.cx.debug_bounds("files-root-mark").is_none());
    let (shown, fc) = root_on(o);
    assert!(mark_is_whole());
    for w in [420.0, 285.0, 200.0] {
        o.cx.simulate_resize(gpui::size(px(w), px(600.0)));
        redraw(o);
        let mark = o.cx.debug_bounds("files-root-mark").expect("the mark");
        assert!(
            mark.right() <= px(w) && mark.size.width > px(40.0),
            "{w}: {mark:?}"
        );
        let end = o.cx.debug_bounds("files-root-end").expect("End");
        assert!(end.right() <= px(w), "{w}: {end:?}");
    }
    // Also while sudo hasn't answered.
    for conn in [Conn::Starting, Conn::Waiting, Conn::Ready] {
        fc.update(o.cx, |c, _| c.conn = conn.clone());
        shown.update(o.cx, |p, cx| {
            p.conn = conn;
            cx.notify();
        });
        redraw(o);
        assert!(o.cx.debug_bounds("files-root-mark").is_some());
        assert!(o.panel.read_with(o.cx, |p, cx| p.root_is_on(cx)));
    }
    let b = o.cx.debug_bounds("files-root-end").expect("End");
    o.cx.simulate_click(b.center(), Modifiers::none());
    redraw(o);
    assert!(o.cx.debug_bounds("files-root-mark").is_none());
    let panel = o.panel.clone();
    assert!(panel.read_with(o.cx, |p, cx| p.root.is_none() && !p.root_is_on(cx)));
    assert_eq!(o.cx.update(|_, cx| FilesPanel::shown(&panel, cx)), panel);
}

fn mark_is_whole() -> bool {
    let m = as_root::mark_text();
    m.starts_with(crate::admin::TAG) && m.len() > crate::admin::TAG.len() + 4
}

/// As root the panel opens and saves single files. Whatever else its keys, buttons and calls ask for is refused with a
/// sentence, before a card or a request.
#[gpui::test]
fn it_does_nothing_but_open_and_save(cx: &mut TestAppContext) {
    type Act = fn(&mut FilesPanel, &mut Window, &mut Context<FilesPanel>);
    let acts: [(&str, Act); 13] = [
        ("new folder", |p, w, cx| p.begin_new_folder(w, cx)),
        ("rename", |p, w, cx| p.begin_rename(w, cx)),
        ("chmod", |p, w, cx| p.begin_chmod(w, cx)),
        ("delete", |p, _, cx| p.begin_delete(cx)),
        ("upload", |p, _, cx| p.upload_dialog(cx)),
        ("dropped files", |p, _, cx| {
            p.upload_paths(vec!["/tmp/x".into()], "/etc".into(), cx)
        }),
        ("download", |p, _, cx| p.download_selected(cx)),
        ("download to", |p, _, cx| p.download_to(cx)),
        ("download one", |p, _, cx| {
            p.start_download("/etc/app.conf".into(), "app.conf".into(), 4, cx)
        }),
        ("terminal here", |p, _, cx| p.open_terminal_here(cx)),
        ("follow", |p, _, cx| p.toggle_follow(cx)),
        ("go to the terminal's folder", |p, _, cx| {
            p.go_to_terminal_click(cx)
        }),
        ("operate", |p, _, cx| {
            p.operate_in(
                "/etc".into(),
                Op::Chmod {
                    name: "app.conf".into(),
                    mode: 0o666,
                },
                cx,
            )
        }),
    ];
    let o = &mut open(cx, false);
    let (shown, fc) = root_on(o);
    for (name, act) in acts {
        o.cx.update(|window, cx| {
            shown.update(cx, |p, cx| {
                p.notice = None;
                assert!(p.list.jump_to_prefix("app"));
                act(p, window, cx);
                assert!(p.notice.is_some(), "{name}: said why");
                assert!(
                    p.new_folder.is_none()
                        && p.rename.is_none()
                        && p.confirm_delete.is_none()
                        && p.confirm_chmod.is_none()
                        && !p.follow,
                    "{name}"
                );
            })
        });
        o.cx.run_until_parked();
        let asked = fc.read_with(o.cx, |c, _| {
            c.test_uploads.as_ref().is_some_and(|u| !u.is_empty())
                || !c.test_downloads.is_empty()
                || c.has_ops()
        });
        assert!(!asked, "{name}: something was asked for");
    }
    shown.read_with(o.cx, |p, cx| {
        assert!(p.preview_blocked(cx).is_some());
        assert!(!p.accepts_external(Side::Remote) && !p.drags_out(Side::Remote));
    });
    let rows = shown.read_with(o.cx, |p, cx| p.menu_rows(cx));
    assert!(!rows.is_empty());
    for r in rows {
        assert!(
            matches!(
                r.act,
                FileAct::Open | FileAct::Edit | FileAct::CopyPath | FileAct::Refresh
            ),
            "{:?}",
            r.act
        );
    }
}

/// M5(a): at the end an unchanged copy is deleted at once. A changed one waits, with the panel, until it is dealt with;
/// then the normal panel is back.
#[gpui::test]
fn after_the_end_only_changed_copies_wait(cx: &mut TestAppContext) {
    let o = &mut open(cx, false);
    let (_, fc) = root_on(o);
    let (_, clean) = copy_of(o, &fc, false);
    assert!(clean.exists());
    end(o);
    assert!(!clean.exists());
    assert!(o.panel.read_with(o.cx, |p, _| p.root.is_none()));

    let (shown, fc) = root_on(o);
    let (key, changed) = copy_of(o, &fc, true);
    end(o);
    assert!(changed.exists(), "the person's work isn't thrown away");
    assert!(!o.panel.read_with(o.cx, |p, cx| p.root_is_on(cx)));
    assert_eq!(
        o.cx.update(|_, cx| FilesPanel::shown(&o.panel, cx)),
        shown,
        "it is still listed"
    );
    assert!(o.cx.debug_bounds("files-root-again").is_some());
    // "Again" is the same card, never a start.
    let b = o.cx.debug_bounds("files-root-again").expect("again");
    o.cx.simulate_click(b.center(), Modifiers::none());
    redraw(o);
    assert!(shown.read_with(o.cx, |p, _| p.root_card));
    assert!(!fc.read_with(o.cx, |c, _| c.root_is_on()));
    fc.update(o.cx, |c, cx| {
        c.edits.remove(key);
        cx.notify();
    });
    redraw(o);
    assert!(!changed.exists());
    assert!(o.panel.read_with(o.cx, |p, _| p.root.is_none()));
}

/// What the engine said before it was ended comes late: it doesn't bring the mode back.
#[gpui::test]
fn an_answer_after_the_end_turns_nothing_on(cx: &mut TestAppContext) {
    let o = &mut open(cx, false);
    let (_, fc) = root_on(o);
    copy_of(o, &fc, true);
    end(o);
    fc.update(o.cx, |c, cx| {
        c.handle(Event::RootReady { keeps: true }, cx);
        c.handle(Event::Ready { home: "/".into() }, cx);
        assert!(!c.root_is_on());
        assert!(matches!(c.conn, Conn::Unavailable(_)));
    });
}

/// The session became PROD while Files as root was on: from then on its saves and deletions ask twice too.
#[gpui::test]
fn it_follows_the_sessions_environment(cx: &mut TestAppContext) {
    let o = &mut open(cx, false);
    let (shown, fc) = root_on(o);
    assert!(!fc.read_with(o.cx, |c, _| c.is_prod()));
    let normal = o.fc.clone();
    normal.update(o.cx, |c, cx| c.set_environment(Some("prod".into()), cx));
    o.cx.run_until_parked();
    assert!(fc.read_with(o.cx, |c, _| c.is_prod()));
    assert!(shown.read_with(o.cx, |p, _| p.is_prod()));
}

/// Every way the engine stops ends it, with a sentence of its own.
#[gpui::test]
fn every_stop_ends_it_and_says_why(cx: &mut TestAppContext) {
    let o = &mut open(cx, false);
    let mut said = std::collections::HashSet::new();
    for stop in [
        RootStop::Cancelled,
        RootStop::NoSudo,
        RootStop::NoServer,
        RootStop::NotAllowed,
        RootStop::NeedsTerminal,
        RootStop::WrongPassword,
        RootStop::Silent,
        RootStop::NotRoot,
        RootStop::Idle,
        RootStop::Failed("the channel closed".into()),
    ] {
        let (_, fc) = root_on(o);
        fc.update(o.cx, |c, cx| c.handle(Event::RootStopped(stop.clone()), cx));
        redraw(o);
        let (gone, notice) = (o.panel).read_with(o.cx, |p, _| (p.root.is_none(), p.notice.clone()));
        assert!(gone, "{stop:?}");
        assert!(said.insert(notice.expect("a sentence")), "{stop:?}");
    }
}

/// What can't be kept is asked before the write; the first button writes nothing; a missing file is never made.
#[test]
fn a_loss_is_a_question_and_root_makes_no_file() {
    let lost = EditQuestionKind::AttributesLost {
        lost: vec![Lost::Acl, Lost::Label],
    };
    let id = CardId::EditAsk(1, AskKind::of(&lost, true));
    assert_eq!(
        card_actions(id),
        &[CardAction::KeepMine, CardAction::UploadAnyway]
    );
    assert!(CardAction::UploadAnyway.destructive() && CardAction::RootStart.destructive());
    let gone = AskKind::of(&EditQuestionKind::Missing, true);
    assert_eq!(
        card_actions(CardId::EditAsk(1, gone)),
        &[CardAction::KeepMine]
    );
    let all = [
        Lost::Attributes,
        Lost::Acl,
        Lost::Label,
        Lost::Links,
        Lost::Unknown,
    ];
    let lines = as_root::lost_lines(&all);
    let distinct: std::collections::HashSet<_> = lines.iter().collect();
    assert_eq!(distinct.len(), all.len());
    assert_eq!(as_root::save_lines("/etc/hosts").len(), 1);
    for p in ["/etc/sudoers", "/etc/sudoers.d/ops"] {
        assert!(as_root::save_lines(p)[1].contains("visudo"), "{p}");
    }
}

/// S6: the proof of a press is made in one place, the card's button, and nothing of agents, automation, restore or the
/// command line knows the connection of Files as root.
#[test]
fn only_the_cards_button_starts_it() {
    fn walk(dir: &std::path::Path, f: &mut impl FnMut(&str, &str)) {
        for e in std::fs::read_dir(dir).expect("dir").flatten() {
            let (p, name) = (e.path(), e.file_name().to_string_lossy().into_owned());
            if p.is_dir() {
                if !["target", "tests", "fuzz", ".git", ".claude"].contains(&name.as_str()) {
                    walk(&p, f);
                }
            } else if name.ends_with(".rs") && !name.ends_with("tests.rs") {
                let text = std::fs::read_to_string(&p).expect("source");
                f(
                    &name,
                    text.split("#[cfg(test)]\nmod ").next().unwrap_or(&text),
                );
            }
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let (mut presses, mut users) = (Vec::new(), std::collections::BTreeSet::new());
    for d in ["crates", "apps", "engines"] {
        walk(&root.join(d), &mut |name, code| {
            for _ in 0..code.matches("Press::by_a_person()").count() {
                presses.push(name.to_string());
            }
            for word in ["root_conn(", "start_root(", "root_start(", ".root_login("] {
                if code.contains(word) {
                    users.insert(name.to_string());
                }
            }
        });
    }
    assert_eq!(presses, ["root_panel.rs"]);
    assert_eq!(
        users.into_iter().collect::<Vec<_>>(),
        [
            "edit_guard.rs",  // the questions at a close, the looks at the copies
            "files_panel.rs", // the card's button
            "root_conn.rs",
            "root_panel.rs"
        ]
    );
}
