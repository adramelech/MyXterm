//! SSH-113 in a window: when a link offers it, what a press does, and what closes the port again.

use super::super::hosts_ui_tests::{in_profile, open};
use super::super::panel_tests::{Term, ssh_tab};
use super::*;
use gpui::{Modifiers, TestAppContext, VisualTestContext};
use myxterm_sign_in_back::{Coming, Open, Refused, Stream};
use std::cell::RefCell;
use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

const CHILD: &str = "workspace::sign_in_back_ws::tests::";

thread_local! {
    static WAY: RefCell<Option<Arc<dyn Open>>> = const { RefCell::new(None) };
}

/// The connection a test gives its tabs.
pub(super) fn way() -> Option<Arc<dyn Open>> {
    WAY.with_borrow(Clone::clone)
}

/// The "server": a command that listens here, or nobody.
struct Server(Option<SocketAddr>);

impl Open for Server {
    fn open(&self) -> Coming<Result<Box<dyn Stream>, Refused>> {
        let to = self.0;
        Box::pin(async move {
            let s = tokio::net::TcpStream::connect(to.ok_or(Refused::Nobody)?).await;
            Ok(Box::new(s.map_err(|_| Refused::Nobody)?) as Box<dyn Stream>)
        })
    }

    fn ended(&self) -> Coming<()> {
        Box::pin(std::future::pending())
    }
}

/// Answers every request, as long as the test runs.
fn command() -> SocketAddr {
    let l = TcpListener::bind("127.0.0.1:0").expect("listen");
    let at = l.local_addr().expect("address");
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { return };
            let mut buf = [0; 1024];
            let _ = s.read(&mut buf);
            let _ = s.write_all(b"HTTP/1.0 200 OK\r\n\r\nsigned in");
        }
    });
    at
}

fn server(at: Option<SocketAddr>) {
    WAY.set(Some(Arc::new(Server(at))));
}

fn free() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").expect("a port");
    l.local_addr().expect("address").port()
}

/// What the browser gets from this computer's `port`; `None`: nobody listens.
fn browser(port: u16) -> Option<String> {
    let mut s = TcpStream::connect(("127.0.0.1", port)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(20))).ok()?;
    s.write_all(b"GET /cb?code=CANARY-4711 HTTP/1.1\r\n\r\n")
        .ok()?;
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    Some(out)
}

fn link(port: u16) -> String {
    format!("https://oidc.example/a?redirect_uri=http%3A%2F%2F127.0.0.1%3A{port}%2Fcb&state=x")
}

