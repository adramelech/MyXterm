use super::*;
use gpui::TestAppContext;
use myxterm_net_servers::{End, StartError};

fn view(cx: &mut TestAppContext) -> (Entity<TelnetView>, &mut gpui::VisualTestContext) {
    let (v, cx) = cx.add_window_view(|_, cx| TelnetView::new(cx));
    cx.simulate_resize(gpui::size(px(900.0), px(1000.0)));
    cx.run_until_parked();
    (v, cx)
}

/// SRV-105: off, for this computer only, a quarter of an hour without a key, with an end; and it says what it is.
#[gpui::test]
fn the_first_settings_are_the_careful_ones(cx: &mut TestAppContext) {
    let (v, cx) = view(cx);
    assert!(cx.debug_bounds("srv-warn").is_some(), "on loopback, too");
    v.update(cx, |v, cx| {
        assert!(!v.stand.running() && v.idle == 15);
        let (c, port) = v.wanted(cx).expect("wanted");
        assert!(c.ip.is_loopback() && c.stop_after.is_some());
        assert_eq!(port, 23);
        let kept = StartError::PortReserved(Kind::Telnet, 23);
        servers_stand::handle(v, Event::Ended(End::Failed(kept)), cx);
        assert!(v.offer_port && v.stand.error.is_some());
        servers_stand::handle(v, Event::Ended(End::Failed(StartError::Elevated)), cx);
        assert!(v.stand.error.is_some());
    });
}

/// A network address asks at every start, whatever was agreed to for another server.
#[gpui::test]
fn a_shell_for_the_network_asks_each_time(cx: &mut TestAppContext) {
    let (v, cx) = view(cx);
    v.update(cx, |v, cx| {
        v.stand.choose(myxterm_nettools::own::Own {
            card: "eth0".into(),
            // No computer has it: nothing can come up here.
            ip: "192.0.2.5".parse().expect("address"),
            prefix: 24,
        });
        servers_stand::agree_for_test(v.question().expect("a question").text);
        for _ in 0..2 {
            v.start(cx);
            assert!(!v.stand.running(), "it asks first");
        }
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("srv-asks").is_some());
}

#[gpui::test]
fn a_running_one_shows_its_password_and_its_guests(cx: &mut TestAppContext) {
    let (v, cx) = view(cx);
    v.update(cx, |v, cx| v.show_for_test(cx));
    cx.run_until_parked();
    for part in ["srv-secret", "srv-guests", "srv-warn"] {
        assert!(cx.debug_bounds(part).is_some(), "{part}");
    }
    // Everybody hears of a new guest once.
    let before = cx.update(|_, cx| cx.default_global::<Notices>().len());
    for id in [1, 2] {
        let g = myxterm_net_servers::GuestNews {
            id,
            kind: Kind::Telnet,
            ip: "192.0.2.77".parse().expect("address"),
            left: None,
        };
        v.update(cx, |v, cx| servers_stand::handle(v, Event::Guest(g), cx));
    }
    let after = cx.update(|_, cx| cx.default_global::<Notices>().len());
    assert_eq!(after, before + 1);
    let at = At {
        kind: Kind::Telnet,
        via: myxterm_net_servers::Via::Tcp,
        addr: "192.0.2.5:23".parse().expect("address"),
    };
    v.update(cx, |v, _| assert_eq!(v.address(&at), "telnet 192.0.2.5"));
}
