use super::super::hosts_ui_tests::{in_profile, open};
use super::super::settings_page::{TEST_POLICY, sections_here};
use super::*;
use gpui::{Bounds, Modifiers, Pixels, TestAppContext, VisualTestContext};

const CHILD: &str = "workspace::settings_nav::tests::";

#[test]
fn the_list_shows_only_where_the_page_stays_readable() {
    assert!(
        list_fits(1440.0 - 260.0),
        "a 1440 px window with the sidebar"
    );
    assert!(!list_fits(800.0));
    assert!(
        !list_fits(LIST_W + MIN_CONTENT),
        "the gap and the paddings count"
    );
}

#[test]
fn the_keys_of_the_list_stay_inside_it() {
    assert_eq!(stepped("down", 0, 10), Some(1));
    assert_eq!(stepped("down", 9, 10), Some(9));
    assert_eq!(stepped("up", 0, 10), Some(0));
    assert_eq!(
        (stepped("home", 5, 10), stepped("end", 5, 10)),
        (Some(0), Some(9))
    );
    assert_eq!(stepped("a", 5, 10), None);
    assert_eq!(stepped("down", 0, 0), None);
}

#[test]
fn a_row_out_of_view_moves_the_page_by_the_least() {
    // In an area from 100 to 500.
    assert_eq!(into_view(200.0, 260.0, 100.0, 500.0), 0.0);
    assert_eq!(into_view(700.0, 760.0, 100.0, 500.0), -276.0);
    assert_eq!(into_view(20.0, 80.0, 100.0, 500.0), 96.0);
    // Taller than the area: its top is what shows.
    assert_eq!(into_view(700.0, 1300.0, 100.0, 500.0), -584.0);
}

#[test]
fn the_list_stays_in_view_unless_the_window_is_too_low_for_it() {
    assert_eq!(sticky(150.0, 0.0, 700.0), 0.0);
    assert_eq!(sticky(150.0, 400.0, 700.0), 266.0);
    assert_eq!(sticky(150.0, 400.0, 300.0), 0.0);
}

