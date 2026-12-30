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
        "theme-row-a-theme-graphite",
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
        "theme-check-a-theme-graphite",
        "theme-check-a-theme-light",
        "theme-check-a-theme-hc",
    ];
    let marks = (marked.iter()).filter(|w| cx.debug_bounds(w).is_some());
    assert_eq!(marks.count(), 1);
    assert!(cx.debug_bounds("theme-check-a-term-scheme").is_none());
    assert!(cx.debug_bounds("theme-check-a-settings").is_none());
    // Graphite is chosen, kept, and has the check; Automatic gives the terminals its scheme.
    click("theme-row-a-theme-graphite", cx);
    assert_eq!(crate::theme::theme(), crate::theme::Theme::Graphite);
    let kept = crate::app_settings::load().0.theme;
    assert_eq!(kept, crate::app_settings::ThemeChoice::Graphite);
    open_menu(&ws, MenuTarget::Theme, cx);
    assert!(cx.debug_bounds("theme-check-a-theme-graphite").is_some());
    let look = ws.read_with(cx, |ws, _| ws.term_look.scheme);
    let look = crate::theme::TerminalLook {
        scheme: look.fixed(),
        ..Default::default()
    };
    assert_eq!(
        look.scheme_for(crate::theme::theme()),
        Scheme::GraphiteBlack
    );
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
            // The row of a submenu stands for all of its commands.
            let id = if c.side.is_some() { "side" } else { c.id };
            let row = cx.debug_bounds(sel(format!("menu-row-{id}"))).expect(c.id);
            assert_eq!(row.size.height, px(28.0), "{}", c.id);
            let drawn = cx.debug_bounds(sel(format!("menu-line-{}", c.id)));
            assert_eq!(drawn.is_some(), line, "{name}: {}", c.id);
            if let Some(a) = above {
                let gap = row.top() - a.bottom();
                assert!(if line { gap > px(1.0) } else { gap == px(0.0) }, "{gap}");
            }
            // The keys end at one edge in every row, well clear of the label.
            if !c.shortcut.is_empty() && c.side.is_none() {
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
        let within = |i| match i {
            gpui::OwnedMenuItem::Submenu(m) => m.items,
            i => vec![i],
        };
        (menus.into_iter().flat_map(|m| m.items).flat_map(within))
            .filter_map(|i| match i {
                gpui::OwnedMenuItem::Action {
                    name,
                    checked: true,
                    ..
                } => Some(name),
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
                .flat_map(|m| {
                    let rows = crate::palette::menu_rows(m).into_iter();
                    let rows = rows.filter(|c| c.side.is_none());
                    rows.chain(crate::palette::side_rows(m))
                })
                .filter(|c| ws.command_checked(MAIN_STRIP, c.id, cx))
                .map(|c| c.side.unwrap_or(c.label).to_string())
                .collect::<Vec<_>>()
        });
        let mut bar = checked(cx);
        own.sort();
        bar.sort();
        assert_eq!(bar, own);
    }
}

#[test]
#[cfg_attr(
    feature = "mac-app-store",
    ignore = "this edition doesn't have the command"
)]
fn a_locked_ssh_config_group_stays_as_it_is() {
    in_profile(&format!("{CHILD}locked_ssh_child"));
}

#[gpui::test]
#[ignore = "a child: run by the test above in a throw-away profile"]
fn locked_ssh_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let why = "Set by your administrator";
    TEST_POLICY.with(|p| *p.borrow_mut() = Some(("test", vec![("show_ssh_config", why)])));
    let now = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        ws.read_with(cx, |ws, _| ws.tree.show_ssh_config)
    };
    let before = now(cx);
    ws.read_with(cx, |ws, cx| {
        assert_eq!(
            ws.command_blocked(MAIN_STRIP, "a-ssh-config", cx),
            Some(why)
        );
    });
    open_menu(&ws, at_menu(crate::palette::VIEW), cx);
    click("menu-row-a-ssh-config", cx);
    assert_eq!(now(cx), before, "the greyed row");
    cx.dispatch_action(crate::ToggleSshConfigHosts);
    assert_eq!(now(cx), before, "a shortcut");
    TEST_POLICY.with(|p| *p.borrow_mut() = None);
    cx.dispatch_action(crate::ToggleSshConfigHosts);
    assert_eq!(now(cx), !before);
}

fn at_menu(name: &str) -> MenuTarget {
    let i = crate::palette::MENUS.iter().position(|m| *m == name);
    MenuTarget::Menu(i.expect("a menu"))
}

#[test]
fn the_side_menus_open_by_mouse_and_by_keyboard() {
    in_profile(&format!("{CHILD}side_menus_child"));
}

