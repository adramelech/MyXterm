//! The menus' look and the terminals' colours chosen from them (TAB_LOOK_R1 M9, S8, C1; W8 of the same remarks), in
//! the real window with a throw-away profile.

use super::super::hosts_ui_tests::{in_profile, open};
use super::super::pane_menu_ui_tests::{parked, right_click};
use super::super::settings_page::TEST_POLICY;
use super::*;
use gpui::{Bounds, Modifiers, Pixels, TestAppContext, VisualTestContext};

const CHILD: &str = "workspace::term_settings::menu_look_tests::";

fn click(what: &'static str, cx: &mut VisualTestContext) {
    let at = cx.debug_bounds(what).expect(what).center();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

/// A tab with two panes side by side; the first has the keyboard.
fn split(
    ws: &Entity<Workspace>,
    cx: &mut VisualTestContext,
) -> (Entity<TerminalView>, Entity<TerminalView>) {
    let panes = ws.update_in(cx, |ws, window, cx| {
        let (a, b) = (parked(b"one", cx), parked(b"two", cx));
        let pa = ws.wire_pane(a.clone(), None, window, cx);
        let pb = ws.wire_pane(b.clone(), None, window, cx);
        let tab = TermTab::new(next_tab_uid(cx), vec![pa, pb], 0, Layout::Columns);
        ws.push_tab(MAIN_STRIP, Tab::Terminal(tab));
        let i = ws.tabs.len() - 1;
        ws.activate(i, window, cx);
        (a, b)
    });
    cx.run_until_parked();
    panes
}

fn open_menu(ws: &Entity<Workspace>, target: MenuTarget, cx: &mut VisualTestContext) {
    ws.update_in(cx, |ws, _, cx| {
        ws.open_menu(target, gpui::point(px(300.0), px(60.0)), cx)
    });
    cx.run_until_parked();
}

fn picker_open(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    ws.read_with(cx, |ws, _| ws.term_ui.float.is_some())
}

#[test]
fn the_colours_opened_from_a_split_are_for_every_pane_and_say_so() {
    in_profile(&format!("{CHILD}split_child"));
}

#[gpui::test]
#[ignore = "a child: run by the test above in a throw-away profile"]
fn split_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let (a, b) = split(&ws, cx);
    let size = |v: &Entity<TerminalView>, cx: &mut VisualTestContext| {
        v.read_with(cx, |t, _| t.test_bounds()).expect("laid out")
    };
    let before = (size(&a, cx), size(&b, cx));
    right_click(&b, cx);
    click("menu-row-pm-scheme", cx);
    assert!(picker_open(&ws, cx));
    assert!(
        cx.debug_bounds("list-picker-title").is_some(),
        "its name stands over the list"
    );
    ws.read_with(cx, |ws, cx| {
        let (_, p, _) = ws.term_ui.float.as_ref().expect("open");
        assert!(p.read(cx).name().contains("all terminals"));
    });
    assert_eq!(before, (size(&a, cx), size(&b, cx)), "an overlay");
    cx.simulate_keystrokes("end enter");
    cx.run_until_parked();
    assert!(!picker_open(&ws, cx));
    let chosen = ws.read_with(cx, |ws, _| ws.term_look.scheme.fixed());
    assert_eq!(chosen, Scheme::ALL.last().copied());
    for v in [&a, &b] {
        let drawn = v.read_with(cx, |t, _| t.drawn_scheme_for_test());
        assert_eq!(drawn, chosen, "both panes are drawn in it");
    }

    // Escape changes nothing and gives the keyboard back to the pane the menu was opened on, not the first one.
    ws.update_in(cx, |_, window, cx| window.focus(&a.focus_handle(cx), cx));
    right_click(&b, cx);
    click("menu-row-pm-scheme", cx);
    cx.simulate_keystrokes("up escape");
    cx.run_until_parked();
    assert!(!picker_open(&ws, cx));
    cx.update(|w, cx| assert!(b.focus_handle(cx).is_focused(w), "back on pane 2"));
    ws.read_with(cx, |ws, _| {
        assert_eq!(ws.term_look.scheme.fixed(), chosen);
    });
}

#[test]
fn a_locked_scheme_greys_its_rows_and_opens_nothing() {
    in_profile(&format!("{CHILD}locked_child"));
}

#[gpui::test]
#[ignore = "a child: run by the test above in a throw-away profile"]
fn locked_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let (_, b) = split(&ws, cx);
    TEST_POLICY.with(|p| {
        *p.borrow_mut() = Some((
            "test",
            vec![("terminal_scheme", "Set by your administrator")],
        ))
    });
    ws.read_with(cx, |ws, cx| {
        let why = ws.command_blocked(MAIN_STRIP, "a-term-scheme", cx);
        assert_eq!(why, Some("Set by your administrator"));
    });
    right_click(&b, cx);
    click("menu-row-pm-scheme", cx);
    assert!(!picker_open(&ws, cx), "the pane menu's row");
    open_menu(&ws, MenuTarget::Theme, cx);
    click("theme-row-a-term-scheme", cx);
    assert!(!picker_open(&ws, cx), "the theme menu's row");
    // Whatever else sends the command: a line that goes away by itself, no banner.
    ws.update_in(cx, |ws, window, cx| ws.open_scheme_float(window, cx));
    cx.run_until_parked();
    assert!(!picker_open(&ws, cx));
    ws.read_with(cx, |ws, _| assert!(ws.banner.is_none()));
    TEST_POLICY.with(|p| *p.borrow_mut() = None);
}

#[test]
fn the_theme_menu_parts_the_themes_from_its_two_links() {
    in_profile(&format!("{CHILD}theme_menu_child"));
}

