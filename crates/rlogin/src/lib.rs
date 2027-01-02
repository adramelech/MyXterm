//! MyXterm's rlogin and rsh client (PROTO-101).
//!
//! Both protocols are **cleartext and prove nothing**: everybody on the way can read and change everything, and the server
//! believes the user name this side states. They exist here for old Unix systems and console servers that offer nothing
//! else; the UI must say so on every such tab.
//!
//! - **rlogin** ([`login`], port 513): a terminal. The server asks for the window size with an urgent byte, which the
//!   reader waits for together with the data ([`Size`]).
//! - **rsh** ([`shell`], port 514): the output of one command. Nothing ever listens here, so errors come with the output.
//!   There is no way to send a signal, no exit status and no input: the sending side is closed right after the command.
//!
//! Servers want a client port below 1024. Where the system lets everybody use one (Windows, macOS), it is used; never with
//! more rights than the program has.

#![deny(unsafe_code)] // Allowed once: `select` in ready.rs, on macOS and iOS.

pub mod protocol;
mod ready;
mod urgent;

use protocol::{Guard, Lines};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Until the server's first byte: some look up the name of this computer first.
const ANSWER: Duration = Duration::from_secs(20);
/// The same where somebody else opens the way first, signing in to a server.
const ANSWER_OVER: Duration = Duration::from_secs(75);

/// When the window size is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Size {
    /// When the server asks (RFC 1282), then on every change.
    #[default]
    Asked,
    /// At the start and on every change. For ways that lose the server's question: through SSH, some firewalls.
    AtStart,
    /// A server that isn't a real rlogind would take it as typed text.
    Never,
}

