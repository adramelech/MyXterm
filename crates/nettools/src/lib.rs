//! Network tools for the "Network tools" tab (TOOL-001): ping, TCP port check, DNS lookup, traceroute, Wake-on-LAN,
//! and this computer's own ports (TOOL-103).
//!
//! Every run gets its own short-lived thread with a current-thread Tokio runtime, so nothing here can block the UI
//! or another tab, and nothing exists while no tool is running (no timers, no idle threads). Every run:
//! - validates its input first ([`validate`]); nothing a user types is passed to a shell, ever: system tools get
//!   a structured argv;
//! - has a hard time limit and is cancellable ([`Run::stop`], or dropping the [`Run`]); child processes are killed
//!   and reaped before the run reports [`Outcome::Stopped`] / [`Outcome::TimedOut`];
//! - streams [`Event`]s through the caller's callback, bounded per tool (≤ 100 echoes, ≤ 64 ports, 30 hops, capped
//!   line lengths and counts), and ends with exactly one [`Event::Finished`].
//!
//! Verified on macOS. The Windows and Linux command lines and parsers are covered by unit tests on captured sample
//! output; running them on those systems is verified only by CI, not by hand.

#![forbid(unsafe_code)]

pub mod capture;
pub mod dns;
pub mod own;
pub mod ping;
pub mod port;
pub mod scan;
pub mod sockets;
pub mod trace;
pub mod validate;
pub mod wol;

pub use dns::DnsAnswer;
pub use ping::{PingEvent, PingOptions, PingSummary, Reply};
pub use port::{PortResult, PortState};
pub use sockets::Socket;
pub use trace::Hop;

use myxterm_spawn_lock::SpawnAlone as _;
use std::future::Future;
use std::net::{IpAddr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::sync::watch;

/// The output dialect of the system tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Mac,
    /// Linux and other Unix-likes with iputils/BusyBox-style tools.
    Linux,
    Windows,
}

impl Os {
    pub const fn current() -> Os {
        if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::Mac
        } else {
            Os::Linux
        }
    }
}

/// The first existing absolute path, else `fallback` (looked up on `PATH` by the OS).
pub(crate) fn find_program(candidates: &[&str], fallback: &str) -> String {
    candidates
        .iter()
        .find(|p| std::path::Path::new(p).is_file())
        .map_or_else(|| fallback.to_string(), |p| (*p).to_string())
}

/// `%SystemRoot%\System32\<exe>` (never the current directory), else the bare name.
pub(crate) fn system32(exe: &str) -> String {
    std::env::var_os("SystemRoot")
        .map(|root| std::path::PathBuf::from(root).join("System32").join(exe))
        .filter(|p| p.is_file())
        .map_or_else(|| exe.to_string(), |p| p.to_string_lossy().into_owned())
}

/// Text from the network, to show: no control characters, nothing that turns the reading direction, at most `max`.
pub(crate) fn shown(text: &str, max: usize) -> String {
    let odd = |c: char| {
        c.is_control()
            || matches!(c as u32, 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2069 | 0xFEFF | 0xFFFD)
    };
    text.chars()
        .take(max)
        .map(|c| if odd(c) { '\u{b7}' } else { c })
        .collect()
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Done,
    Stopped,
    TimedOut,
    Failed(String),
}

/// What a run reports, in order.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// What is running (the command line, or the address being checked).
    Started(String),
    Ping(PingEvent),
    PingSummary(PingSummary),
    /// The port check's address and port list (results follow in completion order).
    PortsPlanned {
        addr: IpAddr,
        ports: Vec<u16>,
    },
    Port(PortResult),
    /// One of [`hosts_check`]'s hosts, by its place in the list.
    Host {
        index: usize,
        state: port::HostState,
    },
    Dns(DnsAnswer),
    Hop(Hop),
    WolSent {
        mac: String,
        to: SocketAddrV4,
        copies: u32,
    },
    /// This computer's ports ([`list_sockets`]); `cut`: there were more.
    Sockets {
        list: Vec<Socket>,
        cut: bool,
    },
    /// The network scanner's ([`scan::scan`]).
    Scan(scan::Step),
    /// The packet capture's ([`capture::capture`]).
    Capture(capture::Step),
    /// A hint, or tool output MyXterm didn't parse (bounded).
    Note(String),
    /// Always the last event.
    Finished(Outcome),
}

