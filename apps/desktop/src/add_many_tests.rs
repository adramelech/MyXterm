use super::*;
use crate::workspace::hosts_ui_tests;
use gpui::TestAppContext;

#[test]
fn a_list_becomes_sessions() {
    hosts_ui_tests::in_profile("workspace::add_many::tests::sheet_child");
}

#[gpui::test]
#[ignore = "runs in a profile of its own"]
fn sheet_child(cx: &mut TestAppContext) {
    let (ws, cx) = hosts_ui_tests::open(cx, 0);
    let model = Entry {
        name: "core1".into(),
        host: "core1".into(),
        user: Some("admin".into()),
        environment: Some("prod".into()),
        folder: vec!["East".into()],
        ..Default::default()
    };
    let id = ws.update(cx, |ws, _| {
        ws.store.as_mut().expect("store").add(model).expect("saved")
    });
    let saved = |cx: &mut gpui::VisualTestContext| {
        ws.read_with(cx, |ws, _| {
            ws.store.as_ref().expect("store").entries().to_vec()
        })
    };

    // Into a folder: its one environment is taken, Enter saves.
    ws.update_in(cx, |ws, window, cx| {
        ws.open_add_many(Some(vec!["East".into()]), window, cx)
    });
    cx.run_until_parked();
    cx.simulate_input("10.0.0.1-3 bad[");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let all = saved(cx);
    assert_eq!(all.len(), 4);
    assert!(all.iter().all(|e| e.folder == ["East"]
        && e.environment.as_deref() == Some("prod")
        && !e.id.is_empty()));
    assert_eq!(all[3].host, "10.0.0.3");
    assert!(ws.read_with(cx, |ws, _| ws.sheet.is_none()));

    // On a session: its settings only when asked for; what is saved already isn't doubled.
    ws.update_in(cx, |ws, window, cx| {
        ws.set_cursor(Some(Key::Session(id)));
        ws.open_add_many(None, window, cx)
    });
    cx.run_until_parked();
    let sheet = ws.read_with(cx, |ws, _| {
        let view = ws.sheet.as_ref().expect("open").view.clone();
        view.downcast::<AddMany>().expect("this sheet")
    });
    cx.simulate_input("core1 core2");
    cx.run_until_parked();
    sheet.read_with(cx, |v, _| {
        assert_eq!(
            (v.entries.len(), v.known),
            (2, 0),
            "no user: another sign-in"
        );
        assert_eq!(v.entries[1].user, None);
    });
    let at = cx.debug_bounds("add-many-like").expect("offered").center();
    cx.simulate_click(at, gpui::Modifiers::default());
    cx.run_until_parked();
    sheet.read_with(cx, |v, _| {
        assert_eq!((v.entries.len(), v.known), (1, 1));
        assert_eq!(v.entries[0].user.as_deref(), Some("admin"));
    });

    // A folder name that can't be used stops it.
    sheet.update(cx, |v, cx| {
        (v.folder.clone()).update(cx, |f, cx| f.set_text("East / ..", cx));
        v.read(cx);
        v.add(cx);
        assert!(v.problem.is_some());
    });
    assert_eq!(saved(cx).len(), 4);
}