impl Size {
    /// Without a choice of the person's. `direct`: straight over TCP, where the server's question can come through. On
    /// Windows nobody has seen it arrive yet, and a terminal that stays at 80x24 would be worse than a size too many.
    pub fn usual(direct: bool) -> Size {
        match direct && !cfg!(windows) {
            true => Size::Asked,
            false => Size::AtStart,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub host: String,
    pub port: u16,
    /// The user on the server.
    pub user: String,
    /// The name this side gives for itself. Never taken from this computer by the crate.
    pub local_user: String,
    pub connect_timeout: Duration,
}

/// Why a connection didn't come to be.
#[derive(Debug)]
pub enum Error {
    /// Nothing was sent.
    Bad(protocol::Bad),
    Io(io::Error),
    /// The server ended it before the first byte: it doesn't take ports from 1024 on, or doesn't trust this computer and
    /// name. `low_port`: whether a port below 1024 was used.
    ClosedAtOnce {
        low_port: bool,
    },
    /// Its words, without control characters; may be empty.
    Refused {
        said: String,
        low_port: bool,
    },
    NoAnswer,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Bad(b) => b.fmt(f),
            Error::Io(e) => e.fmt(f),
            Error::ClosedAtOnce { .. } => f.write_str("the server closed the connection at once"),
            Error::Refused { said, .. } => write!(f, "the server refused: {said}"),
            Error::NoAnswer => f.write_str("the server took the connection but doesn't answer"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Error {
        Error::Io(e)
    }
}

impl From<protocol::Bad> for Error {
    fn from(b: protocol::Bad) -> Error {
        Error::Bad(b)
    }
}

/// What a [`Transport`] can do besides reading and writing. Shared between threads.
pub trait Line: Send + Sync {
    /// Bounds blocking reads (`None` = block); a read that ran out of time ends with `TimedOut` or `WouldBlock`.
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()>;
    /// Nothing more will be written. Where dropping the writer says it, there is nothing to do.
    fn end_input(&self) {}
    /// Ends the connection; a blocked read returns. Never blocks.
    fn close(&self);
}

/// An open byte stream to the server that is not a socket of ours, e.g. a channel of an SSH connection.
pub struct Transport {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    pub line: Box<dyn Line>,
}

pub struct Connection {
    pub reader: Reader,
    pub writer: Writer,
    pub control: Control,
    /// The address on the other end; `None` where somebody else connects.
    pub peer: Option<SocketAddr>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct Shared {
    /// `None` once the sending side is closed. Everything is written whole under this lock, a size too.
    out: Mutex<Option<Box<dyn Write + Send>>>,
    size: Mutex<(u16, u16)>,
    /// The server wants sizes.
    wants_size: AtomicBool,
    /// Typed bytes that were left out ([`Guard`]) and not yet told.
    left_out: AtomicU64,
}

impl Shared {
    fn send_size(&self) -> io::Result<()> {
        if !self.wants_size.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut out = lock(&self.out);
        let (cols, rows) = *lock(&self.size);
        match out.as_mut() {
            Some(w) => w.write_all(&protocol::window_size(cols, rows)),
            None => Ok(()),
        }
    }
}

/// A terminal on the server. Blocks: call it off the UI thread.
pub fn login(cfg: &Config, term: &str, size: Size, grid: (u16, u16)) -> Result<Connection, Error> {
    let hello = protocol::login_greeting(&cfg.local_user, &cfg.user, term)?;
    let (sock, low_port) = dial(cfg)?;
    let peer = sock.peer_addr().ok();
    let mut c = start(socket(sock)?, &hello, low_port, Some((size, grid)), ANSWER)?;
    c.peer = peer;
    Ok(c)
}

/// One command, its output and errors. Blocks: call it off the UI thread.
pub fn shell(cfg: &Config, command: &[u8]) -> Result<Connection, Error> {
    let hello = protocol::shell_greeting(&cfg.local_user, &cfg.user, command)?;
    let (sock, low_port) = dial(cfg)?;
    let peer = sock.peer_addr().ok();
    let mut c = start(socket(sock)?, &hello, low_port, None, ANSWER)?;
    c.peer = peer;
    Ok(c)
}

/// [`login`] over a stream that somebody else opened. The server's question for the size doesn't come through one.
pub fn login_over(
    t: Transport,
    cfg: &Config,
    term: &str,
    size: Size,
    grid: (u16, u16),
) -> Result<Connection, Error> {
    let hello = protocol::login_greeting(&cfg.local_user, &cfg.user, term)?;
    start(t, &hello, false, Some((size, grid)), ANSWER_OVER)
}

/// [`shell`] over a stream that somebody else opened.
pub fn shell_over(t: Transport, cfg: &Config, command: &[u8]) -> Result<Connection, Error> {
    let hello = protocol::shell_greeting(&cfg.local_user, &cfg.user, command)?;
    start(t, &hello, false, None, ANSWER_OVER)
}

fn socket(sock: TcpStream) -> io::Result<Transport> {
    sock.set_nodelay(true)?;
    let end = Arc::new(urgent::Socket::new(sock.try_clone()?));
    Ok(Transport {
        reader: Box::new(urgent::Bytes(end.clone())),
        writer: Box::new(sock),
        line: Box::new(urgent::End(end)),
    })
}

/// Connects from a port below 1024 if this program may have one; whether it did.
fn dial(cfg: &Config) -> io::Result<(TcpStream, bool)> {
    let host = cfg.host.trim();
    if host.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "no host given"));
    }
    let mut last = io::Error::new(io::ErrorKind::NotFound, format!("{host} has no address"));
    for to in (host, cfg.port).to_socket_addrs()? {
        match from_low_port(&to, cfg.connect_timeout) {
            Ok(Some(s)) => return Ok((s, true)),
            Ok(None) => match TcpStream::connect_timeout(&to, cfg.connect_timeout) {
                Ok(s) => return Ok((s, false)),
                Err(e) => last = e,
            },
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Ports below 1024 that programs of this computer listen on: VMware, rndc, FTP and Telnet over TLS, mail. The port stays
/// taken for as long as the tab is open, and such a program couldn't start meanwhile.
const LISTENERS: [u16; 11] = [901, 902, 903, 912, 953, 989, 990, 992, 993, 994, 995];

/// The ports to connect from, beginning with the `from`th.
fn low_ports(from: u16) -> impl Iterator<Item = u16> {
    const FIRST: u16 = 900;
    const COUNT: u16 = 1024 - FIRST;
    (0..COUNT)
        .map(move |i| FIRST + (from % COUNT + i) % COUNT)
        .filter(|p| !LISTENERS.contains(p))
}

/// `None`: no such port is to be had.
fn from_low_port(to: &SocketAddr, wait: Duration) -> io::Result<Option<TcpStream>> {
    use socket2::{Domain, Protocol, SockAddr, Socket, Type};
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let from = u16::try_from((nanos / 1000) % 1000).unwrap_or(0);
    let mut refused = 0;
    for port in low_ports(from) {
        // The wildcard address: macOS lets ordinary programs have low ports only there.
        let any: SocketAddr = if to.is_ipv4() {
            (std::net::Ipv4Addr::UNSPECIFIED, port).into()
        } else {
            (std::net::Ipv6Addr::UNSPECIFIED, port).into()
        };
        let s = Socket::new(Domain::for_address(*to), Type::STREAM, Some(Protocol::TCP))?;
        match s.bind(&SockAddr::from(any)) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                // Windows keeps some ranges for itself; elsewhere one refusal speaks for all.
                refused += 1;
                if refused > 3 || cfg!(not(windows)) {
                    return Ok(None);
                }
                continue;
            }
            Err(_) => continue,
        }
        match s.connect_timeout(&SockAddr::from(*to), wait) {
            Ok(()) => return Ok(Some(s.into())),
            // The same two ends were connected a moment ago.
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::AddrInUse | io::ErrorKind::AddrNotAvailable
                ) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(None)
}

/// Sends the greeting and waits for the server's answer. `term`: a terminal, with its size; else a command.
fn start(
    mut t: Transport,
    hello: &[u8],
    low_port: bool,
    term: Option<(Size, (u16, u16))>,
    answer: Duration,
) -> Result<Connection, Error> {
    t.writer.write_all(hello)?;
    t.writer.flush()?;
    let mut writer = Some(t.writer);
    if term.is_none() {
        // Dropped, not only shut: a pipe to ssh has no other end of input.
        writer = None;
        t.line.end_input();
    }
    let until = Instant::now() + answer;
    t.line.set_read_timeout(Some(answer))?;
    let mut first = [0u8; 1];
    // An urgent byte overtakes the data: rlogind's question often comes before its first byte is read.
    let mut asked = false;
    loop {
        match t.reader.read(&mut first) {
            Ok(0) => return Err(Error::ClosedAtOnce { low_port }),
            Ok(_) => break,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) if timed_out(&e) && Instant::now() < until => {}
            Err(e) if timed_out(&e) => return Err(Error::NoAnswer),
            // They are no answer: a server that sends only these doesn't hold this step longer than a silent one.
            Err(e) if urgent_byte(&e).is_some() && Instant::now() >= until => {
                return Err(Error::NoAnswer);
            }
            Err(e) if urgent_byte(&e).is_some() => {
                asked |= urgent_byte(&e) == Some(protocol::ASK_SIZE);
            }
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {
                return Err(Error::ClosedAtOnce { low_port });
            }
            Err(e) => return Err(e.into()),
        }
    }
    if first[0] != 0 {
        // rsh says 1 and then why; anything else is no answer of these protocols, but its text may help.
        let mut said = if first[0] == 1 {
            Vec::new()
        } else {
            first.to_vec()
        };
        let until = Instant::now() + Duration::from_secs(2);
        let mut buf = [0u8; 256];
        while said.len() < protocol::MAX_REFUSAL && Instant::now() < until {
            t.line.set_read_timeout(Some(Duration::from_millis(500)))?;
            match t.reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => said.extend_from_slice(&buf[..n]),
                Err(e)
                    if timed_out(&e)
                        || e.kind() == io::ErrorKind::Interrupted
                        || urgent_byte(&e).is_some() => {}
                Err(_) => break,
            }
        }
        t.line.close();
        return Err(Error::Refused {
            said: protocol::refusal(&said),
            low_port,
        });
    }
    t.line.set_read_timeout(None)?;
    let shared = Arc::new(Shared {
        out: Mutex::new(writer),
        size: Mutex::new(term.map_or((80, 24), |t| t.1)),
        wants_size: AtomicBool::new(match term {
            Some((Size::AtStart, _)) => true,
            Some((Size::Asked, _)) => asked,
            Some((Size::Never, _)) | None => false,
        }),
        left_out: AtomicU64::new(0),
    });
    shared.send_size()?;
    Ok(Connection {
        reader: Reader {
            from: t.reader,
            shared: shared.clone(),
            asked: matches!(term, Some((Size::Asked, _))),
            lines: term.is_none().then(Lines::default),
            ready: Vec::new(),
            at: 0,
        },
        writer: Writer {
            shared: shared.clone(),
            guard: Guard::default(),
            buf: Vec::with_capacity(1024),
        },
        control: Control {
            line: t.line,
            shared,
        },
        peer: None,
    })
}

fn timed_out(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    )
}

