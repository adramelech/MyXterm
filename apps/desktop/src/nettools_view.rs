//! Network tools tab (TOOL-001): ping, TCP port check, DNS lookup, traceroute and Wake-on-LAN, run from this
//! computer through `myxterm-nettools`; and which program holds which of its ports (TOOL-103).
//!
//! Nothing runs until the user presses Run (or ↩). Each run lives on its own worker thread; this view only receives
//! its events, so the UI never waits on the network. Every tool keeps its own last result, and switching tools never
//! stops a run. Results are bounded by the engine (≤ 100 echoes, ≤ 64 ports, 30 hops) and again here (`MAX_ROWS`).
//! Idle cost is zero: no timers, no animation; the RTT bars and the sparkline are static shapes.

use crate::assets::icon;
use crate::keys_view::TargetSource;
use crate::nettools_capture::CaptureView;
use crate::nettools_scan::{ScanOpen, ScanView};
use crate::nettools_speed::SpeedView;
use crate::select_text::{SelectText, list_text, page_text};
use crate::servers_page::{ServersView, Serving};
use crate::servers_stand::ServeChanged;
use crate::text_input::TextInput;
use crate::theme::{self, c, color, size};
use crate::workspace::{Workspace, keycap};
use futures::StreamExt;
use gpui::{
    App, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    KeyDownEvent, Task, Window, div, prelude::*, px,
};
use myxterm_l10n::{tr, trn};
use myxterm_nettools::{
    self as nt, Event, Hop, Outcome, PingEvent, PingOptions, PingSummary, PortState, Run, Socket,
};

/// The page's texts that can be selected: its head, the form and the results, each for itself.
const PAGE: &str = "nettools";
const FORM: &str = "nettools-form";
const RESULTS: &str = "nettools-results";

/// Most result rows kept per tool (the engine already bounds every tool below this).
const MAX_ROWS: usize = 400;
/// Width of the RTT bar track, in logical pixels.
const BAR_W: f32 = 140.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Ping,
    Ports,
    Dns,
    Trace,
    Wol,
    Sockets,
    Scan,
    Capture,
    Speed,
    Serve,
}

/// Each tool: its name (a function, so it is looked up in the language shown when it is drawn) and its icon.
type ToolName = fn() -> &'static str;
const TOOLS: [(Tool, ToolName, &str); 10] = [
    (Tool::Ping, || tr!(ctx = "network tool", "Ping"), "clock"),
    (
        Tool::Ports,
        || tr!(ctx = "network tool", "Port check"),
        "plug",
    ),
    (Tool::Dns, || tr!(ctx = "network tool", "DNS"), "globe"),
    (
        Tool::Trace,
        || tr!(ctx = "network tool", "Traceroute"),
        "link",
    ),
    (
        Tool::Wol,
        || tr!(ctx = "network tool", "Wake-on-LAN"),
        "bolt",
    ),
    (
        Tool::Sockets,
        || tr!(ctx = "network tool", "Local ports"),
        "list",
    ),
    (
        Tool::Scan,
        || tr!(ctx = "network tool", "Network scan"),
        "search",
    ),
    (
        Tool::Capture,
        || tr!(ctx = "network tool", "Packet capture"),
        "pulse",
    ),
    (
        Tool::Speed,
        || tr!(ctx = "network tool", "Speed test"),
        "bolt",
    ),
    (
        Tool::Serve,
        || tr!(ctx = "network tool", "Servers"),
        "server",
    ),
];

impl Tool {
    /// The App Store edition has no traceroute (a program the sandbox refuses) and doesn't list other programs' ports.
    fn here(self) -> bool {
        self.is_in(crate::edition::STORE)
    }

    fn is_in(self, store: bool) -> bool {
        !(store && matches!(self, Tool::Trace | Tool::Sockets))
    }

    fn index(self) -> usize {
        self as usize
    }

    fn name(self) -> &'static str {
        (TOOLS[self.index()].1)()
    }

    /// The tool has a view of its own.
    fn own_page(self) -> bool {
        matches!(self, Tool::Scan | Tool::Capture | Tool::Speed | Tool::Serve)
    }
}

#[derive(Clone, PartialEq)]
enum Status {
    Idle,
    Running,
    Done,
    Stopped,
    TimedOut,
    Failed(String),
}

enum Row {
    Command(String),
    Note(String),
    Reply(nt::Reply),
    Lost { seq: u32, reason: Option<String> },
    Summary(PingSummary),
    Port { port: u16, state: Option<PortState> },
    Addr { kind: &'static str, ip: String },
    Timing(f64),
    Hop(Hop),
    Wol(String),
    Socket(Socket),
}

#[derive(Default)]
struct ToolState {
    rows: Vec<Row>,
    status: Option<Status>,
    run: Option<Run>,
    /// Largest RTT so far (scales the ping bars; only grows during a run).
    max_rtt: f64,
    /// Per-echo RTTs for the sparkline (`None` = lost), in sequence order.
    spark: Vec<Option<f64>>,
    truncated: bool,
    _task: Option<Task<()>>,
}

impl ToolState {
    fn status(&self) -> Status {
        self.status.clone().unwrap_or(Status::Idle)
    }

