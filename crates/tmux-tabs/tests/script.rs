//! Against a made-up tmux that says what a real one says only sometimes, and what a hostile one could.

use myxterm_terminal::{Palette, Session, Size, Stream, StreamControl, StreamSpec};
use myxterm_tmux::command::{ANSWER, PAUSE_AFTER};
use myxterm_tmux::layout::Axis;
use myxterm_tmux_tabs::{Client, Model, News};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

struct Said(Receiver<Vec<u8>>, Vec<u8>);

impl Read for Said {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.1.is_empty() {
            match self.0.recv() {
                Ok(b) => self.1 = b,
                Err(_) => return Ok(0),
            }
        }
        let n = buf.len().min(self.1.len());
        buf[..n].copy_from_slice(&self.1[..n]);
        self.1.drain(..n);
        Ok(n)
    }
}

/// What it says to a command instead of the usual; `None`: the usual.
type Own = Box<dyn FnMut(&Fake, &str) -> Option<String> + Send>;

struct Fake {
    out: Sender<Vec<u8>>,
    number: AtomicU64,
    log: Mutex<Vec<String>>,
    windows: Mutex<String>,
    closed: AtomicUsize,
}

const ONE: &str = "@1 0 1 %1 0000,80x24,0,0,1 0000,80x24,0,0,1 one\n";

impl Fake {
    fn say(&self, text: &str) {
        // Nothing read means the end.
        if !text.is_empty() {
            let _ = self.out.send(text.as_bytes().to_vec());
        }
    }

    /// The whole answer to one command.
    fn answer(&self, text: &str, ok: bool) -> String {
        let n = self.number.fetch_add(1, Ordering::Relaxed);
        let end = if ok { "end" } else { "error" };
        format!("%begin 7 {n} 1\n{text}%{end} 7 {n} 1\n")
    }

    fn usual(&self, c: &str) -> String {
        if c.contains("#{version}") {
            self.answer("3.8 1 1 $0 work\n", true)
        } else if c.starts_with("list-windows") {
            self.answer(&self.windows.lock().unwrap().clone(), true)
        } else if c.contains("#{history_size}") {
            self.answer("0 80 24 0 0 0 23 0 1 0 0 0 0 1 0 0 0 0 0 0 0 0\n", true)
        } else if let Some(t) = c.strip_prefix("display-message -p \"") {
            self.answer(&format!("{}\n", t.trim_end_matches('"')), true)
        } else {
            self.answer("", true)
        }
    }

    fn told(&self, what: &str) -> usize {
        (self.log.lock().unwrap().iter())
            .filter(|l| l.contains(what))
            .count()
    }
}

struct Typed(Arc<Fake>, Own, Vec<u8>);

impl Write for Typed {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.2.extend_from_slice(b);
        while let Some(at) = self.2.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.2.drain(..=at).collect();
            let line = String::from_utf8_lossy(&line);
            for c in line.trim_end().split(" ; ") {
                self.0.log.lock().unwrap().push(c.to_owned());
                let said = (self.1)(&self.0, c).unwrap_or_else(|| self.0.usual(c));
                self.0.say(&said);
            }
        }
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct Control(Arc<Fake>);

impl StreamControl for Control {
    fn resize(&self, _: Size) {}
    fn close(&self) {
        self.0.closed.fetch_add(1, Ordering::Relaxed);
    }
}

const SIZE: Size = Size {
    cols: 80,
    rows: 24,
    cell_width: 8,
    cell_height: 16,
};

fn session(spec: StreamSpec) -> Session {
    Session::spawn_stream(spec, SIZE, |_| {}).unwrap()
}

/// A connection to a tmux with these windows that says `own` things, and its first pane.
fn open(
    windows: &str,
    own: impl FnMut(&Fake, &str) -> Option<String> + Send + 'static,
) -> (Client, Arc<Fake>, Session) {
    open_as(Client::new(|| {}), windows, own)
}

fn open_as(
    c: Client,
    windows: &str,
    own: impl FnMut(&Fake, &str) -> Option<String> + Send + 'static,
) -> (Client, Arc<Fake>, Session) {
    let (tx, rx) = channel();
    let fake = Arc::new(Fake {
        out: tx,
        number: AtomicU64::new(2),
        log: Mutex::default(),
        windows: Mutex::new(windows.to_owned()),
        closed: AtomicUsize::new(0),
    });
    let f = fake.clone();
    let first = session(c.gateway(StreamSpec {
        connecting: None,
        connect: Box::new(move || {
            f.say("\x1bP1000p%begin 1 1 0\n%end 1 1 0\n");
            Ok(Stream {
                reader: Box::new(Said(rx, Vec::new())),
                writer: Box::new(Typed(f.clone(), Box::new(own), Vec::new())),
                control: Arc::new(Control(f)),
                banner: None,
            })
        }),
    }));
    (c, fake, first)
}