type Notify = Arc<dyn Fn(Event) + Send + Sync>;

/// A running tool. Stop it with [`Run::stop`]; dropping it stops it too.
pub struct Run {
    stop: watch::Sender<bool>,
}

impl Run {
    pub fn stop(&self) {
        let _ = self.stop.send(true);
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Clone)]
struct Ctx {
    notify: Notify,
    stop: watch::Receiver<bool>,
    deadline: tokio::time::Instant,
}

impl Ctx {
    fn emit(&self, e: Event) {
        (self.notify)(e);
    }

    /// Runs `fut` unless the run is stopped or its time is up.
    async fn guard<T>(&self, fut: impl Future<Output = T>) -> Result<T, Outcome> {
        let mut stop = self.stop.clone();
        tokio::select! {
            biased;
            r = fut => Ok(r),
            // Also completes when the `Run` was dropped (the sender is gone).
            _ = stop.wait_for(|&v| v) => Err(Outcome::Stopped),
            _ = tokio::time::sleep_until(self.deadline) => Err(Outcome::TimedOut),
        }
    }
}

fn spawn<F, Fut>(
    name: &'static str,
    limit: Duration,
    notify: impl Fn(Event) + Send + Sync + 'static,
    body: F,
) -> Result<Run, String>
where
    F: FnOnce(Ctx) -> Fut + Send + 'static,
    Fut: Future<Output = Outcome>,
{
    let notify: Notify = Arc::new(notify);
    let (tx, rx) = watch::channel(false);
    std::thread::Builder::new()
        .name(format!("nettools {name}"))
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    notify(Event::Finished(Outcome::Failed(format!("runtime: {e}"))));
                    return;
                }
            };
            let inner = notify.clone();
            // A bug in one tool costs that run, never the app (panic = unwind).
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                rt.block_on(async move {
                    let ctx = Ctx {
                        notify: inner,
                        stop: rx,
                        deadline: tokio::time::Instant::now() + limit,
                    };
                    // Every body guards itself; this outer limit only catches a body that forgot to.
                    tokio::time::timeout(limit + Duration::from_secs(2), body(ctx))
                        .await
                        .unwrap_or(Outcome::TimedOut)
                })
            }))
            .unwrap_or_else(|_| Outcome::Failed("internal error in the network tool".into()));
            // A system resolver call can't be interrupted; don't wait for it.
            rt.shutdown_background();
            notify(Event::Finished(outcome));
        })
        .map_err(|e| format!("couldn't start a worker thread: {e}"))?;
    Ok(Run { stop: tx })
}

/// Longest line kept from a tool's output (longer lines are cut).
const MAX_LINE: usize = 1024;
/// Most stdout lines handled per run (the rest is drained and ignored).
const MAX_LINES: usize = 2000;

/// Cancel-safe, length-capped line reader.
struct LineReader<R> {
    r: BufReader<R>,
    buf: Vec<u8>,
    eof: bool,
}

impl<R: AsyncRead + Unpin> LineReader<R> {
    fn new(r: R) -> Self {
        LineReader {
            r: BufReader::new(r),
            buf: Vec::new(),
            eof: false,
        }
    }

    fn take_line(&mut self) -> String {
        let s = String::from_utf8_lossy(&self.buf)
            .trim_end_matches(['\r', '\n'])
            .to_string();
        self.buf.clear();
        s
    }

    /// The next line, or `None` at end of stream. Dropping the future loses nothing (state lives in `self`).
    async fn next_line(&mut self) -> Option<String> {
        loop {
            if self.eof {
                return None;
            }
            let chunk = match self.r.fill_buf().await {
                Ok(c) if !c.is_empty() => c,
                _ => {
                    self.eof = true;
                    return (!self.buf.is_empty()).then(|| self.take_line());
                }
            };
            let (take, found) = match chunk.iter().position(|&b| b == b'\n') {
                Some(i) => (i + 1, true),
                None => (chunk.len(), false),
            };
            let room = MAX_LINE.saturating_sub(self.buf.len());
            self.buf.extend_from_slice(&chunk[..take.min(room)]);
            self.r.consume(take);
            if found {
                return Some(self.take_line());
            }
        }
    }
}

struct ProcEnd {
    success: bool,
    code: Option<i32>,
    stderr: Vec<String>,
}

