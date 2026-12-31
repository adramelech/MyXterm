//! The search in logs and recordings, on files made for it.

use super::super::hosts_ui_tests::{in_profile, open};
use super::*;
use gpui::{TestAppContext, VisualTestContext};

const CHILD: &str = "workspace::output_search_view::tests::";

#[test]
fn what_a_terminal_showed_is_found_again() {
    in_profile(&format!("{CHILD}search_child"));
}

/// The search reads files on real threads.
fn wait(v: &Entity<View>, cx: &mut VisualTestContext, ready: impl Fn(&View) -> bool) {
    for _ in 0..300 {
        cx.executor().advance_clock(LOOK);
        cx.run_until_parked();
        if v.read_with(cx, |v, _| ready(v)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("nothing came");
}

/// SRCH-001: typed in the command box, found in a log and a recording, opened at the line and played from the time.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by what_a_terminal_showed_is_found_again"]
fn search_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().expect("dir");
    let (logs, casts) = (dir.path().join("logs"), dir.path().join("casts"));
    std::fs::create_dir_all(&logs).expect("logs");
    std::fs::create_dir_all(&casts).expect("casts");
    let text: String = (1..=300)
        .map(|i| match i {
            200 => "%LINK-3-UPDOWN: Interface Gi0/1, changed state to down\n".into(),
            i => format!("line {i}\n"),
        })
        .collect();
    std::fs::write(logs.join("sw1.log"), text).expect("log");
    let cast = casts.join("router.cast");
    let events =
        "{\"version\":2,\"width\":80,\"height\":24}\n[9.0,\"o\",\"link-3-updown again\\r\\n\"]\n";
    std::fs::write(&cast, events).expect("cast");

    // The box offers it last, and never chooses it before a session.
    ws.update(cx, |ws, cx| {
        let (items, _) = ws.palette_items("LINK-3", cx);
        assert_eq!(items.last(), Some(&PaletteItem::Output("LINK-3".into())));
        let (items, _) = ws.palette_items("li", cx);
        assert!(!items.iter().any(|i| matches!(i, PaletteItem::Output(_))));
    });
    let v = ws.update_in(cx, |ws, window, cx| {
        ws.open_output_search(Some(logs), Some(casts), "LINK-3", window, cx)
            .expect("open")
    });
    wait(&v, cx, |v| v.s.done.is_some());
    let of = |v: &View, cast: bool| {
        (v.s.hits.iter())
            .position(|h| matches!(h.place, Place::At(_)) == cast)
            .expect("found")
    };
    v.read_with(cx, |v, _| {
        assert_eq!(v.s.hits.len(), 2);
        assert_eq!(v.s.hits[of(v, false)].place, Place::Line(200));
        assert_eq!(v.s.lines("").len(), 2);
    });

    // The lines around it; Escape goes back to the list, then closes.
    v.update_in(cx, |v, window, cx| {
        let row = of(v, false);
        Output::press(v, "output-open", Some(row), window, cx);
    });
    wait(&v, cx, |v| {
        v.s.around.as_ref().is_some_and(|a| a.lines.is_some())
    });
    v.read_with(cx, |v, _| {
        let a = v.s.around.as_ref().expect("page");
        let (first, lines) = a.lines.clone().expect("read").expect("lines");
        assert_eq!((first, lines.len()), (100, 201));
        assert!(lines[100].starts_with("%LINK-3-UPDOWN"));
    });
    assert!(cx.debug_bounds("output-around").is_some());
    cx.simulate_keystrokes("escape");
    assert!(v.read_with(cx, |v, _| v.s.around.is_none()));
    ws.read_with(cx, |ws, _| assert!(ws.sheet.is_some()));

    // Something else is typed: the old lines go when the new search has ended.
    cx.simulate_input(" nowhere");
    wait(&v, cx, |v| v.s.done.is_some());
    v.read_with(cx, |v, _| {
        assert!(v.s.hits.is_empty());
        assert!(v.s.notes()[0].1.contains("2 files"));
    });

    // A line of a terminal that is open: listed first, gone to with the find bar, in the tab behind this one.
    let out: String = (1..=200)
        .map(|i| match i {
            20 => "port-channel 7 is down\r\n".into(),
            i => format!("line {i}\r\n"),
        })
        .collect();
    let term = ws.update_in(cx, |ws, window, cx| {
        ws.sheet = None;
        let term = super::super::pane_menu_ui_tests::parked(out.as_bytes(), cx);
        let other = super::super::pane_menu_ui_tests::parked(b"$ ", cx);
        for v in [term.clone(), other] {
            let pane = ws.wire_pane(v, None, window, cx);
            let i = ws.push_tab(MAIN_STRIP, Tab::Terminal(TermTab::single(pane, cx)));
            ws.activate(i, window, cx);
        }
        term
    });
    cx.run_until_parked();
    let v = ws.update_in(cx, |ws, window, cx| {
        let (logs, casts) = (dir.path().join("logs"), dir.path().join("casts"));
        ws.open_output_search(Some(logs), Some(casts), "Channel 7", window, cx)
            .expect("open")
    });
    wait(&v, cx, |v| v.s.done.is_some());
    v.update_in(cx, |v, window, cx| {
        assert_eq!((v.s.in_open.len(), v.s.hits.len()), (1, 0));
        assert_eq!(v.s.in_open[0].text, "port-channel 7 is down");
        assert_eq!(v.s.of_row(0)[0].id, "output-go");
        Output::press(v, "output-go", Some(0), window, cx);
    });
    cx.run_until_parked();
    ws.update_in(cx, |ws, window, cx| {
        assert!(ws.sheet.is_none());
        let Some(Tab::Terminal(t)) = ws.tabs.get(ws.active_of(MAIN_STRIP)) else {
            panic!("a terminal in front");
        };
        assert_eq!(t.pane().view, term);
        let (query, bar, up) = term.read(cx).find_for_test(cx);
        assert_eq!(query, "Channel 7");
        assert!(bar.is_focused(window), "Enter steps on from there");
        assert!(up > 100, "{up}");
    });

    // A recording plays from there.
    let v = ws.update_in(cx, |ws, window, cx| {
        let (logs, casts) = (dir.path().join("logs"), dir.path().join("casts"));
        ws.open_output_search(Some(logs), Some(casts), "", window, cx)
            .expect("open")
    });
    let search = v.read_with(cx, |v, _| v.search.clone());
    search.update(cx, |t, cx| t.set_text("again", cx));
    v.update(cx, start);
    wait(&v, cx, |v| v.s.done.is_some());
    v.update_in(cx, |v, window, cx| {
        Output::press(v, "output-play", Some(0), window, cx)
    });
    cx.run_until_parked();
    ws.read_with(cx, |ws, cx| {
        assert!(ws.sheet.is_none());
        assert!(
            ws.tabs
                .iter()
                .any(|t| matches!(t, Tab::Replay(r) if r.read(cx).path() == cast))
        );
    });
}

#[test]
fn tunnels_are_found_by_name_and_way() {
    let row = |id: &str, name: &str, way: &str| crate::palette::TunnelRow {
        id: id.into(),
        name: name.into(),
        way: way.into(),
    };
    let all = [
        row("1", "Grafana", "127.0.0.1:3000 \u{2192} mon1:3000"),
        row("2", "Database", "127.0.0.1:5432 \u{2192} db1:5432"),
    ];
    let find = |q: &str| crate::palette::tunnel_rows(q, &all);
    assert_eq!(find("graf"), [PaletteItem::Tunnel("1".into())]);
    assert_eq!(find("db1"), [PaletteItem::Tunnel("2".into())]);
    assert!(find("nothing").is_empty());
}
