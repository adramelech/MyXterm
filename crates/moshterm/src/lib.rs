//! Tabs of the Mosh-compatible client (PROTO-112, ADR-0022). `myxterm-mosh` speaks the protocol; this joins it to the
//! built-in SSH engine, a UDP socket and a terminal session. No UI: the pane reads [`Live`].
//!
//! ```text
//!  session reader thread                                             session writer thread    UI thread
//!  connect(): SSH sign-in, start mosh-server, first UDP answer
//!  read():    UDP ─▶ Client ─▶ Grid::picture (never returns bytes)    Client::keys ◀── keys    Live::state
//! ```
//!
//! - One task per tab on the shared runtime's reactor; it sleeps until a packet, a key or the next time something is
//!   due. Only fresh packets from the address SSH reached matter.
//! - `read` returns only at the end. So a file transfer (ZMODEM), the session log, a recording and the folder the shell
//!   reports, which all look at bytes, see nothing of such a tab.
//! - SSH ends when the first UDP answer is there, or after 60 s: a server nobody calls is gone then too.

#![deny(unsafe_code)]

mod clock;
mod draw;
mod net;
mod route;
mod run;

use myxterm_mosh::start::{self, Ports, StartError};
use myxterm_mosh::{Client, End, Health, Millis, SILENT};
use myxterm_ssh::timeline::Recorder;
use myxterm_ssh::{ChannelEvent, Connection, HopLabel};
use myxterm_sshterm::{Step, Target, UiBroker};
use myxterm_terminal::{Stream, StreamSpec};
use net::Net;
use run::{Core, Reader, Writer};
use std::io::{self, ErrorKind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;
use zeroize::Zeroizing;

/// Whether the server's side is built in: never in what we ship. The program asserts it.
pub use myxterm_mosh::FAKE_SERVER;
pub use myxterm_mosh::start::{PROGRAM, Ports as UdpPorts};
pub use run::end_all;

/// For the start command to say something.
const START: Duration = Duration::from_secs(20);
/// For the first packet: a server that nobody called ends by itself after this time (W 8).
const FIRST: Duration = Duration::from_secs(60);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What the session says about the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    /// `mosh-server`, or a path on the host.
    pub server: String,
    pub ports: Ports,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            server: PROGRAM.into(),
            ports: Ports::default(),
        }
    }
}

/// Why no session came up, beside what SSH itself reports. The pane has its own words for each.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    /// UDP can't go through a jump host or a proxy.
    NotDirect,
    /// The path of mosh-server has characters that can't be used.
    BadProgram,
    NotInstalled,
    /// The host's words.
    NoUtf8(String),
    /// The host's words.
    Failed(String),
    /// What the host answered isn't what a mosh-server says.
    Strange,
    /// Nothing came back over UDP; mosh-server waited on this port.
    NoUdp(u16),
    /// This computer: no socket, no address.
    Here(String),
}

impl std::fmt::Display for Why {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Why::NotDirect => f.write_str(
                "Mosh sends UDP straight to the host, and UDP can't go through a jump host or proxy.",
            ),
            Why::BadProgram => f.write_str(
                "The path of mosh-server can't have quotes, backslashes or exclamation marks.",
            ),
            Why::NotInstalled => f.write_str("mosh-server isn't installed on the host."),
            Why::NoUtf8(t) => write!(f, "mosh-server needs a UTF-8 locale on the host: {t}"),
            Why::Failed(t) if t.is_empty() => f.write_str("mosh-server ended without a word."),
            Why::Failed(t) => write!(f, "mosh-server didn't start: {t}"),
            Why::Strange => f.write_str("The host's answer isn't one of a mosh-server."),
            Why::NoUdp(port) => write!(
                f,
                "mosh-server started, but no answer came over UDP port {port}. A firewall may block it."
            ),
            Why::Here(t) => write!(f, "Couldn't open a UDP socket: {t}"),
        }
    }
}

/// Where the server runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Server {
    pub address: std::net::SocketAddr,
    /// Its process, to be read by a person. Never used to end it.
    pub pid: Option<u32>,
}

/// What a pane shows about the session. Asked for whenever it is drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// SSH, or waiting for the first UDP answer.
    Starting,
    Live {
        round_trip: Option<Duration>,
    },
    /// Input wasn't confirmed for so long. No keys are taken.
    NotConfirmed(Duration),
    /// Nothing was heard for so long. No keys are taken.
    Silent(Duration),
    Ended,
}

