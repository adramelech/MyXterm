use super::*;
use gpui::TestAppContext;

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
        assert!(!v.running() && v.serving().is_none());
        assert!(v.config(cx).is_err(), "no folder is chosen for anybody");
        v.folder = Some("/some/folder".into());
        let c = v.config(cx).expect("config");
        assert!(c.ip.is_loopback());
        let t = c.tftp.expect("on");
        assert_eq!((t.port, t.uploads, t.overwrite), (69, false, false));
        assert_eq!(c.http, Some(8080));
        assert_eq!(c.stop_after, Some(Duration::from_secs(3600)));
        assert!(matches!(c.clients, Clients::Near(_)));
        // Replacing means nothing without uploads.
        v.overwrite = true;
        assert!(!v.config(cx).expect("config").tftp.expect("on").overwrite);
    });
    assert!(cx.debug_bounds("srv-warn").is_none());
    let lan = Own {
        card: "eth0".into(),
        ip: "192.0.2.5".parse().expect("address"),
        prefix: 24,
    };
    v.update(cx, |v, cx| {
        v.found(vec![lan.clone()], cx);
        assert!(v.place.ip.is_loopback(), "never chosen by itself");
        v.place = lan.clone();
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("srv-warn").is_some(), "it is said");
    v.update(cx, |v, cx| {
        v.found(Vec::new(), cx);
        assert!(v.place.ip.is_loopback(), "an address that is gone");
    });
}

#[gpui::test]
fn wrong_input_starts_nothing(cx: &mut TestAppContext) {
    let (v, cx) = view(cx);
    press(cx, &v);
    v.read_with(cx, |v, _| {
        assert!(!v.running());
        assert_eq!(v.error.as_deref(), Some("Choose a folder first."));
    });
    v.update(cx, |v, cx| {
        v.folder = Some("/some/folder".into());
        v.clients.update(cx, |t, cx| t.set_text("router-1", cx));
    });
    press(cx, &v);
    v.read_with(cx, |v, _| {
        assert!(!v.running());
        assert!(v.error.as_deref().is_some_and(|e| e.contains("router-1")));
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
    let at = |p: Proto, port: u16| (p, SocketAddr::new("192.0.2.5".parse().expect("ip"), port));
    v.update(cx, |v, cx| {
        v.handle(
            Event::Listening(vec![at(Proto::Tftp, 69), at(Proto::Http, 8080)]),
            cx,
        );
        assert_eq!(
            v.serving().as_deref(),
            Some("tftp://192.0.2.5/  http://192.0.2.5:8080/")
        );
        let mut t = Transfer {
            id: 1,
            proto: Proto::Tftp,
            client: "192.0.2.9".parse().expect("ip"),
            name: "fw.bin".into(),
            upload: false,
            done: 10,
            total: Some(40),
            state: State::Running,
        };
        v.handle(Event::Transfer(t.clone()), cx);
        assert!(state_words(&v.transfers[0]).1.starts_with("25 % of"));
        t.state = State::Done;
        v.handle(Event::Transfer(t.clone()), cx);
        assert_eq!(v.transfers.len(), 1, "the same one");
        for id in 2..500 {
            v.handle(Event::Transfer(Transfer { id, ..t.clone() }), cx);
        }
        assert_eq!(v.transfers.len(), Inbox::SHOWN);
        assert_eq!(v.transfers[0].id, 499);
        v.handle(
            Event::Ended(End::Failed(StartError::PortReserved(Proto::Tftp, 69))),
            cx,
        );
        assert!(v.serving().is_none() && v.offer_port && v.error.is_some());
    });
    cx.run_until_parked();
    assert_eq!(told.get(), 2);
}