    fn push(&mut self, row: Row) {
        if self.rows.len() < MAX_ROWS {
            self.rows.push(row);
        } else {
            self.truncated = true;
        }
    }
}

pub struct NettoolsView {
    /// The page's scroll position and scrollbar (BUG-110).
    pub(crate) scroll: crate::page_scroll::PageScroll,
    tool: Tool,
    states: [ToolState; 9],
    scan: Entity<ScanView>,
    capture: Entity<CaptureView>,
    speed: Entity<SpeedView>,
    serve: Entity<ServersView>,
    target: Entity<TextInput>,
    count: Entity<TextInput>,
    ports: Entity<TextInput>,
    mac: Entity<TextInput>,
    broadcast: Entity<TextInput>,
    /// Which of this computer's ports to list: a port, a program or nothing.
    holder: Entity<TextInput>,
    connections: bool,
    resolve_names: bool,
    /// The selected session's host, offered as a one-click target when it isn't the current one.
    suggestion: Option<String>,
    error: Option<String>,
    copied: bool,
    focus: FocusHandle,
}

/// What the window has to know.
pub enum NettoolsEvent {
    /// A server started or stopped.
    Serving,
    /// A found port is to be opened as a session.
    Open(ScanOpen),
}

impl EventEmitter<NettoolsEvent> for NettoolsView {}

impl Focusable for NettoolsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn fmt_ms(v: f64) -> String {
    if v < 10.0 {
        format!("{v:.2} ms")
    } else if v < 100.0 {
        format!("{v:.1} ms")
    } else {
        format!("{v:.0} ms")
    }
}

impl NettoolsView {
    /// `prefill`: a host to put in the target field (the selected session's host). `hosts`: those with an SSH tab, where
    /// packets can be captured too. Nothing runs.
    pub fn new(
        prefill: Option<String>,
        hosts: TargetSource,
        cx: &mut Context<Self>,
    ) -> NettoolsView {
        let field = |placeholder: &str, value: &str, max: usize, cx: &mut Context<Self>| {
            let (p, v) = (placeholder.to_string(), value.to_string());
            cx.new(move |cx| {
                TextInput::new(&p, &v, cx)
                    .mono()
                    .first_line_paste()
                    .max_len(max)
            })
        };
        let serve = cx.new(ServersView::new);
        // The mark of a running server is drawn by the window, not by this page.
        cx.subscribe(&serve, |_, _, _: &ServeChanged, cx| {
            cx.emit(NettoolsEvent::Serving);
            cx.notify();
        })
        .detach();
        let scan = cx.new(ScanView::new);
        cx.subscribe(&scan, |_, _, e: &ScanOpen, cx| {
            cx.emit(NettoolsEvent::Open(*e));
        })
        .detach();
        // The dot of a running scan is on this page.
        cx.observe(&scan, |_, _, cx| cx.notify()).detach();
        let capture = cx.new(|cx| CaptureView::new(hosts, cx));
        cx.observe(&capture, |_, _, cx| cx.notify()).detach();
        let speed = cx.new(SpeedView::new);
        cx.observe(&speed, |_, _, cx| cx.notify()).detach();
        NettoolsView {
            scroll: crate::page_scroll::PageScroll::new(),
            tool: Tool::Ping,
            states: Default::default(),
            scan,
            capture,
            speed,
            serve,
            target: field(
                tr!("host name or IP, e.g. 192.0.2.10 or switch01.lab.example"),
                prefill.as_deref().unwrap_or(""),
                253,
                cx,
            ),
            count: field("4", "4", 3, cx),
            ports: field(tr!("e.g. 22,80,443,3389,8000-8010"), "22,80,443", 200, cx),
            mac: field(tr!("e.g. 00:11:22:33:44:55 or 0011.2233.4455"), "", 32, cx),
            broadcast: field("255.255.255.255", "", 15, cx),
            holder: field(tr!("a port or a program, or empty for all"), "", 64, cx),
            connections: false,
            resolve_names: false,
            suggestion: None,
            error: None,
            copied: false,
            focus: cx.focus_handle(),
        }
    }

    /// Whether a built-in server listens, and where.
    pub fn serving(&self, cx: &App) -> Option<Serving> {
        self.serve.read(cx).serving(cx)
    }

    /// Transfers with devices going on: closing the tab would break them off.
    pub fn handing_out(&self, cx: &App) -> usize {
        self.serve.read(cx).busy(cx)
    }

    /// The kinds of the open servers, each once per page.
    pub fn serving_kinds(&self, cx: &App) -> Vec<&'static str> {
        self.serve.read(cx).kinds(cx)
    }

    /// Received messages that closing the tab would lose.
    pub fn unsaved(&self, cx: &App) -> usize {
        self.serve.read(cx).unsaved(cx)
    }