async fn kill(child: &mut tokio::process::Child) {
    let _ = child.start_kill();
    let _ = child.wait().await;
}

/// Runs a system tool, feeding each stdout line to `on_line`; kills and reaps it on stop or timeout.
async fn run_process(
    ctx: &Ctx,
    inv: &ping::Invocation,
    on_line: impl FnMut(&str),
) -> Result<ProcEnd, Outcome> {
    run_process_up_to(MAX_LINES, ctx, inv, on_line).await
}

/// Until the run is stopped. (Nothing borrowed comes out, so that it can wait on any thread.)
async fn stopped(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|&v| v).await;
}

async fn run_process_up_to(
    max_lines: usize,
    ctx: &Ctx,
    inv: &ping::Invocation,
    mut on_line: impl FnMut(&str),
) -> Result<ProcEnd, Outcome> {
    let mut cmd = tokio::process::Command::new(&inv.program);
    cmd.args(&inv.args)
        // Never inherit a Bitwarden session key from MyXterm's launch environment (VAULT-102 F10).
        .env_remove("BW_SESSION")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    if inv.c_locale {
        cmd.env("LC_ALL", "C").env("LANG", "C");
    }
    #[cfg(windows)]
    {
        // CREATE_NO_WINDOW: no console window flashes up from a GUI app.
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn_alone().map_err(|e| {
        Outcome::Failed(if e.kind() == std::io::ErrorKind::NotFound {
            format!("{} isn't installed on this computer.", inv.program)
        } else {
            format!("couldn't start {}: {e}", inv.program)
        })
    })?;
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        kill(&mut child).await;
        return Err(Outcome::Failed("no output pipe".into()));
    };
    let mut out = LineReader::new(stdout);
    let mut err = LineReader::new(stderr);
    let (mut out_open, mut err_open) = (true, true);
    let mut stop = ctx.stop.clone();
    let mut lines = 0usize;
    let mut errs = Vec::new();
    while out_open || err_open {
        tokio::select! {
            l = out.next_line(), if out_open => match l {
                Some(l) => {
                    lines += 1;
                    if lines <= max_lines {
                        on_line(&l);
                    }
                }
                None => out_open = false,
            },
            l = err.next_line(), if err_open => match l {
                Some(l) => {
                    if errs.len() < 8 && !l.trim().is_empty() {
                        errs.push(l);
                    }
                }
                None => err_open = false,
            },
            _ = stopped(&mut stop) => {
                kill(&mut child).await;
                return Err(Outcome::Stopped);
            }
            _ = tokio::time::sleep_until(ctx.deadline) => {
                kill(&mut child).await;
                return Err(Outcome::TimedOut);
            }
        }
    }
    let status = tokio::select! {
        s = child.wait() => s.map_err(|e| Outcome::Failed(e.to_string()))?,
        _ = stopped(&mut stop) => {
            kill(&mut child).await;
            return Err(Outcome::Stopped);
        }
        _ = tokio::time::sleep_until(ctx.deadline) => {
            kill(&mut child).await;
            return Err(Outcome::TimedOut);
        }
    };
    Ok(ProcEnd {
        success: status.success(),
        code: status.code(),
        stderr: errs,
    })
}

fn command_line(inv: &ping::Invocation) -> String {
    let prog = std::path::Path::new(&inv.program)
        .file_name()
        .map_or_else(|| inv.program.clone(), |n| n.to_string_lossy().into_owned());
    format!("{prog} {}", inv.args.join(" "))
}

/// Why a tool that printed nothing useful failed.
fn failure(end: &ProcEnd, stdout: &[String]) -> Outcome {
    let msg = end
        .stderr
        .iter()
        .chain(stdout)
        .find(|l| !l.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| match end.code {
            Some(c) => format!("the tool exited with code {c}"),
            None => "the tool was terminated".into(),
        });
    Outcome::Failed(msg)
}

