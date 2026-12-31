//! MyXterm telnet client (PROTO-001).
//!
//! Telnet is **cleartext**: everything typed, passwords included, crosses the network unencrypted. The UI must
//! say so on every telnet tab ([`CLEARTEXT`]); it exists for console servers and lab gear that speak nothing else.
//!
//! [`connect`] opens a TCP connection (with a timeout) and returns a [`Connection`]: a [`Reader`] that yields only
//! the display stream (negotiation is answered internally), a [`Writer`] that escapes outgoing bytes, and a
//! [`Control`] for window-size updates (NAWS) and shutdown. The protocol engine itself is [`protocol::Telnet`],
//! which does no I/O and is tested on its own.

#![forbid(unsafe_code)]

pub mod protocol;

use protocol::Telnet;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

/// Telnet never encrypts. Kept as a constant so UI code can't forget to ask.
pub const CLEARTEXT: bool = true;

pub const DEFAULT_PORT: u16 = 23;
pub const DEFAULT_TERM: &str = "xterm-256color";

#[derive(Debug, Clone)]
pub struct Config {
    pub host: String,
    pub port: u16,
    pub connect_timeout: Duration,
    /// Answered to TTYPE SEND.
    pub term_type: String,
    pub cols: u16,
    pub rows: u16,
    /// Don't send opening offers; only answer the server (for devices that choke on unsolicited negotiation).
    pub passive: bool,
}

impl Config {
    pub fn new(host: impl Into<String>, port: u16) -> Config {
        Config {
            host: host.into(),
            port,
            connect_timeout: Duration::from_secs(10),
            term_type: DEFAULT_TERM.into(),
            cols: 80,
            rows: 24,
            passive: false,
        }
    }
}

struct Shared {
    /// Write side. Every protocol message and every data chunk is written whole under this lock, so replies from
    /// the reader thread never interleave with typed data.
    out: Mutex<Box<dyn Write + Send>>,
    proto: Mutex<Telnet>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shared {
    fn flush_replies(&self, scratch: &mut Vec<u8>) -> io::Result<()> {
        lock(&self.proto).take_output(scratch);
        if !scratch.is_empty() {
            lock(&self.out).write_all(scratch)?;
            scratch.clear();
        }
        Ok(())
    }
}

/// An open telnet connection, split for a reader thread and a writer thread.
pub struct Connection {
    pub reader: Reader,
    pub writer: Writer,
    pub control: Control,
    /// The address on the other end; `None` where somebody else connects ([`over`]).
    pub peer: Option<SocketAddr>,
}

/// What a [`Transport`] can do besides reading and writing. Shared between threads.
pub trait Line: Send + Sync {
    /// Bounds blocking reads (`None` = block); a read that ran out of time ends with `TimedOut` or `WouldBlock`.
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()>;
    /// Ends the connection; a blocked read returns. Never blocks.
    fn close(&self);
}

/// An open byte stream to a telnet server that is not a socket of ours, e.g. a channel of an SSH connection.
pub struct Transport {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    pub line: Box<dyn Line>,
}

impl Line for TcpStream {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        TcpStream::set_read_timeout(self, timeout)
    }
    fn close(&self) {
        let _ = self.shutdown(Shutdown::Both);
    }
}

/// Resolves `host`, connects to the first address that answers within the timeout, and sends the opening
/// negotiation (unless `passive`). Blocks: call it off the UI thread.
pub fn connect(cfg: &Config) -> io::Result<Connection> {
    let host = cfg.host.trim();
    if host.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "no host given"));
    }
    let addrs: Vec<SocketAddr> = (host, cfg.port).to_socket_addrs()?.collect();
    let mut last = io::Error::new(io::ErrorKind::NotFound, format!("{host} has no address"));
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, cfg.connect_timeout) {
            Ok(sock) => return from_stream(sock, cfg),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Runs the telnet client over an already connected socket.
pub fn from_stream(sock: TcpStream, cfg: &Config) -> io::Result<Connection> {
    sock.set_nodelay(true)?;
    let peer = sock.peer_addr()?;
    let transport = Transport {
        reader: Box::new(sock.try_clone()?),
        writer: Box::new(sock.try_clone()?),
        line: Box::new(sock),
    };
    let mut c = over(transport, cfg)?;
    c.peer = Some(peer);
    Ok(c)
}

/// Runs the telnet client over any open stream; sends the opening negotiation (unless `passive`).
pub fn over(t: Transport, cfg: &Config) -> io::Result<Connection> {
    let mut proto = Telnet::new(&cfg.term_type, cfg.cols, cfg.rows);
    if !cfg.passive {
        proto.start();
    }
    let shared = Arc::new(Shared {
        out: Mutex::new(t.writer),
        proto: Mutex::new(proto),
    });
    let mut scratch = Vec::with_capacity(256);
    shared.flush_replies(&mut scratch)?;
    Ok(Connection {
        reader: Reader {
            from: t.reader,
            shared: shared.clone(),
            scratch,
        },
        writer: Writer {
            shared: shared.clone(),
            buf: Vec::with_capacity(1024),
        },
        control: Control {
            line: t.line,
            shared,
            scratch: Mutex::new(Vec::new()),
        },
        peer: None,
    })
}

/// The display stream: socket bytes with all telnet protocol removed. Negotiation replies are sent from here.
pub struct Reader {
    from: Box<dyn Read + Send>,
    shared: Arc<Shared>,
    scratch: Vec<u8>,
}

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let n = self.from.read(buf)?;
            if n == 0 {
                return Ok(0);
            }
            let m = lock(&self.shared.proto).receive(&mut buf[..n]);
            self.shared.flush_replies(&mut self.scratch)?;
            // A chunk of pure negotiation has no display bytes; 0 would mean end of stream, so read on.
            if m > 0 {
                return Ok(m);
            }
        }
    }
}

