//! The tab with remote windows as a person has it: the real X server in its cage, real X programs, the real workspace, drawn
//! into files. No window on the screen. Not for CI: it needs the server file and X programs.
//!
//! ```sh
//! MYXTERM_X_SERVER_SHA256=<its sum without the signature> cargo test -p myxterm-desktop --features agents,mac-x-server --no-run
//! HOME=<empty folder> XMAC_HOME=<the same> XMAC_SERVER=<folder with the server> MYXTERM_PICTURES=<folder> \
//!     <the test program> x_view_lab --ignored
//! ```

use super::picture_tests::{open_headless, shoot};
use super::*;
use gpui::{HeadlessAppContext, PlatformInput, WindowHandle};
use myxterm_sshterm::own_x::XServerSeat;
use myxterm_sshterm::{Connected, Note, NoteAction, NoteLevel, Request, UiBroker};
use myxterm_x_launch::Cage;
use myxterm_x_server::{Ask, Cookie, Mark, Mode, Own, Pane as Says};
use std::path::Path;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type Win = WindowHandle<Workspace>;

/// Until `done`, ten seconds at most: the X server and the programs are real, so the clock is.
fn until(cx: &mut HeadlessAppContext, what: &str, mut done: impl FnMut(&mut App) -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        cx.run_until_parked();
        if cx.update(&mut done) {
            return;
        }
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn keys(cx: &mut HeadlessAppContext, w: Win, keys: &'static str) {
    for k in keys.split(' ') {
        let k = gpui::Keystroke::parse(k).expect("a key");
        cx.update_window(w.into(), |_, w, cx| w.dispatch_keystroke(k, cx))
            .expect("key");
        cx.run_until_parked();
    }
}

fn mouse(cx: &mut HeadlessAppContext, w: Win, x: f32, y: f32, clicks: usize) {
    let (position, button) = (gpui::point(px(x), px(y)), gpui::MouseButton::Left);
    for click_count in 1..=clicks {
        let down = gpui::MouseDownEvent {
            button,
            position,
            click_count,
            ..Default::default()
        };
        let up = gpui::MouseUpEvent {
            button,
            position,
            click_count,
            ..Default::default()
        };
        for e in [PlatformInput::MouseDown(down), PlatformInput::MouseUp(up)] {
            cx.update_window(w.into(), |_, w, cx| w.dispatch_event(e, cx))
                .expect("mouse");
        }
    }
    cx.run_until_parked();
}

struct Ended(Child);

impl Drop for Ended {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[ignore = "needs the X server's file and X programs"]
fn remote_windows_open_type_paste_copy_and_close() {
    let folder = std::env::var("XMAC_SERVER").expect("XMAC_SERVER");
    let bin = std::env::var("XMAC_PROGRAMS").unwrap_or("/opt/X11/bin".into());
    let dir = tempfile::tempdir().expect("dir");
    // The workspace reads and writes the profile of whoever runs this.
    let profile = myxterm_paths::config_dir().expect("a profile");
    let own = std::env::var("XMAC_HOME").expect("XMAC_HOME, an empty folder that is HOME too");
    assert!(profile.starts_with(own), "not a profile for tests");
    let (mut cx, w) = open_headless();
    let at = dir.path().join("x:0");

    let mut cage = Cage::beside(
        &Path::new(&folder).join("myxterm"),
        dir.path(),
        Box::new(|_| Ok(())),
    );
    cage.show = Some(Box::new(crate::x_view::show));
    cage.max = myxterm_x_view::MAX;
    let cookie = || {
        let mut c = Cookie::new([0; 16]);
        getrandom::fill(&mut c[..]).expect("random");
        c
    };
    // The terminal of the connection, on PROD: its notes come the way they do from a real one.
    let target = crate::connect::parse("ops@web01").expect("target");
    let hop = myxterm_sshterm::Hop::new("web01", 22, "ops");
    let (broker, _) = UiBroker::new(&myxterm_sshterm::Target::new(hop, vec![]), None, None);
    let (tell, told) = tokio::sync::mpsc::channel(8);
    let shell = w.update(&mut cx, |ws, window, cx| {
        // A stream that never opens: nothing is dialled.
        let spec = myxterm_terminal::StreamSpec {
            connecting: None,
            connect: Box::new(|| {
                loop {
                    std::thread::park();
                }
            }),
        };
        let v =
            TerminalView::open_engine(spec, Identity::Ssh(target), told, true, cx).expect("a view");
        v.update(cx, |v, _| v.signed_in_for_picture());
        let pane = ws.wire_pane(v.clone(), None, window, cx);
        let tab = TermTab::new(next_tab_uid(cx), vec![pane], 0, Layout::Columns);
        let i = ws.push_tab(MAIN_STRIP, Tab::Terminal(tab));
        ws.activate(i, window, cx);
        v
    });
    let shell = shell.expect("workspace");
    let (cards, offers) = (Arc::new(AtomicUsize::new(0)), tell.clone());
    let shown_cards = cards.clone();
    let said: Arc<Mutex<Vec<String>>> = Arc::default();
    let to = said.clone();
    let own = Own::new(
        Mode::Limited,
        Mark::new("web01", true),
        cookie(),
        Arc::new(cage),
        Says {
            ask: Some(Ask {
                card: Box::new(move || {
                    shown_cards.fetch_add(1, Ordering::SeqCst);
                    Box::pin(async { true })
                }),
                offer: Box::new(move |why| {
                    let (level, action) = (NoteLevel::Info, Some(NoteAction::StartXServer(why)));
                    let text = why.text().into();
                    let note = Note {
                        level,
                        text,
                        action,
                    };
                    offers.try_send(Request::Note(note)).expect("the pane");
                }),
            }),
            say: Box::new(move |t| to.lock().expect("said").push(t)),
        },
    );
    let seat = XServerSeat::new(&own, &broker);
    shell.update(&mut cx, |v, cx| v.x_server_is(seat.clone(), cx));
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let listener = {
        let _in = rt.enter();
        tokio::net::UnixListener::bind(&at).expect("socket")
    };
    let (door, serve) = (cookie(), own.clone());
    let shown: String = door.iter().map(|b| format!("{b:02x}")).collect();
    rt.spawn(async move {
        while let Ok((c, _)) = listener.accept().await {
            let (own, door) = (serve.clone(), door.clone());
            tokio::spawn(async move { own.serve(c, &door, || {}).await });
        }
    });
    let auth = dir.path().join("auth");
    let made = Command::new(format!("{bin}/xauth"))
        .args(["-q", "-f"])
        .arg(&auth)
        .args(["add", ":0", ".", &shown])
        .status();
    assert!(made.expect("xauth").success());
    let run = |program: &str, args: &[&str]| {
        Ended(
            Command::new(format!("{bin}/{program}"))
                .args(args)
                .env("DISPLAY", &at)
                .env("XAUTHORITY", &auth)
                .env("LANG", "en_US.UTF-8")
                .spawn()
                .expect("a program"),
        )
    };

    let asks = || {
        let asked = Command::new(format!("{bin}/xdpyinfo"))
            .env("DISPLAY", &at)
            .env("XAUTHORITY", &auth)
            .stdout(std::process::Stdio::null())
            .status();
        asked.expect("xdpyinfo").success()
    };
    let half_a_second = |cx: &mut HeadlessAppContext| {
        let still = Instant::now() + Duration::from_millis(500);
        until(cx, "half a second", |_| Instant::now() > still);
    };
    // What a sign-in starts by itself: refused, one line, no question and no server.
    assert!(!asks() && !asks());
    half_a_second(&mut cx);
    shoot(&mut cx, w, "x-before-the-first-key");
    assert!(!seat.is_running() && cards.load(Ordering::SeqCst) == 0);
    // The person types into the open shell. The same program now brings the question, and the server runs without a window and so without a tab.
    tell.try_send(Request::Connected(Connected { hops: vec![] }))
        .expect("the pane");
    cx.run_until_parked();
    assert!(!asks(), "an open shell alone isn't the person");
    keys(&mut cx, w, "x");
    assert!(asks());
    assert!(seat.is_running() && cards.load(Ordering::SeqCst) == 1);
    half_a_second(&mut cx);
    shoot(&mut cx, w, "x-runs-without-a-window");
    let tabs = |ws: &Workspace| ws.tabs.iter().any(|t| matches!(t, Tab::Remote(_)));
    assert!(!cx.update(|cx| tabs(w.read(cx).expect("workspace"))));

    let how = ["-u8", "-T", "log of web01", "-e", "/bin/cat"];
    let mut term = run("xterm", &how);
    let mut tab = None;
    let mut windows = |cx: &mut HeadlessAppContext, what: &str, n| {
        until(cx, what, |cx| {
            let ws = w.read(cx).expect("workspace");
            tab = ws.tabs.iter().enumerate().find_map(|(i, t)| match t {
                Tab::Remote(v) => Some((i, v.clone())),
                _ => None,
            });
            tab.as_ref().is_some_and(|(_, v)| v.read(cx).state().2 == n)
        })
    };
    // One after the other: started together, either window can be the last one.
    windows(&mut cx, "a tab with the terminal", 1);
    let _clock = run("xclock", &["-geometry", "160x160-20+20"]);
    windows(&mut cx, "a tab with two windows", 2);
    let (i, tab) = tab.expect("a tab");
    let state = |cx: &mut HeadlessAppContext| cx.update(|cx| tab.read(cx).state());
    assert_eq!(
        state(&mut cx),
        (false, false, 2, false),
        "in the background, without the keyboard"
    );

    w.update(&mut cx, |ws, window, cx| ws.activate(i, window, cx))
        .expect("workspace");
    shoot(&mut cx, w, "x-tab-opened");
    std::thread::sleep(Duration::from_millis(500));
    shoot(&mut cx, w, "x-tab");

    // The clock came last and is in front. The terminal's button in the strip brings it there, and the keyboard with it.
    let title = |cx: &mut HeadlessAppContext| cx.update(|cx| tab.read(cx).title());
    assert!(title(&mut cx).contains("xclock"), "{}", title(&mut cx));
    mouse(&mut cx, w, 503.0, 84.0, 1);
    until(&mut cx, "the terminal in front", |cx| {
        tab.read(cx).title() == "web01 \u{00b7} \u{201c}log of web01\u{201d}"
    });
    assert!(state(&mut cx).1, "a click takes the keyboard");
    for c in ["h", "e", "l", "l", "o", "\u{43f}", "\u{440}", "\u{451}"] {
        let k = gpui::Keystroke {
            key: c.into(),
            key_char: Some(c.into()),
            ..Default::default()
        };
        cx.update_window(w.into(), |_, w, cx| w.dispatch_keystroke(k, cx))
            .expect("typed");
    }
    keys(&mut cx, w, "enter");
    cx.update(|cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
            "one\n\u{434}\u{432}\u{430}".into(),
        ))
    });
    keys(&mut cx, w, "cmd-v");
    assert!(state(&mut cx).3, "two lines on PROD wait");
    std::thread::sleep(Duration::from_millis(300));
    shoot(&mut cx, w, "x-tab-paste-card");
    keys(&mut cx, w, "enter");
    assert!(!state(&mut cx).3);
    std::thread::sleep(Duration::from_millis(500));
    shoot(&mut cx, w, "x-tab-pasted");

    // A double click marks the word that was typed first.
    mouse(&mut cx, w, 285.0, 105.0, 2);
    std::thread::sleep(Duration::from_millis(300));
    keys(&mut cx, w, "cmd-c");
    let mut copied = String::new();
    until(&mut cx, "the marked word", |cx| {
        let c = cx.read_from_clipboard().and_then(|i| i.text());
        copied = c.unwrap_or_default();
        !copied.contains('\n')
    });
    assert_eq!(copied, "hello\u{43f}\u{440}\u{451}");
    shoot(&mut cx, w, "x-tab-copied");

    // The programs end, the server stays, and then the connection ends.
    let _ = term.0.kill();
    until(&mut cx, "one window", |cx| tab.read(cx).state().2 == 1);
    own.end();
    until(&mut cx, "no window", |cx| tab.read(cx).state().2 == 0);
    shoot(&mut cx, w, "x-tab-ended");
    assert_eq!(*said.lock().expect("said"), Vec::<String>::new());
}
