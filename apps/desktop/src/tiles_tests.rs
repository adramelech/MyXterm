//! TERM-120 through the workspace, in GPUI's test windows.

use super::super::close_guard_ui_tests::live_tab;
use super::super::hosts_ui_tests::{in_profile, open};
use super::*;
use gpui::{TestAppContext, VisualTestContext};

type Seen = Vec<(Vec<String>, Option<String>)>;

/// The panes' views and the name of every tab behind Hosts.
fn seen(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Seen {
    ws.read_with(cx, |ws, _| {
        (ws.tabs.iter().skip(1))
            .map(|t| {
                let panes = match t {
                    Tab::Terminal(t) => (t.panes.iter())
                        .map(|p| format!("{:?}", p.view.entity_id()))
                        .collect(),
                    _ => Vec::new(),
                };
                (panes, ws.tab_names.get(&t.key()).cloned())
            })
            .collect()
    })
}

fn tab(ws: &Workspace, i: usize) -> &TermTab {
    match &ws.tabs[i] {
        Tab::Terminal(t) => t,
        _ => panic!("no terminal tab"),
    }
}

#[test]
fn the_active_tab_and_its_neighbours_are_picked() {
    let ones: Vec<(usize, usize)> = (1..=6).map(|i| (i, 1)).collect();
    assert_eq!(pick(&ones, 3, 2, 16), [3, 4]);
    assert_eq!(pick(&ones, 3, 4, 16), [3, 4, 5, 6]);
    assert_eq!(pick(&ones, 5, 4, 16), [3, 4, 5, 6], "then the ones before");
    assert_eq!(pick(&ones, 1, 16, 16).len(), 6);
    assert_eq!(pick(&ones, 9, 2, 16), [0; 0]);
    // A tab goes with all its panes or not at all.
    assert_eq!(pick(&[(1, 10), (2, 7), (4, 6)], 1, 16, 16), [1, 4]);
    let many: Vec<(usize, usize)> = (1..=30).map(|i| (i, 1)).collect();
    assert_eq!(pick(&many, 20, 16, 16).len(), 16);
}

#[test]
fn tabs_become_tiles_and_tabs_again() {
    in_profile("workspace::tiles::tests::tiles_child");
}

#[gpui::test]
#[ignore = "run by tabs_become_tiles_and_tabs_again with its own profile"]
fn tiles_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let keys = ws.update(cx, |ws, cx| {
        ["lab-a", "lab-b", "db", "last"].map(|n| {
            let env = if n == "db" { "prod" } else { "lab" };
            live_tab(ws, n, Some(env), cx)
        })
    });
    let [a, b, db, last] = keys;
    ws.update_in(cx, |ws, window, cx| {
        ws.tab_names.insert(a, "First".into());
        ws.tab_names.insert(db, "Database".into());
        ws.toggle_pin(ws.tab_index(a).expect("a"), cx);
        let g = ws.groups.create("Ours", "Group", Colour::default(), db);
        ws.groups.join(last, g);
        ws.activate(ws.tab_index(b).expect("b"), window, cx);
    });
    cx.run_until_parked();
    let before = seen(&ws, cx);
    let views: Vec<String> = before.iter().flat_map(|(p, _)| p.clone()).collect();
    assert_eq!(views.len(), 4);

    // One alone is no tile view, and says so.
    ws.update_in(cx, |ws, window, cx| ws.tiles_apart(window, cx));
    ws.update(cx, |ws, _| assert!(ws.banner.take().is_some()));

    ws.update_in(cx, |ws, window, cx| ws.show_tiles(MAX_PANES, window, cx));
    cx.run_until_parked();
    let now = seen(&ws, cx);
    assert_eq!(now.len(), 1);
    assert_eq!(now[0], (views.clone(), None), "in the order of the tabs");
    ws.read_with(cx, |ws, _| {
        let t = tab(ws, 1);
        assert_eq!(
            (t.uid, t.focused),
            (b, 1),
            "the keyboard stays where it was"
        );
        assert!(t.layout == Layout::Grid && t.cols() == 2);
        assert!(t.broadcast == Broadcast::Off);
        assert!(ws.closed_tabs() == 0, "nothing was closed");
    });

    // The last tile is chosen, then they are tabs again, as they were.
    ws.update_in(cx, |ws, window, cx| {
        if let Tab::Terminal(t) = &mut ws.tabs[1] {
            t.focused = 3;
        }
        ws.tiles_apart(window, cx);
    });
    cx.run_until_parked();
    assert_eq!(seen(&ws, cx), before);
    ws.read_with(cx, |ws, _| {
        let key = |i: usize| ws.tabs[i].key();
        assert!(ws.groups.is_pinned(key(1)) && !ws.groups.is_pinned(key(2)));
        assert_eq!(key(2), b);
        let group = |i| ws.groups.group_of(key(i)).map(|g| g.name.clone());
        assert_eq!(
            [group(2), group(3), group(4)],
            [None, Some("Ours".into()), Some("Ours".into())]
        );
        assert_eq!(ws.groups.all().len(), 1);
        assert_eq!(
            ws.active_of(super::super::strips::MAIN_STRIP),
            4,
            "the focused tile"
        );
    });
}

#[test]
fn a_closed_tile_stays_closed() {
    in_profile("workspace::tiles::tests::closed_child");
}

#[gpui::test]
#[ignore = "run by a_closed_tile_stays_closed with its own profile"]
fn closed_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let keys = ws.update(cx, |ws, cx| {
        ["one", "two", "three"].map(|n| live_tab(ws, n, Some("lab"), cx))
    });
    ws.update_in(cx, |ws, window, cx| {
        ws.activate(ws.tab_index(keys[0]).expect("one"), window, cx);
        ws.show_tiles(2, window, cx);
        assert_eq!((ws.tabs.len(), tab(ws, 1).panes.len()), (3, 2), "two only");
        // Two more: the ones there are stay.
        ws.show_tiles(4, window, cx);
        assert_eq!((ws.tabs.len(), tab(ws, 1).panes.len()), (2, 3));
        // The tab's own tile goes.
        let gone = ws.remove_pane(1, 0, cx);
        assert!(gone.is_some());
        let left: Vec<_> = tab(ws, 1).panes.iter().map(|p| p.view.clone()).collect();
        ws.tiles_apart(window, cx);
        assert_eq!(ws.tabs.len(), 3);
        let now: Vec<_> = (1..3).map(|i| tab(ws, i).panes[0].view.clone()).collect();
        assert!(now == left, "in the order they had");
        assert!((1..3).all(|i| tab(ws, i).panes.len() == 1 && tab(ws, i).tiles.is_empty()));
    });
}
