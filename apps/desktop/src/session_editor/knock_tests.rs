//! Port knocking in the session window (SSH-114).

use super::*;
use gpui::{TestAppContext, VisualTestContext};

fn open<'a>(
    cx: &'a mut TestAppContext,
    ports: Option<&str>,
) -> (Entity<SessionEditor>, &'a mut VisualTestContext) {
    let mut e = myxterm_sessions::entry("web", "192.0.2.1", Some("admin"), None);
    e.id = "k1".into();
    e.ssh.engine = Some(Engine::Builtin);
    e.ssh.knock = ports.map(|p| KnockRow {
        ports: p.into(),
        pause_ms: Some(300),
        wait_ms: None,
        only: Some(IpKind::Ipv6),
    });
    cx.add_window_view(|window, cx| {
        SessionEditor::new(Some(&e), Vec::new(), Vec::new(), Vec::new(), window, cx)
    })
}

fn built(
    ed: &Entity<SessionEditor>,
    cx: &mut VisualTestContext,
) -> Result<Option<KnockRow>, String> {
    ed.read_with(cx, |e, cx| e.build(cx)).map(|e| e.ssh.knock)
}

fn typed(ed: &Entity<SessionEditor>, t: &str, cx: &mut VisualTestContext) {
    let field = ed.read_with(cx, |e, _| e.knock.clone());
    field.update(cx, |f, cx| f.set_text(t, cx));
}

#[gpui::test]
fn the_row_is_kept_changed_and_cleared(cx: &mut TestAppContext) {
    let (ed, cx) = open(cx, Some("7000 8000/udp"));
    let row = built(&ed, cx).unwrap().expect("as it was");
    assert_eq!(
        (row.ports.as_str(), row.pause_ms, row.wait_ms),
        ("7000 8000/udp", Some(300), None)
    );
    assert_eq!(row.only, Some(IpKind::Ipv6));
    typed(&ed, "9000", cx);
    assert_eq!(built(&ed, cx).unwrap().expect("typed").ports, "9000");
    for wrong in ["70000", "7000/icmp", "ssh"] {
        typed(&ed, wrong, cx);
        assert!(
            built(&ed, cx).is_err_and(|e| e.contains("knock first")),
            "{wrong}"
        );
    }
    typed(&ed, "  ", cx);
    assert_eq!(built(&ed, cx), Ok(None));
}

/// The system's ssh can't knock: the window says so, and Save doesn't keep a row that nothing would send.
#[gpui::test]
fn the_systems_ssh_takes_no_row(cx: &mut TestAppContext) {
    let (ed, cx) = open(cx, Some("7000"));
    ed.update(cx, |e, cx| {
        e.page = Page::Network;
        e.engine = Engine::System;
        cx.notify();
    });
    cx.simulate_resize(gpui::size(px(900.0), px(2000.0)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("editor-not-knocked").is_some());
    assert!(built(&ed, cx).is_err_and(|e| e.contains("built-in SSH engine")));
}

fn risky(ed: &Entity<SessionEditor>, cx: &mut VisualTestContext) -> String {
    ed.read_with(cx, |e, cx| e.risky_changes(&e.build(cx).unwrap()))
        .join("\n")
}

/// K1: a row that came with the session is listed before Save agrees to it.
#[gpui::test]
fn a_row_that_came_with_the_session_is_shown_before_it_is_saved(cx: &mut TestAppContext) {
    let (ed, cx) = open(cx, Some("7000"));
    assert!(risky(&ed, cx).contains("7000"));
}

/// K1: one typed here needs no second Save, except on PROD. The command that can be copied hasn't got it.
#[gpui::test]
fn a_typed_row_is_shown_on_prod_before_it_is_saved(cx: &mut TestAppContext) {
    let (ed, cx) = open(cx, None);
    assert_eq!(risky(&ed, cx), "");
    typed(&ed, "7171", cx);
    assert_eq!(risky(&ed, cx), "");
    ed.update(cx, |e, _| e.base.environment = Some("prod".into()));
    assert!(risky(&ed, cx).contains("7171"));
    let command = ed.read_with(cx, |e, cx| e.preview(cx)).expect("a command");
    assert!(!command.contains("7171"), "{command}");
}