fn sel(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

fn at(what: &'static str, cx: &mut VisualTestContext) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(what)
}

fn shown(what: &'static str, cx: &mut VisualTestContext) -> bool {
    at(what, cx).is_some()
}

fn click(what: &'static str, cx: &mut VisualTestContext) {
    let at = at(what, cx).expect(what).center();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

fn page(ws: &Entity<Workspace>, w: f32, h: f32, cx: &mut VisualTestContext) {
    cx.update(|_, cx| {
        crate::bindings(cx);
        crate::text_input::bind_keys(cx);
        crate::reveal::watch_keys(cx);
    });
    cx.simulate_resize(gpui::size(px(w), px(h)));
    ws.update_in(cx, |ws, window, cx| ws.open_settings(window, cx));
    cx.run_until_parked();
}

fn setting(id: &str) -> &'static SettingDef {
    SETTINGS.iter().find(|d| d.id == id).expect("a setting")
}

/// The whole row is inside the page's area.
fn in_view(ws: &Entity<Workspace>, row: &'static str, cx: &mut VisualTestContext) -> bool {
    let v = ws.read_with(cx, |ws, _| ws.settings_scroll.handle.bounds());
    let b = at(row, cx).expect(row);
    b.top() >= v.top() && b.bottom() <= v.bottom()
}

#[test]
fn settings_are_a_list_of_sections_with_one_beside_it() {
    in_profile(&format!("{CHILD}list_child"));
}

#[gpui::test]
#[ignore = "a child: run by the test above in a throw-away profile"]
fn list_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    page(&ws, 1440.0, 900.0, cx);
    assert!(
        shown("settings-saved-caption", cx),
        "S2: says when changes are saved"
    );
    let list = at("settings-sections", cx).expect("the list");
    for s in sections_here() {
        let row = at(sel(format!("settings-section-{s}")), cx).expect(s);
        assert_eq!(row.size.height, px(28.0));
    }
    assert!(
        !shown("segment-settings-section-0", cx),
        "no chips beside it"
    );
    // The first section, alone; no view of everything.
    assert!(shown("settings-section-on-Appearance", cx));
    assert!(shown("setting-row-theme", cx) && !shown("setting-row-terminal_font", cx));
    assert!(at("setting-row-theme", cx).expect("row").left() > list.right());
    click("settings-section-Terminal", cx);
    assert!(shown("setting-row-terminal_font", cx) && !shown("setting-row-theme", cx));

    // The list stays in view to the end of a long section.
    ws.update(cx, |ws, cx| {
        let h = &ws.settings_scroll.handle;
        assert!(
            h.max_offset().y > px(200.0),
            "Terminal is longer than the window"
        );
        h.set_offset(gpui::point(px(0.0), -h.max_offset().y));
        cx.notify();
    });
    cx.run_until_parked();
    let (view, end) = ws.read_with(cx, |ws, _| {
        let h = &ws.settings_scroll.handle;
        (h.bounds(), h.max_offset().y)
    });
    let list = at("settings-sections", cx).expect("the list");
    assert!(
        list.top() >= view.top() && list.bottom() <= view.bottom(),
        "{list:?}"
    );
    cx.update(|w, _| w.refresh());
    cx.run_until_parked();
    ws.read_with(cx, |ws, _| {
        assert_eq!(
            ws.settings_scroll.handle.max_offset().y,
            end,
            "and adds nothing to it"
        )
    });

    // BUG-274: turning the wheel on at the end, by more than a window at once, doesn't scroll into nothing.
    for (w, h) in [(1440.0, 900.0), (1180.0, 760.0)] {
        cx.simulate_resize(gpui::size(px(w), px(h)));
        cx.run_until_parked();
        let view = ws.read_with(cx, |ws, _| ws.settings_scroll.handle.bounds());
        let mut end = None;
        for _ in 0..12 {
            cx.simulate_event(gpui::ScrollEvent {
                position: view.center(),
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-900.0))),
                ..Default::default()
            });
            cx.run_until_parked();
            let max = ws.read_with(cx, |ws, _| ws.settings_scroll.handle.max_offset().y);
            assert_eq!(*end.get_or_insert(max), max, "the page doesn't grow");
        }
        let list = at("settings-sections", cx).expect("the list");
        assert!(
            list.top() >= view.top() && list.bottom() <= view.bottom(),
            "{list:?} in {view:?}"
        );
    }
    cx.simulate_resize(gpui::size(px(1440.0), px(900.0)));
    cx.run_until_parked();

    // Keyboard only: one stop, the arrows choose, Tab goes on to the section's first control.
    ws.update_in(cx, |ws, window, cx| {
        ws.show_settings_section("Appearance", cx);
        window.focus(
            &ws.settings_search.clone().expect("search").focus_handle(cx),
            cx,
        );
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("tab");
    let on_list = |cx: &mut VisualTestContext| {
        cx.update(|w, cx| ws.read(cx).settings_nav.focus.is_focused(w))
    };
    assert!(on_list(cx), "Tab from the search field");
    cx.simulate_keystrokes("down down down");
    cx.run_until_parked();
    let third = sections_here()[3];
    assert!(shown(sel(format!("settings-section-on-{third}")), cx));
    assert!(on_list(cx));
    crate::reveal::tests::SHOWN.set(None);
    cx.simulate_keystrokes("tab");
    cx.run_until_parked();
    assert!(!on_list(cx));
    let control = crate::reveal::tests::SHOWN.get().expect("a control");
    let first = section_rows(third, &Policy::default())[0].id;
    let row = at(sel(format!("setting-row-{first}")), cx).expect(first);
    assert!(
        control.top() >= row.top() && control.bottom() <= row.bottom(),
        "{control:?} in {row:?}"
    );
}

#[test]
fn a_search_looks_everywhere_and_enter_opens_the_result() {
    in_profile(&format!("{CHILD}search_child"));
}

#[gpui::test]
#[ignore = "a child: run by the test above in a throw-away profile"]
fn search_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    page(&ws, 1440.0, 900.0, cx);
    click("settings-section-Hosts", cx);
    let type_in = |text: &'static str, cx: &mut VisualTestContext| {
        ws.update_in(cx, |ws, window, cx| {
            let s = ws.settings_search.clone().expect("search");
            window.focus(&s.focus_handle(cx), cx);
            s.update(cx, |s, cx| s.set_text(text, cx));
        });
        cx.run_until_parked();
    };
    type_in("font", cx);
    for what in [
        "settings-title-Appearance",
        "settings-title-Terminal",
        "setting-row-ui_font",
        "setting-row-terminal_font",
    ] {
        assert!(shown(what, cx), "{what}");
    }
    for s in sections_here() {
        assert!(
            !shown(sel(format!("settings-section-on-{s}")), cx),
            "none is selected"
        );
    }
    type_in("", cx);
    assert!(
        shown("settings-section-on-Hosts", cx),
        "back to where it was"
    );

    // The arrows go through the results; Enter opens the one they are on, in its section.
    type_in("font", cx);
    let found = ws.read_with(cx, |ws, _| ws.settings_results("font"));
    let i = found
        .iter()
        .position(|d| d.id == "terminal_font")
        .expect("found");
    for _ in 0..=i {
        cx.simulate_keystrokes("down");
    }
    cx.run_until_parked();
    assert!(shown("setting-mark-terminal_font", cx));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(shown("settings-section-on-Terminal", cx));
    assert!(shown("setting-mark-terminal_font", cx));
    assert!(in_view(&ws, "setting-row-terminal_font", cx));
    assert!(
        !shown("settings-title-Appearance", cx),
        "the search is over"
    );
    // Enter without the arrows: the first result.
    type_in("tab width", cx);
    let first = ws.read_with(cx, |ws, _| ws.settings_results("tab width")[0].id);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(shown(sel(format!("setting-mark-{first}")), cx));
}