    /// Shows the page of the servers.
    pub fn show_servers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.select(Tool::Serve, window, cx);
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn scan_for_test(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ScanView> {
        self.select(Tool::Scan, window, cx);
        self.scan.clone()
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn capture_for_test(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<CaptureView> {
        self.select(Tool::Capture, window, cx);
        self.capture.clone()
    }

    /// The tab is in front again: other tabs may have connected or gone meanwhile.
    pub fn came_up(&mut self, cx: &mut Context<Self>) {
        if self.tool == Tool::Capture {
            self.capture.update(cx, |v, cx| v.shown(cx));
        }
    }

    pub fn stop_servers(&self, cx: &App) {
        self.serve.read(cx).stop_all(cx);
    }

    #[cfg(test)]
    pub(crate) fn serve_for_test(&self, cx: &App) -> Entity<crate::nettools_serve::ServeView> {
        self.serve.read(cx).files_for_test()
    }

    #[cfg(all(test, target_os = "macos"))] // the picture tests
    pub(crate) fn syslog_for_test(&self, cx: &mut Context<Self>) {
        self.serve.update(cx, |v, cx| v.syslog_for_test(cx));
    }

    #[cfg(all(test, target_os = "macos"))] // the picture tests
    pub(crate) fn ssh_server_for_test(&self, cx: &mut Context<Self>) {
        self.serve.update(cx, |v, cx| v.ssh_for_test(cx));
    }

    #[cfg(all(test, target_os = "macos"))] // the picture tests
    pub(crate) fn ssh_shell_for_test(&self, cx: &mut Context<Self>) {
        self.serve.update(cx, |v, cx| v.shell_over_ssh_for_test(cx));
    }

    #[cfg(all(test, target_os = "macos"))] // the picture tests
    pub(crate) fn telnet_for_test(&self, cx: &mut Context<Self>) {
        self.serve.update(cx, |v, cx| v.telnet_for_test(cx));
    }

    #[cfg(all(test, target_os = "macos"))] // the picture tests
    pub(crate) fn speed_for_test(&mut self, cx: &mut Context<Self>) {
        self.tool = Tool::Speed;
        self.speed.update(cx, |v, cx| v.show_for_test(cx));
        cx.notify();
    }

    /// Those that were only made up are gone.
    #[cfg(all(test, target_os = "macos"))] // the picture tests
    pub(crate) fn no_servers_for_test(&self, cx: &mut Context<Self>) {
        self.serve.update(cx, |v, cx| v.none_for_test(cx));
    }

    #[cfg(test)]
    pub(crate) fn asks_for_port(&self, cx: &App) -> Option<String> {
        (self.tool == Tool::Sockets).then(|| self.holder.read(cx).text())
    }

    /// Looks for the program that holds `port` on this computer.
    pub fn who_holds(&mut self, port: u16, cx: &mut Context<Self>) {
        self.tool = Tool::Sockets;
        if self.state().run.is_some() {
            return;
        }
        self.connections = false;
        self.holder
            .update(cx, |i, cx| i.set_text(&port.to_string(), cx));
        self.start(cx);
    }

    /// Ping with `host` filled in, ready for Enter (TERM-151). A run under way keeps going, and is stopped by its own
    /// button only.
    pub fn fill_ping(&mut self, host: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.target.update(cx, |i, cx| i.set_text(host, cx));
        self.suggestion = None;
        self.select(Tool::Ping, window, cx);
    }

    /// Offers `host` (the selected session's) as a target when the tab is shown again. Never runs anything.
    pub fn suggest(&mut self, host: Option<String>, cx: &mut Context<Self>) {
        let current = self.target.read(cx).text();
        self.suggestion = host.filter(|h| !h.is_empty() && *h != current.trim());
        cx.notify();
    }

    fn state(&self) -> &ToolState {
        &self.states[self.tool.index()]
    }

    fn select(&mut self, tool: Tool, window: &mut Window, cx: &mut Context<Self>) {
        self.tool = tool;
        self.error = None;
        self.copied = false;
        let field = match tool {
            Tool::Wol => &self.mac,
            Tool::Sockets => &self.holder,
            Tool::Ping | Tool::Ports | Tool::Dns | Tool::Trace => &self.target,
            Tool::Scan => {
                self.scan.update(cx, |v, cx| v.shown(cx));
                window.focus(&self.focus, cx);
                cx.notify();
                return;
            }
            Tool::Capture => {
                self.capture.update(cx, |v, cx| v.shown(cx));
                window.focus(&self.focus, cx);
                cx.notify();
                return;
            }
            Tool::Speed => {
                window.focus(&self.focus, cx);
                cx.notify();
                return;
            }
            Tool::Serve => {
                self.serve.update(cx, |v, cx| v.shown(cx));
                window.focus(&self.focus, cx);
                cx.notify();
                return;
            }
        };
        window.focus(&field.focus_handle(cx), cx);
        cx.notify();
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let tool = self.tool;
        if self.states[tool.index()].run.is_some() {
            return;
        }
        self.error = None;
        self.copied = false;
        let text = |e: &Entity<TextInput>, cx: &Context<Self>| e.read(cx).text().trim().to_string();
        let target = text(&self.target, cx);
        // The engine's events arrive on its worker thread; forward them to this view on the UI thread.
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<Event>();
        let notify = move |e| {
            let _ = tx.unbounded_send(e);
        };
        let started = match tool {
            Tool::Ping => match text(&self.count, cx).parse::<u32>() {
                Ok(n @ 1..=100) => nt::ping(
                    &target,
                    PingOptions {
                        count: n,
                        ..PingOptions::default()
                    },
                    notify,
                ),
                _ => Err(tr!("Count: enter a number from 1 to 100.").into()),
            },
            Tool::Ports => nt::port_check(
                &target,
                &text(&self.ports, cx),
                nt::port::DEFAULT_TIMEOUT,
                notify,
            ),
            Tool::Dns => nt::dns_lookup(&target, notify),
            Tool::Trace => nt::traceroute(&target, self.resolve_names, notify),
            Tool::Wol => nt::wake_on_lan(&text(&self.mac, cx), &text(&self.broadcast, cx), notify),
            Tool::Sockets => nt::list_sockets(&text(&self.holder, cx), self.connections, notify),
            Tool::Scan | Tool::Capture | Tool::Speed | Tool::Serve => return,
        };
        match started {
            Err(e) => self.error = Some(e),
            Ok(run) => {
                let task = cx.spawn(async move |this, cx| {
                    while let Some(e) = rx.next().await {
                        if this.update(cx, |v, cx| v.handle(tool, e, cx)).is_err() {
                            break;
                        }
                    }
                });
                // Replacing the state drops the previous run's task and handle.
                self.states[tool.index()] = ToolState {
                    status: Some(Status::Running),
                    run: Some(run),
                    _task: Some(task),
                    ..ToolState::default()
                };
            }
        }
        cx.notify();
    }

    /// The list of ports as a run on another computer would fill it.
    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn show_ports_for_test(&mut self, cx: &mut Context<Self>) {
        self.tool = Tool::Sockets;
        let s = |port, addr: &str, program: &str| Socket {
            port,
            proto: nt::sockets::Proto::Tcp,
            addr: addr.parse().expect("address"),
            remote: None,
            pid: Some(4120),
            program: Some(program.into()),
        };
        let list = vec![
            s(22, "0.0.0.0", "sshd"),
            s(5432, "127.0.0.1", "postgres"),
            s(8080, "::", "a-program-with-a-very-long-name-indeed.exe"),
            s(9443, "192.0.2.17", "nginx"),
        ];
        self.handle(Tool::Sockets, Event::Started("lsof -nP".into()), cx);
        self.handle(Tool::Sockets, Event::Sockets { list, cut: false }, cx);
        self.handle(Tool::Sockets, Event::Finished(Outcome::Done), cx);
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(run) = &self.states[self.tool.index()].run {
            run.stop(); // the engine kills the tool and reports Finished(Stopped)
        }
        cx.notify();
    }

    fn handle(&mut self, tool: Tool, e: Event, cx: &mut Context<Self>) {
        let st = &mut self.states[tool.index()];
        match e {
            Event::Started(cmd) => st.push(Row::Command(cmd)),
            Event::Note(n) => st.push(Row::Note(n)),
            Event::Ping(PingEvent::Reply(r)) => {
                st.max_rtt = st.max_rtt.max(r.rtt_ms);
                st.spark.push(Some(r.rtt_ms));
                st.push(Row::Reply(r));
            }
            Event::Ping(PingEvent::Lost { seq, reason }) => {
                st.spark.push(None);
                st.push(Row::Lost { seq, reason });
            }
            Event::PingSummary(s) => st.push(Row::Summary(s)),
            Event::PortsPlanned { ports, .. } => {
                for port in ports {
                    st.push(Row::Port { port, state: None });
                }
            }
            // Those of `reach_view` and of the pages of the scan and the capture.
            Event::Host { .. } | Event::Scan(_) | Event::Capture(_) => {}
            Event::Port(r) => {
                if let Some(Row::Port { state, .. }) = st
                    .rows
                    .iter_mut()
                    .find(|row| matches!(row, Row::Port { port, .. } if *port == r.port))
                {
                    *state = Some(r.state);
                }
            }
            Event::Dns(a) => {
                for ip in a.v4 {
                    st.push(Row::Addr {
                        kind: "A",
                        ip: ip.to_string(),
                    });
                }
                for ip in a.v6 {
                    st.push(Row::Addr {
                        kind: "AAAA",
                        ip: ip.to_string(),
                    });
                }
                st.push(Row::Timing(a.elapsed_ms));
            }
            Event::Hop(h) => st.push(Row::Hop(h)),
            Event::Sockets { list, cut } => {
                // Windows names nearly all of them; the other two only this user's.
                let unnamed = cfg!(target_os = "macos") || list.iter().any(|s| s.program.is_none());
                if list.is_empty() {
                    st.push(Row::Note(tr!("Nothing found.").into()));
                }
                for s in list {
                    st.push(Row::Socket(s));
                }
                st.truncated |= cut;
                if unnamed && !cfg!(windows) {
                    st.push(Row::Note(
                        tr!("Programs of other users are missing or have no name here: only an administrator sees them.").into(),
                    ));
                }
            }
            Event::WolSent { mac, to, copies } => st.push(Row::Wol(trn!(
                n = copies,
                one = "Sent {n} magic packet for {mac} to {to}. The computer should wake within a few seconds if Wake-on-LAN is enabled on it.",
                other = "Sent {n} magic packets for {mac} to {to}. The computer should wake within a few seconds if Wake-on-LAN is enabled on it.",
                mac = mac,
                to = to
            ))),
            Event::Finished(o) => {
                st.run = None;
                st.status = Some(match o {
                    Outcome::Done => Status::Done,
                    Outcome::Stopped => Status::Stopped,
                    Outcome::TimedOut => Status::TimedOut,
                    Outcome::Failed(m) => Status::Failed(m),
                });
            }
        }
        cx.notify();
    }

    /// The text "Copy results" puts on the clipboard: English in every language (it is pasted into tickets and logs).
    fn results_text(&self) -> String {
        myxterm_l10n::english(|| {
            let st = self.state();
            let mut out = format!(
                "MyXterm {} \u{2014} {}\n", // l10n: not-ui clipboard text
                self.tool.name(),
                status_label(&st.status())
            );
            for row in &st.rows {
                out.push_str(&row_text(row));
                out.push('\n');
            }
            if st.truncated {
                out.push_str(tr!("(more results were not kept)"));
                out.push('\n');
            }
            out
        })
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        if k.modifiers.platform || k.modifiers.control || k.modifiers.alt {
            return;
        }
        match k.key.as_str() {
            // A page of its own: nothing there starts or stops by a key pressed somewhere on it.
            "enter" | "escape" if self.tool.own_page() => return,
            "enter" if self.state().run.is_none() => self.start(cx),
            "escape" if self.state().run.is_some() => self.stop(cx),
            "tab" if k.modifiers.shift => window.focus_prev(cx),
            "tab" => window.focus_next(cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn form(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let row = form_row;
        let mut d = form_card();
        if !matches!(self.tool, Tool::Wol | Tool::Sockets) {
            d = d.child(row(
                tr!(ctx = "network tools form", "Target"),
                self.target.clone().into_any_element(),
            ));
            if let Some(host) = self.suggestion.clone() {
                let h = host.clone();
                d = d.child(row(
                    "",
                    div()
                        .id("nt-suggest")
                        .flex()
                        .items_center()
                        .gap_1()
                        .cursor_pointer()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::ACCENT))
                        .hover(|s| s.underline())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let h = h.clone();
                            this.target.update(cx, |t, cx| t.set_text(&h, cx));
                            this.suggestion = None;
                            cx.notify();
                        }))
                        .child(icon("server", 12.0, color::ACCENT))
                        .child(tr!("Use the selected session's host: {host}", host = host))
                        .into_any_element(),
                ));
            }
        }
        match self.tool {
            Tool::Ping => {
                d = d.child(row(
                    tr!(ctx = "network tools form", "Count"),
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(div().w(px(64.0)).flex_none().child(self.count.clone()))
                        .child(caption(tr!(
                            "echo requests (1\u{2013}100), 2 s wait for each reply"
                        )))
                        .into_any_element(),
                ));
            }
            Tool::Ports => {
                d = d
                    .child(row(tr!(ctx = "network tools form", "Ports"),
                        self.ports.clone().into_any_element(),
                    ))
                    .child(row(
"",
                        caption(tr!("Up to 64 ports, 16 at a time, 3 s each. A reachability check with a full TCP connect, not a port scanner: no SYN scans, no host ranges."))
                            .into_any_element(),
                    ));
            }
            Tool::Dns => {
                d = d.child(row(
"",
                    caption(tr!("A and AAAA records from this computer's resolver (hosts file, VPN DNS included). Reverse (PTR) lookup isn't available yet."))
                        .into_any_element(),
                ));
            }
            Tool::Trace => {
                let on = self.resolve_names;
                d = d.child(row(
"",
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            check_box("nt-resolve", on, tr!("Resolve hop names (slower)"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.resolve_names = !this.resolve_names;
                                    cx.notify();
                                })),
                        )
                        .child(caption(tr!("Up to 30 hops, 3 probes per hop, 2 s wait, using this computer's traceroute.")))
                        .into_any_element(),
                ));
            }
            Tool::Wol => {
                d = d
                    .child(row(tr!("MAC address"),
                        self.mac.clone().into_any_element(),
                    ))
                    .child(row(tr!("Broadcast"),
                        self.broadcast.clone().into_any_element(),
                    ))
                    .child(row(
"",
                        caption(tr!("Sends 3 magic packets to UDP port 9. Reaches the local network (or a directed broadcast such as 192.0.2.255 that your router forwards)."))
                            .into_any_element(),
                    ));
            }
            Tool::Sockets => {
                d = d
                    .child(row(
                        tr!(ctx = "network tools form", "Find"),
                        self.holder.clone().into_any_element(),
                    ))
                    .child(row(
                        "",
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                check_box("nt-connections", self.connections, tr!("Show open connections too"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.connections = !this.connections;
                                        cx.notify();
                                    })),
                            )
                            .child(caption(tr!(
                                "Which program on this computer holds which port. Nothing is sent to the network."
                            )))
                            .into_any_element(),
                    ));
            }
            Tool::Scan | Tool::Capture | Tool::Speed | Tool::Serve => {}
        }
        let running = self.state().run.is_some();
        let has_rows = !self.state().rows.is_empty();
        d.when_some(self.error.clone(), |d, e| {
            d.child(div().text_color(c(color::ERROR)).child(page_text(FORM, e)))
        })
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_3()
                .pt_1()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(140.0))
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_size(px(size::CAPTION))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(keycap("↩"))
                        .child(format!(
                            " {}   ",
                            if self.tool == Tool::Wol {
                                tr!(ctx = "network tools hint", "send")
                            } else {
                                tr!(ctx = "network tools hint", "run")
                            }
                        ))
                        .child(keycap("esc"))
                        .child(format!(" {}", tr!(ctx = "network tools hint", "stop"))),
                )
                .child(
                    Workspace::button(
                        "nt-copy",
                        if self.copied { "check" } else { "copy" },
                        if self.copied {
                            tr!(ctx = "network tools", "Copied")
                        } else {
                            tr!("Copy results")
                        },
                        false,
                    )
                    .when(!has_rows, |d| d.opacity(0.5))
                    .when(has_rows, |d| {
                        d.on_click(cx.listener(|this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(this.results_text()));
                            this.copied = true;
                            cx.notify();
                        }))
                    }),
                )
                .child(if running {
                    Workspace::button(
                        "nt-stop",
                        "close",
                        tr!(ctx = "network tools", "Stop"),
                        false,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
                } else {
                    Workspace::button(
                        "nt-run",
                        "chevron-right",
                        if self.tool == Tool::Wol {
                            tr!(ctx = "network tools", "Send")
                        } else {
                            tr!(ctx = "network tools", "Run")
                        },
                        true,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.start(cx)))
                }),
        )
        .into_any_element()
    }

    fn results(&self) -> gpui::AnyElement {
        let st = self.state();
        let status = st.status();
        if status == Status::Idle {
            return div()
                .pt_6()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .text_color(c(color::TEXT_TERTIARY))
                .child(icon(TOOLS[self.tool.index()].2, 28.0, color::TEXT_TERTIARY))
                .child(page_text(
                    RESULTS,
                    tr!("Results appear here. Nothing runs until you press Run."),
                ))
                .into_any_element();
        }
        let (label_color, label) = (status_color(&status), status_label(&status));
        let mut list = div()
            .flex()
            .flex_col()
            .rounded(px(8.0))
            .border_1()
            .border_color(c(color::SEPARATOR))
            .bg(c(color::SURFACE))
            .px_3()
            .py_2()
            .gap(px(2.0))
            .font_family(theme::MONO_FONT)
            .text_size(px(size::UI_SECONDARY))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pb_1()
                    .font_family(theme::UI_FONT)
                    .child(div().size(px(8.0)).rounded_full().bg(c(label_color)))
                    .child(
                        div()
                            .text_color(c(label_color))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(page_text(RESULTS, label)),
                    ),
            );
        for (i, row) in st.rows.iter().enumerate() {
            list = list.child(self.row_view(i, row, st));
        }
        if st.truncated {
            list = list.child(div().text_color(c(color::TEXT_TERTIARY)).child(list_text(
                RESULTS,
                st.rows.len(),
                tr!("(more results were not kept)"),
            )));
        }
        list.into_any_element()
    }

    /// Row `i` of the results.
    fn row_view(&self, i: usize, row: &Row, st: &ToolState) -> gpui::AnyElement {
        // In a narrow tab the last columns go to a line of their own.
        let line = || {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x_3()
                .min_h(px(18.0))
        };
        let cell = |w: f32, text: SelectText, col: u32| {
            div()
                .w(px(w))
                .max_w_full()
                .flex_none()
                .text_color(c(col))
                .child(text)
        };
        match row {
            Row::Command(cmd) => line()
                .text_color(c(color::TEXT_TERTIARY))
                .child(list_text(RESULTS, i, format!("$ {cmd}"))) // l10n: not-ui the command line as typed
                .into_any_element(),
            Row::Note(n) => line()
                .text_color(c(color::TEXT_SECONDARY))
                .child(list_text(RESULTS, i, n.clone()))
                .into_any_element(),
            Row::Reply(r) => {
                let frac = if st.max_rtt > 0.0 {
                    (r.rtt_ms / st.max_rtt).clamp(0.02, 1.0)
                } else {
                    0.02
                };
                line()
                    .child(cell(
                        70.0,
                        list_text(RESULTS, i, format!("seq {}", r.seq)),
                        color::TEXT_TERTIARY,
                    )) // l10n: not-ui ICMP field name
                    .child(cell(
                        64.0,
                        list_text(
                            RESULTS,
                            i,
                            r.ttl.map_or_else(String::new, |t| format!("ttl {t}")),
                        ), // l10n: not-ui IP field name
                        color::TEXT_TERTIARY,
                    ))
                    .child(cell(
                        80.0,
                        list_text(
                            RESULTS,
                            i,
                            if r.below {
                                format!("<{}", fmt_ms(r.rtt_ms))
                            } else {
                                fmt_ms(r.rtt_ms)
                            },
                        ),
                        color::TEXT,
                    ))
                    .child(
                        div()
                            .w(px(BAR_W))
                            .h(px(6.0))
                            .rounded(px(3.0))
                            .bg(c(color::SEPARATOR))
                            .child(
                                div()
                                    .h_full()
                                    .w(px(BAR_W * frac as f32))
                                    .rounded(px(3.0))
                                    .bg(c(color::ACCENT)),
                            ),
                    )
                    .into_any_element()
            }
            Row::Lost { seq, reason } => line()
                .child(cell(
                    70.0,
                    list_text(RESULTS, i, format!("seq {seq}")),
                    color::TEXT_TERTIARY,
                )) // l10n: not-ui ICMP field name
                .child(div().text_color(c(color::WARN)).child(list_text(
                    RESULTS,
                    i,
                    match reason {
                        Some(r) => tr!("no reply \u{2014} {reason}", reason = r),
                        None => tr!("timeout, no reply").to_string(),
                    },
                )))
                .into_any_element(),
            Row::Summary(s) => {
                let max = st.spark.iter().flatten().copied().fold(0.0, f64::max);
                let mut spark = div().flex().items_end().gap(px(1.0)).h(px(18.0));
                for v in st.spark.iter().take(100) {
                    spark = spark.child(match v {
                        Some(v) => div()
                            .w(px(3.0))
                            .h(px((if max > 0.0 {
                                (v / max).clamp(0.1, 1.0)
                            } else {
                                0.1
                            } * 18.0) as f32))
                            .bg(c(color::ACCENT)),
                        None => div()
                            .w(px(3.0))
                            .h(px(18.0))
                            .bg(c(color::ERROR))
                            .opacity(0.6),
                    });
                }
                div()
                    .pt_1()
                    .mt_1()
                    .border_t_1()
                    .border_color(c(color::SEPARATOR))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_color(c(if s.received == s.sent {
                                color::OK
                            } else if s.received == 0 {
                                color::ERROR
                            } else {
                                color::WARN
                            }))
                            .child(list_text(RESULTS, i, summary_text(s))),
                    )
                    .when(!st.spark.is_empty(), |d| d.child(spark))
                    .into_any_element()
            }
            Row::Port { port, state } => {
                // The state word has its own column, so a longer translation keeps the detail aligned.
                let (col, word, detail) = match state {
                    None => (color::TEXT_TERTIARY, "\u{2026}", String::new()),
                    Some(PortState::Open(ms)) => {
                        (color::OK, tr!(ctx = "port state", "open"), fmt_ms(*ms))
                    }
                    Some(PortState::Closed) => (
                        color::TEXT_SECONDARY,
                        tr!(ctx = "port state", "closed"),
                        tr!("(connection refused)").to_string(),
                    ),
                    Some(PortState::Filtered) => (
                        color::WARN,
                        tr!(ctx = "port state", "filtered"),
                        tr!("(no answer before the timeout)").to_string(),
                    ),
                    Some(PortState::Error(e)) => {
                        (color::ERROR, tr!(ctx = "port state", "error"), e.clone())
                    }
                };
                line()
                    .child(cell(
                        80.0,
                        list_text(RESULTS, i, format!("{port}/tcp")),
                        color::TEXT,
                    )) // l10n: not-ui protocol
                    .child(
                        div()
                            .min_w_0()
                            .max_w_full()
                            .flex()
                            .gap_3()
                            .text_color(c(col))
                            .child(
                                div()
                                    .w(px(96.0))
                                    .flex_none()
                                    .child(list_text(RESULTS, i, word)),
                            )
                            .child(div().min_w_0().child(list_text(RESULTS, i, detail))),
                    )
                    .into_any_element()
            }
            Row::Addr { kind, ip } => line()
                .child(cell(
                    48.0,
                    list_text(RESULTS, i, (*kind).to_string()),
                    color::TEXT_TERTIARY,
                ))
                .child(
                    div()
                        .text_color(c(color::TEXT))
                        .child(list_text(RESULTS, i, ip.clone())),
                )
                .into_any_element(),
            Row::Timing(ms) => line()
                .text_color(c(color::TEXT_TERTIARY))
                .child(list_text(
                    RESULTS,
                    i,
                    tr!("answered in {time}", time = fmt_ms(*ms)),
                ))
                .into_any_element(),
            Row::Hop(h) => line()
                .child(cell(
                    28.0,
                    list_text(
                        RESULTS,
                        i,
                        h.hop.map_or_else(String::new, |n| n.to_string()),
                    ),
                    color::TEXT_TERTIARY,
                ))
                .child(cell(
                    300.0,
                    list_text(RESULTS, i, hop_addr(h)),
                    if h.silent() {
                        color::TEXT_TERTIARY
                    } else {
                        color::TEXT
                    },
                ))
                .child(
                    div()
                        .max_w_full()
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(list_text(RESULTS, i, hop_rtts(h))),
                )
                .into_any_element(),
            Row::Wol(text) => line()
                .text_color(c(color::OK))
                .child(list_text(RESULTS, i, text.clone()))
                .into_any_element(),
            Row::Socket(s) => line()
                .child(cell(
                    80.0,
                    list_text(RESULTS, i, socket_port(s)),
                    color::TEXT,
                ))
                .child(
                    div()
                        .w(px(230.0))
                        .max_w_full()
                        .flex_none()
                        .truncate()
                        .child(list_text(
                            RESULTS,
                            i,
                            s.program.clone().unwrap_or_else(|| "?".into()),
                        )),
                )
                .child(cell(
                    64.0,
                    list_text(
                        RESULTS,
                        i,
                        s.pid.map_or_else(String::new, |p| p.to_string()),
                    ),
                    color::TEXT_TERTIARY,
                ))
                .child(
                    div()
                        .min_w_0()
                        .max_w_full()
                        .text_color(c(if s.remote.is_none() && s.addr.is_unspecified() {
                            color::WARN
                        } else {
                            color::TEXT_SECONDARY
                        }))
                        .child(list_text(RESULTS, i, socket_where(s))),
                )
                .into_any_element(),
        }
    }
}

