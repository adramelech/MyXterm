use super::super::hosts_ui_tests::{in_profile, open};
use super::super::panel_tests::{Term, files_of, ssh_tab};
use super::super::tab_window::ui_tests::in_main_window;
use super::*;
use gpui::{TestAppContext, VisualTestContext};

const CHILD: &str = "workspace::panel_sets::tests::";

fn own(name: &str) -> OwnPanels {
    Ready::Operations.panels().own(name.into())
}

#[test]
fn a_set_comes_back_from_the_settings_as_it_was() {
    for side in [
        None,
        Some(Side::Commands),
        Some(Side::Monitor),
        Some(Side::Snippets),
        Some(Side::Details),
    ] {
        for files in [None, Some(true), Some(false)] {
            let p = Panels {
                side,
                files,
                ..Ready::Files.panels()
            };
            let text = toml::to_string(&p.own("a".into())).expect("toml");
            let back: OwnPanels = toml::from_str(&text).expect("read");
            assert_eq!(Panels::of(&back), p, "{text}");
        }
    }
    // The panel under the sessions needs them.
    let mut o = own("a");
    o.sessions = false;
    assert_eq!(Panels::of(&o).side, None);
    // A file from another version, with less in it.
    let o: OwnPanels = toml::from_str("name = \"x\"").expect("read");
    assert_eq!(Panels::of(&o), Ready::Workstation.panels());
}

#[test]
fn the_settings_file_may_hold_anything() {
    let mut list = vec![own(""), own("  Night   shift "), own("night shift")];
    list.extend((0..40).map(|i| own(&format!("set {i}"))));
    list.push(own(&"x".repeat(500)));
    let good = checked(&list);
    assert_eq!(good.len(), MOST);
    assert_eq!(good[0].name, "Night shift");
    assert_eq!(good[1].name, "set 0");
    assert!(checked(&[own(&"x".repeat(500))])[0].name.chars().count() <= NAME_CHARS);
}

#[test]
fn every_set_differs_from_the_others() {
    for a in Ready::ALL {
        for b in Ready::ALL {
            // Workstation leaves Files as they are: with them open it looks like File management.
            let alike = a == b || (a, b) == (Ready::Workstation, Ready::Files);
            let now = Panels {
                files: b.panels().files.or(Some(false)),
                ..b.panels()
            };
            assert_eq!(a.panels().are(now), alike, "{a:?} while {b:?} is open");
        }
    }
}

#[test]
fn sets_open_and_close_panels_and_nothing_else() {
    in_profile(&format!("{CHILD}sets_child"));
}

/// APP-010, 1 to 4: all sets with and without the focus view, then one of the user's own.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by sets_open_and_close_panels_and_nothing_else"]
fn sets_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 3);
    cx.simulate_resize(gpui::size(px(1400.0), px(800.0)));
    cx.update(|window, _| window.activate_window());
    let terms: Vec<Term> = ["lab-a", "lab-b"]
        .map(|h| {
            let t = ssh_tab(&ws, h, cx);
            files_of(&ws, &t, cx);
            t
        })
        .into();
    let apply = |p: Panels, cx: &mut VisualTestContext| {
        in_main_window(&ws, cx, move |ws, window, cx| ws.use_panels(p, window, cx));
        cx.run_until_parked();
    };
    let now = |cx: &mut VisualTestContext| ws.read_with(cx, |ws, cx| ws.panels_now(MAIN_STRIP, cx));
    let tabs = |cx: &mut VisualTestContext| {
        ws.read_with(cx, |ws, _| {
            (ws.tabs.iter())
                .map(|t| match t {
                    Tab::Terminal(t) => {
                        let panes: Vec<_> = t.panes.iter().map(|p| p.view.entity_id()).collect();
                        Some((panes, t.splits.clone()))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
    };
    let before = tabs(cx);
    for bare in [false, true] {
        if bare {
            in_main_window(&ws, cx, |ws, window, cx| ws.toggle_focus_view(window, cx));
            cx.run_until_parked();
        }
        for auto in [false, true] {
            ws.update(cx, |ws, _| ws.files_auto = auto);
            for r in Ready::ALL {
                // The keyboard is in the list that may go.
                in_main_window(&ws, cx, |ws, window, cx| window.focus(&ws.tree.focus, cx));
                apply(r.panels(), cx);
                let there = now(cx);
                assert!(r.panels().are(there), "{r:?}: {there:?}, auto {auto}");
                assert_eq!(
                    terms[1].types(cx),
                    "k",
                    "{r:?}: the terminal has the keyboard"
                );
                assert_eq!(tabs(cx), before, "{r:?}");
                ws.read_with(cx, |ws, _| assert_eq!(ws.bare(MAIN_STRIP), bare));
            }
        }
    }
    in_main_window(&ws, cx, |ws, window, cx| ws.toggle_focus_view(window, cx));

    // Kept under a name, used, replaced, removed; the settings file has it.
    let saved = || crate::app_settings::load().0.panel_sets;
    apply(Ready::Operations.panels(), cx);
    in_main_window(&ws, cx, |ws, window, cx| ws.open_panel_sets(window, cx));
    cx.run_until_parked();
    cx.simulate_input("Night shift");
    let sheet = |cx: &mut VisualTestContext| {
        ws.read_with(cx, |ws, _| match &ws.sheet {
            Some(s) => s.view.clone().downcast::<View>().expect("the sheet"),
            None => panic!("closed"),
        })
    };
    let press = |id: &'static str, row: Option<usize>, cx: &mut VisualTestContext| {
        let v = sheet(cx);
        cx.update(|window, cx| v.update(cx, |v, cx| Sets::press(v, id, row, window, cx)));
        cx.run_until_parked();
    };
    press("panels-keep", None, cx);
    assert_eq!(saved(), [own("Night shift")]);
    let rows = |cx: &mut VisualTestContext| {
        let v = sheet(cx);
        v.read_with(cx, |v, _| v.s.lines("").len())
    };
    assert_eq!(rows(cx), 6);
    // The name of one that comes with the program isn't offered.
    let v = sheet(cx);
    v.update(cx, |v, _| {
        v.s.typed = "focus".into();
        assert!(v.s.of_all().is_empty());
        v.s.typed = "night SHIFT".into();
        assert_eq!(v.s.of_all().len(), 1);
    });
    press("panels-keep", None, cx);
    assert_eq!(saved().len(), 1, "replaced, not twice");
    press("panels-use", Some(5), cx);
    ws.read_with(cx, |ws, _| assert!(ws.sheet.is_none()));
    assert_eq!(now(cx), Ready::Operations.panels());
    in_main_window(&ws, cx, |ws, window, cx| ws.open_panel_sets(window, cx));
    cx.run_until_parked();
    press("panels-remove", Some(5), cx);
    assert!(saved().is_empty());
    assert_eq!(rows(cx), 5);
}