#[test]
fn links_land_on_their_row_and_the_gear_on_the_last_section() {
    in_profile(&format!("{CHILD}links_child"));
}

#[gpui::test]
#[ignore = "a child: run by the test above in a throw-away profile"]
fn links_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    page(&ws, 1440.0, 600.0, cx);
    // A row far down its section.
    let last = section_rows("Terminal", &Policy::default())
        .pop()
        .expect("rows")
        .id;
    let (row, mark) = (
        sel(format!("setting-row-{last}")),
        sel(format!("setting-mark-{last}")),
    );
    ws.update_in(cx, |ws, w, cx| ws.open_settings_at(setting(last), w, cx));
    cx.run_until_parked();
    assert!(shown("settings-section-on-Terminal", cx));
    assert!(in_view(&ws, row, cx) && shown(mark, cx));
    ws.read_with(cx, |ws, _| {
        assert!(
            ws.settings_scroll.handle.offset().y < px(0.0),
            "it had to scroll"
        )
    });
    // The mark goes by itself and the page stays where it is.
    let before = at(row, cx);
    cx.executor().advance_clock(MARKED * 2);
    cx.run_until_parked();
    assert!(!shown(mark, cx));
    assert_eq!(at(row, cx), before);

    // The gear: the section that was shown last.
    ws.update_in(cx, |ws, w, cx| ws.activate(0, w, cx));
    ws.update_in(cx, |ws, w, cx| ws.open_settings(w, cx));
    cx.run_until_parked();
    assert!(shown("settings-section-on-Terminal", cx));

    // MYXTERM_OPEN=settings:language.
    ws.update_in(cx, |ws, w, cx| ws.open_settings_words("language", w, cx));
    cx.run_until_parked();
    assert!(shown("settings-section-on-Appearance", cx));
    assert!(in_view(&ws, "setting-row-ui_language", cx));
    assert!(shown("setting-mark-ui_language", cx));

    // A language that waits for the next start: its section says so from any other one.
    assert!(!shown("settings-section-waits-Appearance", cx));
    ws.update(cx, |ws, cx| ws.choose_language("ru", cx));
    click("settings-section-Terminal", cx);
    assert!(shown("settings-section-waits-Appearance", cx));
    assert!(!shown("settings-section-waits-Terminal", cx));
}

#[test]
fn a_loaded_policy_is_the_first_section() {
    in_profile(&format!("{CHILD}policy_child"));
}