/// The card a tool's fields stand in.
pub(crate) fn form_card() -> gpui::Div {
    div()
        .p_4()
        .rounded(px(crate::theme::size::R_LG))
        .bg(c(color::SURFACE))
        .border_1()
        .border_color(c(color::BORDER))
        .flex()
        .flex_col()
        .gap_2()
}

/// One field with its label. (Its place in the source tells the labels apart, see [`page_text`].)
#[track_caller]
pub(crate) fn form_row(label: &'static str, control: gpui::AnyElement) -> gpui::Div {
    div()
        .flex()
        // Too narrow for both: the label goes above, never a column of single letters (BUG-256).
        .flex_wrap()
        .items_center()
        .gap_x_3()
        .min_h(px(32.0))
        .child(
            div()
                .w(px(110.0))
                .flex_none()
                .when(label.is_empty(), |d| d.h_0())
                .text_color(c(color::TEXT_SECONDARY))
                .child(page_text(FORM, label)),
        )
        .child(div().flex_1().min_w(px(200.0)).child(control))
}

/// A quiet explanation. (Its place in the source tells the texts apart, see [`page_text`].)
#[track_caller]
pub(crate) fn caption(text: impl Into<gpui::SharedString>) -> gpui::Div {
    div()
        .debug_selector(|| "nt-caption".into())
        .min_w_0()
        .max_w_full()
        .text_size(px(size::UI_SECONDARY))
        .text_color(c(color::TEXT_TERTIARY))
        .child(page_text(FORM, text.into()))
}

