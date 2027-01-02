//! Tabs and panes that follow a tmux made up here. What a real one says is `crates/tmux-tabs/tests/live.rs`'s.

use super::super::hosts_ui_tests::{in_profile, open};
use super::*;
use gpui::{TestAppContext, VisualTestContext};
use myxterm_terminal::{Size, Stream, StreamControl, StreamSpec};
use std::io::{Read, Write};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

thread_local! {
    static DRAWN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static RENDERED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A tab of a tmux session was laid out anew.
pub(super) fn rendered_once() {
    RENDERED.set(RENDERED.get() + 1);
}

/// A tab had another room or cell size than when it was drawn before. Without an end that would draw for ever.
pub(super) fn drawn_once() {
    let n = DRAWN.get() + 1;
    DRAWN.set(n);
    assert!(n < 500, "the windows draw each other again and again");
}

const CHILD: &str = "workspace::tmux_tabs::tests::";

struct Win {
    id: u32,
    name: String,
    panes: Vec<u32>,
    zoomed: Option<u32>,
}

/// A host with one tmux session of 80x24.
struct Host {
    windows: Mutex<Vec<Win>>,
    /// Every line it was told, without the ones that only ask.
    log: Mutex<Vec<String>>,
    out: Mutex<Option<Sender<Vec<u8>>>>,
    server: Mutex<u32>,
    session: Mutex<(u32, &'static str)>,
    /// How often it was connected to.
    talks: Mutex<u32>,
    /// The last pane of a window is its active one, as after a split on the host, not the first.
    last: AtomicBool,
    /// The number of its next answer.
    count: AtomicU32,
    /// The number of the pane it opens next.
    next: AtomicU32,
}

struct Lines(Arc<Host>, Vec<u8>);
struct Said(Receiver<Vec<u8>>, Vec<u8>);
struct NoControl;

impl StreamControl for NoControl {
    fn resize(&self, _: Size) {}
    fn close(&self) {}
}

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

impl Write for Lines {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.1.extend_from_slice(b);
        while let Some(at) = self.1.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.1.drain(..=at).collect();
            let line = String::from_utf8_lossy(&line);
            for c in line.trim_end().split(" ; ") {
                self.0.answer(c);
            }
        }
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn number(line: &str, sign: char) -> u32 {
    let at = line.find(sign).expect("a target") + 1;
    let end = line[at..].find(|c: char| !c.is_ascii_digit());
    let end = end.map_or(line.len(), |e| at + e);
    line[at..end].parse().expect("a number")
}

impl Win {
    fn shown(&self) -> String {
        match self.zoomed {
            Some(p) => format!("0000,80x24,0,0,{p}"),
            None => self.layout(),
        }
    }

    /// Its panes side by side.
    fn layout(&self) -> String {
        let n = self.panes.len() as u32;
        if n == 1 {
            return format!("0000,80x24,0,0,{}", self.panes[0]);
        }
        let w = (80 - (n - 1)) / n;
        let mut x = 0;
        let mut all = Vec::new();
        for (i, p) in self.panes.iter().enumerate() {
            let w = if i as u32 == n - 1 { 80 - x } else { w };
            all.push(format!("{w}x24,{x},0,{p}"));
            x += w + 1;
        }
        format!("0000,80x24,0,0{{{}}}", all.join(","))
    }
}

impl Host {
    /// Windows with these panes; a window's id is ten times its first pane.
    fn new(windows: &[&[u32]]) -> Arc<Host> {
        let win = |p: &&[u32]| Win {
            id: p[0] * 10,
            name: format!("w{}", p[0]),
            panes: p.to_vec(),
            zoomed: None,
        };
        Arc::new(Host {
            windows: Mutex::new(windows.iter().map(win).collect()),
            log: Mutex::default(),
            out: Mutex::default(),
            server: Mutex::new(7),
            session: Mutex::new((3, "work")),
            talks: Mutex::new(0),
            last: AtomicBool::new(false),
            count: AtomicU32::new(1),
            next: AtomicU32::new(91),
        })
    }

    fn say(&self, text: &str) {
        if let Some(o) = &*self.out.lock().unwrap() {
            let _ = o.send(text.as_bytes().to_vec());
        }
    }

    fn done(&self, text: &str) {
        let n = self.count.fetch_add(1, Ordering::Relaxed);
        self.say(&format!("%begin 1 {n} 1\n{text}%end 1 {n} 1\n"));
    }

    fn spec(self: &Arc<Self>) -> StreamSpec {
        let host = self.clone();
        StreamSpec {
            connecting: None,
            connect: Box::new(move || {
                let (tx, rx) = channel();
                let _ = tx.send(b"\x1bP1000p%begin 1 0 0\n%end 1 0 0\n".to_vec());
                *host.out.lock().unwrap() = Some(tx);
                *host.talks.lock().unwrap() += 1;
                Ok(Stream {
                    reader: Box::new(Said(rx, Vec::new())),
                    writer: Box::new(Lines(host, Vec::new())),
                    control: Arc::new(NoControl),
                    banner: None,
                })
            }),
        }
    }

    /// The session is made anew with these windows.
    fn renew(&self, windows: &[&[u32]]) {
        let new = std::mem::take(&mut *Host::new(windows).windows.lock().unwrap());
        *self.windows.lock().unwrap() = new;
    }

    /// The connection is lost.
    fn cut(&self) {
        self.out.lock().unwrap().take();
    }

    fn told(&self) -> Vec<String> {
        std::mem::take(&mut *self.log.lock().unwrap())
    }

    fn add(&self, pane: u32) {
        self.windows.lock().unwrap().push(Win {
            id: pane * 10,
            name: format!("w{pane}"),
            panes: vec![pane],
            zoomed: None,
        });
        self.say(&format!("%window-add @{}\n", pane * 10));
    }

    fn end(&self, window: u32) {
        self.windows.lock().unwrap().retain(|w| w.id != window);
        self.say(&format!("%window-close @{window}\n"));
    }

    /// `f` changes the window that has `pane`.
    fn change(&self, pane: u32, f: impl FnOnce(&mut Vec<u32>)) {
        let said = {
            let mut all = self.windows.lock().unwrap();
            let w = (all.iter_mut().find(|w| w.panes.contains(&pane))).expect("window");
            f(&mut w.panes);
            format!("%layout-change @{} {} {} *\n", w.id, w.layout(), w.shown())
        };
        self.say(&said);
    }

    fn answer(&self, c: &str) {
        let word = c.split(' ').next().unwrap_or_default();
        if !["display-message", "capture-pane", "list-windows"].contains(&word) {
            self.log.lock().unwrap().push(c.to_owned());
        }
        match word {
            "display-message" if c.contains("#{version}") => {
                let server = *self.server.lock().unwrap();
                let (id, name) = *self.session.lock().unwrap();
                self.done(&format!("3.4 {server} 1700000000 ${id} {name}\n"));
            }
            "display-message" if c.contains("history_size") => {
                let (id, all) = (number(c, '%'), self.windows.lock().unwrap());
                let w = all.iter().find(|w| w.panes.contains(&id));
                let size = w.and_then(|w| {
                    let l = myxterm_tmux::layout::parse(&w.layout())?;
                    l.panes().into_iter().find(|p| p.0 == id)
                });
                drop(all);
                let (_, w, h) = size.unwrap_or((id, 80, 24));
                self.done(&format!(
                    "0 {w} {h} 0 1 0 {} 0 1 0 0 0 0 1 0 0 0 0 0 0 4294967295 4294967295\n",
                    h - 1
                ));
            }
            "display-message" => {
                let text = c.split('"').nth(1).unwrap_or_default();
                self.done(&format!("{text}\n"));
            }
            "capture-pane" if c.contains("-S") || c.contains("-pe") && c.contains("qa") => {
                self.done("")
            }
            "capture-pane" => {
                let talk = *self.talks.lock().unwrap();
                self.done(&format!("this is pane {}, talk {talk}\n", number(c, '%')));
            }
            "list-windows" => {
                let mut text = String::new();
                for (i, w) in self.windows.lock().unwrap().iter().enumerate() {
                    let (l, v, on) = (w.layout(), w.shown(), u32::from(i == 0));
                    let last = self.last.load(Ordering::Relaxed);
                    let active = w.panes[if last { w.panes.len() - 1 } else { 0 }];
                    text += &format!("@{} {i} {on} %{active} {l} {v} {}\n", w.id, w.name);
                }
                self.done(&text);
            }
            "split-window" => {
                let from = number(c, '%');
                let new = self.next.fetch_add(1, Ordering::Relaxed);
                let window = {
                    let all = self.windows.lock().unwrap();
                    all.iter().find(|w| w.panes.contains(&from)).expect("w").id
                };
                self.done(&format!("@{window} %{new}\n"));
                self.change(from, |p| p.push(new));
            }
            "new-window" => {
                let new = self.next.fetch_add(1, Ordering::Relaxed);
                self.done(&format!("@{} %{new}\n", new * 10));
                self.add(new);
            }
            "resize-pane" if c.contains("-Z") => {
                let id = number(c, '%');
                self.done("");
                for w in &mut *self.windows.lock().unwrap() {
                    if w.panes.contains(&id) {
                        w.zoomed = if w.zoomed.is_some() { None } else { Some(id) };
                    }
                }
                self.change(id, |_| {});
            }
            "kill-pane" => {
                let id = number(c, '%');
                self.done("");
                self.change(id, |p| p.retain(|p| *p != id));
            }
            "kill-window" => {
                self.done("");
                self.end(number(c, '@'));
            }
            "rename-window" => {
                let (id, name) = (number(c, '@'), c.split('"').nth(1).unwrap_or_default());
                for w in &mut *self.windows.lock().unwrap() {
                    if w.id == id {
                        w.name = name.to_owned();
                    }
                }
                self.done("");
                self.say(&format!("%window-renamed @{id} {name}\n"));
            }
            _ => self.done(""),
        }
    }
}

fn target() -> SshTarget {
    target_of(&myxterm_tmux::Target::Name("work".to_owned()))
}

fn target_of(session: &myxterm_tmux::Target) -> SshTarget {
    let mut t = SshTarget {
        host: "web.example.test".into(),
        user: Some("ops".into()),
        ..Default::default()
    };
    t.options.remote_command = myxterm_tmux::control(session);
    t
}

fn start(ws: &Entity<Workspace>, host: &Arc<Host>, cx: &mut VisualTestContext) {
    let spec = host.spec();
    ws.update_in(cx, |ws, window, cx| open_with(ws, spec, None, window, cx));
    cx.run_until_parked();
}

/// As `ssh_pane_inner` opens it, with `spec` in place of the SSH connection. In front.
fn open_with(
    ws: &mut Workspace,
    spec: StreamSpec,
    session: Option<String>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    open_to(ws, target(), spec, session, window, cx)
}

fn open_to(
    ws: &mut Workspace,
    target: SshTarget,
    spec: StreamSpec,
    session: Option<String>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let client = (ws.tmux_opening(&target, session.clone(), cx)).expect("control mode");
    let gate = client.gateway(spec);
    let view = TerminalView::open_stream(gate, Identity::Ssh(target), cx).expect("view");
    view.update(cx, |v, cx| v.set_tmux(client, None, None, cx));
    ws.tmux.last_mut().expect("group").first = view.downgrade();
    let pane = ws.wire_pane(view, session, window, cx);
    let i = ws.push_tab(MAIN_STRIP, Tab::Terminal(TermTab::single(pane, cx)));
    ws.activate(i, window, cx);
}

/// Until `f`: the connection has its own threads, which wake the window as they do in the program.
fn until(
    ws: &Entity<Workspace>,
    cx: &mut VisualTestContext,
    what: &str,
    f: impl Fn(&Workspace, &App) -> bool,
) {
    for _ in 0..500 {
        cx.run_until_parked();
        if ws.read_with(cx, |ws, cx| f(ws, cx)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("never: {what}; {:?}", tabs(ws, cx));
}

/// The panes of each tab, and which one has the keyboard: `1 2* | 3`; the tab in front in brackets.
fn drawn(ws: &Workspace, cx: &App) -> String {
    let front = ws.active_of(MAIN_STRIP);
    let tab = |(i, t): (usize, &Tab)| {
        let Tab::Terminal(t) = t else {
            return String::new();
        };
        let one = |(j, p): (usize, &Pane)| {
            let v = p.view.read(cx);
            let id = v.tmux_pane().map_or("-".to_owned(), |p| p.to_string());
            let (here, over) = (j == t.focused && t.panes.len() > 1, v.exited());
            format!(
                "{id}{}{}",
                if here { "*" } else { "" },
                if over { "!" } else { "" }
            )
        };
        let s = t.panes.iter().enumerate().map(one).collect::<Vec<_>>();
        let s = s.join(" ");
        if i == front { format!("[{s}]") } else { s }
    };
    // Before them is the Home tab: the first of ours is tab 1.
    let v: Vec<_> = ws.tabs.iter().enumerate().skip(1).map(tab).collect();
    v.join(" | ")
}

fn tabs(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    ws.read_with(cx, drawn)
}

fn has(want: &'static str) -> impl Fn(&Workspace, &App) -> bool {
    move |ws, cx| drawn(ws, cx) == want
}

fn act(
    ws: &Entity<Workspace>,
    cx: &mut VisualTestContext,
    f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>),
) {
    ws.update_in(cx, f);
    cx.run_until_parked();
}

/// Until the host was told `want`: everything it was told before, too.
fn heard(host: &Host, want: &str) -> Vec<String> {
    for _ in 0..500 {
        let log = host.log.lock().unwrap();
        if log.iter().any(|l| l.starts_with(want)) {
            return log.clone();
        }
        drop(log);
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("never told {want}: {:?}", host.told());
}

/// The keyboard goes to pane `to` of the first tab, which is in front.
fn front_pane(ws: &mut Workspace, to: usize, window: &mut Window, cx: &mut Context<Workspace>) {
    let from = ws.term_tab(1).expect("tab").focused;
    ws.focus_pane(to as isize - from as isize, window, cx);
}

/// The terminal of tab `ti`.
fn t_view(ws: &Workspace, ti: usize) -> Entity<TerminalView> {
    ws.term_tab(ti).expect("a terminal").pane().view.clone()
}

/// The keyboard is in the focused pane of the tab in front.
fn keyboard(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    ws.update_in(cx, |ws, window, cx| {
        let Some(t) = ws.term_tab(ws.active_of(MAIN_STRIP)) else {
            return false;
        };
        t.pane().view.focus_handle(cx).is_focused(window)
    })
}

#[test]
fn reg_280_windows_are_tabs_and_panes_their_split() {
    in_profile(&format!("{CHILD}windows_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by reg_280_windows_are_tabs_and_panes_their_split"]
fn windows_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    // The connection has threads of its own.
    cx.executor().allow_parking();
    let host = Host::new(&[&[1, 2], &[3], &[4, 5, 6]]);
    start(&ws, &host, cx);
    until(&ws, cx, "three tabs", has("[1* 2] | 3 | 4* 5 6"));
    assert!(keyboard(&ws, cx), "stays where it was");
    // Every pane says whose it is, and shows what tmux has.
    until(&ws, cx, "the pictures", |ws, cx| {
        ws.tabs[1..].iter().all(|t| match t {
            Tab::Terminal(t) => t.panes.iter().all(|p| {
                let v = p.view.read(cx);
                let id = v.tmux_pane().expect("a pane");
                v.text_for_test().contains(&format!("this is pane {id}"))
            }),
            _ => false,
        })
    });
    ws.read_with(cx, |ws, cx| {
        for i in 0..3 {
            let t = ws.term_tab(i + 1).expect("tab");
            for p in &t.panes {
                let id = p.view.read(cx).identity().clone();
                assert!(matches!(id, Identity::Ssh(t) if t.host == "web.example.test"));
            }
            let title = ws.title_as(&ws.tabs[i + 1], Default::default(), cx);
            assert!(
                title.ends_with(&format!("work:{i} w{}", [1, 3, 4][i])),
                "{title}"
            );
        }
    });
    assert!(cx.debug_bounds("tmux-grid").is_some());
    assert!(cx.debug_bounds("tmux-line-0").is_some());

    // Changes on the other side: a tab, a pane; the keyboard stays.
    host.add(8);
    until(&ws, cx, "a new tab", has("[1* 2] | 3 | 4* 5 6 | 8"));
    host.change(1, |p| *p = vec![9, 1, 2]);
    until(&ws, cx, "a new pane", has("[9 1* 2] | 3 | 4* 5 6 | 8"));
    assert!(keyboard(&ws, cx));
    // The pane with the keyboard ends: a neighbour takes it.
    host.change(1, |p| *p = vec![9, 2]);
    until(&ws, cx, "one less", has("[9* 2] | 3 | 4* 5 6 | 8"));
    assert!(keyboard(&ws, cx));
    // Windows end: a tab behind goes, the one in front stays and says so.
    host.end(30);
    until(&ws, cx, "a tab less", has("[9* 2] | 4* 5 6 | 8"));
    host.end(10);
    until(&ws, cx, "ended in front", has("[9*! 2!] | 4* 5 6 | 8"));
    let sent = host.told().join("\n");
    assert!(!sent.contains("kill"), "{sent}");
}

#[test]
fn reg_281_closing_a_tab_leaves_the_window_running() {
    in_profile(&format!("{CHILD}close_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by reg_281_closing_a_tab_leaves_the_window_running"]
fn close_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    // The connection has threads of its own.
    cx.executor().allow_parking();
    let host = Host::new(&[&[1], &[2, 3], &[4]]);
    start(&ws, &host, cx);
    until(&ws, cx, "three tabs", has("[1] | 2* 3 | 4"));
    act(&ws, cx, |ws, window, cx| {
        ws.request_close(vec![2], window, cx)
    });
    ws.read_with(cx, |ws, cx| {
        assert!(ws.pending_close.is_none(), "nothing ends: no question");
        assert_eq!(drawn(ws, cx), "[1] | 4");
        assert!(ws.toasts.iter().any(|t| t.text.contains("keeps running")));
        assert!(ws.closed_tabs() == 0, "it is tmux that keeps it");
    });
    // It doesn't come back by itself, whatever happens there.
    host.add(5);
    until(&ws, cx, "another one", has("[1] | 4 | 5"));
    // The list of sessions brings it back.
    act(&ws, cx, |ws, window, cx| {
        assert!(
            !ws.tmux_show_again(&target(), None, 4, window, cx),
            "another session"
        );
        assert!(
            !ws.tmux_show_again(&target(), Some("prod"), 3, window, cx),
            "opened without that session's mark"
        );
        // The same address through a proxy is another machine: its session 3 isn't this one.
        let mut other = target();
        other.options.proxy_command = vec!["nc".into(), "%h".into(), "%p".into()];
        assert!(
            !ws.tmux_show_again(&other, None, 3, window, cx),
            "another route"
        );
        assert!(ws.tmux_show_again(&target(), None, 3, window, cx));
    });
    until(&ws, cx, "all of them", has("[1] | 2* 3 | 4 | 5"));
    let sent = host.told().join("\n");
    assert!(!sent.contains("kill") && !sent.contains("detach"), "{sent}");
    // What its Files still do would stop: an upload that waits for an answer, a copy as root.
    let dir = std::path::PathBuf::from(
        std::env::var_os("MYXTERM_TEST_PROFILE").expect("run by in_profile"),
    );
    act(&ws, cx, |ws, window, cx| {
        let files = cx.new(|_| {
            let ready = crate::file_conn::Conn::Ready;
            FileConn::for_test("ops@files.example", None, ready, dir.join("edits"))
        });
        let root = cx.new(|cx| FileConn::as_root(&files, cx));
        let panel = cx.new(|cx| FilesPanel::new(files.clone(), &target(), cx));
        panel.update(cx, |p, cx| p.show_root_for_test(root.clone(), window, cx));
        let Some(Tab::Terminal(t)) = ws.tabs.get_mut(3) else {
            panic!("tab")
        };
        (t.pane_mut().conn, t.pane_mut().files) = (Some(files.clone()), Some(panel));
        assert!(!ws.close_asks(&[3], cx), "it does nothing");
        // Nor does a Commander over it that does nothing: the session goes on.
        let over = t_view(ws, 3).downgrade();
        let c = cx.new(|cx| CommanderView::new(files.clone(), over, "files".into(), cx));
        let at = ws.push_tab(MAIN_STRIP, Tab::Commander(c));
        assert!(!ws.close_asks(&[3], cx), "an idle Commander over it");
        ws.close_now(vec![at], window, cx);
        files.update(cx, |c, _| {
            c.in_place.push(crate::file_conn::InPlaceAsk {
                id: 1,
                name: "a.cfg".into(),
                target: "/cfg/a.cfg".into(),
                reason: "SCP writes straight onto the file name".into(),
                local: "a.cfg".into(),
                remote_dir: "/cfg".into(),
            })
        });
        assert!(ws.close_asks(&[3], cx), "an upload waits");
        files.update(cx, |c, _| c.in_place.clear());
        root.update(cx, |c, _| {
            let copy = vec![(1, "image.iso".into(), 1 << 30)];
            c.transfers
                .started(copy, true, myxterm_files::Mode::Copy, "/srv".into())
        });
        assert!(ws.close_asks(&[2, 3], cx), "a copy as root");
        root.update(cx, |c, _| c.transfers.active.clear());
    });
    // The last tab leaves the session.
    act(&ws, cx, |ws, window, cx| {
        ws.request_close(vec![1, 2, 3, 4], window, cx)
    });
    ws.read_with(cx, |ws, _| {
        assert!(
            ws.tabs.len() == 1 && ws.tmux.is_empty(),
            "{}",
            ws.tabs.len()
        )
    });
    assert!(!host.told().join("\n").contains("kill"));
}

#[test]
fn reg_282_ending_a_pane_or_window_asks_first() {
    in_profile(&format!("{CHILD}end_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by reg_282_ending_a_pane_or_window_asks_first"]
fn end_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    // The connection has threads of its own.
    cx.executor().allow_parking();
    let host = Host::new(&[&[1, 2], &[3]]);
    start(&ws, &host, cx);
    until(&ws, cx, "two tabs", has("[1* 2] | 3"));
    host.told();
    // Also with "ask before closing" switched off: that is about tabs here, this is a program there.
    act(&ws, cx, |ws, window, cx| {
        ws.confirm_close = false;
        let view = ws.term_tab(1).expect("tab").panes[1].view.clone();
        ws.request_close_pane(view, window, cx);
    });
    let sheet = |ws: &Workspace, cx: &App| ws.tmux_sheet(&[1], cx).map(|s| s.title);
    ws.read_with(cx, |ws, cx| {
        assert_eq!(sheet(ws, cx).as_deref(), Some("End this tmux pane?"));
        assert_eq!(drawn(ws, cx), "[1* 2] | 3");
    });
    assert!(host.told().is_empty(), "not before the answer");
    act(&ws, cx, |ws, window, cx| ws.confirm_pending(window, cx));
    until(&ws, cx, "one pane", has("[1] | 3"));
    heard(&host, "kill-pane -t %2");
    host.told();

    act(&ws, cx, |ws, window, cx| ws.request_tmux_kill(window, cx));
    ws.read_with(cx, |ws, cx| {
        assert_eq!(
            sheet(ws, cx).as_deref(),
            Some("End the tmux window \u{201c}w1\u{201d}?")
        );
    });
    // Escape: nothing, and the next question is not about it.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    ws.read_with(cx, |ws, _| assert!(!ws.pending_tmux_kill));
    assert!(host.told().is_empty());
    act(&ws, cx, |ws, window, cx| ws.request_tmux_kill(window, cx));
    act(&ws, cx, |ws, window, cx| ws.confirm_pending(window, cx));
    until(&ws, cx, "it ended", has("[1!] | 3"));
    heard(&host, "kill-window -t @10");
    // "Close the tab when you end the session" isn't for tmux: the tab in front stays, with what is on it.
    act(&ws, cx, |ws, window, cx| {
        ws.close_on_exit = true;
        window.activate_window();
        ws.activate(2, window, cx);
        let view = t_view(ws, 2);
        window.focus(&view.focus_handle(cx), cx);
        view.update(cx, |v, _| v.typed_for_test());
    });
    act(&ws, cx, |ws, window, cx| {
        assert!(t_view(ws, 2).read(cx).has_keyboard(window))
    });
    host.end(30);
    // The other one, which ended before and isn't in front any more, goes.
    until(&ws, cx, "it ended, too", has("[3!]"));
}

#[test]
fn reg_283_splits_tabs_and_names_are_asked_of_tmux() {
    in_profile(&format!("{CHILD}ask_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by reg_283_splits_tabs_and_names_are_asked_of_tmux"]
fn ask_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    // The connection has threads of its own.
    cx.executor().allow_parking();
    let host = Host::new(&[&[1], &[2]]);
    start(&ws, &host, cx);
    until(&ws, cx, "two tabs", has("[1] | 2"));
    host.told();
    act(&ws, cx, |ws, window, cx| {
        ws.split(Layout::Columns, window, cx)
    });
    until(&ws, cx, "split", has("[1 91*] | 2"));
    assert!(keyboard(&ws, cx), "the new pane, as asked");
    heard(&host, "split-window -d -h -t %1 ");
    host.told();
    // Panes of tmux stay together.
    act(&ws, cx, |ws, window, cx| {
        ws.pane_to_new_tab(1, window, cx);
        assert!(ws.banner.is_some());
        assert!(ws.join_targets(1, cx).is_empty());
    });
    assert_eq!(tabs(&ws, cx), "[1 91*] | 2");
    // A line moved by the keyboard and by the mouse; equal sizes; the next arrangement.
    act(&ws, cx, |ws, _, cx| {
        ws.nudge_split(MAIN_STRIP, Dir::Right, cx);
        ws.equal_splits(MAIN_STRIP, cx);
        ws.cycle_layout(MAIN_STRIP, cx);
    });
    heard(&host, "resize-pane -t %91 -R 4");
    heard(&host, "select-layout -E -t @10");
    heard(&host, "next-layout -t @10");
    host.told();
    act(&ws, cx, |_, _, cx| cx.notify());
    let line = cx.debug_bounds("tmux-line-0").expect("a line").center();
    let to = line - gpui::point(px(100.0), px(0.0));
    cx.simulate_mouse_down(line, MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_move(
        line - gpui::point(px(20.0), px(0.0)),
        MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_move(to, MouseButton::Left, gpui::Modifiers::none());
    assert!(
        !host.told().iter().any(|s| s.starts_with("resize-pane")),
        "not while it moves"
    );
    cx.simulate_mouse_up(to, MouseButton::Left, gpui::Modifiers::none());
    cx.run_until_parked();
    let sent = heard(&host, "resize-pane");
    let moved: Vec<_> = sent
        .iter()
        .filter(|s| s.starts_with("resize-pane -t %1 -x "))
        .collect();
    assert_eq!(moved.len(), 1, "{sent:?}");
    // Zoomed there: one pane is drawn, and the next one brings all of them back.
    let drawn_panes = |ws: &Workspace| {
        let s = ws.term_tab(1).and_then(|t| t.tmux.as_ref());
        s.map_or(0, |s| s.shown.panes().len())
    };
    act(&ws, cx, |ws, window, cx| ws.tmux_zoom(window, cx));
    until(&ws, cx, "zoomed", |ws, _| drawn_panes(ws) == 1);
    assert!(cx.debug_bounds("tmux-line-0").is_none());
    act(&ws, cx, |ws, window, cx| ws.focus_pane(1, window, cx));
    until(&ws, cx, "all again", |ws, _| drawn_panes(ws) == 2);
    until(&ws, cx, "the other one", has("[1* 91] | 2"));

    // A name, a new tab.
    act(&ws, cx, |ws, _, cx| {
        assert!(ws.tmux_rename(2, Some("logs"), cx))
    });
    until(&ws, cx, "the name", |ws, cx| {
        ws.title_as(&ws.tabs[2], Default::default(), cx)
            .ends_with("work:1 logs")
    });
    act(&ws, cx, |ws, window, cx| ws.duplicate_tab(1, window, cx));
    until(&ws, cx, "the new tab in front", has("1* 91 | 2 | [92]"));
    assert!(keyboard(&ws, cx));
    // Meanwhile the user went elsewhere: it opens, and that is all.
    act(&ws, cx, |ws, window, cx| {
        ws.split(Layout::Rows, window, cx);
        ws.activate(2, window, cx);
    });
    until(&ws, cx, "split behind", has("1* 91 | [2] | 92 93*"));
    assert!(keyboard(&ws, cx));
}

/// Whether pane `id` has the keyboard of the window that shows it.
fn focused(ws: &Entity<Workspace>, id: u32, cx: &mut VisualTestContext) -> bool {
    let found = ws.read_with(cx, |ws, cx| {
        (0..ws.tabs.len()).find_map(|i| {
            let p =
                (ws.term_tab(i)?.panes.iter()).find(|p| p.view.read(cx).tmux_pane() == Some(id))?;
            Some((p.view.clone(), ws.strips[ws.strip_of(i)].handle?))
        })
    });
    let Some((view, window)) = found else {
        return false;
    };
    cx.cx.update(|app| {
        (window.update(app, |_, w, cx| view.focus_handle(cx).is_focused(w))).expect("window")
    })
}

#[test]
fn what_happens_on_the_host_never_takes_the_keyboard() {
    in_profile(&format!("{CHILD}keyboard_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by what_happens_on_the_host_never_takes_the_keyboard"]
fn keyboard_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    // The connection has threads of its own.
    cx.executor().allow_parking();
    let host = Host::new(&[&[1, 2, 3], &[4, 5, 6]]);
    start(&ws, &host, cx);
    until(&ws, cx, "two tabs", has("[1* 2 3] | 4* 5 6"));
    // The user types in a field beside the terminals, and the focused pane ends.
    let field = ws.read_with(cx, |ws, _| ws.side_filter.clone());
    cx.update(|w, cx| w.focus(&field.focus_handle(cx), cx));
    cx.simulate_input("we");
    host.change(1, |p| *p = vec![2, 3]);
    until(&ws, cx, "a pane less", has("[2* 3] | 4* 5 6"));
    cx.simulate_input("b");
    assert_eq!(field.read_with(cx, |f, _| f.text()), "web");
    assert!(!focused(&ws, 2, cx));

    // Something asked for comes late: the user has typed on, or is in the field.
    act(&ws, cx, |ws, window, cx| {
        ws.activate(1, window, cx);
        ws.split(Layout::Columns, window, cx);
        let v = ws.term_tab(1).expect("tab").pane().view.clone();
        v.update(cx, |v, cx| v.type_for_test(b"x", cx));
    });
    until(&ws, cx, "split behind", has("[2* 3 91] | 4* 5 6"));
    assert!(focused(&ws, 2, cx));
    act(&ws, cx, |ws, window, cx| {
        ws.duplicate_tab(1, window, cx);
        window.focus(&field.focus_handle(cx), cx);
    });
    until(&ws, cx, "a tab behind", has("[2* 3 91] | 4* 5 6 | 92"));
    cx.simulate_input("2");
    assert_eq!(field.read_with(cx, |f, _| f.text()), "web2");

    // The other tab in a window of its own, the user in the main one.
    act(&ws, cx, |ws, window, cx| {
        ws.move_tab_to_new_window(2, window, cx)
    });
    let main = ws.read_with(cx, |ws, _| ws.main);
    act(&ws, cx, |ws, window, cx| {
        window.activate_window();
        ws.activate(1, window, cx);
    });
    let front = |cx: &mut VisualTestContext| cx.cx.update(|app| app.active_window());
    assert_eq!(front(cx), Some(main));
    assert!(focused(&ws, 2, cx) && focused(&ws, 4, cx), "one each");
    host.change(4, |p| *p = vec![5, 6]);
    until(&ws, cx, "a pane less there", |ws, cx| {
        drawn(ws, cx).contains("5* 6") && !drawn(ws, cx).contains('4')
    });
    assert_eq!(front(cx), Some(main), "no window comes forward");
    assert!(focused(&ws, 2, cx), "the main window's stays");
    assert!(focused(&ws, 5, cx), "the neighbour, in its own window");

    // The rest of the line begun in a pane that went away runs nowhere, until typing has paused or a click.
    let sent = |host: &Host, pane: u32| {
        let to = format!("send-keys -t %{pane} -H");
        (host.log.lock().unwrap().iter())
            .filter(|l| l.starts_with(&to))
            .cloned()
            .collect::<Vec<_>>()
    };
    host.told();
    cx.simulate_input("rm -r /srv");
    heard(&host, "send-keys -t %2 ");
    host.change(2, |p| *p = vec![3, 91]);
    until(&ws, cx, "the active one gone", |ws, cx| {
        drawn(ws, cx).contains("[3* 91]")
    });
    assert!(focused(&ws, 3, cx));
    for _ in 0..8 {
        cx.simulate_input("/x");
        std::thread::sleep(Duration::from_millis(100));
    }
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(sent(&host, 3), Vec::<String>::new());
    cx.simulate_input("q");
    heard(&host, "send-keys -t %3 -H 71");
    assert_eq!(sent(&host, 3).len(), 1);
    host.change(3, |p| *p = vec![91]);
    until(&ws, cx, "that one gone", |ws, cx| {
        drawn(ws, cx).contains("[91]")
    });
    cx.simulate_input("z");
    let at = ws.read_with(cx, |ws, cx| {
        let v = ws.term_tab(1).expect("tab").pane().view.read(cx);
        v.bounds_for_test().expect("drawn").center()
    });
    cx.simulate_click(at, gpui::Modifiers::none());
    cx.simulate_input("k");
    heard(&host, "send-keys -t %91 -H 6b");
    assert_eq!(sent(&host, 91).len(), 1);
}

#[test]
fn the_files_of_a_tab_stay_when_its_pane_goes() {
    in_profile(&format!("{CHILD}files_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_files_of_a_tab_stay_when_its_pane_goes"]
fn files_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    // The connection has threads of its own.
    cx.executor().allow_parking();
    let host = Host::new(&[&[1, 2, 3], &[4]]);
    start(&ws, &host, cx);
    until(&ws, cx, "two tabs", has("[1* 2 3] | 4"));
    let panel = cx.update(|_, cx| crate::files_panel::panel_for_picture(cx));
    act(&ws, cx, |ws, window, cx| {
        let view = ws.term_tab(1).expect("tab").pane().view.clone();
        let Some(Tab::Terminal(t)) = ws.tabs.get_mut(1) else {
            panic!("tab")
        };
        (t.pane_mut().files, t.pane_mut().dock) = (Some(panel.clone()), Some(true));
        ws.wire_files(&view, &panel, cx);
        panel.update(cx, |p, cx| p.rename_for_test(window, cx));
    });
    let docked = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
        ws.read_with(cx, |ws, cx| {
            let p = ws.dock_pane(MAIN_STRIP, cx).expect("pane");
            let with = (ws.term_tab(1).expect("tab").panes.iter()).filter(|p| p.files.is_some());
            assert_eq!(with.count(), 1);
            p.files.as_ref() == Some(&panel) && ws.dock_visible(MAIN_STRIP, cx)
        })
    };
    let name = |cx: &mut VisualTestContext| panel.read_with(cx, |p, cx| p.renaming_for_test(cx));
    assert!(docked(&ws, cx));
    host.change(1, |p| *p = vec![2, 3]);
    until(&ws, cx, "a pane less", has("[2* 3] | 4"));
    assert!(docked(&ws, cx));
    cx.simulate_input("new");
    assert_eq!(
        name(cx).as_deref(),
        Some("appnew.conf"),
        "the field is still there"
    );
    assert!(!focused(&ws, 2, cx));

    // What the shell says of its folder comes from the pane that is there now, and only from the one in front.
    let cd = |pane, to| {
        host.say(&format!(
            "%output %{pane} \\033]7;file://web-1.example.test{to}\\007\n"
        ))
    };
    let folder =
        |cx: &mut VisualTestContext| panel.read_with(cx, |p, _| p.terminal_folder_for_test());
    cd(3, "/var/three");
    cd(2, "/var/two");
    until(&ws, cx, "the folder", |_, cx| {
        panel.read(cx).terminal_folder_for_test().is_some()
    });
    assert_eq!(folder(cx).as_deref(), Some("/var/two"));
    // Another pane of the tab is the same host: Files go along.
    act(&ws, cx, |ws, window, cx| ws.focus_pane(1, window, cx));
    until(&ws, cx, "the other pane", has("[2 3*] | 4"));
    assert!(docked(&ws, cx));
    assert_eq!(folder(cx).as_deref(), Some("/var/three"));
    // A pane split off on the host and clicked, and back: no tab was switched.
    host.change(3, |p| p.push(5));
    until(&ws, cx, "split there", has("[2 3* 5] | 4"));
    for (i, tabs) in [(2, "[2 3 5*] | 4"), (0, "[2* 3 5] | 4")] {
        cx.run_until_parked();
        let at = ws.read_with(cx, |ws, cx| {
            let v = ws.term_tab(1).expect("tab").panes[i].view.read(cx);
            v.bounds_for_test().expect("drawn").center()
        });
        cx.simulate_click(at, gpui::Modifiers::none());
        until(&ws, cx, "the clicked one", has(tabs));
        assert!(docked(&ws, cx));
    }
    // Split off here.
    act(&ws, cx, |ws, window, cx| {
        ws.split(Layout::Columns, window, cx)
    });
    until(&ws, cx, "split here", has("[2 3 5 91*] | 4"));
    assert!(docked(&ws, cx));
    // Its connection too, for whatever asks for one.
    act(&ws, cx, |ws, _, cx| {
        let of = |ws: &Workspace, i: usize| ws.term_tab(1).expect("tab").panes[i].view.clone();
        let (a, b) = (of(ws, 0), of(ws, 1));
        let one = ws.file_conn_of(&a, cx).expect("connection");
        assert!(ws.file_conn_of(&b, cx) == Some(one));
    });
}

#[test]
fn a_session_opens_alive_every_time() {
    in_profile(&format!("{CHILD}openings_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_session_opens_alive_every_time"]
fn openings_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    // The connection has threads of its own.
    cx.executor().allow_parking();
    let host = Host::new(&[&[1, 2], &[3]]);
    for n in 0..25 {
        opened_and_closed(
            &ws,
            target(),
            host.spec(),
            n % 2 == 0,
            has("[1* 2] | 3"),
            cx,
        );
    }
}

/// Opens the session, looks until `whole`, looks a while longer, and closes all of it, at once or one by one. The
/// window looks all the time, as it does in the program: it may see every state in between.
fn opened_and_closed(
    ws: &Entity<Workspace>,
    target: SshTarget,
    spec: StreamSpec,
    at_once: bool,
    whole: impl Fn(&Workspace, &App) -> bool,
    cx: &mut VisualTestContext,
) {
    ws.update_in(cx, |ws, window, cx| {
        open_to(ws, target, spec, None, window, cx);
        // Every other time with a question over the window.
        ws.pending_quit = !at_once;
        if ws.pending_quit {
            window.focus(&ws.close_focus, cx);
        }
        cx.notify();
    });
    let begun = std::time::Instant::now();
    let mut there = None;
    while there.is_none_or(|t: std::time::Instant| t.elapsed() < Duration::from_millis(150)) {
        cx.run_until_parked();
        let (now, ok) = ws.read_with(cx, |ws, cx| (drawn(ws, cx), whole(ws, cx)));
        assert!(
            !now.contains('!'),
            "an open pane is said to have ended: {now}"
        );
        if ok && there.is_none() {
            there = Some(std::time::Instant::now());
        }
        assert!(
            begun.elapsed() < Duration::from_secs(20),
            "never whole: {now}"
        );
        std::thread::yield_now();
    }
    let auth = ws.read_with(cx, |ws, _| ws.tmux[0].sign_in.is_some());
    assert!(auth, "the other panes were told about the sign-in");
    act(ws, cx, |ws, window, cx| {
        ws.pending_quit = false;
        let n = ws.tabs.len();
        if at_once {
            ws.close_now((1..n).collect(), window, cx);
        } else {
            (1..n).for_each(|_| ws.close_now(vec![1], window, cx));
        }
    });
    let left = ws.read_with(cx, |ws, _| (ws.tabs.len(), ws.tmux.len()));
    assert_eq!(left, (1, 0));
}

#[test]
fn a_session_made_anew_with_its_name_is_followed() {
    in_profile(&format!("{CHILD}made_anew_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_session_made_anew_with_its_name_is_followed"]
fn made_anew_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    // The connection has threads of its own.
    cx.executor().allow_parking();
    let host = Host::new(&[&[1, 2], &[3]]);
    start(&ws, &host, cx);
    until(&ws, cx, "two tabs", has("[1* 2] | 3"));
    host.cut();
    until(&ws, cx, "all ended", has("[1*! 2!] | 3!"));
    // The same tmux, which had other sessions.
    *host.session.lock().unwrap() = (5, "work");
    host.renew(&[&[7, 8], &[9]]);
    // While it connects, and when that failed, the pane is on the screen with what it says.
    act(&ws, cx, |ws, _, cx| {
        let view = ws.term_tab(1).expect("tab").panes[0].view.clone();
        let id = view.read(cx).identity().clone();
        let away = StreamSpec {
            connecting: None,
            connect: Box::new(|| Err(std::io::Error::other("no route to host"))),
        };
        let spec = ws.tmux_reconnect(&view, &id, away, None, cx);
        let done = view.update(cx, |v, cx| v.restart(Launch::Stream(spec), id, cx));
        done.expect("restart");
        view.update(cx, |v, _| v.forget_bounds_for_test());
    });
    until(&ws, cx, "that failed", has("[-*! 2!] | 3!"));
    act(&ws, cx, |_, window, _| window.refresh());
    ws.read_with(cx, |ws, cx| {
        for p in &ws.term_tab(1).expect("tab").panes {
            assert!(p.view.read(cx).bounds_for_test().is_some(), "drawn");
        }
    });
    act(&ws, cx, |ws, _, cx| {
        let view = ws.term_tab(1).expect("tab").panes[0].view.clone();
        let id = view.read(cx).identity().clone();
        let spec = ws.tmux_reconnect(&view, &id, host.spec(), None, cx);
        let done = view.update(cx, |v, cx| v.restart(Launch::Stream(spec), id, cx));
        done.expect("restart");
    });
    until(&ws, cx, "the new one", has("[7* 8] | 9"));
}

#[test]
fn a_new_tmux_that_gives_out_the_same_numbers_gets_one_terminal_a_pane() {
    in_profile(&format!("{CHILD}same_numbers_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_new_tmux_that_gives_out_the_same_numbers_gets_one_terminal_a_pane"]
fn same_numbers_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    // The connection has threads of its own.
    cx.executor().allow_parking();
    let host = Host::new(&[&[1, 2], &[3]]);
    host.last.store(true, Ordering::Relaxed);
    start(&ws, &host, cx);
    until(&ws, cx, "two tabs", |ws, cx| {
        ["[1 2*] | 3", "[1* 2] | 3"].contains(&drawn(ws, cx).as_str())
    });
    // In which pane Reconnect is pressed, what the new server has, and what is seen then.
    let rounds: [(usize, &[&[u32]], &str); 8] = [
        (0, &[&[1, 2], &[3]], "[1* 2] | 3"),
        (0, &[&[1, 2], &[3]], "[1* 2] | 3"),
        (1, &[&[1, 2], &[3]], "[1 2*] | 3"),
        // The same numbers in other places.
        (0, &[&[2, 1], &[3]], "[2* 1] | 3"),
        // Others.
        (1, &[&[5, 6], &[7]], "[5 6*] | 7"),
        // One of them, in the other tab.
        (0, &[&[4, 8], &[5]], "[4* 8] | 5"),
        // Fewer, with the number the other pane had.
        (1, &[&[4], &[8]], "[4] | 8"),
        // More.
        (0, &[&[8, 4, 9], &[1]], "[8* 4 9] | 1"),
    ];
    for (i, (pane, windows, want)) in rounds.into_iter().enumerate() {
        act(&ws, cx, |ws, window, cx| {
            ws.activate(1, window, cx);
            front_pane(ws, pane, window, cx);
        });
        *host.server.lock().unwrap() += 1;
        host.cut();
        until(&ws, cx, "ended", |ws, cx| {
            ws.tabs[1..].iter().all(|t| match t {
                Tab::Terminal(t) => t.panes.iter().all(|p| p.view.read(cx).exited()),
                _ => false,
            })
        });
        host.renew(windows);
        let mut pressed = None;
        act(&ws, cx, |ws, _, cx| {
            let view = ws.term_tab(1).expect("tab").panes[pane].view.clone();
            let id = view.read(cx).identity().clone();
            let spec = ws.tmux_reconnect(&view, &id, host.spec(), None, cx);
            let done = view.update(cx, |v, cx| v.restart(Launch::Stream(spec), id, cx));
            done.expect("restart");
            pressed = Some(view);
        });
        until(&ws, cx, &format!("round {i}: {want}"), |ws, cx| {
            drawn(ws, cx) == want
        });
        // It stays so.
        std::thread::sleep(Duration::from_millis(100));
        cx.run_until_parked();
        assert_eq!(tabs(&ws, cx), want, "round {i}");
        assert!(keyboard(&ws, cx), "round {i}");
        let there = ws.read_with(cx, |ws, _| ws.term_tab(1).expect("tab").pane().view.clone());
        assert_eq!(
            Some(there),
            pressed,
            "round {i}: where Reconnect was pressed"
        );
    }
}

#[test]
fn the_rest_of_a_line_that_was_dropped_is_dropped_too() {
    in_profile(&format!("{CHILD}cut_line_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_rest_of_a_line_that_was_dropped_is_dropped_too"]
fn cut_line_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    // The connection has threads of its own.
    cx.executor().allow_parking();
    let host = Host::new(&[&[1]]);
    ws.update_in(cx, |ws, window, cx| {
        open_with(ws, host.spec(), None, window, cx)
    });
    let kind = |ws: &mut Workspace, text: &str, cx: &mut Context<Workspace>| {
        let v = ws.term_tab(1).expect("tab").pane().view.clone();
        v.update(cx, |v, cx| v.type_for_test(text.as_bytes(), cx));
    };
    // tmux is there, and this window hasn't looked yet whether it is the right session.
    for _ in 0..500 {
        let ready = ws.update(cx, |ws, _| ws.tmux[0].client.model().ready);
        if ready {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    ws.update(cx, |ws, cx| {
        assert!(!ws.tmux[0].client.accepted());
        kind(ws, "echo ", cx);
    });
    until(&ws, cx, "open", |ws, _| ws.tmux[0].client.accepted());
    act(&ws, cx, |ws, _, cx| {
        let v = ws.term_tab(1).expect("tab").pane().view.clone();
        v.update(cx, |v, _| v.still_typing_for_test());
        kind(ws, "rm x\r", cx);
    });
    std::thread::sleep(crate::auth_card::TYPE_AHEAD_GRACE + Duration::from_millis(100));
    assert!(!host.told().join("\n").contains("send-keys"));
    act(&ws, cx, |ws, _, cx| kind(ws, "ls", cx));
    heard(&host, "send-keys");
    // A pane next to it has closed under the user's fingers: a snippet says why it isn't there.
    let insert = |ws: &mut Workspace, cx: &mut Context<Workspace>| {
        let v = ws.term_tab(1).expect("tab").pane().view.clone();
        v.update(cx, |v, cx| v.insert_here("uptime", cx))
    };
    ws.update(cx, |ws, cx| {
        let v = ws.term_tab(1).expect("tab").pane().view.clone();
        v.update(cx, |v, _| v.tmux_hold());
        let why = insert(ws, cx).expect_err("dropped");
        assert!(why.contains("just closed"), "{why}");
    });
    std::thread::sleep(crate::auth_card::TYPE_AHEAD_GRACE + Duration::from_millis(100));
    ws.update(cx, |ws, cx| assert_eq!(insert(ws, cx), Ok(())));
}

#[test]
fn two_windows_with_one_session_come_to_rest() {
    in_profile(&format!("{CHILD}windows_rest_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by two_windows_with_one_session_come_to_rest"]
fn windows_rest_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    // The connection has threads of its own.
    cx.executor().allow_parking();
    let host = Host::new(&[&[1, 2], &[3, 4], &[5]]);
    start(&ws, &host, cx);
    until(&ws, cx, "three tabs", has("[1* 2] | 3* 4 | 5"));
    act(&ws, cx, |ws, window, cx| {
        ws.move_tab_to_new_window(2, window, cx)
    });
    let other = ws.read_with(cx, |ws, _| ws.strips[1].handle.expect("window"));
    let w = VisualTestContext::from_window(other, cx);
    w.simulate_resize(gpui::size(px(700.0), px(420.0)));
    w.run_until_parked();
    cx.simulate_resize(gpui::size(px(1300.0), px(800.0)));
    cx.run_until_parked();
    // Everything is drawn anew, twice: nothing is new to anybody.
    let (before, sizes) = (DRAWN.get(), |ws: &Workspace| ws.tmux_wanted_sizes(0));
    let had = ws.read_with(cx, |ws, _| sizes(ws));
    for _ in 0..2 {
        ws.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
    }
    assert_eq!(DRAWN.get(), before);
    assert_eq!(ws.read_with(cx, |ws, _| sizes(ws)), had);
    // Each has the room of its own window, and the tab nobody sees that of the one in front of it.
    let size = |id: u32| had.iter().find(|s| s.0 == id).expect("a size").1;
    assert!(size(10).0 > size(30).0 + 20, "{had:?}");
    assert!(size(50).0 > size(30).0 + 20, "{had:?}");
}

#[test]
fn another_session_in_place_of_this_one_is_said() {
    in_profile(&format!("{CHILD}other_session_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by another_session_in_place_of_this_one_is_said"]
fn other_session_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    // The connection has threads of its own.
    cx.executor().allow_parking();
    let host = Host::new(&[&[1], &[2]]);
    start(&ws, &host, cx);
    until(&ws, cx, "two tabs", has("[1] | 2"));
    let why = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
        ws.read_with(cx, |ws, _| {
            let end = ws.tmux[0].client.model().end.clone();
            end.map_or(String::new(), |e| e.text)
        })
    };
    // Another name is the same session.
    *host.session.lock().unwrap() = (3, "web");
    host.say("%session-renamed $3 web\n%session-changed $3 web\n");
    until(&ws, cx, "the name", |ws, cx| {
        let title = ws.title_as(&ws.tabs[1], Default::default(), cx);
        title.contains("web:0")
    });
    // tmux moves this client when its session ends and others are there.
    *host.session.lock().unwrap() = (5, "private");
    host.say("%session-changed $5 private\n");
    until(&ws, cx, "all ended", has("[1!] | 2!"));
    assert!(why(&ws, cx).contains("gone over to another session"));
    assert!(!host.told().join("\n").contains("kill"));

    // One that ended before this window could look: nothing typed gets into the other, not even at once. The pane says
    // that it isn't there yet.
    ws.update_in(cx, |ws, window, cx| {
        open_with(ws, host.spec(), None, window, cx)
    });
    // The connection goes on by itself; the window looks only when its turn comes, below.
    let mut ready = 0;
    for _ in 0..500 {
        ws.update(cx, |ws, cx| {
            let v = ws.term_tab(3).expect("tab").pane().view.read(cx);
            assert_eq!(v.trust(cx), crate::strip_trust::Trust::Connecting);
            // As the program would, whatever the view thinks of it.
            v.write_for_test(b"rm\r");
            ready += usize::from(ws.tmux[1].client.model().ready);
        });
        if ready > 50 {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        ready > 50,
        "typed while tmux was there and nobody had looked"
    );
    until(&ws, cx, "that one ended", |ws, _| {
        (ws.tmux[1].client.model().end.as_ref())
            .is_some_and(|e| e.text.contains("gone over to another session"))
    });
    assert!(!host.told().join("\n").contains("send-keys"));
    act(&ws, cx, |ws, window, cx| ws.close_now(vec![3], window, cx));

    // tmux was started anew, and number 3 is somebody else's session now.
    *host.session.lock().unwrap() = (3, "private");
    *host.server.lock().unwrap() = 8;
    act(&ws, cx, |ws, _, cx| {
        let view = ws.term_tab(1).expect("tab").panes[0].view.clone();
        let id = view.read(cx).identity().clone();
        let spec = ws.tmux_reconnect(&view, &id, host.spec(), None, cx);
        let done = view.update(cx, |v, cx| v.restart(Launch::Stream(spec), id, cx));
        done.expect("restart");
    });
    until(&ws, cx, "ended again", |ws, _| {
        ws.tmux[0].client.model().end.is_some()
    });
    until(&ws, cx, "all say so", has("-! | [2!]"));
    assert!(why(&ws, cx).contains("started anew"));
}

#[test]
fn a_tab_closed_while_it_connects_leaves_nothing() {
    in_profile(&format!("{CHILD}early_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_tab_closed_while_it_connects_leaves_nothing"]
fn early_child(cx: &mut TestAppContext) {
    struct Told(Arc<AtomicU32>);
    impl StreamControl for Told {
        fn resize(&self, _: Size) {}
        fn close(&self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }
    let (ws, cx) = open(cx, 1);
    // The connection has threads of its own.
    cx.executor().allow_parking();
    let (go, wait) = channel::<()>();
    let closed = Arc::new(AtomicU32::new(0));
    let c = closed.clone();
    let spec = StreamSpec {
        connecting: None,
        connect: Box::new(move || {
            let _ = wait.recv();
            Ok(Stream {
                reader: Box::new(std::io::empty()),
                writer: Box::new(std::io::sink()),
                control: Arc::new(Told(c)),
                banner: None,
            })
        }),
    };
    ws.update_in(cx, |ws, window, cx| open_with(ws, spec, None, window, cx));
    cx.run_until_parked();
    assert_eq!(ws.read_with(cx, |ws, _| ws.tmux.len()), 1);
    act(&ws, cx, |ws, window, cx| ws.close_now(vec![1], window, cx));
    assert_eq!(ws.read_with(cx, |ws, _| ws.tmux.len()), 0, "forgotten");
    // Signed in at last: that connection is closed at once.
    go.send(()).expect("the connection waits");
    for _ in 0..500 {
        if closed.load(Ordering::Relaxed) > 0 {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("still open");
}

#[test]
fn reg_284_a_lost_connection_and_the_same_tabs_again() {
    in_profile(&format!("{CHILD}again_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by reg_284_a_lost_connection_and_the_same_tabs_again"]
fn again_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    // The connection has threads of its own.
    cx.executor().allow_parking();
    let host = Host::new(&[&[1, 2], &[3], &[4]]);
    start(&ws, &host, cx);
    until(&ws, cx, "three tabs", has("[1* 2] | 3 | 4"));
    host.cut();
    until(&ws, cx, "all ended", has("[1*! 2!] | 3! | 4!"));
    // Meanwhile a window ended and another opened there.
    host.windows.lock().unwrap().retain(|w| w.id != 40);
    host.add(5);
    let try_with = |spec, ws: &Entity<Workspace>, ti: usize, cx: &mut VisualTestContext| {
        act(ws, cx, |ws, _, cx| {
            let view = ws.term_tab(ti).expect("tab").panes[0].view.clone();
            assert!(!ws.tmux_reopen_window(&view, cx), "the connection is gone");
            let id = view.read(cx).identity().clone();
            let spec = ws.tmux_reconnect(&view, &id, spec, None, cx);
            let done = view.update(cx, |v, cx| v.restart(Launch::Stream(spec), id, cx));
            done.expect("restart");
        });
    };
    let again =
        |ws: &Entity<Workspace>, ti, cx: &mut VisualTestContext| try_with(host.spec(), ws, ti, cx);
    // The host is still away, and once it hangs up before tmux answers. No tab waits for that for ever.
    let away = || StreamSpec {
        connecting: None,
        connect: Box::new(|| Err(std::io::Error::other("no route to host"))),
    };
    let mute = || StreamSpec {
        connecting: None,
        connect: Box::new(|| {
            Ok(Stream {
                reader: Box::new(std::io::empty()),
                writer: Box::new(std::io::sink()),
                control: Arc::new(NoControl),
                banner: None,
            })
        }),
    };
    for spec in [away(), mute()] {
        try_with(spec, &ws, 2, cx);
        until(&ws, cx, "that failed", |ws, cx| {
            drawn(ws, cx) == "[1*! 2!] | -! | 4!" && ws.tmux[0].client.model().end.is_some()
        });
    }
    // From the tab in the middle: every tab goes on, that one with its own window.
    again(&ws, 2, cx);
    until(&ws, cx, "all again", has("[1* 2] | 3 | 5"));
    until(&ws, cx, "the picture", |ws, cx| {
        let t = ws.term_tab(1).expect("tab");
        let text = t.panes[1].view.read(cx).text_for_test();
        text.contains("this is pane 2, talk 2")
    });
    assert_eq!(ws.read_with(cx, |ws, _| ws.tmux.len()), 1);

    // Another tmux server: its numbers mean other windows.
    host.cut();
    until(&ws, cx, "all ended", has("[1*! 2!] | 3! | 5!"));
    *host.server.lock().unwrap() = 8;
    *host.windows.lock().unwrap() = Host::new(&[&[1], &[2]])
        .windows
        .lock()
        .unwrap()
        .drain(..)
        .collect();
    again(&ws, 1, cx);
    until(&ws, cx, "the new ones", |ws, cx| {
        let s = drawn(ws, cx);
        s == "[1] | 2"
    });
}

/// The whole of it against a real tmux, drawn into pictures; nothing is compared but what the panes say.
///
/// `MXT_SSH`: a program that runs its last argument on the host (`ssh` with a key); `MXT_IN`: what to put before every
/// command there, `MXT_TTY`: the same with a terminal. A session `mxapp` is made there and removed.
///
/// `MXT_SSH=… MYXTERM_PICTURES=… cargo test -p myxterm-desktop --features agents live_tmux -- --ignored`; `MXT_PROD=1`: as a PROD host.
#[cfg(target_os = "macos")]
mod live {
    /// Printed, and added to the file `MXT_LOG`: what a child prints is seen only when it fails.
    macro_rules! note {
        ($($t:tt)*) => {{
            let line = format!($($t)*);
            println!("{line}");
            if let Ok(f) = std::env::var("MXT_LOG") {
                let f = std::fs::OpenOptions::new().append(true).create(true).open(f);
                let _ = writeln!(f.expect("MXT_LOG"), "{line}");
            }
        }};
    }

    use super::super::super::hosts_ui_tests::{in_profile_with, profile};
    use super::super::super::picture_tests::{open_headless, shoot};
    use super::*;
    use gpui::HeadlessAppContext;
    use std::process::{Child, Command, Stdio};

    fn var(name: &str) -> String {
        std::env::var(name).unwrap_or_default()
    }

    struct Killer(Mutex<Child>);

    impl StreamControl for Killer {
        fn resize(&self, _: Size) {}
        fn close(&self) {
            let _ = self.0.lock().unwrap().kill();
        }
    }

    /// The running connections, to cut them.
    type Pids = Arc<Mutex<Vec<u32>>>;

    fn live_target() -> SshTarget {
        target_of(&myxterm_tmux::Target::Name("mxapp".into()))
    }

    fn spec(pids: &Pids) -> StreamSpec {
        spec_of(pids, myxterm_tmux::Target::Name("mxapp".into()))
    }

    fn spec_of(pids: &Pids, target: myxterm_tmux::Target) -> StreamSpec {
        let mut cmd = myxterm_tmux::control(&target).unwrap();
        if !var("MXT_TTY").is_empty() {
            cmd = format!("{} {}", var("MXT_TTY"), cmd.trim_start_matches("exec "));
        }
        let pids = pids.clone();
        StreamSpec {
            connecting: None,
            connect: Box::new(move || {
                let mut c = Command::new(var("MXT_SSH"))
                    .args(["-tt", &cmd])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()?;
                pids.lock().unwrap().push(c.id());
                Ok(Stream {
                    reader: Box::new(c.stdout.take().unwrap()),
                    writer: Box::new(c.stdin.take().unwrap()),
                    control: Arc::new(Killer(Mutex::new(c))),
                    banner: None,
                })
            }),
        }
    }

    fn there(cmd: &str) -> String {
        let out = Command::new(var("MXT_SSH"))
            .arg(format!("{} {cmd}", var("MXT_IN")))
            .stdin(Stdio::null())
            .output()
            .expect("MXT_SSH");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    struct Stage {
        cx: HeadlessAppContext,
        window: gpui::WindowHandle<Workspace>,
    }

    impl Stage {
        fn ws<R>(
            &mut self,
            f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
        ) -> R {
            let r = self.window.update(&mut self.cx, f).expect("window");
            self.cx.run_until_parked();
            r
        }

        fn frame(&mut self) {
            let w = self.window.into();
            let drawn = self.cx.update_window(w, |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            drawn.expect("draw");
            self.cx.run_until_parked();
        }

        /// Drawing as it goes: the sizes come from there.
        fn until(&mut self, what: &str, f: impl Fn(&Workspace, &App) -> bool) {
            for _ in 0..400 {
                self.frame();
                self.cx.advance_clock(Duration::from_millis(50));
                if self.ws(|ws, _, cx| f(ws, cx)) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            let now = self.ws(|ws, _, cx| {
                let text = ws.term_tab(ws.active_of(MAIN_STRIP));
                let text = text.map(|t| t.pane().view.read(cx).text_for_test());
                (drawn(ws, cx), text)
            });
            panic!("never: {what}; {now:?}");
        }

        fn shoot(&mut self, name: &str) {
            for _ in 0..8 {
                self.frame();
                self.cx.advance_clock(Duration::from_millis(100));
                std::thread::sleep(Duration::from_millis(100));
            }
            shoot(&mut self.cx, self.window, name);
        }
    }

    fn says(tab: usize, pane: usize, want: &'static str) -> impl Fn(&Workspace, &App) -> bool {
        move |ws, cx| {
            let v = ws.term_tab(tab).and_then(|t| t.panes.get(pane));
            v.is_some_and(|p| p.view.read(cx).text_for_test().contains(want))
        }
    }

    fn shape(want: &'static [usize]) -> impl Fn(&Workspace, &App) -> bool {
        move |ws, cx| {
            let got: Vec<_> = (ws.tabs.iter())
                .filter_map(|t| match t {
                    Tab::Terminal(t) => Some(t),
                    _ => None,
                })
                .filter(|t| t.panes.iter().all(|p| !p.view.read(cx).exited()))
                .map(|t| t.panes.len())
                .collect();
            got == want
        }
    }

    #[test]
    #[ignore = "needs a host with tmux: see above"]
    fn live_tmux() {
        in_profile_with(
            "workspace::tmux_tabs::tests::live::live_child",
            &[("MYXTERM_DEMO", "1")],
        );
    }

    #[test]
    #[ignore = "started by live_tmux"]
    fn live_child() {
        profile(12);
        there("tmux kill-session -t mxapp 2>/dev/null");
        there("tmux new-session -d -x 120 -y 35 -s mxapp -n logs");
        there("tmux split-window -h -t mxapp:0");
        there("tmux split-window -v -t mxapp:0.1");
        there("tmux new-window -d -t mxapp -n editor");
        there(
            "tmux send-keys -t mxapp:0.0 'for i in $(seq 60); do echo line $i; done; uname -s' Enter",
        );
        there("tmux send-keys -t mxapp:0.1 'top || htop' Enter");
        there(
            "tmux send-keys -t mxapp:0.2 'printf \"\\346\\274\\242\\345\\255\\227 \\320\\266\\n\"' Enter",
        );
        // As somebody left it who scrolled back there: typing must leave that first.
        std::thread::sleep(Duration::from_millis(500));
        there("tmux copy-mode -t mxapp:0.0");
        let (cx, window) = open_headless();
        let mut s = Stage { cx, window };
        s.cx.allow_parking();
        let pids = Pids::default();
        let first = spec(&pids);
        s.ws(|ws, window, cx| {
            let prod = var("MXT_PROD") == "1";
            let session = (ws.store.as_ref()).and_then(|s| {
                let wanted = |e: &&Entry| {
                    e.kind == Kind::Ssh && (e.environment.as_deref() == Some("prod")) == prod
                };
                Some(s.entries().iter().find(wanted)?.id.clone())
            });
            open_to(ws, live_target(), first, session, window, cx);
        });
        s.until("two windows", shape(&[3, 1]));
        s.until("the scrollback", says(1, 0, "line 3\n"));
        s.until("top", says(1, 1, "PID"));
        s.until("wide characters", says(1, 2, "\u{6f22}\u{5b57} \u{436}"));
        s.shoot("tmux-tabs");

        // Typing, as it comes from the keyboard.
        let typed = |s: &mut Stage, tab: usize, pane: usize, text: &'static str| {
            s.ws(|ws, _, cx| {
                let v = ws.term_tab(tab).expect("tab").panes[pane].view.clone();
                v.update(cx, |v, cx| v.type_for_test(text.as_bytes(), cx));
            })
        };
        typed(&mut s, 1, 0, "echo typed-$((40+2))\r");
        s.until("typing", says(1, 0, "typed-42"));
        s.ws(|ws, window, cx| ws.split(Layout::Rows, window, cx));
        s.until("a pane more", shape(&[4, 1]));
        assert_eq!(there("tmux list-panes -t mxapp:0 -F x").lines().count(), 4);
        s.ws(|ws, window, cx| ws.duplicate_tab(1, window, cx));
        s.until("a window more", shape(&[4, 1, 1]));
        s.ws(|ws, _, cx| assert!(ws.tmux_rename(2, Some("build #1"), cx)));
        s.until("its name", |ws, cx| {
            ws.title_as(&ws.tabs[2], Default::default(), cx)
                .ends_with("build #1")
        });
        assert!(there("tmux list-windows -t mxapp -F '#W'").contains("build #1"));

        // The connection is cut; everything there goes on.
        let pid = pids.lock().unwrap().pop().expect("a connection");
        let _ = Command::new("kill").arg(pid.to_string()).status();
        s.until("the end", |ws, cx| drawn(ws, cx).matches('!').count() == 6);
        s.shoot("tmux-tabs-lost");
        there("tmux send-keys -t mxapp:0.0 'echo meanwhile-$((1+1))' Enter");
        let again = spec(&pids);
        s.ws(|ws, _, cx| {
            let view = ws.term_tab(1).expect("tab").panes[1].view.clone();
            let id = view.read(cx).identity().clone();
            let spec = ws.tmux_reconnect(&view, &id, again, None, cx);
            let done = view.update(cx, |v, cx| v.restart(Launch::Stream(spec), id, cx));
            done.expect("restart");
        });
        s.until("all of it again", shape(&[4, 1, 1]));
        s.until("what came meanwhile", says(1, 0, "meanwhile-2"));

        // Closing all tabs leaves the session running.
        s.ws(|ws, window, cx| ws.request_close(vec![1, 2, 3], window, cx));
        assert_eq!(s.ws(|ws, _, _| ws.tmux.len()), 0);
        for _ in 0..50 {
            if there("tmux list-clients -t mxapp").trim().is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(there("tmux list-clients -t mxapp").trim(), "");
        assert_eq!(there("tmux list-windows -t mxapp -F x").lines().count(), 3);
        there("tmux kill-session -t mxapp");
    }

    /// Real time, and the window's clock with it.
    fn pass(cx: &mut VisualTestContext, ms: u64) {
        for _ in 0..ms / 50 {
            cx.executor().advance_clock(Duration::from_millis(50));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn wait(
        ws: &Entity<Workspace>,
        cx: &mut VisualTestContext,
        what: &str,
        f: impl Fn(&Workspace, &App) -> bool,
    ) {
        for _ in 0..400 {
            pass(cx, 50);
            if ws.read_with(cx, |ws, cx| f(ws, cx)) {
                return;
            }
        }
        panic!("never: {what}; {:?}", tabs(ws, cx));
    }

    /// The sizes tmux gives its windows, looked at ten times a second for `secs`; what differs from the look before.
    fn sizes(secs: usize) -> std::thread::JoinHandle<Vec<String>> {
        std::thread::spawn(move || {
            let look =
                "tmux list-windows -t mxapp -F \"#{window_id}:#{window_width}x#{window_height}\"";
            let n = secs * 10;
            there(&format!(
                "sh -c 'for i in $(seq {n}); do {look} | tr \"\\n\" \" \"; echo; sleep 0.1; done | uniq'"
            ))
            .lines()
            .map(str::to_owned)
            .collect()
        })
    }

    fn all_text(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
        ws.read_with(cx, |ws, cx| {
            let all = (1..ws.tabs.len()).filter_map(|i| ws.term_tab(i));
            let all = all.flat_map(|t| t.panes.iter());
            all.map(|p| p.view.read(cx).text_for_test()).collect()
        })
    }

    fn why(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
        ws.read_with(cx, |ws, _| {
            let end = ws.tmux.first().and_then(|g| g.client.model().end.clone());
            end.map_or(String::new(), |e| e.text)
        })
    }

    fn groups(ws: &Entity<Workspace>, cx: &mut VisualTestContext, at: &str) {
        ws.read_with(cx, |ws, _| {
            for g in &ws.tmux {
                let m = g.client.model();
                note!(
                    "  {at}: known {:?} {:?}; now {} {:?} {:?}, {} windows, ready {}, end {:?}",
                    g.known,
                    g.server,
                    m.session,
                    m.name,
                    m.server,
                    m.windows.len(),
                    m.ready,
                    m.end.as_ref().map(|e| &e.text)
                );
            }
        });
    }

    fn reconnect(ws: &Entity<Workspace>, cx: &mut VisualTestContext, spec: StreamSpec) {
        act(ws, cx, |ws, _, cx| {
            let view = ws.term_tab(1).expect("tab").panes[0].view.clone();
            let id = view.read(cx).identity().clone();
            let spec = ws.tmux_reconnect(&view, &id, spec, None, cx);
            let done = view.update(cx, |v, cx| v.restart(Launch::Stream(spec), id, cx));
            done.expect("restart");
        });
    }

    fn all_over(ws: &Workspace, cx: &App) -> bool {
        let all = (1..ws.tabs.len()).filter_map(|i| ws.term_tab(i));
        all.flat_map(|t| t.panes.iter())
            .all(|p| p.view.read(cx).exited())
    }

    /// Its own tmux server: `MXT_IN` and `MXT_TTY` must set `TMUX_TMPDIR` to a folder nobody else uses, for this
    /// ends the server there.
    fn own_server() {
        assert!(var("MXT_IN").contains("TMUX_TMPDIR=") && var("MXT_TTY").contains("TMUX_TMPDIR="));
    }

    #[test]
    #[ignore = "needs a host with tmux of its own: see `own_server`"]
    fn live_two_sizes() {
        in_profile("workspace::tmux_tabs::tests::live::two_sizes_child");
    }

    /// Two windows of MyXterm and somebody's terminal at one session, all of other sizes: it comes to rest.
    #[gpui::test]
    #[ignore = "started by live_two_sizes"]
    fn two_sizes_child(cx: &mut TestAppContext) {
        own_server();
        there("tmux kill-server 2>/dev/null");
        there("tmux new-session -d -x 120 -y 35 -s mxapp -n one");
        there("tmux split-window -h -t mxapp:0");
        there("tmux new-window -d -t mxapp -n two");
        there("tmux send-keys -t mxapp:0.0 'while sleep 1; do date; done' Enter");
        let (ws, cx) = open(cx, 1);
        cx.executor().allow_parking();
        let pids = Pids::default();
        let first = spec(&pids);
        act(&ws, cx, |ws, window, cx| {
            open_to(ws, live_target(), first, None, window, cx)
        });
        wait(&ws, cx, "two tabs", |ws, _| ws.tabs.len() == 3);
        act(&ws, cx, |ws, window, cx| {
            ws.move_tab_to_new_window(2, window, cx)
        });
        let other = ws.read_with(cx, |ws, _| ws.strips[1].handle.expect("window"));
        cx.simulate_resize(gpui::size(px(1300.0), px(800.0)));
        let small = |cx: &mut VisualTestContext, w: f32| {
            let v = VisualTestContext::from_window(other, cx);
            v.simulate_resize(gpui::size(px(w), px(420.0)));
        };
        small(cx, 700.0);
        let mut theirs = Command::new(var("MXT_SSH"))
            .args([
                "-tt",
                &format!(
                    "{} sh -c 'stty cols 80 rows 24; TERM=xterm-256color exec tmux attach -t mxapp'",
                    var("MXT_TTY")
                ),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("MXT_SSH");
        pass(cx, 5000);
        note!(
            "clients:\n{}",
            there(
                "tmux list-clients -t mxapp -F '#{client_width}x#{client_height} #{client_control_mode}'"
            )
        );
        assert_eq!(there("tmux list-clients -t mxapp -F x").lines().count(), 2);
        let now = || (RENDERED.get(), DRAWN.get());
        let since = |b: (usize, usize)| (RENDERED.get() - b.0, DRAWN.get() - b.1);

        let (before, seen) = (now(), sizes(55));
        pass(cx, 60_000);
        let (n, seen) = (since(before), seen.join().expect("sizes"));
        note!("a minute at rest: {n:?} laid out, sizes sent; tmux had {seen:?}");
        assert_eq!((n.1, seen.len()), (0, 1), "nobody did anything");

        // Each types in turn: tmux gives the window the size of who typed last.
        let (before, seen) = (now(), sizes(28));
        for _ in 0..10 {
            theirs
                .stdin
                .as_mut()
                .expect("in")
                .write_all(b" ")
                .expect("typed");
            pass(cx, 1000);
            act(&ws, cx, |ws, _, cx| {
                let v = ws.term_tab(1).expect("tab").panes[1].view.clone();
                v.update(cx, |v, cx| v.type_for_test(b" ", cx));
            });
            pass(cx, 1000);
        }
        let turns = since(before);
        pass(cx, 3000);
        let rest = now();
        pass(cx, 8000);
        let rest = since(rest);
        let seen = seen.join().expect("sizes");
        note!(
            "ten turns each: {turns:?}, then in 8 s {rest:?}; tmux had {} sizes: {seen:?}",
            seen.len()
        );
        assert_eq!(rest.1, 0);
        assert!(seen.len() <= 21, "at most one for each turn");

        // The edge of the smaller window is dragged for three seconds.
        let (before, seen) = (now(), sizes(12));
        for i in 0..60 {
            small(cx, 700.0 + 5.0 * i as f32);
            pass(cx, 50);
        }
        let dragged = since(before);
        pass(cx, 3000);
        let rest = now();
        pass(cx, 7000);
        note!(
            "dragged: {dragged:?}, then in 7 s {:?}; tmux had {:?}",
            since(rest),
            seen.join()
        );
        assert_eq!(since(rest).1, 0);

        let _ = theirs.kill();
        let _ = theirs.wait();
        there("tmux kill-server");
    }

    #[test]
    #[ignore = "needs a host with tmux of its own: see `own_server`"]
    fn live_new_server() {
        in_profile("workspace::tmux_tabs::tests::live::new_server_child");
    }

    /// Reconnect after tmux was started anew: the session with that name, or none, never somebody else's.
    #[gpui::test]
    #[ignore = "started by live_new_server"]
    fn new_server_child(cx: &mut TestAppContext) {
        own_server();
        let session = |name: &str, says: &str| {
            there(&format!(
                "tmux new-session -d -x 100 -y 30 -s '{name}' -n {says}"
            ));
            there(&format!(
                "tmux send-keys -t '={name}:' 'echo it-is-$((40+2))-{says}' Enter"
            ));
        };
        there("tmux kill-server 2>/dev/null");
        session("mxapp", "old");
        there("tmux new-window -d -t mxapp -n second");
        let (ws, cx) = open(cx, 1);
        cx.executor().allow_parking();
        let pids = Pids::default();
        let first = spec(&pids);
        act(&ws, cx, |ws, window, cx| {
            open_to(ws, live_target(), first, None, window, cx)
        });
        wait(&ws, cx, "two tabs", |ws, _| ws.tabs.len() == 3);

        // Its numbers are another session's now.
        there("tmux kill-server");
        wait(&ws, cx, "the end", all_over);
        note!("killed: {:?}; {}", why(&ws, cx), tabs(&ws, cx));
        session("other", "theirs");
        session("mxapp", "mine");
        let again = spec(&pids);
        reconnect(&ws, cx, again);
        wait(&ws, cx, "the new session", says(1, 0, "it-is-42-mine"));
        pass(cx, 2000);
        note!("same name: {}", tabs(&ws, cx));
        assert!(!all_text(&ws, cx).contains("42-theirs"));

        // Only somebody else's is left.
        there("tmux kill-server");
        wait(&ws, cx, "the end", all_over);
        session("other", "theirs");
        let again = spec(&pids);
        reconnect(&ws, cx, again);
        pass(cx, 4000);
        note!("not there: {:?}; {}", why(&ws, cx), tabs(&ws, cx));
        assert!(ws.read_with(cx, all_over));
        assert!(!all_text(&ws, cx).contains("42-theirs"));

        // A session known by its number only, and that number is another's.
        there("tmux kill-server");
        session("mx app", "mine");
        act(&ws, cx, |ws, window, cx| {
            let all = (1..ws.tabs.len()).collect();
            ws.request_close(all, window, cx)
        });
        let by_number = || spec_of(&pids, myxterm_tmux::Target::Id(0));
        let first = by_number();
        act(&ws, cx, |ws, window, cx| {
            open_to(
                ws,
                target_of(&myxterm_tmux::Target::Id(0)),
                first,
                None,
                window,
                cx,
            )
        });
        wait(&ws, cx, "by its number", says(1, 0, "it-is-42-mine"));
        groups(&ws, cx, "there");
        there("tmux kill-server");
        wait(&ws, cx, "the end", all_over);
        groups(&ws, cx, "killed");
        session("other", "theirs");
        reconnect(&ws, cx, by_number());
        pass(cx, 4000);
        note!("by number: {:?}; {}", why(&ws, cx), tabs(&ws, cx));
        note!("{}", all_text(&ws, cx));
        groups(&ws, cx, "by number");
        assert!(why(&ws, cx).contains("started anew"));
        assert!(ws.read_with(cx, all_over));
        assert!(there("tmux list-clients -F x").trim().is_empty());

        // The session ends, and tmux would show the other one.
        session("mxapp", "mine");
        there("tmux set-option -g detach-on-destroy off");
        act(&ws, cx, |ws, window, cx| {
            let all = (1..ws.tabs.len()).collect();
            ws.request_close(all, window, cx)
        });
        let first = spec(&pids);
        act(&ws, cx, |ws, window, cx| {
            open_to(ws, live_target(), first, None, window, cx)
        });
        wait(&ws, cx, "it", says(1, 0, "it-is-42-mine"));
        pass(cx, 200);
        there("tmux kill-session -t mxapp");
        pass(cx, 4000);
        note!("gone over: {:?}; {}", why(&ws, cx), tabs(&ws, cx));
        assert!(why(&ws, cx).contains("gone over to another session"));
        assert!(!all_text(&ws, cx).contains("42-theirs"));
        there("tmux kill-server");
    }

    #[test]
    #[ignore = "needs a host with tmux of its own: see `own_server`"]
    fn live_same_numbers() {
        in_profile("workspace::tmux_tabs::tests::live::same_numbers_child");
    }

    /// The same session with a split window in a tmux started anew, which gives out the same numbers.
    #[gpui::test]
    #[ignore = "started by live_same_numbers"]
    fn same_numbers_child(cx: &mut TestAppContext) {
        own_server();
        let make = || {
            there("tmux new-session -d -x 100 -y 30 -s mxapp -n one");
            there("tmux split-window -h -t mxapp:one");
            there("tmux new-window -d -t mxapp -n two");
        };
        there("tmux kill-server 2>/dev/null");
        make();
        let (ws, cx) = open(cx, 1);
        cx.executor().allow_parking();
        let pids = Pids::default();
        let first = spec(&pids);
        act(&ws, cx, |ws, window, cx| {
            open_to(ws, live_target(), first, None, window, cx)
        });
        wait(&ws, cx, "two tabs", |ws, cx| {
            drawn(ws, cx).replace('*', "") == "[0 1] | 2"
        });
        for (i, pane) in [0, 0, 1, 0].into_iter().enumerate() {
            act(&ws, cx, |ws, window, cx| front_pane(ws, pane, window, cx));
            there("tmux kill-server");
            wait(&ws, cx, "the end", all_over);
            make();
            let view = ws.read_with(cx, |ws, _| {
                ws.term_tab(1).expect("tab").panes[pane].view.clone()
            });
            let again = spec(&pids);
            act(&ws, cx, |ws, _, cx| {
                let id = view.read(cx).identity().clone();
                let spec = ws.tmux_reconnect(&view, &id, again, None, cx);
                let done = view.update(cx, |v, cx| v.restart(Launch::Stream(spec), id, cx));
                done.expect("restart");
            });
            pass(cx, 4000);
            let (now, kept) = (tabs(&ws, cx), keyboard(&ws, cx));
            note!("round {i}, pane {pane}: {now}, keyboard {kept}");
            let want = ["[0* 1] | 2", "[0 1*] | 2"][pane];
            assert_eq!((now.as_str(), kept), (want, true));
            let there = ws.read_with(cx, |ws, _| ws.term_tab(1).expect("tab").pane().view.clone());
            assert!(there == view, "where Reconnect was pressed");
        }
        there("tmux kill-server");
    }

    #[test]
    #[ignore = "needs a host with tmux of its own: see `own_server`"]
    fn live_openings() {
        in_profile("workspace::tmux_tabs::tests::live::openings_child");
    }

    /// Twenty times opened and closed: every pane is alive, though the window looks at every moment.
    #[gpui::test]
    #[ignore = "started by live_openings"]
    fn openings_child(cx: &mut TestAppContext) {
        own_server();
        there("tmux kill-server 2>/dev/null");
        there("tmux new-session -d -x 120 -y 35 -s mxapp -n one");
        there("tmux split-window -h -t mxapp:0");
        there("tmux new-window -d -t mxapp -n two");
        let (ws, cx) = open(cx, 1);
        cx.executor().allow_parking();
        let pids = Pids::default();
        let mut bad = 0;
        for n in 0..20 {
            let spec = spec(&pids);
            let whole = |ws: &Workspace, cx: &App| {
                let panes = |i| ws.term_tab(i).map_or(0, |t| t.panes.len());
                let live = |i: usize| {
                    ws.term_tab(i).is_some_and(|t| {
                        (t.panes.iter()).all(|p| {
                            p.view.read(cx).text_for_test().contains('$')
                                || p.view.read(cx).text_for_test().contains('#')
                        })
                    })
                };
                ws.tabs.len() == 3 && panes(1) == 2 && panes(2) == 1 && live(1) && live(2)
            };
            let one = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                opened_and_closed(&ws, live_target(), spec, n % 2 == 0, whole, cx);
            }));
            if let Err(e) = one {
                bad += 1;
                let e = e.downcast_ref::<String>().cloned().unwrap_or_default();
                note!("opening {n}: {e}");
                act(&ws, cx, |ws, window, cx| {
                    let all = (1..ws.tabs.len()).collect();
                    ws.close_now(all, window, cx)
                });
            }
        }
        note!(
            "{bad} of 20 openings bad; {}",
            there("tmux list-panes -s -t mxapp -F '#{pane_id} dead=#{pane_dead}'")
        );
        there("tmux kill-server");
        assert_eq!(bad, 0);
    }
}

/// A list is open over a split tmux tab, and the pane that had the keyboard ends on the host. After Esc its neighbour has
/// the keyboard, as it does without the list.
#[test]
fn a_list_that_closes_after_its_pane_ended_gives_the_keyboard_on() {
    in_profile(&format!("{CHILD}list_over_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_list_that_closes_after_its_pane_ended_gives_the_keyboard_on"]
fn list_over_child(cx: &mut TestAppContext) {
    cx.update(crate::bindings);
    cx.update(crate::text_input::bind_keys);
    for list in [false, true] {
        let (ws, cx) = open(cx, 1);
        // The connection has threads of its own.
        cx.executor().allow_parking();
        let host = Host::new(&[&[1, 2]]);
        start(&ws, &host, cx);
        until(&ws, cx, "a tab", has("[1* 2]"));
        assert!(keyboard(&ws, cx));
        if list {
            act(&ws, cx, |ws, window, cx| ws.open_notices(window, cx));
        }
        host.change(1, |p| *p = vec![2]);
        until(&ws, cx, "a pane less", has("[2]"));
        if list {
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
            assert!(ws.read_with(cx, |ws, _| ws.sheet.is_none()), "closed");
        }
        assert!(keyboard(&ws, cx), "a list was open: {list}");
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }
}