/// An urgent byte came instead of data.
#[derive(Debug)]
struct Urgent(u8);

impl std::fmt::Display for Urgent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "an urgent byte: {:#x}", self.0)
    }
}

impl std::error::Error for Urgent {}

/// The error a [`Transport`]'s reader gives for urgent byte `b`.
pub fn urgent(b: u8) -> io::Error {
    io::Error::other(Urgent(b))
}

fn urgent_byte(e: &io::Error) -> Option<u8> {
    e.get_ref()?.downcast_ref::<Urgent>().map(|u| u.0)
}

/// What the terminal shows.
pub struct Reader {
    from: Box<dyn Read + Send>,
    shared: Arc<Shared>,
    /// The size is sent when the server asks.
    asked: bool,
    /// A command's output.
    lines: Option<Lines>,
    /// Shown before anything more is read.
    ready: Vec<u8>,
    at: usize,
}

impl Reader {
    fn show_ready(&mut self, buf: &mut [u8]) -> usize {
        let rest = &self.ready[self.at..];
        let n = rest.len().min(buf.len());
        buf[..n].copy_from_slice(&rest[..n]);
        self.at += n;
        if self.at == self.ready.len() {
            self.ready.clear();
            self.at = 0;
        }
        n
    }
}

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if self.at < self.ready.len() {
                return Ok(self.show_ready(buf));
            }
            let n = match self.from.read(buf) {
                Ok(n) => n,
                Err(e) => match urgent_byte(&e) {
                    Some(protocol::ASK_SIZE) if self.asked => {
                        self.shared.wants_size.store(true, Ordering::Release);
                        self.shared.send_size()?;
                        continue;
                    }
                    // 02 (throw away what isn't shown yet), 10 and 20 (who handles Ctrl+S): nothing to do here. What
                    // came before a 02 is shown, because the text after it must not get lost with it.
                    Some(_) => continue,
                    None => return Err(e),
                },
            };
            if n == 0 {
                return Ok(0);
            }
            if let Some(lines) = &mut self.lines {
                lines.pass(&buf[..n], &mut self.ready);
                continue;
            }
            return Ok(n);
        }
    }
}