/// Session > Import from: every program is beside one row. View > Theme: the chosen one has the check.
#[gpui::test]
#[ignore = "a child: run by the test above in a throw-away profile"]
fn side_menus_child(cx: &mut TestAppContext) {
    use crate::app_settings::ThemeChoice;
    const ROW: &str = "menu-row-side";
    const XSHELL: &str = "menu-row-a-imp-xsh";
    let (ws, cx) = open(cx, 0);
    let none = Modifiers::none();
    // Whether the menu and the side menu are there.
    let shown = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        [ROW, "side-menu"].map(|id| cx.debug_bounds(id).is_some())
    };
    let waits = |cx: &mut VisualTestContext| {
        cx.executor()
            .advance_clock(crate::workspace::SIDE_MENU_WAIT * 2)
    };
    open_menu(&ws, at_menu(crate::palette::SESSION), cx);
    assert_eq!(shown(cx), [true, false]);
    // Pointing at the row is enough; the programs are beside it, the menu stays.
    let row = cx.debug_bounds(ROW).expect("Import from");
    cx.simulate_mouse_move(row.center(), None, none);
    assert_eq!(shown(cx), [true, true]);
    let side = cx.debug_bounds("side-menu").expect("side menu");
    assert!(side.left() >= row.right() && side.top() < row.center().y);
    for c in crate::palette::side_rows(crate::palette::SESSION) {
        let id: &'static str = Box::leak(format!("menu-row-{}", c.id).into_boxed_str());
        assert!(cx.debug_bounds(id).is_some(), "{id}");
    }
    // On the way there across another row: it waits.
    let program = cx.debug_bounds(XSHELL).expect("a program").center();
    let below = cx.debug_bounds("menu-row-a-reconnect").expect("a row");
    let below = below.center();
    cx.simulate_mouse_move(below, None, none);
    cx.simulate_mouse_move(program, None, none);
    waits(cx);
    assert_eq!(shown(cx), [true, true]);
    // A press in it is not one outside the menu.
    cx.simulate_mouse_down(program, gpui::MouseButton::Left, none);
    assert_eq!(shown(cx), [true, true]);
    cx.simulate_mouse_up(below, gpui::MouseButton::Left, none);
    // Staying on another row closes it.
    cx.simulate_mouse_move(below, None, none);
    waits(cx);
    assert_eq!(shown(cx), [true, false]);
    // A click opens it, too; a press outside closes all.
    cx.simulate_click(row.center(), none);
    assert_eq!(shown(cx), [true, true]);
    cx.simulate_click(gpui::point(px(900.0), px(500.0)), none);
    assert_eq!(shown(cx), [false, false]);

    // By keyboard: Right goes in, the arrows stay in it at both ends, Left comes back, Escape closes.
    let on_row = |cx: &mut VisualTestContext| {
        ws.update_in(cx, |ws, window, _| {
            (
                ws.side_row.is_focused(window),
                ws.side_first.is_focused(window),
            )
        })
    };
    open_menu(&ws, at_menu(crate::palette::SESSION), cx);
    ws.update_in(cx, |ws, window, cx| window.focus(&ws.side_row, cx));
    for (keys, side, at) in [
        ("right", true, (false, true)),
        (
            "down down down down down down down down",
            true,
            (false, false),
        ),
        ("up up up up up up up up", true, (false, true)),
        ("left", false, (true, false)),
        ("right", true, (false, true)),
        ("escape", false, (true, false)),
        ("down", false, (false, false)),
        ("up", false, (true, false)),
    ] {
        cx.simulate_keystrokes(keys);
        assert_eq!(shown(cx), [true, side], "{keys}");
        assert_eq!(on_row(cx), at, "{keys}");
    }
    // Closed by the mouse while the keyboard is in it: the keyboard is on its row, not lost.
    cx.simulate_keystrokes("right");
    cx.simulate_mouse_move(row.center(), None, none);
    cx.simulate_mouse_move(below, None, none);
    waits(cx);
    assert_eq!((shown(cx), on_row(cx)), ([true, false], (true, false)));
    cx.simulate_keystrokes("escape");
    assert_eq!(shown(cx), [false, false]);

    // The themes: by mouse, then by keyboard.
    let now = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        ws.read_with(cx, |ws, cx| {
            let rows = crate::palette::side_rows(crate::palette::VIEW).into_iter();
            let on = rows.filter(|c| ws.command_checked(MAIN_STRIP, c.id, cx));
            let on: Vec<_> = on.map(|c| c.id).collect();
            (ws.theme_choice, on, ws.menu.is_none())
        })
    };
    open_menu(&ws, at_menu(crate::palette::VIEW), cx);
    let row = cx.debug_bounds(ROW).expect("Theme").center();
    cx.simulate_mouse_move(row, None, none);
    cx.run_until_parked();
    let light = cx.debug_bounds("menu-row-a-theme-light").expect("Light");
    cx.simulate_mouse_move(light.center(), None, none);
    cx.simulate_click(light.center(), none);
    assert_eq!(now(cx), (ThemeChoice::Light, vec!["a-theme-light"], true));
    open_menu(&ws, at_menu(crate::palette::VIEW), cx);
    ws.update_in(cx, |ws, window, cx| window.focus(&ws.side_row, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("right down enter");
    // A row is pressed when the key goes up.
    let keystroke = gpui::Keystroke::parse("enter").expect("key");
    cx.simulate_event(gpui::KeyUpEvent { keystroke });
    assert_eq!(now(cx), (ThemeChoice::Dark, vec!["a-theme-dark"], true));

    // At the edge of a small window it stays inside.
    cx.simulate_resize(gpui::size(px(480.0), px(300.0)));
    open_menu(&ws, at_menu(crate::palette::SESSION), cx);
    ws.update(cx, |ws, cx| ws.open_side_menu(cx));
    cx.run_until_parked();
    let b = cx.debug_bounds("side-menu").expect("side menu");
    assert!(b.right() <= px(480.0) && b.bottom() <= px(300.0), "{b:?}");
}