/// A check box with its label to come.
pub(crate) fn check_box(
    id: impl Into<gpui::ElementId>,
    on: bool,
    label: &'static str,
) -> gpui::Stateful<gpui::Div> {
    crate::workspace::focusable_flat(div().id(id))
        .flex()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .child(
            div()
                .size(px(16.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .border_1()
                .border_color(c(if on {
                    color::ACCENT
                } else {
                    color::CONTROL_BORDER
                }))
                .when(on, |d| {
                    d.bg(c(color::ACCENT))
                        .child(icon("check", 12.0, color::ON_FILL))
                }),
        )
        .child(div().min_w_0().child(label))
}

fn socket_port(s: &Socket) -> String {
    format!("{}/{}", s.port, s.proto.name())
}

/// Who can reach a listening port, or whom a connection leads to.
fn socket_where(s: &Socket) -> String {
    let ip = |a: std::net::IpAddr| match a {
        std::net::IpAddr::V4(a) => a.to_string(),
        std::net::IpAddr::V6(a) => format!("[{a}]"),
    };
    match s.remote {
        Some((a, p)) => format!("\u{2192} {}:{p}", ip(a)),
        None if s.addr.is_unspecified() => {
            let v = if s.addr.is_ipv4() { "IPv4" } else { "IPv6" };
            tr!("open on every address ({v})", v = v)
        }
        None if s.addr.is_loopback() => {
            tr!("this computer only ({ip})", ip = ip(s.addr))
        }
        None => tr!("on {ip}", ip = ip(s.addr)),
    }
}

fn status_label(s: &Status) -> String {
    match s {
        Status::Idle => tr!(ctx = "network tools status", "Ready").into(),
        Status::Running => tr!(ctx = "network tools status", "Running\u{2026}").into(),
        Status::Done => tr!(ctx = "network tools status", "Done").into(),
        Status::Stopped => tr!(ctx = "network tools status", "Stopped").into(),
        Status::TimedOut => tr!("Timed out (the run's time limit was reached)").into(),
        Status::Failed(m) => tr!("Error: {m}", m = m),
    }
}

fn status_color(s: &Status) -> u32 {
    match s {
        Status::Idle | Status::Stopped => color::TEXT_SECONDARY,
        Status::Running => color::ACCENT,
        Status::Done => color::OK,
        Status::TimedOut => color::WARN,
        Status::Failed(_) => color::ERROR,
    }
}

fn summary_text(s: &PingSummary) -> String {
    let mut t = tr!(
        "{sent} sent \u{00b7} {received} received \u{00b7} {loss}% loss",
        sent = s.sent,
        received = s.received,
        loss = format!("{:.0}", s.loss_pct())
    );
    if let (Some(min), Some(avg), Some(max)) = (s.min_ms, s.avg_ms, s.max_ms) {
        t.push_str(&format!(
            " \u{00b7} min/avg/max {min:.2}/{avg:.2}/{max:.2} ms" // l10n: not-ui ping statistics, as ping prints them
        ));
    }
    t
}

fn hop_addr(h: &Hop) -> String {
    match (&h.host, h.ip) {
        (Some(name), Some(ip)) => format!("{name} ({ip})"),
        (Some(name), None) => name.clone(),
        (None, Some(ip)) => ip.to_string(),
        (None, None) => h.note.clone().unwrap_or_else(|| "* no answer".into()), // l10n: not-ui traceroute prints it so
    }
}

fn hop_rtts(h: &Hop) -> String {
    let mut t = h
        .rtts
        .iter()
        .map(|r| r.map_or_else(|| "*".to_string(), fmt_ms))
        .collect::<Vec<_>>()
        .join("  ");
    if let Some(n) = h.note.as_ref().filter(|n| n.starts_with('!')) {
        t.push_str("  ");
        t.push_str(n);
    }
    t
}

fn row_text(row: &Row) -> String {
    match row {
        Row::Command(c) => format!("$ {c}"),
        Row::Note(n) => n.clone(),
        Row::Reply(r) => format!(
            "seq {:<4} {:<8} {}{}", // l10n: not-ui clipboard text
            r.seq,
            r.ttl.map_or_else(String::new, |t| format!("ttl {t}")), // l10n: not-ui clipboard text
            if r.below { "<" } else { "" },
            fmt_ms(r.rtt_ms)
        ),
        Row::Lost { seq, reason } => format!(
            "seq {seq:<4} no reply{}", // l10n: not-ui clipboard text
            reason
                .as_ref()
                .map_or_else(String::new, |r| format!(" ({r})"))
        ),
        Row::Summary(s) => summary_text(s),
        Row::Port { port, state } => format!(
            "{:<10} {}",
            format!("{port}/tcp"),
            match state {
                // l10n: not-ui clipboard text
                None => "not checked".to_string(),
                Some(PortState::Open(ms)) => format!("open ({})", fmt_ms(*ms)), // l10n: not-ui clipboard text
                Some(PortState::Closed) => "closed".into(),
                Some(PortState::Filtered) => "filtered (timeout)".into(), // l10n: not-ui clipboard text
                Some(PortState::Error(e)) => format!("error: {e}"), // l10n: not-ui clipboard text
            }
        ),
        Row::Addr { kind, ip } => format!("{kind:<5} {ip}"),
        Row::Timing(ms) => format!("answered in {}", fmt_ms(*ms)), // l10n: not-ui clipboard text
        Row::Hop(h) => format!(
            "{:>2}  {:<45} {}",
            h.hop.map_or_else(String::new, |n| n.to_string()),
            hop_addr(h),
            hop_rtts(h)
        ),
        Row::Wol(t) => t.clone(),
        Row::Socket(s) => format!(
            "{:<10} {:<24} {:<8} {}",
            socket_port(s),
            s.program.as_deref().unwrap_or("?"),
            s.pid.map_or_else(String::new, |p| p.to_string()),
            socket_where(s)
        ),
    }
}

impl Render for NettoolsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let header = div().flex().items_center().gap_3().child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(px(20.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c(color::TEXT))
                        .child(page_text(
                            PAGE,
                            tr!(ctx = "network tools page", "Network tools"),
                        )),
                )
                // The others say on their own page what they do, and where: a capture may run on a host.
                .when(
                    !matches!(self.tool, Tool::Scan | Tool::Capture | Tool::Speed | Tool::Serve),
                    |d| {
                        d.child(
                            div()
                                .text_size(px(size::UI_SECONDARY))
                                .text_color(c(color::TEXT_TERTIARY))
                                .child(page_text(
                                    PAGE,
                                    tr!(
                                        "Runs on this computer. Nothing is sent until you press Run."
                                    ),
                                )),
                        )
                    },
                ),
        );
        // DES-007 §5.12: the tool picker is one segmented control.
        let mut segments = div()
            .flex()
            .flex_wrap()
            .p(px(2.0))
            .gap(px(2.0))
            .rounded(px(crate::theme::size::R_LG))
            .bg(c(if crate::theme::theme() == crate::theme::Theme::Light {
                color::HOVER
            } else {
                color::APP
            }));
        for (i, (tool, label, icon_name)) in TOOLS.iter().copied().enumerate() {
            if !tool.here() {
                continue;
            }
            let on = self.tool == tool;
            let busy = match tool {
                Tool::Scan => self.scan.read(cx).running(),
                Tool::Capture => self.capture.read(cx).running(),
                Tool::Speed => self.speed.read(cx).running(),
                Tool::Serve => self.serve.read(cx).running(cx),
                _ => self.states[i].run.is_some(),
            };
            segments = segments.child(
                crate::workspace::focusable_flat(div().id(("nt-tool", i)))
                    .h(px(28.0))
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded(px(crate::theme::size::R_MD))
                    .cursor_pointer()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .when(on, |d| {
                        d.bg(c(color::RAISED))
                            .border_1()
                            .border_color(c(color::BORDER))
                            .shadow(crate::theme::elevation(1))
                    })
                    .when(!on, |d| d.hover(|s| s.text_color(c(color::TEXT))))
                    .text_color(c(if on {
                        color::TEXT
                    } else {
                        color::TEXT_SECONDARY
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| this.select(tool, window, cx)))
                    .child(icon(
                        icon_name,
                        14.0,
                        if on {
                            color::ACCENT
                        } else {
                            color::TEXT_TERTIARY
                        },
                    ))
                    .child(label())
                    // A running tool is marked (static dot, no animation).
                    .when(busy, |d| {
                        d.child(div().size(px(6.0)).rounded_full().bg(c(color::ACCENT)))
                    }),
            );
        }
        let page = div()
            .id("nettools")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .size_full()
            .overflow_y_scroll()
            .bg(c(color::TERMINAL))
            .text_size(px(size::UI_TEXT))
            .text_color(c(color::TEXT))
            .flex()
            .justify_center()
            .items_start() // BUG-098: the page keeps its own height, so it scrolls
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .max_w(px(size::TOOL_PAGE))
                    .px_6()
                    .py_6()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(header)
                    .child(segments)
                    .map(|d| match self.tool {
                        Tool::Scan => d.child(self.scan.clone()),
                        Tool::Capture => d.child(self.capture.clone()),
                        Tool::Speed => d.child(self.speed.clone()),
                        Tool::Serve => d.child(self.serve.clone()),
                        _ => d.child(self.form(cx)).child(self.results()),
                    }),
            );
        // BUG-110: the scroll position and the scrollbar.
        self.scroll.wrap(page)
    }
}