fn until(
    cx: &mut VisualTestContext,
    what: &str,
    mut is: impl FnMut(&mut VisualTestContext) -> bool,
) {
    let began = Instant::now();
    loop {
        cx.run_until_parked();
        if is(cx) {
            return;
        }
        assert!(began.elapsed() < Duration::from_secs(20), "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn plate(t: &Term, cx: &VisualTestContext) -> Option<Plate> {
    t.view.read_with(cx, |v, _| v.back_for_test().1.cloned())
}

fn is_open(t: &Term, port: u16, cx: &VisualTestContext) -> bool {
    matches!(plate(t, cx), Some(Plate::Open { port: p, .. }) if p == port)
}

/// The card of a click on `url`; whether it offers to bring something back.
fn click_link(t: &Term, url: &str, cut: bool, cx: &mut VisualTestContext) -> bool {
    t.view.update(cx, |v, cx| v.link_for_test(url, cut, cx));
    cx.run_until_parked();
    t.view.read_with(cx, |v, _| v.back_for_test().0)
}

fn bring(t: &Term, port: u16, key: &str, cx: &mut VisualTestContext) {
    assert!(click_link(t, &link(port), false, cx), "offered");
    t.view.update(cx, |v, _| v.link_read_for_test());
    cx.simulate_keystrokes(key);
}

#[test]
fn a_press_brings_the_sign_in_to_the_command_and_stop_closes_the_port() {
    in_profile(&format!("{CHILD}press_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_press_brings_the_sign_in_to_the_command_and_stop_closes_the_port"]
fn press_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    let t = ssh_tab(&ws, "web-1", cx);
    server(Some(command()));
    let port = free();
    let told = t.sizes.0.lock().expect("sizes").len();

    // The card alone opens nothing, and a key typed on at once chooses nothing.
    assert!(click_link(&t, &link(port), false, cx));
    cx.simulate_keystrokes("b");
    cx.run_until_parked();
    assert_eq!((browser(port), plate(&t, cx)), (None, None));
    // Enter is what it is on every link: it opens, and no port.
    t.view.update(cx, |v, _| v.link_read_for_test());
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(cx.opened_url(), Some(link(port)));
    assert_eq!((browser(port), plate(&t, cx)), (None, None));

    let port = free();
    bring(&t, port, "b", cx);
    until(cx, "the port is open", |cx| is_open(&t, port, cx));
    assert_eq!(cx.opened_url(), Some(link(port)), "and the page with it");
    let answer = browser(port).expect("somebody listens");
    assert!(answer.ends_with("signed in"), "{answer}");
    assert_eq!(
        t.sizes.0.lock().expect("sizes").len(),
        told,
        "no terminal is resized for the plate"
    );
    let at = cx.debug_bounds("back-stop").expect("Stop").center();
    cx.simulate_click(at, Modifiers::none());
    until(cx, "closed", |_| browser(port).is_none());
    assert_eq!(plate(&t, cx), None);

    // N opens the port only. The command of the palette stops it, too.
    let (port, before) = (free(), cx.opened_url());
    bring(&t, port, "n", cx);
    until(cx, "the port is open", |cx| is_open(&t, port, cx));
    assert_eq!(cx.opened_url(), before);
    cx.dispatch_action(SignInBackStop);
    until(cx, "closed", |_| browser(port).is_none());
}

#[test]
fn only_a_plain_whole_link_on_a_host_of_the_tab_offers_it() {
    in_profile(&format!("{CHILD}offer_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by only_a_plain_whole_link_on_a_host_of_the_tab_offers_it"]
fn offer_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    let t = ssh_tab(&ws, "web-1", cx);
    server(None);
    let good = link(8400);
    assert!(click_link(&t, &good, false, cx));
    assert!(click_link(&t, "http://localhost:8400/", false, cx));
    assert!(!click_link(&t, &good, true, cx), "it may be cut");
    for url in [
        "https://oidc.example/a?x=1",
        "https://oidc.example@evil.example/a?redirect_uri=http://127.0.0.1:8400",
        "https://oidc.example/a?redirect_uri=http://192.0.2.7:8400",
        "https://oidc.example/a?redirect_uri=http://127.0.0.1:22",
    ] {
        assert!(!click_link(&t, url, false, cx), "{url}");
        let card = t.view.read_with(cx, |v, _| v.back_for_test().1.cloned());
        assert_eq!(card, None);
    }
    // Without a connection that can carry it a link that the program marked opens at once, as ever.
    let marked = |t: &Term, cx: &mut VisualTestContext| {
        t.view.update(cx, |v, cx| v.marked_link_for_test(&good, cx));
        cx.run_until_parked();
        t.view.read_with(cx, |v, _| v.offer_for().is_some())
    };
    assert!(marked(&t, cx));
    assert_eq!(cx.opened_url(), None);
    WAY.set(None);
    until(cx, "it opens", |cx| {
        marked(&t, cx);
        cx.opened_url().as_deref() == Some(&good)
    });
    assert!(!click_link(&t, &good, false, cx));
    server(None);
    // A terminal of this computer: the port is here already.
    let (_, local) = ws.update_in(cx, |ws, window, cx| {
        let pane = super::super::admin_ui_tests::local_pane(ws, false, window, cx);
        (0, pane.view)
    });
    local.update(cx, |v, cx| v.link_for_test(&good, false, cx));
    cx.run_until_parked();
    assert!(local.read_with(cx, |v, _| v.offer_for().is_none()));
}

#[test]
fn the_lock_the_end_of_the_tab_and_a_second_press_close_the_port() {
    in_profile(&format!("{CHILD}end_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_lock_the_end_of_the_tab_and_a_second_press_close_the_port"]
fn end_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    let t = ssh_tab(&ws, "web-1", cx);
    server(Some(command()));
    let up = |t: &Term, cx: &mut VisualTestContext| {
        let port = free();
        bring(t, port, "n", cx);
        until(cx, "the port is open", |cx| is_open(t, port, cx));
        port
    };
    // One at a time: the second takes the place of the first.
    let first = up(&t, cx);
    let second = up(&t, cx);
    assert_eq!(browser(first), None);
    assert!(browser(second).is_some());
    // The same port again: the first one is closed before the second one opens.
    bring(&t, second, "n", cx);
    until(cx, "open again", |cx| {
        is_open(&t, second, cx) && browser(second).is_some()
    });

    // What a browser connected and holds goes with the port, too.
    let mut held = TcpStream::connect(("127.0.0.1", second)).expect("open");
    ws.update(cx, |ws, cx| ws.back_end(cx));
    until(cx, "closed", |_| browser(second).is_none());
    held.set_read_timeout(Some(Duration::from_secs(20)))
        .expect("timeout");
    assert!(!matches!(held.read(&mut [0; 8]), Ok(n) if n > 0));

    // The tab is closed.
    let u = ssh_tab(&ws, "web-2", cx);
    let port = up(&u, cx);
    // Somebody else still holds the pane: that keeps nothing open.
    ws.update_in(cx, |ws, window, cx| ws.close_pane_of(&u.view, window, cx));
    until(cx, "closed with its tab", |_| browser(port).is_none());
    drop(u);

    // The connection ends: the pane stays, the port doesn't.
    let u = ssh_tab(&ws, "web-3", cx);
    let port = up(&u, cx);
    let Term { view, tx, .. } = u;
    drop(tx);
    until(cx, "closed with its connection", |_| {
        browser(port).is_none()
    });
    drop(view);

    // The app is locked. Nothing opens one then.
    let u = ssh_tab(&ws, "web-4", cx);
    let port = up(&u, cx);
    // (`lock_now` locks only where somebody can unlock.)
    ws.update(cx, |ws, cx| ws.lock_for_picture(false, cx));
    until(cx, "closed by the lock", |_| browser(port).is_none());
    let what = u.view.read_with(cx, |v, _| v.offer_for().cloned());
    assert_eq!(what, None);
    let wait = myxterm_sign_in_back::waits_on(&link(port)).expect("a link that waits");
    let what = Bring {
        uri: link(port),
        wait,
        open: false,
    };
    ws.update(cx, |ws, cx| ws.bring_back(&u.view, &what, cx));
    cx.run_until_parked();
    assert_eq!(browser(port), None);
}

/// The tests' platform never sleeps, so the two hooks are looked at in the source.
#[test]
fn sleep_and_wake_close_the_port_too() {
    let s = include_str!("app_lock.rs");
    for hook in ["cx.on_system_sleep(", "cx.on_system_wake("] {
        let at = s.find(hook).expect(hook);
        let body = &s[at..at + s[at..].find("\n        });\n").expect("its end")];
        assert!(body.contains("ws.back_end(cx);"), "{hook}");
    }
}

#[test]
fn a_taken_port_and_a_silent_server_are_said() {
    in_profile(&format!("{CHILD}said_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_taken_port_and_a_silent_server_are_said"]
fn said_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    let t = ssh_tab(&ws, "web-1", cx);
    server(None);
    // A program of this computer has the port: it keeps it, and no page opens that would go to it.
    let other = TcpListener::bind("127.0.0.1:0").expect("listen");
    let port = other.local_addr().expect("address").port();
    bring(&t, port, "b", cx);
    until(cx, "said", |cx| plate(&t, cx).is_some());
    let said = plate(&t, cx);
    let Some(Plate::Said { text, err: true }) = &said else {
        panic!("{said:?}");
    };
    assert!(text.contains(&port.to_string()), "{text}");
    assert_eq!(cx.opened_url(), None);
    // The next key takes it away.
    t.types(cx);
    assert_eq!(plate(&t, cx), None);

    // Nobody listens on the server: the browser and the pane say so, and the port stays for another try.
    let port = free();
    bring(&t, port, "b", cx);
    until(cx, "the port is open", |cx| is_open(&t, port, cx));
    let page = browser(port).expect("an answer");
    assert!(page.contains("web-1"), "{page}");
    until(cx, "said on the plate", |cx| {
        matches!(
            plate(&t, cx),
            Some(Plate::Open {
                refused: Some(_),
                ..
            })
        )
    });
    ws.update(cx, |ws, cx| ws.back_end(cx));
}

/// Like `picture_tests::draw`, for the card and the plate.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "draws pictures into MYXTERM_PICTURES"]
fn draw() {
    in_profile(&format!("{CHILD}draw_child"));
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "started by draw"]
fn draw_child() {
    super::super::hosts_ui_tests::profile(0);
    server(None);
    super::super::picture_tests::draw_these(&[
        ("back-card", |ws, w, cx| {
            pictured(ws, w, cx, true, |v, cx| {
                v.link_for_test(&link(45123), false, cx)
            });
        }),
        ("back-card-local", |ws, w, cx| {
            pictured(ws, w, cx, false, |v, cx| {
                v.link_for_test("http://localhost:53682/auth?state=x", false, cx)
            });
        }),
        ("back-plate", |ws, w, cx| {
            pictured(ws, w, cx, false, |v, cx| v.set_back_plate(shown(None), cx));
        }),
        ("back-plate-refused", |ws, w, cx| {
            pictured(ws, w, cx, false, |v, cx| {
                v.set_back_plate(shown(Some(nobody(45123, "web-1"))), cx)
            });
        }),
    ]);
}

#[cfg(target_os = "macos")]
fn shown(refused: Option<String>) -> Option<Plate> {
    Some(Plate::Open {
        port: 45123,
        host: "web-1".into(),
        until: "12:41".into(),
        refused,
    })
}

/// A tab on `web-1` with what a command there prints.
#[cfg(target_os = "macos")]
fn pictured(
    ws: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
    prod: bool,
    then: fn(&mut TerminalView, &mut Context<TerminalView>),
) {
    use super::super::tab_window::ui_tests::{Capture, Script};
    use myxterm_terminal::{Stream as Wire, StreamSpec};
    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    let out = format!(
        "ops@web-1:~$ cloud login\r\nOpen this address to sign in:\r\n{}\r\nWaiting...\r\n",
        link(45123)
    );
    tx.send(out.into_bytes()).expect("output");
    std::mem::forget(tx);
    let spec = StreamSpec {
        connecting: None,
        connect: Box::new(move || {
            Ok(Wire {
                reader: Box::new(Script(rx, Vec::new())),
                writer: Box::new(Capture(Default::default())),
                control: Arc::new(super::super::panel_tests::Sizes::default()),
                banner: None,
            })
        }),
    };
    let target = SshTarget {
        host: "web-1".into(),
        user: Some("ops".into()),
        ..Default::default()
    };
    let view = TerminalView::open_stream(spec, Identity::Ssh(target), cx).expect("view");
    let pane = ws.wire_pane(view.clone(), None, window, cx);
    let i = ws.push_tab(MAIN_STRIP, Tab::Terminal(TermTab::single(pane, cx)));
    ws.activate(i, window, cx);
    view.update(cx, |v, cx| {
        v.bind_session(None, prod, prod.then(|| "prod".into()));
        then(v, cx)
    });
}
