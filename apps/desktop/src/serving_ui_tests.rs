//! The window's side of the file server (SRV-001), with a real server on this computer's loopback address.

use super::hosts_ui_tests::{in_profile, open};
use super::sidebar_monitor::tests::click;
use super::*;
use crate::servers_stand::Served as _;
use gpui::{TestAppContext, VisualTestContext};
use std::time::{Duration, Instant};

/// Until the servers' thread has said what `done` waits for.
fn until(
    ws: &Entity<Workspace>,
    cx: &mut VisualTestContext,
    what: &str,
    done: impl Fn(&Workspace, &App) -> bool,
) {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        cx.run_until_parked();
        if ws.read_with(cx, |ws, cx| done(ws, cx)) {
            return;
        }
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// REG-276: while files are handed out every tab shows it, a click on the mark goes to the page, and closing that tab
/// closes the ports.
#[test]
fn reg_276_the_mark_and_the_end_with_the_tab() {
    in_profile("workspace::serving_ui_tests::mark_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by reg_276_the_mark_and_the_end_with_the_tab"]
fn mark_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    // On Windows the usual place for temporary folders is among the settings, and is never handed out.
    let dir = match cfg!(windows) {
        true => std::env::current_exe()
            .and_then(|e| tempfile::tempdir_in(e.parent().expect("its folder"))),
        false => tempfile::tempdir(),
    };
    let dir = dir.expect("a folder");
    std::fs::write(dir.path().join("run.cfg"), "hostname sw1\n").expect("a file");
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .expect("a free port")
        .port();
    let (ws, cx) = open(cx, 2);
    ws.update_in(cx, |ws, w, cx| {
        ws.open_nettools(w, cx);
        let page = ws.nettools_page().expect("the page");
        page.update(cx, |v, cx| v.show_servers(w, cx));
        let serve = page.read(cx).serve_for_test(cx);
        serve.update(cx, |v, cx| {
            v.http_only_for_test(dir.path().to_path_buf(), port, cx);
            v.start(cx);
        });
    });
    until(&ws, cx, "it listens", |ws, cx| ws.serving(cx).is_some());
    let get = || {
        use std::io::{Read as _, Write as _};
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).ok()?;
        write!(
            s,
            "GET /run.cfg HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        )
        .ok()?;
        let mut all = String::new();
        s.read_to_string(&mut all).ok()?;
        Some(all)
    };
    assert!(get().expect("an answer").ends_with("hostname sw1\n"));

    // Another tab in front: the mark stays, and leads back.
    ws.update_in(cx, |ws, w, cx| ws.open_settings(w, cx));
    cx.run_until_parked();
    click("serving-plate", cx);
    ws.update_in(cx, |ws, w, cx| {
        let i = ws.active_in(w);
        assert!(matches!(ws.tabs[i], Tab::NetTools(_)));
        assert!(!ws.close_asks(&[i], cx), "nobody is being served");
        ws.close(i, w, cx);
    });
    until(&ws, cx, "the page is gone", |ws, _| {
        ws.nettools_page().is_none()
    });
    assert!(cx.debug_bounds("serving-plate").is_none());
    let end = Instant::now() + Duration::from_secs(10);
    while get().is_some() {
        assert!(Instant::now() < end, "the port is still open");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// APP-110: the lock covers the mark, so its card says that a server runs; the server's time goes on behind it.
#[test]
fn the_lock_card_says_that_a_server_runs_and_its_time_goes_on() {
    in_profile("workspace::serving_ui_tests::locked_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_lock_card_says_that_a_server_runs_and_its_time_goes_on"]
fn locked_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = match cfg!(windows) {
        true => std::env::current_exe()
            .and_then(|e| tempfile::tempdir_in(e.parent().expect("its folder"))),
        false => tempfile::tempdir(),
    };
    let dir = dir.expect("a folder");
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .expect("a free port")
        .port();
    let (ws, cx) = open(cx, 2);
    ws.update_in(cx, |ws, w, cx| {
        ws.open_nettools(w, cx);
        let page = ws.nettools_page().expect("the page");
        let serve = page.read(cx).serve_for_test(cx);
        serve.update(cx, |v, cx| {
            v.http_only_for_test(dir.path().to_path_buf(), port, cx);
            v.stand_mut().ends_after = Some(Duration::from_secs(3));
            v.start(cx);
        });
        ws.lock_for_picture(false, cx);
    });
    until(&ws, cx, "it listens", |ws, cx| ws.serving(cx).is_some());
    assert!(cx.debug_bounds("app-lock-servers").is_some());
    let said = ws.read_with(cx, |ws, cx| ws.lock_servers(cx));
    assert_eq!(
        said.as_deref(),
        Some("1 server of MyXterm is running: HTTP.")
    );
    until(&ws, cx, "its time is over", |ws, cx| {
        assert!(ws.is_locked());
        ws.serving(cx).is_none()
    });
    assert!(cx.debug_bounds("app-lock-servers").is_none());
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err());
}

/// BUG-282: Start and Stop take each other's place. The page keeps the keyboard, whichever was clicked.
#[test]
fn a_button_that_goes_away_leaves_the_keyboard_to_the_page() {
    in_profile("workspace::serving_ui_tests::pressed_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_button_that_goes_away_leaves_the_keyboard_to_the_page"]
fn pressed_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = match cfg!(windows) {
        true => std::env::current_exe()
            .and_then(|e| tempfile::tempdir_in(e.parent().expect("its folder"))),
        false => tempfile::tempdir(),
    };
    let dir = dir.expect("a folder");
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .expect("a free port")
        .port();
    let (ws, cx) = open(cx, 2);
    ws.update_in(cx, |ws, w, cx| {
        ws.open_nettools(w, cx);
        let page = ws.nettools_page().expect("the page");
        page.update(cx, |v, cx| v.show_servers(w, cx));
        let serve = page.read(cx).serve_for_test(cx);
        serve.update(cx, |v, cx| {
            v.http_only_for_test(dir.path().to_path_buf(), port, cx);
        });
    });
    // High enough for the whole page.
    cx.simulate_resize(gpui::size(px(1400.0), px(1600.0)));
    cx.run_until_parked();
    let on_page = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        ws.update_in(cx, |ws, w, cx| {
            let page = ws.nettools_page().expect("the page").focus_handle(cx);
            page.contains_focused(w, cx)
        })
    };
    click("serve-start", cx);
    until(&ws, cx, "it listens", |ws, cx| ws.serving(cx).is_some());
    assert!(on_page(cx), "after Start");
    click("serve-stop", cx);
    until(&ws, cx, "it stopped", |ws, cx| ws.serving(cx).is_none());
    assert!(on_page(cx), "after Stop");
    // Press and release before the next frame, as a tap on a touch pad does, while the page has the keyboard.
    let quick = |id: &'static str, cx: &mut VisualTestContext| {
        cx.run_until_parked();
        let position = cx.debug_bounds(id).expect("the button").center();
        cx.update(|w, cx| {
            let down = gpui::MouseDownEvent {
                position,
                click_count: 1,
                ..Default::default()
            };
            let up = gpui::MouseUpEvent {
                position,
                click_count: 1,
                ..Default::default()
            };
            w.dispatch_event(gpui::PlatformInput::MouseDown(down), cx);
            w.dispatch_event(gpui::PlatformInput::MouseUp(up), cx);
        });
    };
    quick("serve-start", cx);
    until(&ws, cx, "it listens again", |ws, cx| {
        ws.serving(cx).is_some()
    });
    assert!(on_page(cx), "after a quick Start");
    quick("serve-stop", cx);
    until(&ws, cx, "it stopped again", |ws, cx| {
        ws.serving(cx).is_none()
    });
    assert!(on_page(cx), "after a quick Stop");
}

