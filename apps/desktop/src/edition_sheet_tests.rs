//! MAS-001, REG-301: the App Store edition's window about itself. These run in the ordinary build: the first start is asked for
//! with `store: true`.
use super::*;
use crate::workspace::hosts_ui_tests;
use gpui::{TestAppContext, VisualTestContext};

fn offer(ws: &Entity<Workspace>, store: bool, cx: &mut VisualTestContext) {
    ws.update_in(cx, |ws, window, cx| {
        ws.edition_first_frame(store, window, cx)
    });
    cx.run_until_parked();
}

fn shown(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    ws.read_with(cx, |ws, _| ws.sheet.is_some())
}

#[test]
fn it_shows_once_and_not_after_a_restart() {
    hosts_ui_tests::in_profile("workspace::edition_sheet::tests::once_child");
}

#[gpui::test]
#[ignore = "runs in a profile of its own"]
fn once_child(cx: &mut TestAppContext) {
    let (ws, cx) = hosts_ui_tests::open(cx, 1);
    offer(&ws, false, cx);
    assert!(!shown(&ws, cx), "the website edition says nothing");
    offer(&ws, true, cx);
    assert!(shown(&ws, cx));
    cx.simulate_keystrokes("escape");
    assert!(!shown(&ws, cx));
    offer(&ws, true, cx);
    assert!(!shown(&ws, cx), "once");
    // The next start reads the same profile.
    let (saved, _) = crate::app_settings::load();
    assert!(saved.edition_note_shown);
    let (again, cx) = cx.add_window_view(Workspace::new);
    offer(&again, true, cx);
    assert!(!shown(&again, cx), "not after a restart");
}

#[test]
fn it_never_comes_over_something_open() {
    hosts_ui_tests::in_profile("workspace::edition_sheet::tests::busy_child");
}

#[gpui::test]
#[ignore = "runs in a profile of its own"]
fn busy_child(cx: &mut TestAppContext) {
    let (ws, cx) = hosts_ui_tests::open(cx, 1);
    ws.update_in(cx, |ws, window, cx| ws.open_about(window, cx));
    cx.run_until_parked();
    offer(&ws, true, cx);
    assert!(!shown(&ws, cx));
    assert!(
        !ws.read_with(cx, |ws, _| ws.edition_note_shown),
        "the next start tries again"
    );
}

#[test]
fn keys_close_it_and_give_the_keyboard_back() {
    hosts_ui_tests::in_profile("workspace::edition_sheet::tests::keys_child");
}

#[gpui::test]
#[ignore = "runs in a profile of its own"]
fn keys_child(cx: &mut TestAppContext) {
    let (ws, cx) = hosts_ui_tests::open(cx, 1);
    let before = cx.update(|window, cx| window.focused(cx));
    assert!(before.is_some());
    for close in ["enter", "escape"] {
        ws.update_in(cx, |ws, window, cx| ws.open_edition(None, window, cx));
        cx.run_until_parked();
        assert_ne!(cx.update(|window, cx| window.focused(cx)), before);
        cx.simulate_keystrokes(close);
        cx.run_until_parked();
        assert!(!shown(&ws, cx), "{close}");
        assert_eq!(
            cx.update(|window, cx| window.focused(cx)),
            before,
            "{close}"
        );
        assert_eq!(cx.opened_url(), None, "{close} opens no page");
    }
    // The page opens from its button only, in the browser.
    ws.update_in(cx, |ws, window, cx| {
        ws.open_edition(Some("Not here.".into()), window, cx)
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("edition-reason").is_some());
    let at = cx
        .debug_bounds("edition-compare")
        .expect("the button")
        .center();
    cx.simulate_click(at, gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(cx.opened_url().as_deref(), crate::edition::COMPARE);
    assert!(!shown(&ws, cx));
}

/// BUG-276: while the note is open, the search, Connect and the tab keys do nothing: what is typed next stays in it.
#[test]
fn nothing_opens_over_it() {
    hosts_ui_tests::in_profile("workspace::edition_sheet::tests::over_child");
}

#[gpui::test]
#[ignore = "runs in a profile of its own"]
fn over_child(cx: &mut TestAppContext) {
    let (ws, cx) = hosts_ui_tests::open(cx, 1);
    offer(&ws, true, cx);
    assert!(shown(&ws, cx));
    let tabs = ws.read_with(cx, |ws, _| ws.tabs.len());
    let focus = cx.update(|window, cx| window.focused(cx));
    cx.dispatch_action(crate::QuickConnect);
    cx.dispatch_action(crate::OpenPalette);
    cx.dispatch_action(crate::NextTab);
    cx.run_until_parked();
    ws.read_with(cx, |ws, _| {
        assert!(ws.palette.is_none() && ws.sheet.is_some());
        assert_eq!(ws.tabs.len(), tabs);
    });
    assert_eq!(cx.update(|window, cx| window.focused(cx)), focus);
    cx.simulate_keystrokes("enter");
    assert!(!shown(&ws, cx), "the keyboard was still in it");
}

#[test]
fn it_fits_a_small_window_in_every_theme() {
    hosts_ui_tests::in_profile("workspace::edition_sheet::tests::small_child");
}

#[gpui::test]
#[ignore = "runs in a profile of its own"]
fn small_child(cx: &mut TestAppContext) {
    use crate::theme::{Theme, set_theme};
    let (ws, cx) = hosts_ui_tests::open(cx, 1);
    let size = crate::window_geometry::MIN_SIZE;
    cx.simulate_resize(gpui::size(px(size.0), px(size.1)));
    for theme in [Theme::Dark, Theme::Light, Theme::HighContrast] {
        set_theme(theme);
        ws.update_in(cx, |ws, window, cx| ws.open_edition(None, window, cx));
        cx.run_until_parked();
        for part in ["edition-sheet", "edition-compare", "edition-continue"] {
            let b = cx.debug_bounds(part).expect(part);
            assert!(
                b.left() >= px(0.0)
                    && b.top() >= px(0.0)
                    && b.right() <= px(size.0)
                    && b.bottom() <= px(size.1),
                "{part} {b:?}"
            );
        }
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
    }
}