#[gpui::test]
#[ignore = "a child: run by the test above in a throw-away profile"]
fn theme_menu_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    open_menu(&ws, MenuTarget::Theme, cx);
    let top = |what: &'static str, cx: &mut VisualTestContext| {
        cx.debug_bounds(what).expect(what).origin.y
    };
    let order = [
        "theme-row-a-theme-system",
        "theme-row-a-theme-dark",
        "theme-row-a-theme-light",
        "theme-row-a-theme-hc",
        "theme-menu-line",
        "theme-row-a-term-scheme",
        "theme-row-a-settings",
    ];
    let tops: Vec<Pixels> = order.iter().map(|w| top(w, cx)).collect();
    assert!(tops.windows(2).all(|w| w[0] < w[1]), "{tops:?}");
    // One theme is the chosen one; the two links never carry a check mark.
    let marked = [
        "theme-check-a-theme-system",
        "theme-check-a-theme-dark",
        "theme-check-a-theme-light",
        "theme-check-a-theme-hc",
    ];
    let marks = (marked.iter()).filter(|w| cx.debug_bounds(w).is_some());
    assert_eq!(marks.count(), 1);
    assert!(cx.debug_bounds("theme-check-a-term-scheme").is_none());
    assert!(cx.debug_bounds("theme-check-a-settings").is_none());
    click("theme-row-a-settings", cx);
    ws.read_with(cx, |ws, _| {
        assert!(matches!(
            ws.tabs.get(ws.active_of(MAIN_STRIP)),
            Some(Tab::Settings)
        ));
        assert!(ws.menu.is_none());
    });
}

/// BUG-283: Esc closes a menu of the menu bar, also when no row of it has the keyboard, and the pane gets nothing.
#[test]
fn escape_closes_a_menu_that_was_clicked() {
    in_profile(&format!("{CHILD}escape_menu_child"));
}

#[gpui::test]
#[ignore = "a child: run by the test above in a throw-away profile"]
fn escape_menu_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let (a, _) = split(&ws, cx);
    for target in [MenuTarget::Menu(0), MenuTarget::Menus] {
        open_menu(&ws, target, cx);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.menu.is_none()));
        cx.update(|w, cx| assert!(a.focus_handle(cx).contains_focused(w, cx)));
    }
}

#[test]
fn top_menus_draw_their_groups_and_keep_their_row_height() {
    in_profile(&format!("{CHILD}top_menus_child"));
}

#[gpui::test]
#[ignore = "a child: run by the test above in a throw-away profile"]
fn top_menus_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let sel = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
    for (i, name) in crate::palette::MENUS.iter().enumerate() {
        open_menu(&ws, MenuTarget::Menu(i), cx);
        let rows = crate::palette::menu_rows(name);
        let lines = crate::palette::group_lines(&rows);
        let mut above: Option<Bounds<Pixels>> = None;
        for (c, line) in rows.iter().zip(lines) {
            let row = cx
                .debug_bounds(sel(format!("menu-row-{}", c.id)))
                .expect(c.id);
            assert_eq!(row.size.height, px(28.0), "{}", c.id);
            let drawn = cx.debug_bounds(sel(format!("menu-line-{}", c.id)));
            assert_eq!(drawn.is_some(), line, "{name}: {}", c.id);
            if let Some(a) = above {
                let gap = row.top() - a.bottom();
                assert!(if line { gap > px(1.0) } else { gap == px(0.0) }, "{gap}");
            }
            // The keys end at one edge in every row, well clear of the label.
            if !c.shortcut.is_empty() {
                let keys = cx
                    .debug_bounds(sel(format!("menu-keys-{}", c.shortcut)))
                    .expect(c.shortcut);
                assert_eq!(keys.right(), row.right() - px(8.0), "{}", c.id);
                assert!(keys.size.height < px(28.0));
            }
            above = Some(row);
        }
        ws.update(cx, |ws, cx| {
            ws.menu = None;
            cx.notify()
        });
        cx.run_until_parked();
    }
}

/// MENU_GROUPS_R1 S5: the macOS menu bar shows the same checks as the menus in the window, and follows a change.
#[test]
fn the_system_menu_bar_shows_what_is_on() {
    in_profile(&format!("{CHILD}system_checks_child"));
}

#[gpui::test]
#[ignore = "a child: run by the test above in a throw-away profile"]
fn system_checks_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let checked = |cx: &mut VisualTestContext| -> Vec<String> {
        let menus = cx.update(|_, cx| cx.get_menus()).unwrap_or_default();
        (menus.iter().flat_map(|m| &m.items))
            .filter_map(|i| match i {
                gpui::OwnedMenuItem::Action {
                    name,
                    checked: true,
                    ..
                } => Some(name.to_string()),
                _ => None,
            })
            .collect()
    };
    let label = |id: &str| {
        let all = crate::palette::commands();
        all.iter().find(|c| c.id == id).expect(id).label.to_string()
    };
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    for open in [false, true, false] {
        ws.update(cx, |ws, cx| {
            ws.sidebar_open = open;
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(checked(cx).contains(&label("a-sidebar")), open);
        // Every check in the window's menus is one in the menu bar, and the other way round.
        let mut own = ws.read_with(cx, |ws, cx| {
            let menus = crate::palette::MENUS.iter();
            menus
                .flat_map(|m| crate::palette::menu_rows(m))
                .filter(|c| ws.command_checked(MAIN_STRIP, c.id, cx))
                .map(|c| c.label.to_string())
                .collect::<Vec<_>>()
        });
        let mut bar = checked(cx);
        own.sort();
        bar.sort();
        assert_eq!(bar, own);
    }
}