/// What is typed. For a command there is no input: it is taken and dropped.
pub struct Writer {
    shared: Arc<Shared>,
    guard: Guard,
    buf: Vec<u8>,
}

impl Write for Writer {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let mut out = lock(&self.shared.out);
        let Some(w) = out.as_mut() else {
            return Ok(data.len());
        };
        self.buf.clear();
        let left_out = self.guard.pass(data, &mut self.buf);
        w.write_all(&self.buf)?;
        if left_out > 0 {
            (self.shared.left_out).fetch_add(left_out as u64, Ordering::AcqRel);
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        lock(&self.shared.out)
            .as_mut()
            .map_or(Ok(()), |w| w.flush())
    }
}

/// Window size, read timeout and the end. Safe to share between threads.
pub struct Control {
    line: Box<dyn Line>,
    shared: Arc<Shared>,
}

impl Control {
    /// Keeps the window size, and sends it if it changed and the server wants it.
    pub fn resize(&self, cols: u16, rows: u16) -> io::Result<()> {
        let old = std::mem::replace(&mut *lock(&self.shared.size), (cols, rows));
        if old == (cols, rows) {
            return Ok(());
        }
        self.shared.send_size()
    }

    /// Bounds blocking reads (`None` = block).
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        (self.line).set_read_timeout(timeout.map(|d| d.max(Duration::from_millis(1))))
    }

    /// Typed bytes that were left out since the last call, because the server would have taken them as a window size.
    pub fn left_out(&self) -> u64 {
        self.shared.left_out.swap(0, Ordering::AcqRel)
    }

    /// Ends the connection; a blocked read returns. Never blocks. A command may run on at the server.
    pub fn close(&self) {
        self.line.close();
    }
}

#[cfg(test)]
mod tests;