impl Drop for NettoolsView {
    fn drop(&mut self) {
        // Closing the tab stops every run (each `Run` stops on drop; explicit for clarity).
        for st in &self.states {
            if let Some(r) = &st.run {
                r.stop();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MAS-001: only the two that need a program of this Mac are missing there.
    #[test]
    fn tools_of_the_store_edition() {
        let gone = |store| -> Vec<&str> {
            let all = TOOLS.iter().filter(|t| !t.0.is_in(store));
            all.map(|t| t.2).collect()
        };
        assert!(gone(false).is_empty());
        assert_eq!(gone(true).len(), 2);
        assert!(!Tool::Trace.is_in(true) && !Tool::Sockets.is_in(true));
    }

    #[test]
    fn copied_text_is_plain_and_complete() {
        let reply = Row::Reply(nt::Reply {
            seq: 1,
            rtt_ms: 0.5,
            below: true,
            ttl: Some(64),
        });
        assert_eq!(row_text(&reply), "seq 1    ttl 64   <0.50 ms");
        let lost = Row::Lost {
            seq: 2,
            reason: None,
        };
        assert_eq!(row_text(&lost), "seq 2    no reply");
        let port = Row::Port {
            port: 22,
            state: Some(PortState::Closed),
        };
        assert_eq!(row_text(&port), "22/tcp     closed");
        let s = PingSummary {
            sent: 4,
            received: 3,
            min_ms: Some(1.0),
            avg_ms: Some(2.0),
            max_ms: Some(3.0),
        };
        assert_eq!(
            summary_text(&s),
            "4 sent \u{00b7} 3 received \u{00b7} 25% loss \u{00b7} min/avg/max 1.00/2.00/3.00 ms"
        );
        let hop = Hop {
            hop: Some(3),
            host: None,
            ip: None,
            rtts: vec![None, None, None],
            note: None,
        };
        assert!(row_text(&Row::Hop(hop)).contains("* no answer"));
    }

    #[test]
    fn a_port_says_who_can_reach_it() {
        let s = |addr: &str, remote: Option<&str>| Socket {
            port: 8080,
            proto: nt::sockets::Proto::Tcp,
            addr: addr.parse().expect("address"),
            remote: remote.map(|r| (r.parse().expect("address"), 443)),
            pid: Some(42),
            program: Some("java".into()),
        };
        let said = |s: Socket| row_text(&Row::Socket(s));
        let words = |t: String| t.split_whitespace().collect::<Vec<_>>().join(" ");
        assert_eq!(
            words(said(s("0.0.0.0", None))),
            "8080/tcp java 42 open on every address (IPv4)"
        );
        assert_eq!(
            words(said(s("::1", None))),
            "8080/tcp java 42 this computer only ([::1])"
        );
        assert_eq!(
            words(said(s("192.0.2.1", None))),
            "8080/tcp java 42 on 192.0.2.1"
        );
        assert_eq!(
            words(said(s("192.0.2.1", Some("2001:db8::1")))),
            "8080/tcp java 42 \u{2192} [2001:db8::1]:443"
        );
    }

    /// BUG-256: at the smallest width, beside the sessions, a label or an explanation was a column of single letters.
    #[gpui::test]
    fn a_narrow_form_keeps_its_texts_readable(cx: &mut gpui::TestAppContext) {
        let (v, cx) = cx
            .add_window_view(|_, cx| NettoolsView::new(None, std::rc::Rc::new(|_| Vec::new()), cx));
        cx.simulate_resize(gpui::size(px(280.0), px(600.0)));
        for (tool, _, name) in TOOLS {
            v.update(cx, |v, cx| {
                v.tool = tool;
                cx.notify();
            });
            cx.run_until_parked();
            let said = cx.debug_bounds("nt-caption").expect("an explanation");
            assert!(said.size.width > px(150.0), "{name}: {said:?}");
            assert!(said.right() <= px(280.0), "{name}: {said:?}");
        }
    }

    #[test]
    fn tools_table_matches_the_enum() {
        for (i, (tool, _, _)) in TOOLS.iter().enumerate() {
            assert_eq!(tool.index(), i);
        }
    }

    /// A result can be marked and copied.
    #[gpui::test]
    fn a_result_can_be_selected_and_copied(cx: &mut gpui::TestAppContext) {
        use crate::select_text::testing::mark_and_copy;
        cx.update(crate::select_text::init);
        let (view, cx) = cx
            .add_window_view(|_, cx| NettoolsView::new(None, std::rc::Rc::new(|_| Vec::new()), cx));
        cx.simulate_resize(gpui::size(px(1000.0), px(1000.0)));
        view.update(cx, |v, cx| {
            v.tool = Tool::Dns;
            let ip = "192.0.2.7".to_string();
            let st = &mut v.states[Tool::Dns.index()];
            st.push(Row::Addr { kind: "A", ip });
            st.push(Row::Timing(12.0));
            st.status = Some(Status::Done);
            cx.notify();
        });
        assert_eq!(mark_and_copy("192.0.2.7", cx), "192.0.2.7");
        // The labels of a form are texts of their own.
        view.update(cx, |v, cx| {
            v.tool = Tool::Ping;
            cx.notify();
        });
        for label in ["Target", "Count"] {
            assert_eq!(mark_and_copy(label, cx), label);
        }
        view.update(cx, |v, cx| {
            v.tool = Tool::Dns;
            cx.notify();
        });
        assert_eq!(
            mark_and_copy("answered in 12.0 ms", cx),
            "answered in 12.0 ms"
        );
    }
}
