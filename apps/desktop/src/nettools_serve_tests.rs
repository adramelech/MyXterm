use super::*;
use crate::servers_parts::state_words;
use crate::servers_stand::After;
use gpui::TestAppContext;
use myxterm_net_servers::Inbox;
use myxterm_net_servers::{Clients, End, StartError};
use std::time::Duration;

fn view(cx: &mut TestAppContext) -> (Entity<ServeView>, &mut gpui::VisualTestContext) {
    let (v, cx) = cx.add_window_view(|_, cx| ServeView::new(cx));
    cx.simulate_resize(gpui::size(px(800.0), px(900.0)));
    cx.run_until_parked();
    (v, cx)
}

fn press(cx: &mut gpui::VisualTestContext, v: &Entity<ServeView>) {
    v.update(cx, |v, cx| v.start(cx));
    cx.run_until_parked();
}

/// Off, on this computer only, read-only, with an end: what somebody gets who only presses Start.
#[gpui::test]
fn the_first_settings_are_the_careful_ones(cx: &mut TestAppContext) {
    let (v, cx) = view(cx);
    v.update(cx, |v, cx| {
        assert!(!v.stand.running() && v.stand.open.is_empty());
        assert!(v.config(cx).is_err(), "no folder is chosen for anybody");
        v.folder = Some("/some/folder".into());
        let (c, f) = v.config(cx).expect("config");
        assert!(c.ip.is_loopback());
        let t = f.tftp.expect("on");
        assert_eq!((t.port, t.uploads, t.overwrite), (69, false, false));
        assert_eq!(f.http, Some(8080));
        assert_eq!(c.stop_after, Some(Duration::from_secs(3600)));
        assert!(matches!(c.clients, Clients::Near { .. }));
        // Replacing means nothing without uploads.
        v.overwrite = true;
        assert!(!v.config(cx).expect("config").1.tftp.expect("on").overwrite);
    });
    assert!(cx.debug_bounds("srv-warn").is_none());
    let lan = Own {
        card: "eth0".into(),
        ip: "192.0.2.5".parse().expect("address"),
        prefix: 24,
    };
    v.update(cx, |v, cx| {
        v.stand.found(vec![lan.clone()]);
        assert!(v.stand.place.ip.is_loopback(), "never chosen by itself");
        v.stand.place = lan.clone();
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("srv-warn").is_some(), "it is said");
    v.update(cx, |v, _| {
        v.stand.found(Vec::new());
        assert!(v.stand.place.ip.is_loopback(), "an address that is gone");
    });
}

#[gpui::test]
fn wrong_input_starts_nothing(cx: &mut TestAppContext) {
    let (v, cx) = view(cx);
    press(cx, &v);
    v.read_with(cx, |v, _| {
        assert!(!v.stand.running());
        assert_eq!(v.stand.error.as_deref(), Some("Choose a folder first."));
    });
    v.update(cx, |v, cx| {
        v.folder = Some("/some/folder".into());
        v.stand
            .clients
            .update(cx, |t, cx| t.set_text("router-1", cx));
    });
    press(cx, &v);
    v.read_with(cx, |v, _| {
        assert!(!v.stand.running());
        assert!(
            v.stand
                .error
                .as_deref()
                .is_some_and(|e| e.contains("router-1"))
        );
    });
}

/// REG-275: the window learns that files are handed out and that it is over; a port the system keeps offers another.
#[gpui::test]
fn reg_275_the_page_follows_its_servers(cx: &mut TestAppContext) {
    let (v, cx) = view(cx);
    let told = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = told.clone();
    let _sub = cx
        .update(|_, cx| cx.subscribe(&v, move |_, _: &ServeChanged, _| count.set(count.get() + 1)));
    let at = |k: Kind, port: u16| at_port(k, "192.0.2.5".parse().expect("ip"), port);
    v.update(cx, |v, cx| {
        v.handle(
            Event::Listening(vec![at(Kind::Tftp, 69), at(Kind::Http, 8080)]),
            cx,
        );
        assert_eq!(
            v.stand
                .open
                .iter()
                .map(ServeView::address)
                .collect::<Vec<_>>(),
            ["tftp://192.0.2.5/", "http://192.0.2.5:8080/"]
        );
        let mut t = Transfer {
            id: 1,
            kind: Kind::Tftp,
            client: "192.0.2.9".parse().expect("ip"),
            name: "fw.bin".into(),
            upload: false,
            done: 10,
            total: Some(40),
            state: State::Running,
        };
        v.handle(Event::Transfer(t.clone()), cx);
        assert!(state_words(&v.log.transfers[0]).1.starts_with("25 % of"));
        t.state = State::Done;
        v.handle(Event::Transfer(t.clone()), cx);
        assert_eq!(v.log.transfers.len(), 1, "the same one");
        for id in 2..500 {
            v.handle(Event::Transfer(Transfer { id, ..t.clone() }), cx);
        }
        assert_eq!(v.log.transfers.len(), Inbox::SHOWN);
        assert_eq!(v.log.transfers[0].id, 499);
        v.handle(
            Event::Ended(End::Failed(StartError::PortReserved(Kind::Tftp, 69))),
            cx,
        );
        assert!(v.stand.open.is_empty() && v.offer_port && v.stand.error.is_some());
    });
    cx.run_until_parked();
    assert_eq!(told.get(), 2);
}

/// A server without encryption on a network address: a yes first, and an end the same day.
#[gpui::test]
fn a_network_address_asks_first_and_has_an_end(cx: &mut TestAppContext) {
    let (v, cx) = view(cx);
    let lan = Own {
        card: "eth0".into(),
        ip: "192.0.2.5".parse().expect("address"),
        prefix: 24,
    };
    v.update(cx, |v, cx| {
        v.folder = Some("/some/folder".into());
        v.stand.after = After::Never;
        v.stand.found(vec![lan.clone()]);
        v.stand.choose(lan.clone());
        assert!(v.stand.after == After::Shift, "never without an end");
        cx.notify();
    });
    press(cx, &v);
    assert!(cx.debug_bounds("srv-asks").is_some());
    assert!(cx.debug_bounds("serve-start").is_none());
    v.update(cx, |v, cx| {
        assert!(!v.stand.running(), "nothing listens before the yes");
        v.stand.choose(myxterm_nettools::own::loopback());
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("srv-asks").is_none());
}

#[gpui::test]
fn the_near_end_offers_more_time(cx: &mut TestAppContext) {
    let (v, cx) = view(cx);
    v.update(cx, |v, cx| v.show_for_test(true, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("srv-soon").is_none());
    v.update(cx, |v, cx| v.handle(Event::EndsSoon, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("srv-soon").is_some());
    v.update(cx, |v, cx| v.handle(Event::Ended(End::TimeUp), cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("srv-soon").is_none());
}