/// Pings `target` with the system `ping`.
pub fn ping(
    target: &str,
    opts: PingOptions,
    notify: impl Fn(Event) + Send + Sync + 'static,
) -> Result<Run, String> {
    let target = validate::target(target)?;
    let opts = opts.clamped();
    spawn("ping", opts.time_limit(), notify, move |ctx| async move {
        let os = Os::current();
        let inv = ping::command(os, &target, opts);
        ctx.emit(Event::Started(command_line(&inv)));
        let mut parser = ping::Parser::new(os);
        let mut tally = ping::Tally::new(opts.count);
        let mut parsed_any = false;
        let mut unparsed: Vec<String> = Vec::new();
        let res = run_process(&ctx, &inv, |l| {
            let line = parser.line(l);
            if line == ping::Line::Other {
                if unparsed.len() < 4 && !l.trim().is_empty() {
                    unparsed.push(l.trim().to_string());
                }
                return;
            }
            parsed_any = true;
            for e in tally.feed(line) {
                ctx.emit(Event::Ping(e));
            }
        })
        .await;
        match res {
            Ok(end) if !parsed_any && !end.success => {
                // Unknown host, no route, no permission …: the tool's own message (header lines skipped).
                let useful: Vec<String> = unparsed
                    .into_iter()
                    .filter(|l| !l.starts_with("PING "))
                    .collect();
                failure(&end, &useful)
            }
            Ok(_) => {
                let (rest, summary) = tally.finish(true);
                for e in rest {
                    ctx.emit(Event::Ping(e));
                }
                ctx.emit(Event::PingSummary(summary));
                Outcome::Done
            }
            Err(o) => {
                let (_, summary) = tally.finish(false);
                if summary.sent > 0 {
                    ctx.emit(Event::PingSummary(summary));
                }
                o
            }
        }
    })
}

/// Checks whether TCP ports on one host accept a connection.
pub fn port_check(
    target: &str,
    ports: &str,
    timeout: Duration,
    notify: impl Fn(Event) + Send + Sync + 'static,
) -> Result<Run, String> {
    let target = validate::target(target)?;
    let ports = validate::ports(ports)?;
    let timeout = timeout.clamp(Duration::from_millis(200), Duration::from_secs(10));
    let limit = port::time_limit(ports.len(), timeout);
    spawn("ports", limit, notify, move |ctx| async move {
        let lookup = tokio::time::timeout(
            dns::LOOKUP_TIMEOUT,
            tokio::net::lookup_host((target.as_str(), 0)),
        );
        let addrs: Vec<SocketAddr> = match ctx.guard(lookup).await {
            Err(o) => return o,
            Ok(Err(_)) => {
                return Outcome::Failed(format!(
                    "the system resolver didn't answer for {target} within {} s",
                    dns::LOOKUP_TIMEOUT.as_secs()
                ));
            }
            Ok(Ok(Err(e))) => return Outcome::Failed(format!("couldn't resolve {target}: {e}")),
            Ok(Ok(Ok(a))) => a.collect(),
        };
        let Some(addr) = addrs
            .iter()
            .find(|a| a.is_ipv4())
            .or_else(|| addrs.first())
            .copied()
        else {
            return Outcome::Failed(format!("{target} has no addresses"));
        };
        if target.ip().is_none() && addrs.iter().any(|a| a.is_ipv4() != addr.is_ipv4()) {
            ctx.emit(Event::Note(format!(
                "{target} has IPv4 and IPv6 addresses; checking {}.",
                addr.ip()
            )));
        }
        ctx.emit(Event::Started(format!(
            "TCP connect to {} \u{00b7} {} port{} \u{00b7} {} at a time \u{00b7} {:.1} s timeout",
            addr.ip(),
            ports.len(),
            if ports.len() == 1 { "" } else { "s" },
            port::CONCURRENCY,
            timeout.as_secs_f64()
        )));
        ctx.emit(Event::PortsPlanned {
            addr: addr.ip(),
            ports: ports.clone(),
        });
        let work = port::for_each_bounded(
            ports,
            port::CONCURRENCY,
            move |p| {
                let mut a = addr;
                a.set_port(p);
                async move {
                    PortResult {
                        port: p,
                        state: port::probe(a, timeout).await,
                    }
                }
            },
            |r| ctx.emit(Event::Port(r)),
        );
        match ctx.guard(work).await {
            Ok(()) => Outcome::Done,
            Err(o) => o,
        }
    })
}

