//! Whole tabs against a fake server over UDP on this computer, on every system. SSH has its own test (`tests/ssh.rs`).

use super::*;
use host::{Host, wait_for};
use myxterm_mosh::fake::Typed;
use myxterm_terminal::end::EndKind;
use myxterm_terminal::{OutputFilter, Palette, Session, Size};
use std::sync::atomic::{AtomicUsize, Ordering};

#[path = "../tests/host/mod.rs"]
mod host;

fn size(cols: u16, rows: u16) -> Size {
    Size {
        cols,
        rows,
        cell_width: 8,
        cell_height: 16,
    }
}

struct Tab {
    host: Host,
    session: Session,
    live: Arc<Live>,
    news: Arc<AtomicUsize>,
}

/// As [`stream_spec`], without the SSH part.
fn tab(cols: u16, rows: u16) -> Tab {
    let host = Host::start();
    let news = Arc::new(AtomicUsize::new(0));
    let n = news.clone();
    let live = Live::new(move || {
        n.fetch_add(1, Ordering::Relaxed);
    });
    let (l, port) = (live.clone(), host.port);
    let spec = StreamSpec {
        connecting: None,
        connect: Box::new(move || {
            let rt = myxterm_sshterm::runtime()?;
            let now = clock::now();
            let core = Core::new(Client::new(host::key(), cols, rows, now), l);
            let mut net =
                rt.block_on(async { Net::new("127.0.0.1:22".parse().unwrap(), port, now) })?;
            assert_eq!(rt.block_on(core.run(&mut net, None)), None);
            Ok(Stream {
                reader: Box::new(Reader::new(core.clone(), net, rt.handle().clone())),
                writer: Box::new(Writer(core.clone())),
                control: core,
                banner: None,
            })
        }),
    };
    let session = Session::spawn_stream(spec, size(cols, rows), |_| {}).unwrap();
    wait_for("the first packet", || {
        matches!(live.state(), State::Live { .. })
    });
    // The fake server clears its screen for a new size and, unlike a real one, has no shell that draws it again.
    let sized = || {
        host.server
            .lock()
            .unwrap()
            .typed
            .contains(&Typed::Size(cols, rows))
    };
    wait_for("the first size", sized);
    Tab {
        host,
        session,
        live,
        news,
    }
}

impl Tab {
    fn text(&self) -> String {
        let s = self.session.snapshot(&Palette::default());
        let lines: Vec<&str> = s.lines.iter().map(|l| l.text.trim_end()).collect();
        lines.join("\n")
    }

    fn shows(&self, what: &str) {
        wait_for(what, || self.text().contains(what));
    }
}

#[test]
fn a_tab() {
    let mut t = tab(80, 24);
    t.host
        .output("hello \x1b[1;31mred\x1b[0m\r\n漢字 e\u{301}\x1b]0;a title\x07");
    t.shows("漢字 e\u{301}");
    assert!(t.text().starts_with("hello red\n"));
    assert_eq!(t.session.take_title().as_deref(), Some("a title"));
    t.session.write(&b"ls\r"[..]);
    wait_for("the keys", || t.host.keys() == b"ls\r");
    // Arrow keys in the form that mosh-server wants.
    assert!(t.session.app_cursor());

    // The window's size is a wish; the grid follows the server's screen.
    t.session.resize(size(100, 30));
    wait_for("the new size", || t.session.size().cols == 100);
    assert_eq!(t.session.size().rows, 30);
    let typed = t.host.server.lock().unwrap().typed.clone();
    assert_eq!(typed.last(), Some(&Typed::Size(100, 30)));
    t.host.output("\x1b[30;1Hlast\x1b[?2004h");
    t.shows("last");
    wait_for("bracketed paste", || t.session.bracketed_paste());

    t.host.server.lock().unwrap().end();
    wait_for("the end", || t.session.end_kind().is_some());
    assert_eq!(t.session.end_kind(), Some(EndKind::Exited));
    assert_eq!(t.live.state(), State::Ended);
    // The last screen stays, moved up by our own line; its modes don't.
    t.shows("last\nDisconnected: the remote shell ended");
    assert!(!t.session.bracketed_paste());
    assert!(t.host.server.lock().unwrap().over);
    assert!(t.news.load(Ordering::Relaxed) >= 2);
}