/// Input that arrived only after a long time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Late {
    pub bytes: usize,
    pub ago: Duration,
}

#[derive(Default)]
struct Shown {
    /// The kind of state, and since when it counts.
    state: Option<(Kind, Millis)>,
    round_trip: Option<Duration>,
    heard: Millis,
    server: Option<Server>,
    why: Option<Why>,
    late: Option<Late>,
    /// Bytes that wait for a yes, and since when.
    waits: Option<(usize, Millis)>,
    dropped: u64,
    /// Bytes of a paste that are still here, and of all of it.
    sending: usize,
    paste: usize,
    cut: Option<Cut>,
}

/// A paste that an outage ended. The rest is gone: nothing is sent later by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cut {
    /// Bytes that went out. The last of them may not have arrived.
    pub sent: usize,
    pub of: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Live,
    NotConfirmed,
    Silent,
    Ended,
}

/// The session as its pane sees it. `changed` is called from the session's threads, once for each change of the kind
/// of state or news; ages grow by themselves, so a pane that shows one draws itself every second.
pub struct Live {
    shown: Mutex<Shown>,
    core: Mutex<Weak<Core>>,
    ask_before_late: AtomicBool,
    changed: Box<dyn Fn() + Send + Sync>,
}

/// More unsent input than this is a paste, not typing.
const PASTE: usize = 1024;

impl Live {
    pub fn new(changed: impl Fn() + Send + Sync + 'static) -> Arc<Live> {
        Arc::new(Live {
            shown: Mutex::default(),
            core: Mutex::default(),
            ask_before_late: AtomicBool::new(false),
            changed: Box::new(changed),
        })
    }

    pub fn state(&self) -> State {
        let s = lock(&self.shown);
        let Some((kind, since)) = s.state else {
            return State::Starting;
        };
        let now = clock::now().0;
        let age = Duration::from_millis(now.saturating_sub(since.0));
        // After a sleep the session's own thread may not have looked yet.
        let quiet = now.saturating_sub(s.heard.0);
        if matches!(kind, Kind::Live | Kind::NotConfirmed) && quiet >= SILENT {
            return State::Silent(Duration::from_millis(quiet));
        }
        match kind {
            Kind::Live => State::Live {
                round_trip: s.round_trip,
            },
            Kind::NotConfirmed => State::NotConfirmed(age),
            Kind::Silent => State::Silent(age),
            Kind::Ended => State::Ended,
        }
    }

    pub fn server(&self) -> Option<Server> {
        lock(&self.shown).server
    }

    /// Why it never came up.
    pub fn why(&self) -> Option<Why> {
        lock(&self.shown).why.clone()
    }

    /// Input that was delivered late, once.
    pub fn take_late(&self) -> Option<Late> {
        lock(&self.shown).late.take()
    }

    /// Whether input from before a gap of more than 30 seconds waits for [`Live::send_late`] instead of going out when
    /// the host is back: for production.
    pub fn ask_before_late(&self, ask: bool) {
        self.ask_before_late.store(ask, Ordering::Release);
    }

    fn asks(&self) -> bool {
        self.ask_before_late.load(Ordering::Acquire)
    }

    /// The host is back and didn't get this input. It goes out only after [`Live::send_late`]; ending the session keeps
    /// it here.
    pub fn waits_for_yes(&self) -> Option<Late> {
        let s = lock(&self.shown);
        let (bytes, since) = s.waits?;
        let ago = Duration::from_millis(clock::now().0.saturating_sub(since.0));
        Some(Late { bytes, ago })
    }

    /// The yes. `false`: nothing waited any more.
    pub fn send_late(&self) -> bool {
        lock(&self.shown).waits = None;
        let core = lock(&self.core).upgrade();
        core.is_some_and(|c| c.send_late())
    }

    fn waits(&self, w: Option<(usize, Duration)>, now: Millis) -> bool {
        let w = w.map(|(n, ago)| (n, Millis(now.0.saturating_sub(ago.as_millis() as u64))));
        let mut s = lock(&self.shown);
        std::mem::replace(&mut s.waits, w).is_some() != w.is_some()
    }

    /// Bytes of input that weren't taken since the last call.
    pub fn take_dropped(&self) -> u64 {
        std::mem::take(&mut lock(&self.shown).dropped)
    }

    /// Bytes of a paste that haven't gone out yet. Keys typed now would come after them.
    pub fn sending(&self) -> Option<usize> {
        Some(lock(&self.shown).sending).filter(|n| *n > 0)
    }

