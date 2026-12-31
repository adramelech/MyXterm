//! "Remember RDP passwords" (issue #539), with a throw-away profile and credentials in memory.

use super::hosts_ui_tests::{in_profile_with, open};
use super::*;
use gpui::{TestAppContext, VisualTestContext};

#[test]
fn the_box_starts_as_the_setting_says() {
    in_profile_with(
        "workspace::rdp_remember_tests::the_box",
        &[("MYXTERM_DEMO", "1")],
    );
}

/// Off by default; on, the box starts ticked for a saved session, never for PROD, and the person's answer stays.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_box_starts_as_the_setting_says"]
fn the_box(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    cx.update(|window, _| window.activate_window());
    let add = |cx: &mut VisualTestContext, name: &str, env: Option<&str>| {
        ws.update(cx, |ws, _| {
            let e = Entry {
                name: name.into(),
                host: "127.0.0.1".into(),
                port: Some(1),
                kind: Kind::Rdp,
                environment: env.map(Into::into),
                ..Entry::default()
            };
            ws.store.as_mut().expect("store").add(e).expect("add")
        })
    };
    let show = |cx: &mut VisualTestContext, id: &str| {
        ws.update_in(cx, |ws, window, cx| {
            let e = ws.entry_by_id(id).cloned().expect("entry");
            ws.open_rdp_tab(&e, window, cx);
        });
        cx.run_until_parked();
        ws.read_with(cx, |ws, _| match ws.tabs.last() {
            Some(Tab::Rdp(v)) => v.clone(),
            _ => panic!("an RDP tab"),
        })
    };
    let (lab, pay) = (add(cx, "lab", None), add(cx, "pay", Some("PROD")));
    assert!(!ws.read_with(cx, |ws, _| ws.rdp_remember), "off by default");
    let off = show(cx, &lab);
    assert_eq!(
        off.read_with(cx, |v, _| v.remember_for_test()),
        (true, false)
    );

    crate::rdp_view::set_remember(true);
    let on = show(cx, &lab);
    assert_eq!(on.read_with(cx, |v, _| v.remember_for_test()), (true, true));
    let prod = show(cx, &pay);
    assert_eq!(
        prod.read_with(cx, |v, _| v.remember_for_test()),
        (true, false)
    );

    // The session becomes PROD while its card waits, and is no longer.
    let set = |cx: &mut VisualTestContext, env: Option<&str>| {
        on.update(cx, |v, cx| v.set_environment(env.map(Into::into), cx));
        cx.run_until_parked();
        on.read_with(cx, |v, _| v.remember_for_test().1)
    };
    assert!(!set(cx, Some("PROD")));
    assert!(set(cx, None));

    // The person's own answer stays, whatever is edited after it.
    let show_on = |cx: &mut VisualTestContext| {
        ws.update_in(cx, |ws, window, cx| {
            let at = (ws.tabs.iter())
                .position(|t| matches!(t, Tab::Rdp(v) if *v == on))
                .expect("tab");
            ws.activate(at, window, cx);
        });
        cx.run_until_parked();
    };
    show_on(cx);
    let at = cx.debug_bounds("rdp-remember").expect("the box").center();
    cx.simulate_click(at, gpui::Modifiers::default());
    cx.run_until_parked();
    assert!(!on.read_with(cx, |v, _| v.remember_for_test().1));
    assert!(!set(cx, Some("DEV")));
}

/// The setting is only for where a password can be kept: the system's store is asked first, off the UI thread.
#[test]
fn the_store_is_asked_before_the_box_is_ticked() {
    let src = include_str!("rdp_view.rs");
    let f = &src[src.find("fn preset_remember(").expect("fn")..];
    let f = &f[..f.find("\n    }\n").expect("end")];
    let asks = f.find("can_store()").expect("asks");
    assert!(f.find("background_executor()").expect("off the UI thread") < asks);
    assert!(asks < f.find("v.remember = true").expect("ticks"));
    let view = include_str!("credentials_view.rs");
    let f = &view[view.find("fn can_store(").expect("fn")..];
    assert!(f[..300].contains("probe_platform_store().is_ok()"));
}
