use super::*;
use gpui::TestAppContext;
use std::time::Duration;

fn view(cx: &mut TestAppContext) -> (Entity<SyslogView>, &mut gpui::VisualTestContext) {
    let (v, cx) = cx.add_window_view(|_, cx| SyslogView::new(cx));
    cx.simulate_resize(gpui::size(px(900.0), px(1000.0)));
    cx.run_until_parked();
    (v, cx)
}

fn texts(v: &Entity<SyslogView>, cx: &mut gpui::VisualTestContext) -> Vec<String> {
    v.read_with(cx, |v, _| {
        v.shown.iter().map(|m| m.text().to_string()).collect()
    })
}

/// SRV-102: it is off, only for this computer, and ends.
#[gpui::test]
fn the_first_settings_are_the_careful_ones(cx: &mut TestAppContext) {
    let (v, cx) = view(cx);
    v.update(cx, |v, cx| {
        assert!(!v.stand.running());
        let (common, s) = v.config(cx).expect("config");
        assert!(common.ip.is_loopback());
        assert_eq!(common.stop_after, Some(Duration::from_secs(3600)));
        assert_eq!((s.port, s.udp, s.tcp), (514, true, true));
        assert!(s.file.is_none());
        (v.udp, v.tcp) = (false, false);
        assert!(v.config(cx).is_err());
    });
}

#[gpui::test]
fn messages_are_shown_filtered_and_not_lost_silently(cx: &mut TestAppContext) {
    let (v, cx) = view(cx);
    v.update(cx, |v, cx| v.show_for_test(cx));
    cx.run_until_parked();
    assert_eq!(texts(&v, cx).len(), 5);
    v.read_with(cx, |v, _| {
        assert_eq!(v.unsaved(), 5);
        assert_eq!(
            v.stand
                .open
                .iter()
                .map(SyslogView::address)
                .collect::<Vec<_>>(),
            ["192.0.2.17 UDP", "192.0.2.17 TCP"]
        );
    });
    v.update(cx, |v, cx| {
        v.severity = Some(4);
        v.refilter(cx);
    });
    cx.run_until_parked();
    assert_eq!(
        texts(&v, cx).len(),
        1,
        "only the priority of the packet counts"
    );
    v.update(cx, |v, cx| {
        v.severity = None;
        v.text.update(cx, |t, cx| t.set_text("updown", cx));
        v.refilter(cx);
    });
    cx.run_until_parked();
    assert_eq!(texts(&v, cx).len(), 2);
    // A new one comes in while the filter is on.
    v.update(cx, |v, cx| {
        let from = "192.0.2.31".parse().expect("ip");
        v.store.put(from, b"<11>%LINK-3-UPDOWN: up", false);
        v.store.put(from, b"<11>other", false);
        servers_stand::handle(v, Event::Fresh, cx);
    });
    cx.run_until_parked();
    assert_eq!(texts(&v, cx).last().map(String::as_str), Some("up"));
    v.update(cx, |v, cx| {
        v.chosen = v.shown.first().cloned();
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("sl-details").is_some());
    v.update(cx, |v, cx| v.clear(cx));
    cx.run_until_parked();
    v.read_with(cx, |v, _| {
        assert!(v.shown.is_empty() && v.chosen.is_none());
        assert_eq!(v.unsaved(), 0);
    });
}