/// Outgoing data, IAC-escaped (and CR-padded outside BINARY mode).
pub struct Writer {
    shared: Arc<Shared>,
    buf: Vec<u8>,
}

impl Write for Writer {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.buf.clear();
        lock(&self.shared.proto).encode(data, &mut self.buf);
        lock(&self.shared.out).write_all(&self.buf)?;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        lock(&self.shared.out).flush()
    }
}

/// Window size, read timeout and shutdown. Safe to share between threads.
pub struct Control {
    line: Box<dyn Line>,
    shared: Arc<Shared>,
    scratch: Mutex<Vec<u8>>,
}

impl Control {
    /// Records the window size and sends NAWS if the server asked for it and the size changed.
    pub fn resize(&self, cols: u16, rows: u16) -> io::Result<()> {
        lock(&self.shared.proto).resize(cols, rows);
        self.shared.flush_replies(&mut lock(&self.scratch))
    }

    /// Sends the BREAK key. How long the line is held is the other side's business.
    pub fn send_break(&self) -> io::Result<()> {
        let mut out = lock(&self.shared.out);
        out.write_all(&[protocol::IAC, protocol::BRK])?;
        out.flush()
    }

    /// Bounds blocking reads (`None` = block).
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        // A zero duration is an error for std; the caller's intent is "return as soon as possible".
        let t = timeout.map(|d| d.max(Duration::from_millis(1)));
        self.line.set_read_timeout(t)
    }

    /// Ends the connection; a blocked read returns. Never blocks.
    pub fn close(&self) {
        self.line.close();
    }

    /// Whether the server echoes what we type (it agreed to ECHO). Diagnostics; the terminal never echoes locally.
    pub fn remote_echo(&self) -> bool {
        lock(&self.shared.proto).remote(protocol::opt::ECHO)
    }
}

#[cfg(test)]
mod tests {
    use super::protocol::{DO, DONT, IAC, SB, SE, WILL, WONT, opt};
    use super::*;
    use std::net::TcpListener;
    use std::time::Instant;

    /// Reads from `s` until `pred` holds for everything read so far (or 10 s pass).
    fn read_until(s: &mut TcpStream, got: &mut Vec<u8>, pred: impl Fn(&[u8]) -> bool) {
        s.set_read_timeout(Some(Duration::from_millis(50)))
            .expect("timeout");
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut buf = [0u8; 1024];
        while !pred(got) {
            assert!(Instant::now() < deadline, "server timed out; got {got:?}");
            match s.read(&mut buf) {
                Ok(0) => panic!("client closed; got {got:?}"),
                Ok(n) => got.extend_from_slice(&buf[..n]),
                Err(_) => {}
            }
        }
    }

    fn contains(hay: &[u8], needle: &[u8]) -> bool {
        hay.windows(needle.len()).any(|w| w == needle)
    }