/// REG-278: closing the tab, or MyXterm, while a device gets its firmware asks first.
#[test]
fn reg_278_a_running_transfer_asks() {
    in_profile("workspace::serving_ui_tests::busy_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by reg_278_a_running_transfer_asks"]
fn busy_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 2);
    ws.update_in(cx, |ws, w, cx| {
        ws.open_nettools(w, cx);
        let i = ws.active_in(w);
        assert!(!ws.close_asks(&[i], cx) && ws.quit_work(cx).is_empty());
        let serve = ws
            .nettools_page()
            .expect("the page")
            .read(cx)
            .serve_for_test(cx);
        serve.update(cx, |v, cx| v.show_for_test(true, cx));
        for confirm in [true, false] {
            ws.confirm_close = confirm;
            assert!(ws.close_asks(&[i], cx));
        }
        assert_eq!(ws.quit_work(cx).transfers, 1);
        let said = format!("{:?}", ws.close_sheet_text(&[i], cx));
        assert!(said.contains("1 transfer"), "{said}");
    });
}

/// REG-277 (TOOL-101): a port the scan found opens as the session it is for, by its address alone.
#[test]
fn reg_277_found_ports_open_as_sessions() {
    in_profile("workspace::serving_ui_tests::found_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by reg_277_found_ports_open_as_sessions"]
fn found_child(cx: &mut TestAppContext) {
    use crate::nettools_scan::{OpenAs, ScanOpen};
    let (ws, cx) = open(cx, 2);
    ws.update_in(cx, |ws, w, cx| {
        ws.ask_quick_user = true;
        let ip = std::net::Ipv4Addr::LOCALHOST;
        // Nobody listens on these: what is looked at is the tab.
        let mut tab = |how, port| {
            ws.open_found(ScanOpen { how, ip, port }, w, cx);
            let i = ws.active_in(w);
            let kind = match &ws.tabs[i] {
                Tab::Cold(_) => "cold",
                Tab::Terminal(_) => "terminal",
                Tab::Web(_) => "web",
                _ => "another",
            };
            (i, kind)
        };
        let ssh = tab(OpenAs::Ssh, 1);
        assert_eq!(ssh.1, "cold", "asks who signs in first");
        assert_eq!(tab(OpenAs::Telnet, 1).1, "terminal");
        let web = tab(OpenAs::Https, 1);
        assert_eq!(web.1, "web");
        assert_eq!(tab(OpenAs::Http, 1).0, web.0 + 1, "another page");
        assert_eq!(tab(OpenAs::Https, 1), web, "the same page once");
        // RDP and VNC: `what_a_port_is_opened_as`. Without the engine they would start the system's own client here.
        assert!(ws.web_ids.is_empty(), "no saved session behind them");
    });
}