struct Sees(Arc<AtomicUsize>);

impl OutputFilter for Sees {
    fn filter(&mut self, chunk: &mut [u8]) -> usize {
        self.0.fetch_add(1, Ordering::Relaxed);
        chunk.len()
    }
}

/// The design review's M2: what looks at bytes gets none of this tab, whatever stands on the screen. No transfer can
/// start, nothing is logged or recorded, no folder is reported, and no program's question is answered by us.
#[test]
fn nothing_sees_bytes() {
    let t = tab(80, 24);
    let seen = Arc::new(AtomicUsize::new(0));
    t.session
        .set_output_filter(Some(Box::new(Sees(seen.clone()))))
        .unwrap();
    let (log, watch) = (seen.clone(), seen.clone());
    t.session
        .set_output_sink(Some(Box::new(move |_| {
            log.fetch_add(1, Ordering::Relaxed);
        })))
        .unwrap();
    t.session.set_output_watch(Box::new(move |_| {
        watch.fetch_add(1, Ordering::Relaxed);
    }));
    t.host
        .output("**\x18B00000000000000\x1b]7;file://host/etc\x07\x1b[6n\x1b[c\x1b]133;A\x07 there");
    t.shows("**B00000000000000");
    t.host.output("\r\nmore");
    t.shows("more");
    assert_eq!(seen.load(Ordering::Relaxed), 0);
    assert!(t.session.take_cwd().is_none());
    assert!(t.host.keys().is_empty(), "nothing was answered");
}

/// No answer: said after two beats, no more keys, a new socket after ten seconds, and all is well when it comes back.
#[test]
fn a_silent_host() {
    let t = tab(80, 24);
    t.host.output("before");
    t.shows("before");
    t.host.mute.store(true, Ordering::Relaxed);
    t.session.write(&b"r"[..]);
    wait_for("not confirmed", || {
        matches!(t.live.state(), State::NotConfirmed(_))
    });
    t.session.write(&b"eboot\r"[..]);
    wait_for("dropped", || t.live.take_dropped() == 6);
    wait_for("silent", || matches!(t.live.state(), State::Silent(_)));
    t.session.write(&b"x"[..]);
    wait_for("dropped again", || t.live.take_dropped() == 1);
    let State::Silent(d) = t.live.state() else {
        panic!("{:?}", t.live.state())
    };
    assert!(d >= Duration::from_secs(6), "{d:?}");
    std::thread::sleep(Duration::from_secs(5));
    t.host.output(" after");
    t.host.mute.store(false, Ordering::Relaxed);
    t.shows("before after");
    wait_for("live", || matches!(t.live.state(), State::Live { .. }));
    assert_eq!(t.host.keys(), b"r");
    assert_eq!(t.host.callers.lock().unwrap().len(), 2, "a new socket");
    t.session.write(&b"y"[..]);
    wait_for("keys again", || t.host.keys() == b"ry");
}

#[test]
fn a_long_paste_arrives_whole() {
    let t = tab(80, 24);
    let paste: Vec<u8> = (0..200_000u32).map(|i| b'a' + (i % 23) as u8).collect();
    t.session.write(paste.clone());
    wait_for("the paste", || t.host.keys().len() >= paste.len());
    assert!(t.host.keys() == paste);
}

/// Closing the tab ends the shell on the host at once.
#[test]
fn closing_ends_the_server() {
    let t = tab(80, 24);
    let (session, server) = (t.session, t.host.server.clone());
    session.shut_down();
    wait_for("the end on the host", || server.lock().unwrap().over);
    drop(session);
}