    /// TERM-016: BREAK is a command of the protocol, not data: its bytes aren't escaped.
    #[test]
    fn break_is_sent_as_the_protocols_own_key() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let mut cfg = Config::new("127.0.0.1", listener.local_addr().expect("addr").port());
        cfg.passive = true;
        let mut c = connect(&cfg).expect("connect");
        let (mut s, _) = listener.accept().expect("accept");
        c.writer.write_all(b"a\xff").expect("data");
        c.control.send_break().expect("break");
        c.writer.write_all(b"b").expect("data");
        let mut got = Vec::new();
        read_until(&mut s, &mut got, |g| g.ends_with(b"b"));
        assert_eq!(got, [b'a', IAC, IAC, IAC, protocol::BRK, b'b']);
    }

    #[test]
    fn loopback_negotiation_naws_and_echo() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().expect("accept");
            let mut got = Vec::new();
            // The client's opening offers.
            read_until(&mut s, &mut got, |g| {
                contains(g, &[IAC, WILL, opt::NAWS]) && contains(g, &[IAC, DO, opt::ECHO])
            });
            // Accept NAWS and TTYPE, offer ECHO/SGA, request an option the client doesn't support, ask TTYPE.
            s.write_all(&[
                IAC,
                DO,
                opt::NAWS,
                IAC,
                DO,
                opt::TTYPE,
                IAC,
                WILL,
                opt::ECHO,
                IAC,
                WILL,
                opt::SGA,
                IAC,
                DO,
                39,
                IAC,
                SB,
                opt::TTYPE,
                1,
                IAC,
                SE,
            ])
            .expect("negotiate");
            got.clear();
            let mut ttype_is = vec![IAC, SB, opt::TTYPE, 0];
            ttype_is.extend_from_slice(b"xterm-256color");
            ttype_is.extend_from_slice(&[IAC, SE]);
            read_until(&mut s, &mut got, |g| {
                contains(g, &[IAC, SB, opt::NAWS, 0, 100, 0, 30, IAC, SE])
                    && contains(g, &ttype_is)
                    && contains(g, &[IAC, WONT, 39])
            });
            // Our acceptances were answers: the client must not re-acknowledge them.
            assert!(!contains(&got, &[IAC, WILL, opt::NAWS]), "{got:?}");
            assert!(!contains(&got, &[IAC, DO, opt::ECHO]), "{got:?}");
            assert!(!contains(&got, &[IAC, DONT]), "{got:?}");

            // Display data with an escaped 0xFF; then echo whatever arrives.
            s.write_all(b"Router>\xff\xff").expect("prompt");
            got.clear();
            read_until(&mut s, &mut got, |g| contains(g, b"show\xff\xff\r\0"));
            s.write_all(b"show-echo").expect("echo");

            // A resize from the client arrives as a new NAWS.
            got.clear();
            read_until(&mut s, &mut got, |g| {
                contains(g, &[IAC, SB, opt::NAWS, 0, 132, 0, 50, IAC, SE])
            });
            s.write_all(b"done").expect("done");
            got.clear();
            // Wait for the client to hang up.
            s.set_read_timeout(Some(Duration::from_secs(10)))
                .expect("t");
            let mut buf = [0u8; 64];
            while let Ok(n) = s.read(&mut buf) {
                if n == 0 {
                    break;
                }
            }
        });

        let mut cfg = Config::new("127.0.0.1", port);
        cfg.cols = 100;
        cfg.rows = 30;
        let Connection {
            mut reader,
            mut writer,
            control,
            peer,
        } = connect(&cfg).expect("connect");
        assert_eq!(peer.map(|p| p.port()), Some(port));

        let mut shown = Vec::new();
        let mut buf = [0u8; 256];
        let read_shown = |reader: &mut Reader, shown: &mut Vec<u8>, buf: &mut [u8], want: &[u8]| {
            while !contains(shown, want) {
                let n = reader.read(buf).expect("read");
                assert!(n > 0, "unexpected end of stream");
                shown.extend_from_slice(&buf[..n]);
            }
        };
        read_shown(&mut reader, &mut shown, &mut buf, b"Router>\xff");
        assert_eq!(
            shown, b"Router>\xff",
            "no protocol bytes in the display stream"
        );
        assert!(control.remote_echo());

        writer.write_all(b"show\xff\r").expect("write");
        read_shown(&mut reader, &mut shown, &mut buf, b"show-echo");

        control.resize(132, 50).expect("resize");
        control.resize(132, 50).expect("same size: nothing sent");
        read_shown(&mut reader, &mut shown, &mut buf, b"done");
        control.close();
        // After close the reader ends instead of hanging.
        let n = reader.read(&mut buf).unwrap_or(0);
        assert_eq!(n, 0);
        server.join().expect("server");
    }

    #[test]
    fn passive_mode_sends_nothing_first() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let mut cfg = Config::new("127.0.0.1", port);
        cfg.passive = true;
        let conn = connect(&cfg).expect("connect");
        let (mut s, _) = listener.accept().expect("accept");
        s.set_read_timeout(Some(Duration::from_millis(200)))
            .expect("t");
        let mut buf = [0u8; 16];
        assert!(
            s.read(&mut buf).is_err(),
            "a passive client waits for the server"
        );
        drop(conn);
    }

    #[test]
    fn connect_errors_are_reported() {
        // Nothing listens on a port we just released.
        let port = {
            let l = TcpListener::bind("127.0.0.1:0").expect("bind");
            l.local_addr().expect("addr").port()
        };
        let mut cfg = Config::new("127.0.0.1", port);
        cfg.connect_timeout = Duration::from_secs(2);
        assert!(connect(&cfg).is_err());
        assert_eq!(
            connect(&Config::new("  ", 23)).err().map(|e| e.kind()),
            Some(io::ErrorKind::InvalidInput)
        );
    }
}