/// Whether each `(host, port)` accepts a TCP connection: [`port::CONCURRENCY`] at a time, nothing is sent, and the
/// connection is closed at once. At most [`port::MAX_HOSTS`].
pub fn hosts_check(
    hosts: Vec<(String, u16)>,
    timeout: Duration,
    notify: impl Fn(Event) + Send + Sync + 'static,
) -> Result<Run, String> {
    if hosts.len() > port::MAX_HOSTS {
        return Err(format!("at most {} hosts at once", port::MAX_HOSTS));
    }
    let timeout = timeout.clamp(Duration::from_millis(200), Duration::from_secs(10));
    let limit = port::hosts_time_limit(hosts.len(), timeout);
    spawn("hosts", limit, notify, move |ctx| async move {
        let work = port::for_each_bounded(
            hosts.into_iter().enumerate().collect(),
            port::CONCURRENCY,
            move |(index, (host, p))| async move {
                let state = port::host_state(&host, p, timeout).await;
                Event::Host { index, state }
            },
            |e| ctx.emit(e),
        );
        match ctx.guard(work).await {
            Ok(()) => Outcome::Done,
            Err(o) => o,
        }
    })
}

/// Resolves `target`'s A and AAAA records through the system resolver.
pub fn dns_lookup(
    target: &str,
    notify: impl Fn(Event) + Send + Sync + 'static,
) -> Result<Run, String> {
    let target = validate::target(target)?;
    spawn(
        "dns",
        dns::LOOKUP_TIMEOUT + Duration::from_secs(2),
        notify,
        move |ctx| async move {
            ctx.emit(Event::Started(format!(
                "System resolver \u{00b7} A and AAAA for {target}"
            )));
            if target.ip().is_some() {
                ctx.emit(Event::Note(format!(
                    "{target} is already an IP address. Reverse (PTR) lookup isn't available yet."
                )));
                return Outcome::Done;
            }
            match ctx.guard(dns::resolve(target.as_str())).await {
                Err(o) => o,
                Ok(Err(e)) => Outcome::Failed(e),
                Ok(Ok(a)) if a.v4.is_empty() && a.v6.is_empty() => {
                    Outcome::Failed(format!("{target} has no A or AAAA records"))
                }
                Ok(Ok(a)) => {
                    ctx.emit(Event::Dns(a));
                    Outcome::Done
                }
            }
        },
    )
}

/// Traces the route to `target` with the system tool (30 hops at most).
pub fn traceroute(
    target: &str,
    resolve_names: bool,
    notify: impl Fn(Event) + Send + Sync + 'static,
) -> Result<Run, String> {
    let target = validate::target(target)?;
    let os = Os::current();
    let Some((inv, format)) = trace::command(os, &target, resolve_names) else {
        return Err(
            "Neither traceroute nor tracepath is installed. Install the \u{201c}traceroute\u{201d} package.".into(),
        );
    };
    spawn(
        "traceroute",
        trace::time_limit(),
        notify,
        move |ctx| async move {
            ctx.emit(Event::Started(command_line(&inv)));
            let mut last_hop: Option<u8> = None;
            let mut hops = 0usize;
            let mut unparsed: Vec<String> = Vec::new();
            let res = run_process(&ctx, &inv, |l| match trace::parse(format, l) {
                Some(h) => {
                    if h.hop.is_none() && last_hop.is_none() {
                        return; // a continuation before any hop: not ours
                    }
                    last_hop = h.hop.or(last_hop);
                    hops += 1;
                    ctx.emit(Event::Hop(h));
                }
                None => {
                    if unparsed.len() < 4 && !l.trim().is_empty() {
                        unparsed.push(l.trim().to_string());
                    }
                }
            })
            .await;
            match res {
                Ok(end) if hops == 0 && !end.success => {
                    let useful: Vec<String> = unparsed
                        .into_iter()
                        .filter(|l| {
                            !l.starts_with("traceroute to") && !l.starts_with("traceroute6 to")
                        })
                        .collect();
                    failure(&end, &useful)
                }
                Ok(_) => Outcome::Done,
                Err(o) => o,
            }
        },
    )
}