#[gpui::test]
#[ignore = "a child: run by the test above in a throw-away profile"]
fn policy_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    page(&ws, 1440.0, 900.0, cx);
    assert!(!shown("settings-section-Policy", cx), "none is loaded");
    TEST_POLICY.with(|p| {
        *p.borrow_mut() = Some((
            "test",
            vec![("terminal_scheme", "a reason"), ("theme", "a reason")],
        ))
    });
    ws.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let first = at("settings-section-Policy", cx).expect("Policy").top();
    assert!(
        first
            < at("settings-section-Appearance", cx)
                .expect("Appearance")
                .top()
    );
    assert!(
        shown("settings-section-on-Appearance", cx),
        "nobody was moved"
    );
    click("settings-section-Policy", cx);
    assert!(shown("setting-row-theme", cx) && shown("setting-row-terminal_scheme", cx));
    assert!(!shown("setting-row-ui_scale", cx));
    // A search finds a locked setting once, under its own section.
    let found = ws.read_with(cx, |ws, _| ws.settings_results(""));
    assert_eq!(found.iter().filter(|d| d.id == "theme").count(), 1);
    TEST_POLICY.with(|p| *p.borrow_mut() = None);
}

#[test]
fn the_speed_limit_counts_at_once_and_is_saved() {
    in_profile(&format!("{CHILD}speed_limit_child"));
}

#[gpui::test]
#[ignore = "a child: run by the test above in a throw-away profile"]
fn speed_limit_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    page(&ws, 1440.0, 4000.0, cx);
    click("settings-section-Files", cx);
    let saved = || crate::app_settings::load().0.files_speed_limit;
    assert_eq!(crate::downloads::speed_limit(), 0, "none by default");
    click("segment-set-speed-limit-2", cx);
    assert_eq!((crate::downloads::speed_limit(), saved()), (1024, 1024));
    assert_eq!(crate::downloads::limiter().rate(), 1 << 20);
    click("segment-set-speed-limit-0", cx);
    assert_eq!((crate::downloads::speed_limit(), saved()), (0, 0));
}

#[test]
fn small_files_as_one_stream_is_a_switch_a_policy_can_lock() {
    in_profile(&format!("{CHILD}one_stream_child"));
}

#[gpui::test]
#[ignore = "a child: run by the test above in a throw-away profile"]
fn one_stream_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    page(&ws, 1440.0, 4000.0, cx);
    click("settings-section-Files", cx);
    assert!(shown("setting-row-files_one_stream", cx));
    let saved = || crate::app_settings::load().0.files_one_stream;
    assert!(crate::downloads::one_stream(), "on by default");
    click("set-one-stream", cx);
    assert!(!crate::downloads::one_stream() && !saved());
    TEST_POLICY.with(|p| {
        *p.borrow_mut() = Some(("test", vec![("files_one_stream", "a reason")]));
    });
    ws.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    click("set-one-stream", cx);
    assert!(!crate::downloads::one_stream(), "locked");
    TEST_POLICY.with(|p| *p.borrow_mut() = None);
    ws.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    click("set-one-stream", cx);
    assert!(crate::downloads::one_stream() && saved());
}

#[test]
fn a_narrow_window_has_chips_for_every_section() {
    in_profile(&format!("{CHILD}chips_child"));
}

#[gpui::test]
#[ignore = "a child: run by the test above in a throw-away profile"]
fn chips_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    for (w, h) in [(800.0, 700.0), (640.0, 700.0)] {
        page(&ws, w, h, cx);
        assert!(!shown("settings-sections", cx), "no list at {w}");
        let view = ws.read_with(cx, |ws, _| ws.settings_scroll.handle.bounds());
        for (i, s) in sections_here().into_iter().enumerate() {
            let chip = sel(format!("segment-settings-section-{i}"));
            let b = at(chip, cx).expect(chip);
            assert!(
                b.left() >= view.left() && b.right() <= view.right(),
                "{s} at {w}: {b:?}"
            );
            click(chip, cx);
            assert_eq!(ws.read_with(cx, |ws, _| ws.settings_nav.section), s);
            assert!(shown(sel(format!("settings-title-{s}")), cx), "{s}");
        }
    }
    // Wider again: the same section, in the list.
    let last = sections_here().pop().expect("sections");
    cx.simulate_resize(gpui::size(px(1440.0), px(900.0)));
    cx.run_until_parked();
    assert!(shown(sel(format!("settings-section-on-{last}")), cx));
}
