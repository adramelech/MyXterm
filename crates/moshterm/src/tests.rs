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

fn tab(cols: u16, rows: u16) -> Tab {
    let host = Host::start();
    let (session, live, news) = connect(host.port, &host.key, cols, rows);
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

/// As [`stream_spec`], without the SSH part.
fn connect(port: u16, key: &str, cols: u16, rows: u16) -> (Session, Arc<Live>, Arc<AtomicUsize>) {
    let news = Arc::new(AtomicUsize::new(0));
    let n = news.clone();
    let live = Live::new(move || {
        n.fetch_add(1, Ordering::Relaxed);
    });
    let (l, key) = (live.clone(), host::key(key));
    let spec = StreamSpec {
        connecting: None,
        connect: Box::new(move || {
            let rt = myxterm_sshterm::runtime()?;
            let now = clock::now();
            let core = Core::new(Client::new(key, cols, rows, now), l);
            let net =
                rt.block_on(async { Net::new("127.0.0.1:22".parse().unwrap(), port, now) })?;
            let mut reader = Reader::new(core.clone(), net, rt.handle().clone());
            assert_eq!(rt.block_on(reader.first()), None);
            Ok(Stream {
                reader: Box::new(reader),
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
    (session, live, news)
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

/// A paste larger than what may wait, stopped: a beginning of it arrives, nothing else of it, and keys go on.
#[test]
fn a_stopped_paste() {
    let t = tab(80, 24);
    assert_eq!((t.live.sending(), t.live.stop_sending()), (None, 0));
    t.host.mute.store(true, Ordering::Relaxed);
    let paste: Vec<u8> = (0..200_000u32).map(|i| b'a' + (i % 23) as u8).collect();
    t.session.write(paste.clone());
    wait_for("a waiting paste", || t.live.sending().is_some());
    let stopped = t.live.stop_sending();
    assert!(stopped > 100_000, "{stopped}");
    assert_eq!((t.live.sending(), t.live.stop_sending()), (None, 0));
    t.host.mute.store(false, Ordering::Relaxed);
    let sent = paste.len() - stopped;
    wait_for("what was sent", || t.host.keys().len() == sent);
    wait_for("live", || matches!(t.live.state(), State::Live { .. }));
    t.session.write(&b"!"[..]);
    wait_for("the next key", || t.host.keys().ends_with(b"!"));
    assert_eq!(t.host.keys().len(), sent + 1);
    assert!(paste.starts_with(&t.host.keys()[..sent]));
    assert_eq!(t.live.take_dropped(), 0);
}

/// A short time without the host: new keys are refused, and the running paste waits, goes on and arrives whole.
#[test]
fn a_paste_waits_for_a_short_outage() {
    let t = tab(80, 24);
    let paste: Vec<u8> = (0..400_000u32).map(|i| b'a' + (i % 23) as u8).collect();
    t.session.write(paste.clone());
    wait_for("some of it", || !t.host.keys().is_empty());
    t.host.mute.store(true, Ordering::Relaxed);
    wait_for("not confirmed", || {
        matches!(t.live.state(), State::NotConfirmed(_))
    });
    std::thread::sleep(Duration::from_secs(1));
    assert!(t.live.sending().is_some());
    t.host.mute.store(false, Ordering::Relaxed);
    wait_for("the paste", || t.host.keys().len() >= paste.len());
    assert!(t.host.keys() == paste);
    wait_for("its end", || t.live.sending().is_none());
    assert_eq!((t.live.take_cut(), t.live.take_dropped()), (None, 0));
}

/// Code review M1, through the session's own writer: after an outage the rest of a paste is gone, and the pane learns
/// how much of it went out.
#[test]
fn a_paste_ends_with_an_outage() {
    let t = tab(80, 24);
    let paste: Vec<u8> = (0..400_000u32).map(|i| b'a' + (i % 23) as u8).collect();
    t.session.write(paste.clone());
    wait_for("some of it", || !t.host.keys().is_empty());
    t.host.mute.store(true, Ordering::Relaxed);
    let mut cut = None;
    wait_for("the cut", || {
        cut = t.live.take_cut();
        cut.is_some()
    });
    let cut = cut.unwrap();
    assert_eq!((cut.of, t.live.sending()), (paste.len(), None));
    assert!(cut.sent > 0 && cut.sent < paste.len(), "{cut:?}");
    t.host.mute.store(false, Ordering::Relaxed);
    wait_for("live", || matches!(t.live.state(), State::Live { .. }));
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(t.host.keys().len(), cut.sent);
    assert!(paste.starts_with(&t.host.keys()) && t.live.take_dropped() == 0);
    t.session.write(&b"!"[..]);
    wait_for("the next key", || t.host.keys().len() == cut.sent + 1);
}

/// Code review 2, M2: the lid was closed for 20 s in the middle of a paste, and the first packet after it confirms what was
/// on its way. The writer comes before the loop's next turn, and nothing more of the paste goes out.
#[test]
fn a_paste_ends_with_a_short_sleep() {
    use myxterm_mosh::{Datagram, Health, Millis, fake::Server};
    let later = |ms: u64| Millis(clock::now().0 + ms);
    let live = Live::new(|| {});
    let key = || host::key("AAECAwQFBgcICQoLDA0ODw");
    let client = Client::new(key(), 80, 24, clock::now());
    let core = Core::new(client, live.clone());
    let (mut server, mut p) = (Server::new(&key()), Datagram::default());
    // Packets there at one time, and answers at another, if any.
    let mut talk = |ms: u64, answer: Option<u64>| {
        let mut c = core.client.lock().unwrap();
        while c.send(later(ms), &mut p) {
            server.receive(later(ms), &mut p.bytes().to_vec());
        }
        let sent = server.keys().len();
        let answer = answer.map(&later);
        while let Some(t) = answer
            && server.send(t, &mut p)
        {
            c.receive(t, &mut p.bytes().to_vec());
        }
        let live = matches!(c.health(answer.unwrap_or(later(ms))), Health::Live { .. });
        (sent, live)
    };
    wait_for("live", || talk(0, Some(300)).1);
    let paste = vec![b'p'; 400_000];
    let (writer, all) = (core.clone(), paste.clone());
    let writer = std::thread::spawn(move || writer.type_in(&all));
    let left = || core.left.load(Ordering::Acquire);
    wait_for("a waiting writer", || left() > 300_000);
    // Its packets go out before the sleep, their confirmation comes after it.
    wait_for("its first packets", || talk(0, None).0 > 0);
    let (sent, live_again) = talk(0, Some(20_000));
    assert!(live_again);
    core.room.notify_all();
    writer.join().unwrap().unwrap();
    let cut = live.take_cut().unwrap();
    for i in 1..20 {
        talk(20_000 + i * 500, Some(20_300 + i * 500));
    }
    let there = talk(40_000, Some(40_300)).0;
    assert_eq!((there, cut.sent, cut.of), (sent, sent, paste.len()));
}

/// Code review 2, R1, as a pane sees it.
#[test]
fn late_input_waits_for_a_yes() {
    let tabs = [tab(80, 24), tab(80, 24)];
    for t in &tabs {
        t.live.ask_before_late(true);
        t.host.mute.store(true, Ordering::Relaxed);
        t.session.write(&b"reboot\r"[..]);
    }
    std::thread::sleep(Duration::from_secs(32));
    for t in &tabs {
        assert_eq!((t.live.waits_for_yes(), t.live.send_late()), (None, false));
        t.host.mute.store(false, Ordering::Relaxed);
        // Not taken, but the host is asked at once.
        t.session.write(&b"x"[..]);
        wait_for("the question", || t.live.waits_for_yes().is_some());
        let late = t.live.waits_for_yes().unwrap();
        assert!(late.bytes == 7 && late.ago > Duration::from_secs(30));
        assert!(!matches!(t.live.state(), State::Live { .. }));
    }
    let [yes, no] = tabs;
    assert!(yes.live.send_late());
    wait_for("the keys", || yes.host.keys() == b"reboot\r");
    wait_for("live", || matches!(yes.live.state(), State::Live { .. }));
    assert_eq!(yes.live.waits_for_yes(), None);
    // The session ends, and the input stays here.
    no.session.shut_down();
    let server = no.host.server.clone();
    wait_for("the end on the host", || server.lock().unwrap().over);
    assert!(no.host.keys().is_empty());
}

/// Code review 2, S1: other addresses here are no reason for a packet while all is well.
#[test]
fn a_change_of_network_costs_a_live_tab_nothing() {
    let t = tab(80, 24);
    std::thread::sleep(Duration::from_millis(1_500));
    let core = t.live.core.lock().unwrap().upgrade().unwrap();
    let packets = || t.host.packets.load(Ordering::Relaxed);
    let before = packets();
    for _ in 0..20 {
        core.moved.store(true, Ordering::Release);
        core.wake.notify_one();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(packets() - before <= 2, "{}", packets() - before);
    // Not heard since: the host is asked, not only at the next slow step.
    t.host.mute.store(true, Ordering::Relaxed);
    wait_for("silent", || matches!(t.live.state(), State::Silent(_)));
    let before = packets();
    core.moved.store(true, Ordering::Release);
    core.wake.notify_one();
    wait_for("a question", || packets() > before);
}

/// Whatever ends the session here, the shell on the host is told: also when nobody took it over.
#[test]
fn a_reader_that_goes_ends_the_server() {
    let host = Host::start();
    let rt = myxterm_sshterm::runtime().unwrap();
    let now = clock::now();
    let core = Core::new(
        Client::new(host::key(&host.key), 80, 24, now),
        Live::new(|| {}),
    );
    let net = rt.block_on(async { Net::new("127.0.0.1:22".parse().unwrap(), host.port, now) });
    let mut reader = Reader::new(core.clone(), net.unwrap(), rt.handle().clone());
    assert_eq!(rt.block_on(reader.first()), None);
    drop(reader);
    wait_for("the end on the host", || host.server.lock().unwrap().over);
    // A writer that is left over doesn't wait for anything.
    let end = std::io::Write::write(&mut Writer(core), &[b'x'; 100_000]).unwrap_err();
    assert_eq!(end.kind(), ErrorKind::BrokenPipe);
}

/// The port of a host that is gone belongs to the next one. What a tab still says to the old host is nothing there, and
/// the new host's own tab works.
#[test]
fn a_tab_says_nothing_to_the_next_host_on_its_port() {
    let Tab {
        host,
        session,
        live,
        ..
    } = tab(80, 24);
    for i in 0..5 {
        host.output(&format!("screen {i}\r\n"));
        std::thread::sleep(Duration::from_millis(60));
    }
    wait_for("the screens", || {
        let s = session.snapshot(&Palette::default());
        s.lines.iter().any(|l| l.text.contains("screen 4"))
    });
    let port = host.port;
    host.stop();
    let next = Host::start_on(port);
    session.write(&b"x"[..]);
    session.shut_down();
    drop(session);
    wait_for("the old tab's end", || Arc::strong_count(&live) == 1);
    wait_for("its last words", || {
        next.packets.load(Ordering::Relaxed) >= 3
    });
    let (_session, live, _) = connect(next.port, &next.key, 80, 24);
    assert!(matches!(live.state(), State::Live { .. }));
    assert!(next.keys().is_empty() && !next.server.lock().unwrap().over);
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

/// Code review M2: a tab closes within a second, also while a host sends screens that take as long as they may and never
/// answers.
#[test]
fn closing_under_a_flood() {
    let t = tab(500, 200);
    wait_for("live", || matches!(t.live.state(), State::Live { .. }));
    let clears = b"\x1b[2J".repeat(500_000);
    let mut s = t.host.server.lock().unwrap();
    for _ in 0..5 {
        s.hostile(&clears);
    }
    drop(s);
    // Long enough for the packets to go out, much too short for five such screens.
    std::thread::sleep(Duration::from_millis(30));
    t.host.mute.store(true, Ordering::Relaxed);
    let began = std::time::Instant::now();
    t.session.shut_down();
    drop(t.session);
    // The reader and the writer hold the others.
    wait_for("the reader's end", || Arc::strong_count(&t.live) == 1);
    let took = began.elapsed();
    println!("closed after {took:?}");
    let slow = if cfg!(debug_assertions) { 5 } else { 1 };
    assert!(took < Duration::from_millis(slow * 1_100), "{took:?}");
}

/// Fake servers in a process of their own, for the measurement: a port on each line, gone when its input ends.
#[test]
#[ignore = "started by the measurements"]
fn hosts() {
    let hosts: Vec<Host> = (0..100).map(|_| Host::start()).collect();
    for h in &hosts {
        println!("port {} {}", h.port, h.key);
    }
    let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
}

/// Processor time of this process and its memory in KiB.
fn usage() -> (Duration, u64) {
    let id = std::process::id().to_string();
    let run = |program: &str, args: &[&str]| {
        let out = std::process::Command::new(program).args(args).output();
        String::from_utf8(out.unwrap().stdout).unwrap()
    };
    #[cfg(unix)]
    {
        let t = rustix::time::clock_gettime(rustix::time::ClockId::ProcessCPUTime);
        let time = Duration::new(t.tv_sec as u64, t.tv_nsec as u32);
        if cfg!(target_os = "macos") {
            // Not the resident size: macOS packs away what isn't used.
            let said = run("footprint", &["-f", "bytes", "-p", &id]);
            let bytes = said.split("phys_footprint: ").nth(1).unwrap();
            let bytes: u64 = bytes.split(' ').next().unwrap().parse().unwrap();
            return (time, bytes / 1024);
        }
        let memory = run("ps", &["-o", "rss=", "-p", &id]);
        (time, memory.trim().parse().unwrap())
    }
    #[cfg(windows)]
    {
        let ask = format!(
            "$p = Get-Process -Id {id}; [string][long]$p.TotalProcessorTime.TotalMilliseconds + ' ' + [string][long]($p.PrivateMemorySize64 / 1024)"
        );
        let said = run("powershell", &["-NoProfile", "-Command", &ask]);
        let mut n = said.split_whitespace().map(|n| n.parse().unwrap());
        (Duration::from_millis(n.next().unwrap()), n.next().unwrap())
    }
}

/// Hosts in a process of their own, and tabs to them.
struct Bench {
    child: std::process::Child,
    /// Port and key of each.
    hosts: Vec<(u16, String)>,
    tabs: Vec<(Session, Arc<Live>, Arc<AtomicUsize>)>,
}

impl Bench {
    fn new() -> Bench {
        use std::io::BufRead;
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "--nocapture", "tests::hosts"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
        let port = |l: std::io::Result<String>| {
            let l = l.unwrap();
            let (port, key) = l.split("port ").nth(1)?.trim().split_once(' ')?;
            Some((port.parse().unwrap(), key.to_owned()))
        };
        let hosts = lines.by_ref().filter_map(port).take(100).collect();
        // It says after a minute that it still runs, and ends when nobody hears it.
        std::thread::spawn(move || lines.for_each(drop));
        let tabs = Vec::new();
        Bench { child, hosts, tabs }
    }

    fn open(&mut self, n: usize) {
        for i in self.tabs.len()..n {
            let (port, key) = &self.hosts[i];
            self.tabs.push(connect(*port, key, 200, 50));
        }
        std::thread::sleep(Duration::from_secs(5));
    }

    fn measure(&self, what: &str, secs: u64) {
        let (cpu, turns) = (usage().0, run::TURNS.load(Ordering::Relaxed));
        let began = std::time::Instant::now();
        std::thread::sleep(Duration::from_secs(secs));
        let (after, gone) = (usage().0, began.elapsed().as_secs_f64());
        let turns = run::TURNS.load(Ordering::Relaxed) - turns;
        println!(
            "{what}, {} tabs, {secs} s: {:.3} % of a core, {:.2} turns/s",
            self.tabs.len(),
            (after - cpu).as_secs_f64() / gone * 100.0,
            turns as f64 / gone
        );
    }

    fn end_hosts(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        self.end_hosts();
    }
}

/// `benchmarks/mosh/run.sh`: what idle tabs cost. The runtime and all else that is there only once count for the first.
#[test]
#[ignore = "measures"]
fn measure_idle() {
    let mut b = Bench::new();
    let mut first = 0;
    for n in [1, 10, 100] {
        b.open(n);
        let memory = usage().1;
        if n == 1 {
            first = memory;
        } else {
            let each = memory.saturating_sub(first) / (n as u64 - 1);
            println!("memory of a tab of 200 x 50: {each} KiB ({n} tabs)");
        }
        b.measure("idle", 30);
    }
}

/// Tabs whose host is gone.
#[test]
#[ignore = "measures"]
fn measure_dead() {
    let mut b = Bench::new();
    b.open(100);
    b.end_hosts();
    let silent = |t: &(Session, Arc<Live>, _)| matches!(t.1.state(), State::Silent(_));
    wait_for("silence", || b.tabs.iter().all(silent));
    b.measure("host gone, first minute", 60);
    std::thread::sleep(Duration::from_secs(120));
    b.measure("host gone, from the fourth minute", 60);
}