/// Sends a Wake-on-LAN magic packet for `mac` to `broadcast` (empty = 255.255.255.255), UDP port 9.
pub fn wake_on_lan(
    mac: &str,
    broadcast: &str,
    notify: impl Fn(Event) + Send + Sync + 'static,
) -> Result<Run, String> {
    let mac = validate::mac(mac)?;
    let bcast = validate::broadcast(broadcast)?;
    spawn(
        "wol",
        Duration::from_secs(5),
        notify,
        move |ctx| async move {
            let to = SocketAddrV4::new(bcast, wol::PORT);
            ctx.emit(Event::Started(format!(
                "Magic packet for {} \u{2192} {to} (UDP)",
                wol::format_mac(&mac)
            )));
            match ctx.guard(wol::send(&mac, to, wol::COPIES)).await {
                Err(o) => o,
                Ok(Err(e)) => Outcome::Failed(e),
                Ok(Ok(())) => {
                    ctx.emit(Event::WolSent {
                        mac: wol::format_mac(&mac),
                        to,
                        copies: wol::COPIES,
                    });
                    Outcome::Done
                }
            }
        },
    )
}

/// Lists this computer's listening ports, with `connections` its connections too, that match `filter`
/// ([`Socket::matches`]). Sends nothing to the network.
pub fn list_sockets(
    filter: &str,
    connections: bool,
    notify: impl Fn(Event) + Send + Sync + 'static,
) -> Result<Run, String> {
    let filter = filter.trim().to_string();
    spawn(
        "sockets",
        Duration::from_secs(20),
        notify,
        move |ctx| async move {
            let found = match Os::current() {
                Os::Mac => sockets_mac(&ctx, connections).await,
                Os::Windows => sockets_windows(&ctx).await,
                Os::Linux => sockets_linux(&ctx),
            };
            let mut found = match found {
                Ok(f) => f,
                Err(o) => return o,
            };
            found.retain(|s| connections || s.remote.is_none());
            let (list, cut) = sockets::tidy(found, &filter);
            ctx.emit(Event::Sockets { list, cut });
            Outcome::Done
        },
    )
}

/// Several lines for each socket; the rest is drained and ignored.
const MAX_SOCKET_LINES: usize = 60_000;

async fn sockets_mac(ctx: &Ctx, connections: bool) -> Result<Vec<Socket>, Outcome> {
    let inv = sockets::lsof(connections);
    ctx.emit(Event::Started(command_line(&inv)));
    let mut p = sockets::Lsof::default();
    let end = run_process_up_to(MAX_SOCKET_LINES, ctx, &inv, |l| p.line(l)).await?;
    p.end_socket();
    // It ends with 1 when nothing was found, and says nothing then.
    if p.found.is_empty() && !end.success && !end.stderr.is_empty() {
        return Err(failure(&end, &[]));
    }
    Ok(p.found)
}

async fn sockets_windows(ctx: &Ctx) -> Result<Vec<Socket>, Outcome> {
    let inv = sockets::netstat();
    ctx.emit(Event::Started(command_line(&inv)));
    let mut found = Vec::new();
    let end = run_process_up_to(MAX_SOCKET_LINES, ctx, &inv, |l| {
        found.extend(sockets::netstat_line(l));
    })
    .await?;
    if found.is_empty() && !end.success {
        return Err(failure(&end, &[]));
    }
    let mut names = std::collections::HashMap::new();
    // Without the names the ports are still worth showing.
    match run_process_up_to(MAX_SOCKET_LINES, ctx, &sockets::tasklist(), |l| {
        names.extend(sockets::tasklist_line(l));
    })
    .await
    {
        Ok(_) | Err(Outcome::Failed(_)) => {}
        Err(o) => return Err(o),
    }
    for s in &mut found {
        s.program = s.pid.and_then(|p| names.get(&p).cloned());
    }
    Ok(found)
}