    /// Stops that paste: what no packet has had yet is forgotten. Returns how many bytes that was.
    pub fn stop_sending(&self) -> usize {
        let core = lock(&self.core).upgrade();
        core.map_or(0, |c| c.stop_sending())
    }

    /// A paste that an outage ended, once.
    pub fn take_cut(&self) -> Option<Cut> {
        lock(&self.shown).cut.take()
    }

    /// So much input is about to be handed over.
    fn begins(&self, n: usize) {
        let mut s = lock(&self.shown);
        if s.sending > 0 || n > PASTE {
            s.paste = s.sending + n;
        }
    }

    /// So much of it hasn't gone out. Returns whether the pane has to know now.
    fn unsent(&self, n: usize) -> bool {
        let mut s = lock(&self.shown);
        let was = s.sending;
        s.sending = if n > PASTE { n } else { 0 };
        if s.sending == 0 {
            s.paste = 0;
        }
        (was > 0) != (s.sending > 0)
    }

    /// So much of it never will.
    fn lost(&self, n: usize) {
        let mut s = lock(&self.shown);
        if s.paste > 0 {
            let of = s.paste;
            s.cut = Some(Cut {
                sent: of.saturating_sub(n),
                of,
            });
        } else {
            s.dropped += n as u64;
        }
        (s.sending, s.paste) = (0, 0);
    }

    /// Calls the pane if there is something new. Never with a lock held.
    fn tell(&self, news: bool) {
        if news {
            (self.changed)();
        }
    }

    fn change(&self, f: impl FnOnce(&mut Shown) -> bool) {
        let news = f(&mut lock(&self.shown));
        self.tell(news);
    }

    fn health(&self, h: &Health, now: Millis, heard: Millis) -> bool {
        let since = |d: &Duration| Millis(now.0.saturating_sub(d.as_millis() as u64));
        let (state, round_trip) = match h {
            Health::Starting(_) => return false,
            Health::Live { round_trip } => ((Kind::Live, now), *round_trip),
            Health::NotConfirmed(d) => ((Kind::NotConfirmed, since(d)), None),
            Health::Silent(d) => ((Kind::Silent, since(d)), None),
            Health::Ended(_) => ((Kind::Ended, now), None),
        };
        let mut s = lock(&self.shown);
        let same = s.state.is_some_and(|(k, _)| k == state.0);
        s.state = Some(state);
        s.heard = heard;
        s.round_trip = round_trip.or(s.round_trip);
        !same
    }
}

/// The stream of one tab. `initial` is the pane's size. The broker is the SSH tab's own: the same host-key check, the
/// same sign-in card.
pub fn stream_spec(
    target: &Target,
    options: Options,
    broker: Arc<UiBroker>,
    initial: (u16, u16),
    live: Arc<Live>,
) -> StreamSpec {
    let direct = target.jumps.is_empty() && target.proxy.is_none();
    let config = target.connect_config();
    let label = HopLabel {
        index: 0,
        count: 1,
        host: target.hop.host.clone(),
        port: target.hop.port,
        user: target.hop.user.clone(),
    };
    StreamSpec {
        // Our own lines would stand in a screen that belongs to the host.
        connecting: None,
        connect: Box::new(move || {
            let give_up = |why: Why| {
                let e = io::Error::other(why.to_string());
                live.change(|s| {
                    s.why = Some(why);
                    s.state = Some((Kind::Ended, clock::now()));
                    true
                });
                e
            };
            if !direct {
                return Err(give_up(Why::NotDirect));
            }
            let command = start::command(&options.server, options.ports)
                .map_err(|_| give_up(Why::BadProgram))?;
            let rt = myxterm_sshterm::runtime()?;
            let opened = rt.block_on(async {
                let gone =
                    || io::Error::new(ErrorKind::Interrupted, "cancelled: the tab was closed");
                tokio::select! {
                    r = open(config, &command, &options, &broker, label, initial, &live) => r,
                    () = broker.pane_closed() => Err(Fail::Io(gone())),
                }
            });
            let reader = opened.map_err(|f| match f {
                Fail::Io(e) => {
                    live.change(|s| {
                        s.state = Some((Kind::Ended, clock::now()));
                        true
                    });
                    e
                }
                Fail::Why(w) => give_up(w),
            })?;
            let core = reader.core.clone();
            Ok(Stream {
                reader: Box::new(reader),
                writer: Box::new(Writer(core.clone())),
                control: core,
                banner: None,
            })
        }),
    }
}