fn pause(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

fn until(what: &str, f: impl Fn() -> bool) {
    for _ in 0..1000 {
        if f() {
            return;
        }
        pause(5);
    }
    panic!("never: {what}");
}

fn ready(c: &Client) {
    until("ready", || c.model().ready || c.model().end.is_some());
    assert_eq!(c.model().end, None);
    c.accept();
}

/// tmux may have given another session than the one that was meant.
#[test]
fn nothing_typed_goes_anywhere_before_the_session_is_accepted() {
    let (c, fake, first) = open(ONE, |_, _| None);
    until("ready", || c.model().ready);
    first.write(&b"rm"[..]);
    assert!(!c.paste(c.model().first.unwrap(), "rm"));
    pause(200);
    assert_eq!(fake.told("send-keys") + fake.told("paste-buffer"), 0);
    c.accept();
    first.write(&b"x"[..]);
    until("typed", || fake.told("-H 78") == 1);
    assert_eq!(fake.told("-H 72"), 0);
}

fn end(c: &Client) -> String {
    until("the end", || c.model().end.is_some());
    c.model().end.clone().unwrap().text
}

fn shows(s: &Session, want: &str) -> bool {
    let snap = s.snapshot(&Palette::default());
    snap.lines.iter().any(|l| l.text.contains(want))
}

/// The panes of the other windows take the sign-in from the first one, so nobody may see the windows without it.
#[test]
fn who_sees_the_windows_sees_the_first_pane() {
    let client: Arc<OnceLock<Client>> = Arc::default();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (c, s) = (client.clone(), seen.clone());
    let c = Client::new(move || {
        if let Some(c) = c.get() {
            let (m, _) = c.take();
            s.lock().unwrap().push((m.ready, m.first));
        }
    });
    client.set(c.clone()).ok().unwrap();
    let (c, _, _s) = open_as(c, ONE, |_, _| None);
    ready(&c);
    until("seen", || seen.lock().unwrap().contains(&(true, Some(1))));
    let seen = seen.lock().unwrap();
    assert!(!seen.contains(&(true, None)), "{seen:?}");
}

/// tmux 3.8 can pause a pane for a slow connection and keep that to itself until it has something else to say.
#[test]
fn reg_285_much_output_that_stops_is_asked_about_once() {
    let (c, tmux, _first) = open(ONE, |_, _| None);
    ready(&c);
    tmux.say("%output %1 a little\n");
    pause(1500);
    assert_eq!(tmux.told(ANSWER), 0, "nothing after a little output");
    // For longer than the wait, but without a pause.
    for _ in 0..15 {
        tmux.say(&format!("%output %1 {}\n", "x".repeat(4000)));
        pause(100);
    }
    assert_eq!(tmux.told(ANSWER), 0, "not while it comes");
    pause(2500);
    assert_eq!(tmux.told(ANSWER), 1, "once it is quiet, once");
}

const TWO: &str = "@1 0 1 %1 0000,80x24,0,0,1 0000,80x24,0,0,1 one\n@2 1 0 %2 0000,80x24,0,0,2 0000,80x24,0,0,2 two\n";

/// A program can print what tmux says between answers. With the numbers guessed right its text poses as the end of the
/// picture it is in; nothing it says after that may reach another pane.
#[test]
fn reg_286_a_pane_cannot_speak_as_tmux() {
    for forged in [
        // The end, then words for the other pane.
        "%end 7 {n} 1\n%output %2 FORGED\n",
        // The end, the rest of the answers, and then those words.
        "%end 7 {n} 1\n%begin 7 {1} 1\n%end 7 {1} 1\n%begin 7 {2} 1\n%end 7 {2} 1\n%begin 7 {3} 1\n%end 7 {3} 1\n%begin 7 {4} 1\nguess\n%end 7 {4} 1\n%output %2 FORGED\n",
        // As an error, after which tmux leaves out the rest.
        "%error 7 {n} 1\n%output %2 FORGED\n",
        // The end, and an answer that swallows the real one.
        "%end 7 {n} 1\n%output %2 FORGED\n%begin 7 {n} 1\n",
        "%end 7 {n} 1\n%layout-change @2 0000,10x10,0,0,9 0000,10x10,0,0,9\n%begin 7 {1} 1\n",
    ] {
        let armed = Arc::new(Mutex::new(false));
        let a = armed.clone();
        let (c, tmux, _first) = open(TWO, move |t, cmd| {
            if !cmd.starts_with("capture-pane -peN") || !std::mem::take(&mut *a.lock().unwrap()) {
                return None;
            }
            let n = t.number.load(Ordering::Relaxed);
            let mut text = forged.replace("{n}", &n.to_string());
            for i in 1..5 {
                text = text.replace(&format!("{{{i}}}"), &(n + i).to_string());
            }
            Some(t.answer(&text, true))
        });
        ready(&c);
        let two = session(c.pane(2));
        until("the other pane's picture", || {
            tmux.told("capture-pane -peqaN -t %2") == 1
        });
        pause(50);
        *armed.lock().unwrap() = true;
        tmux.say("%pause %1\n");
        assert_eq!(
            end(&c),
            "tmux answered in a way MyXterm doesn't understand",
            "{forged}"
        );
        pause(50);
        assert!(!shows(&two, "FORGED"), "{forged}");
        assert_eq!(c.model().windows[1].all.panes(), [(2, 80, 24)], "{forged}");
        assert!(tmux.closed.load(Ordering::Relaxed) > 0);
    }
}

/// The answers of a user's own hooks stand between those to one line of ours.
#[test]
fn answers_of_hooks_are_not_ours() {
    let (c, tmux, first) = open(ONE, |t, cmd| {
        let hook = "%begin 7 {n} 0\nhooked\n%end 7 {n} 0\n";
        let real = if cmd.starts_with("capture-pane -peN") {
            t.answer("the screen\n", true)
        } else {
            t.usual(cmd)
        };
        let n = t.number.fetch_add(1, Ordering::Relaxed);
        Some(real + &hook.replace("{n}", &n.to_string()))
    });
    ready(&c);
    until("the picture", || shows(&first, "the screen"));
    tmux.say("%output %1 more\n");
    until("output", || shows(&first, "more"));
    assert_eq!(c.model().end, None);
}

/// Typing leaves copy mode first. `if-shell` is answered twice when it does something (tmux 3.2a and 3.8): one answer
/// more than commands, and every later one is taken for another's.
#[test]
fn reg_287_typing_into_a_pane_in_copy_mode() {
    let (c, tmux, first) = open(ONE, |t, cmd| {
        if cmd.starts_with("if-shell") {
            return Some(t.answer("", true) + &t.answer("", true));
        }
        (cmd.contains("-X cancel")).then(|| t.answer("not in a mode\n", false))
    });
    ready(&c);
    first.write(&b"ls\r"[..]);
    until("typing", || tmux.told("send-keys -t %1 -H 6c 73 0d") == 1);
    assert_eq!(tmux.told("-X cancel"), 1);
    c.new_window(1);
    pause(50);
    first.write(&b"x"[..]);
    until("typing", || tmux.told("-H 78") == 1);
    pause(50);
    assert_eq!(c.model().end, None);
    assert_eq!(tmux.told("-X cancel"), 1, "once");
    // Refused, but that is nobody's business.
    assert!(!c.take().1.iter().any(|n| matches!(n, News::Refused(_))));
    tmux.say("%pane-mode-changed %1\n");
    pause(50);
    first.write(&b"y"[..]);
    until("typing", || tmux.told("-H 79") == 1);
    assert_eq!(tmux.told("-X cancel"), 2);
}

/// Two programs at one tmux must not paste each other's text, a paste is sent whole or not at all, and a refused one
/// leaves nothing behind.
#[test]
fn reg_288_a_paste_is_ours_and_whole() {
    let names = Arc::new(Mutex::new(Vec::new()));
    for _ in 0..2 {
        let n = names.clone();
        let (c, tmux, _first) = open(ONE, move |t, cmd| {
            if let Some(r) = cmd.strip_prefix("set-buffer -b ") {
                n.lock()
                    .unwrap()
                    .push(r.split(" -- ").next().unwrap().to_owned());
            }
            (cmd.starts_with("paste-buffer")).then(|| t.answer("can't find pane: %1\n", false))
        });
        ready(&c);
        assert!(c.paste(1, "secret"));
        until("it is forgotten", || tmux.told("delete-buffer -b") == 1);
        let name = names.lock().unwrap().last().unwrap().clone();
        assert_eq!(tmux.told(&format!("delete-buffer -b {name}")), 1);
        until("the refusal", || {
            c.take().1 == [News::Refused("can't find pane: %1".into())]
        });
    }
    let names = names.lock().unwrap();
    assert_eq!(names.len(), 2);
    assert_ne!(names[0], names[1]);

    // The host takes nothing any more.
    let (stop, held) = channel::<()>();
    let mut stopped = false;
    let (c, tmux, _first) = open(ONE, move |_, cmd| {
        if !stopped && cmd.starts_with("set-buffer") {
            stopped = true;
            let _ = held.recv();
        }
        None
    });
    ready(&c);
    let text = "a".repeat(1024 * 1024);
    let sent = (0..30).filter(|_| c.paste(1, &text)).count();
    assert!((5..15).contains(&sent), "{sent}");
    assert!(!c.paste(1, "short"));
    drop(stop);
    until("all that was taken", || tmux.told("paste-buffer") == sent);
    assert_eq!(tmux.told("set-buffer -b"), sent);
    assert_eq!(tmux.told("set-buffer -a -b"), sent * 255);
    until("room again", || c.paste(1, "short"));
}

/// Without flow control a slow line makes the host's tmux keep everything in memory.
#[test]
fn reg_289_a_tmux_without_flow_control_is_refused() {
    for (hello, pauses, want) in [
        (Some("3.1c 1 1 $0 work\n"), true, Some(", it has 3.1c")),
        (Some(" 1 1 $0 work\n"), true, Some("")),
        (Some("\n"), true, Some("")),
        (None, true, Some("")),
        (
            Some("openbsd-6.6 1 1 $0 work\n"),
            false,
            Some(", it has openbsd-6.6"),
        ),
        (Some("openbsd-7.9 1 1 $0 work\n"), true, None),
    ] {
        let (c, tmux, _first) = open(ONE, move |t, cmd| {
            if cmd.contains("#{version}") {
                return Some(match hello {
                    Some(h) => t.answer(h, true),
                    None => t.answer("unknown command\n", false),
                });
            }
            (cmd == PAUSE_AFTER && !pauses).then(|| t.answer("bad\n", false))
        });
        match want {
            None => ready(&c),
            Some(has) => {
                let want = format!(
                    "tabs need tmux 3.2 or newer on the host{has}; open the session in one terminal instead"
                );
                assert_eq!(end(&c), want, "{hello:?}");
                assert_eq!(tmux.told("kill"), 0);
            }
        }
    }
}

/// On a slow line only the first pause brings the scrollback along; and what nobody shows stays paused.
#[test]
fn a_noisy_pane_is_not_drawn_whole_every_time() {
    let (c, tmux, first) = open(TWO, |_, _| None);
    ready(&c);
    let history = "capture-pane -peJ -S -5000 -E -1 -t %1";
    until("the picture", || tmux.told(history) == 1);
    pause(50);
    let screens = tmux.told("capture-pane -peN -t %1");
    for i in 1..5 {
        tmux.say("%pause %1\n");
        until("a picture", || {
            tmux.told("capture-pane -peN -t %1") == screens + i
        });
        pause(30);
        assert_eq!(tmux.told(history), 2, "pause {i}");
    }
    let on = |id: u32| tmux.told(&format!("%{id}:continue"));
    assert_eq!(on(1), 5, "with the first look");
    tmux.say("%pause %2\n%output %1 here\n");
    until("output", || shows(&first, "here"));
    assert_eq!(on(2), 0);
    let _two = session(c.pane(2));
    until("it goes on", || on(2) == 1);
}

#[test]
fn a_host_that_never_answers_ends() {
    let mute = Arc::new(Mutex::new(false));
    let m = mute.clone();
    let (c, tmux, _first) = open(ONE, move |_, _| m.lock().unwrap().then(String::new));
    ready(&c);
    *mute.lock().unwrap() = true;
    for _ in 0..70 {
        tmux.say(&"%pause %1\n".repeat(1000));
    }
    assert_eq!(end(&c), "tmux doesn't answer");
}

/// One split too many, here or by somebody else, doesn't take the panes away that work.
#[test]
fn a_window_with_too_many_panes_keeps_those_it_had() {
    let (c, tmux, first) = open(ONE, |_, _| None);
    ready(&c);
    c.take();
    let many: Vec<String> = (1..=33).map(|i| format!("4x24,0,0,{i}")).collect();
    let many = format!("0000,199x24,0,0{{{}}}", many.join(","));
    for _ in 0..3 {
        tmux.say(&format!("%layout-change @1 {many} {many} *\n"));
    }
    *tmux.windows.lock().unwrap() =
        format!("@1 0 1 %1 {many} {many} one\n@5 1 0 %40 {many} {many} five\n");
    let news = Mutex::new(Vec::new());
    let told = |n: usize| {
        until("it is told", || {
            news.lock().unwrap().extend(c.take().1);
            news.lock().unwrap().len() == n
        })
    };
    told(1);
    tmux.say("%window-add @5\n%output %1 still here\n");
    told(2);
    assert_eq!(*news.lock().unwrap(), [News::TooMany(1), News::TooMany(5)]);
    until("output", || shows(&first, "still here"));
    let m: Arc<Model> = c.model();
    assert_eq!((m.windows.len(), m.windows[0].all.panes().len()), (1, 1));
    // And when some are gone it is shown as it is.
    tmux.say("%layout-change @1 0000,80x24,0,0{40x24,0,0,1,39x24,41,0,2} 0000,80x24,0,0{40x24,0,0,1,39x24,41,0,2} *\n");
    until("two panes", || c.model().windows[0].all.panes().len() == 2);
    c.resize_pane(1, Axis::Cols, 20);
}

/// tmux lets a window be 10,000 by 10,000 cells: a grid of that size would take the memory of every other tab.
#[test]
fn a_huge_window_costs_no_more_than_a_large_one() {
    let (c, tmux, first) = open(ONE, |t, cmd| {
        let state = |c: &str| c.contains("#{history_size}");
        let asked = t.log.lock().unwrap().iter().filter(|l| state(l)).count();
        (asked > 1 && state(cmd)).then(|| {
            let text = "0 10000 10000 0 0 0 9999 0 1 0 0 0 0 1 0 0 0 0 0 0 0 0\n";
            t.answer(text, true)
        })
    });
    ready(&c);
    until("the picture", || tmux.told("capture-pane -peN") == 1);
    tmux.say("%layout-change @1 0000,10000x10000,0,0,1 0000,10000x10000,0,0,1 *\n");
    until("its picture", || tmux.told("capture-pane -peN") == 2);
    pause(100);
    tmux.say("%output %1 alive\n");
    until("output", || shows(&first, "alive"));
    let s = first.size();
    assert_eq!((s.cols, s.rows), (1000, 500));
}

/// Many panes keep less scrollback each, also those that were there first.
#[test]
fn many_panes_share_the_scrollback() {
    let one = |i: u32| {
        let l = format!("0000,1000x5,0,0,{i}");
        format!("@{i} {i} 0 %{i} {l} {l} w{i}\n")
    };
    let all: String = (1..=65).map(one).collect();
    let (c, tmux, first) = open(&all, |t, c| {
        let state = "0 1000 5 0 0 0 4 0 1 0 0 0 0 1 0 0 0 0 0 0 0 0\n";
        c.contains("#{history_size}").then(|| t.answer(state, true))
    });
    ready(&c);
    until("the picture", || tmux.told("capture-pane -peN") == 1);
    pause(50);
    let text: String = (0..2000).map(|i| format!("line {i}\\015\\012")).collect();
    tmux.say(&format!("%output %1 {text}\n"));
    until("all of it", || shows(&first, "line 1999"));
    assert!(first.scroll_position().1 > 1900);
    let others: Vec<_> = (2..=65).map(|i| session(c.pane(i))).collect();
    until("less", || first.scroll_position().1 < 500);
    assert!(first.scroll_position().1 > 300);
    drop(others);
}

/// Closed while the connection was being made: the connection must not stay.
#[test]
fn a_client_that_is_over_closes_the_connection_it_gets() {
    let closed = Arc::new(AtomicUsize::new(0));
    struct Count(Arc<AtomicUsize>);
    impl StreamControl for Count {
        fn resize(&self, _: Size) {}
        fn close(&self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }
    let c = Client::new(|| {});
    let (there, seen) = channel();
    let k = closed.clone();
    // A host that says nothing at all.
    let (hold, rx) = channel::<Vec<u8>>();
    let s = session(c.gateway(StreamSpec {
        connecting: None,
        connect: Box::new(move || {
            let _ = there.send(());
            Ok(Stream {
                reader: Box::new(Said(rx, Vec::new())),
                writer: Box::new(std::io::sink()),
                control: Arc::new(Count(k)),
                banner: None,
            })
        }),
    }));
    seen.recv().unwrap();
    pause(50);
    drop(s);
    until("closed", || closed.load(Ordering::Relaxed) > 0);
    drop(hold);
    assert!(c.model().end.is_some());

    let (closed, c) = (Arc::new(AtomicUsize::new(0)), Client::new(|| {}));
    let (k, over) = (closed.clone(), c.clone());
    let _s = session(c.gateway(StreamSpec {
        connecting: None,
        connect: Box::new(move || {
            over.detach();
            Ok(Stream {
                reader: Box::new(std::io::empty()),
                writer: Box::new(std::io::sink()),
                control: Arc::new(Count(k)),
                banner: None,
            })
        }),
    }));
    until("closed", || closed.load(Ordering::Relaxed) > 0);
}