fn sockets_linux(ctx: &Ctx) -> Result<Vec<Socket>, Outcome> {
    ctx.emit(Event::Started("/proc/net/{tcp,tcp6,udp,udp6}".into()));
    let mut found = Vec::new();
    let mut problem = None;
    for (path, proto) in sockets::PROC_NET {
        match std::fs::read_to_string(path) {
            Ok(text) => found.extend(
                (text.lines())
                    .take(MAX_SOCKET_LINES)
                    .filter_map(|l| sockets::proc_line(proto, l)),
            ),
            // Without IPv6 its files aren't there.
            Err(e) if path.ends_with('6') && e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => problem = Some(format!("{path}: {e}")),
        }
    }
    if let Some(p) = problem.filter(|_| found.is_empty()) {
        return Err(Outcome::Failed(p));
    }
    let late = || tokio::time::Instant::now() >= ctx.deadline;
    // `has_changed` fails when the `Run` was dropped.
    let stopped = || *ctx.stop.borrow() || ctx.stop.has_changed().is_err();
    let who = sockets::owners(std::path::Path::new("/proc"), &|| !stopped() && !late());
    if stopped() {
        return Err(Outcome::Stopped);
    }
    Ok(found
        .into_iter()
        .map(|(inode, mut s)| {
            if let Some((pid, name)) = who.get(&inode) {
                (s.pid, s.program) = (Some(*pid), Some(name.clone()));
            }
            s
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::mpsc;

    /// Runs a tool to completion and returns its events.
    fn collect(
        start: impl FnOnce(Box<dyn Fn(Event) + Send + Sync>) -> Result<Run, String>,
    ) -> Vec<Event> {
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let run = start(Box::new(move |e| {
            let _ = tx.lock().unwrap().send(e);
        }))
        .expect("start");
        let mut events = Vec::new();
        while let Ok(e) = rx.recv_timeout(Duration::from_secs(60)) {
            let last = matches!(e, Event::Finished(_));
            events.push(e);
            if last {
                break;
            }
        }
        drop(run);
        events
    }

    #[test]
    fn invalid_input_never_starts_a_run() {
        assert!(ping("-c1", PingOptions::default(), |_| {}).is_err());
        assert!(ping("a;b", PingOptions::default(), |_| {}).is_err());
        assert!(port_check("127.0.0.1", "1-100", Duration::from_secs(1), |_| {}).is_err());
        assert!(dns_lookup("$(id)", |_| {}).is_err());
        assert!(traceroute("--help", false, |_| {}).is_err());
        assert!(wake_on_lan("nope", "", |_| {}).is_err());
        assert!(wake_on_lan("00:11:22:33:44:55", "2001:db8::1", |_| {}).is_err());
    }

    #[test]
    fn port_check_on_loopback_reports_open_and_closed() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let open = listener.local_addr().unwrap().port();
        let closed = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let spec = format!("{open},{closed}");
        // Windows answers a refused connect only after its SYN retries (~2 s, even on loopback), so a 2 s timeout
        // reported the closed port as filtered there (CI windows-latest). The app's default is 3 s.
        let events = collect(|n| port_check("127.0.0.1", &spec, Duration::from_secs(5), n));
        assert_eq!(
            events.last(),
            Some(&Event::Finished(Outcome::Done)),
            "{events:?}"
        );
        let state = |p: u16| {
            events.iter().find_map(|e| match e {
                Event::Port(r) if r.port == p => Some(r.state.clone()),
                _ => None,
            })
        };
        assert!(
            matches!(state(open), Some(PortState::Open(_))),
            "{events:?}"
        );
        assert_eq!(state(closed), Some(PortState::Closed));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::PortsPlanned { ports, .. } if ports.len() == 2))
        );
        drop(listener);
    }

    #[test]
    fn dns_ip_literal_says_ptr_is_not_available() {
        let events = collect(|n| dns_lookup("192.0.2.1", n));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::Note(n) if n.contains("PTR")))
        );
        assert_eq!(events.last(), Some(&Event::Finished(Outcome::Done)));
    }

    #[test]
    fn dns_localhost() {
        let events = collect(|n| dns_lookup("localhost", n));
        assert!(
            events.iter().any(|e| matches!(e, Event::Dns(_))),
            "{events:?}"
        );
        assert_eq!(events.last(), Some(&Event::Finished(Outcome::Done)));
    }

    #[test]
    fn ping_loopback_if_ping_exists() {
        let os = Os::current();
        let inv = ping::command(
            os,
            &validate::target("127.0.0.1").unwrap(),
            PingOptions::default(),
        );
        let on_path = |name: &str| {
            std::env::var_os("PATH")
                .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()))
        };
        let exists = std::path::Path::new(&inv.program).is_file() || on_path(&inv.program);
        if !exists {
            eprintln!("skipped: no system ping at {}", inv.program);
            return;
        }
        let opts = PingOptions {
            count: 2,
            wait_ms: 1000,
        };
        let events = collect(|n| ping("127.0.0.1", opts, n));
        match events.last() {
            Some(Event::Finished(Outcome::Done)) => {
                let replies = events
                    .iter()
                    .filter(|e| matches!(e, Event::Ping(PingEvent::Reply(_))))
                    .count();
                let summary = events.iter().find_map(|e| match e {
                    Event::PingSummary(s) => Some(s.clone()),
                    _ => None,
                });
                assert_eq!(replies, 2, "{events:?}");
                assert_eq!(summary.map(|s| (s.sent, s.received)), Some((2, 2)));
            }
            // Containers without ICMP permission: the tool's own message, not a hang.
            Some(Event::Finished(Outcome::Failed(m))) => {
                eprintln!("skipped: ping failed here: {m}")
            }
            other => panic!("unexpected end: {other:?} in {events:?}"),
        }
    }

    #[test]
    fn ping_unknown_host_fails_with_the_tools_message() {
        if Os::current() != Os::Mac {
            eprintln!(
                "skipped: checked on macOS only (resolver behaviour differs in CI containers)"
            );
            return;
        }
        let events = collect(|n| ping("nonexistent.invalid", PingOptions::default(), n));
        match events.last() {
            Some(Event::Finished(Outcome::Failed(m))) => assert!(m.contains("resolve"), "{m}"),
            other => panic!("unexpected end: {other:?} in {events:?}"),
        }
    }

    #[test]
    fn traceroute_loopback_if_installed() {
        let t = validate::target("127.0.0.1").unwrap();
        let Some((inv, _)) = trace::command(Os::current(), &t, false) else {
            eprintln!("skipped: no traceroute/tracepath installed");
            return;
        };
        if !std::path::Path::new(&inv.program).is_file() {
            eprintln!("skipped: {} not found", inv.program);
            return;
        }
        let events = collect(|n| traceroute("127.0.0.1", false, n));
        match events.last() {
            Some(Event::Finished(Outcome::Done)) => {
                let first = events.iter().find_map(|e| match e {
                    Event::Hop(h) => Some(h.clone()),
                    _ => None,
                });
                let first = first.expect("a hop");
                assert_eq!(first.hop, Some(1));
                assert_eq!(first.ip, Some(IpAddr::from([127, 0, 0, 1])), "{events:?}");
            }
            Some(Event::Finished(Outcome::Failed(m))) => {
                eprintln!("skipped: traceroute failed here: {m}")
            }
            other => panic!("unexpected end: {other:?} in {events:?}"),
        }
    }

    #[test]
    fn stopping_a_ping_kills_it_quickly() {
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let opts = PingOptions {
            count: 100,
            wait_ms: 1000,
        };
        let run = ping("127.0.0.1", opts, move |e| {
            let _ = tx.lock().unwrap().send(e);
        })
        .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let t0 = std::time::Instant::now();
        run.stop();
        let end = loop {
            match rx.recv_timeout(Duration::from_secs(5)) {
                Ok(Event::Finished(o)) => break o,
                Ok(_) => {}
                Err(e) => panic!("no Finished event: {e}"),
            }
        };
        assert!(t0.elapsed() < Duration::from_secs(3));
        // Stopped normally; Failed only where the machine has no usable ping.
        assert!(
            matches!(end, Outcome::Stopped | Outcome::Failed(_)),
            "{end:?}"
        );
    }

    #[test]
    fn line_reader_caps_long_lines_and_survives_cancellation() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let long = "x".repeat(5000);
            let data = format!("one\r\n{long}\nlast");
            let mut r = LineReader::new(data.as_bytes());
            assert_eq!(r.next_line().await.as_deref(), Some("one"));
            assert_eq!(r.next_line().await.map(|l| l.len()), Some(MAX_LINE));
            assert_eq!(r.next_line().await.as_deref(), Some("last"));
            assert_eq!(r.next_line().await, None);
        });
    }

    /// The real thing on the system the test runs on: this process's own port, by its number.
    #[test]
    fn this_programs_own_port_is_listed_with_its_name() {
        let own = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = own.local_addr().unwrap().port();
        let events = collect(|n| list_sockets(&port.to_string(), false, n));
        assert_eq!(events.last(), Some(&Event::Finished(Outcome::Done)));
        let Some(Event::Sockets { list, cut: false }) = events.iter().rev().nth(1) else {
            panic!("{events:?}");
        };
        let s = (list.iter())
            .find(|s| s.port == port && s.pid == Some(std::process::id()))
            .unwrap_or_else(|| panic!("{list:?}"));
        assert_eq!(s.addr, "127.0.0.1".parse::<IpAddr>().unwrap());
        assert!(s.remote.is_none() && s.program.is_some(), "{s:?}");
    }
}