enum Fail {
    Io(io::Error),
    Why(Why),
}

/// SSH sign-in, the server's start and the first answer over UDP.
async fn open(
    config: myxterm_ssh::ConnectConfig,
    command: &str,
    options: &Options,
    broker: &Arc<UiBroker>,
    label: HopLabel,
    initial: (u16, u16),
    live: &Arc<Live>,
) -> Result<Reader, Fail> {
    let recorder = Recorder::new();
    broker.timeline(&recorder);
    let conn = myxterm_ssh::connect_recorded(config, broker.clone(), recorder)
        .await
        .map_err(|e| {
            broker.failed(&e);
            Fail::Io(io::Error::other(e.to_string()))
        })?;
    broker.progress(label, Step::OpeningShell);
    let started = tokio::time::timeout(START, start_server(&conn, command, options.ports)).await;
    // The sign-in is over either way: the pane's card goes, a password to remember is kept.
    broker.connected(&conn);
    let started = started.map_err(|_| Fail::Why(Why::Failed("no answer in 20 s".into())))??;
    let address = conn.hops().last().and_then(|h| h.peer_addr);
    let address =
        address.ok_or_else(|| Fail::Why(Why::Here("the host's address isn't known".into())))?;
    let now = clock::now();
    let net =
        Net::new(address, started.port, now).map_err(|e| Fail::Why(Why::Here(e.to_string())))?;
    let server = Server {
        address: net.peer(),
        pid: started.pid,
    };
    live.change(|s| {
        s.server = Some(server);
        true
    });
    let client = Client::new(started.key, initial.0, initial.1, now);
    // From here on the server is told to end, whichever way this goes wrong: also when the pane is closed meanwhile.
    let core = Core::new(client, live.clone());
    let mut reader = Reader::new(core, net, tokio::runtime::Handle::current());
    let first = tokio::time::timeout(FIRST, reader.first()).await;
    // Whatever comes now, SSH isn't needed any more.
    drop(conn);
    match first {
        Ok(None) => Ok(reader),
        Ok(Some(_)) => Err(Fail::Why(Why::Strange)),
        Err(_) => Err(Fail::Why(Why::NoUdp(started.port))),
    }
}

/// Runs the start command and reads its answer.
async fn start_server(
    conn: &Connection,
    command: &str,
    ports: Ports,
) -> Result<start::Started, Fail> {
    let io = |e: myxterm_ssh::Error| Fail::Io(io::Error::other(e.to_string()));
    let mut exec = conn.exec_command(command).await.map_err(|f| io(f.error))?;
    // It holds the key: wiped when it goes, and never moved to a larger place.
    let answer = || Zeroizing::new(Vec::with_capacity(start::MAX_ANSWER));
    let (mut out, mut err, mut code) = (answer(), answer(), None);
    while let Some(event) = exec.recv().await {
        let (to, bytes) = match event {
            ChannelEvent::Data(b) => (&mut out, b),
            ChannelEvent::Stderr(b) => (&mut err, b),
            ChannelEvent::ExitStatus(c) => {
                code = Some(c);
                continue;
            }
            _ => continue,
        };
        let room = start::MAX_ANSWER.saturating_sub(to.len());
        to.extend_from_slice(&bytes[..bytes.len().min(room)]);
    }
    start::answer(&out, &err, code, ports).map_err(|e| {
        Fail::Why(match e {
            StartError::NotInstalled => Why::NotInstalled,
            StartError::NoUtf8(t) => Why::NoUtf8(t),
            StartError::Failed(t) => Why::Failed(t),
            StartError::Strange => Why::Strange,
        })
    })
}

impl Options {
    /// Whether `server` can be a path of mosh-server.
    pub fn usable(&self) -> bool {
        start::command(&self.server, self.ports).is_ok()
    }
}

/// The words for an end, and its kind.
fn end_of(end: End) -> Option<io::Error> {
    use myxterm_terminal::end::{EndKind, ended};
    match end {
        End::ByUs(_) => None,
        End::ByHost => Some(ended(EndKind::Exited, "the remote shell ended")),
        End::Broken => Some(ended(
            EndKind::Failed,
            "the host sent what isn't part of a Mosh session",
        )),
        End::UsedUp => Some(ended(EndKind::Failed, "the session's key is used up")),
    }
}

#[cfg(test)]
mod tests;
