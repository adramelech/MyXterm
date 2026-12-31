//! TFTP: RFC 1350 with options (2347), block size (2348), time-out and size (2349) and window size (7440).
//!
//! Every request gets a socket of its own, connected to that one client: the system drops packets from anybody else.
//! Until a client has answered once it gets only a few packets, because the sender of a request may be made up.

use crate::bind::UdpDoor;
use crate::hub::Follow;
use crate::share::{Incoming, Open, Share, split};
use crate::{Hub, Kind, MAX_TIME, Refusal, State, clients};
use std::collections::{HashSet, VecDeque};
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::task::JoinSet;
use tokio::time::Instant;

pub const BLOCK: usize = 512;
/// Bigger ones are cut to this. A block over the network's packet size travels in pieces already; much bigger ones only
/// get lost more often, and macOS sends no datagram above 9216 bytes.
const MAX_BLOCK: usize = 8192;
const MAX_WINDOW: usize = 32;
/// Bytes on their way without an answer: what every system's socket holds.
const MAX_FLIGHT: usize = 64 << 10;
/// The longest request looked at.
const MAX_REQUEST: usize = 1024;
/// How often something is sent again without an answer: before the client said anything, and later.
const FIRST_TRIES: u32 = 3;
const TRIES: u32 = 6;
const WAIT: Duration = Duration::from_secs(1);
const LONGEST_WAIT: Duration = Duration::from_secs(8);
/// After the last answer: the client may ask for it once more.
const LINGER: Duration = Duration::from_secs(3);
/// Disk work in one go.
const CHUNK: usize = 256 << 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Octet,
    Netascii,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub write: bool,
    pub name: String,
    pub mode: Mode,
    pub block: Option<usize>,
    pub window: Option<usize>,
    pub timeout: Option<u8>,
    /// `Some(0)` in a read request asks for it.
    pub size: Option<u64>,
}

/// A read or write request; `None` for anything else.
pub fn parse_request(p: &[u8]) -> Option<Request> {
    let write = match p.get(..2)? {
        [0, 1] => false,
        [0, 2] => true,
        _ => return None,
    };
    // Every string ends with a zero; what comes after the last one is somebody's padding.
    let mut parts: Vec<&[u8]> = p[2..].split(|b| *b == 0).collect();
    parts.pop();
    let mut parts = parts.into_iter();
    let name = String::from_utf8_lossy(parts.next()?).into_owned();
    let mode = parts.next()?;
    let mode = if mode.eq_ignore_ascii_case(b"octet") {
        Mode::Octet
    } else if mode.eq_ignore_ascii_case(b"netascii") {
        Mode::Netascii
    } else {
        return None;
    };
    if name.is_empty() {
        return None;
    }
    let mut r = Request {
        write,
        name,
        mode,
        block: None,
        window: None,
        timeout: None,
        size: None,
    };
    // An option with a value that can't be is left out of the answer, as the RFC says.
    while let (Some(key), Some(value)) = (parts.next(), parts.next()) {
        let Some(n) = std::str::from_utf8(value)
            .ok()
            .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|v| v.parse::<u64>().ok())
        else {
            continue;
        };
        match key.to_ascii_lowercase().as_slice() {
            b"blksize" if (8..=65464).contains(&n) => r.block = Some((n as usize).min(MAX_BLOCK)),
            b"windowsize" if (1..=65535).contains(&n) => {
                r.window = Some((n as usize).min(MAX_WINDOW));
            }
            // More than half a minute between two packets holds a place for nothing.
            b"timeout" if (1..=30).contains(&n) => r.timeout = Some(n as u8),
            b"tsize" => r.size = Some(n),
            _ => {}
        }
    }
    if let Some(w) = r.window {
        r.window = Some(w.min((MAX_FLIGHT / r.block.unwrap_or(BLOCK)).max(1)));
    }
    Some(r)
}

pub fn error_packet(code: u16, text: &str) -> Vec<u8> {
    let mut p = vec![0, 5];
    p.extend(code.to_be_bytes());
    p.extend(text.as_bytes());
    p.push(0);
    p
}

/// What the client is told; in English, for a device's console.
fn error_for(why: &Refusal) -> Vec<u8> {
    let (code, text) = match why {
        Refusal::NotFound => (1, "File not found"),
        Refusal::BadName => (2, "File name not allowed"),
        Refusal::Denied | Refusal::Outside => (2, "Access denied"),
        Refusal::ReadOnly => (2, "Uploads are switched off"),
        Refusal::Exists => (6, "File already exists"),
        Refusal::TooBig => (3, "File too big"),
        Refusal::Full => (3, "Disk full"),
        Refusal::Busy => (0, "Too many transfers, try again later"),
        Refusal::Limit => (3, "Upload limit reached"),
        Refusal::TooLong => (0, "Transfer took too long"),
        Refusal::Protocol => (4, "Illegal TFTP operation"),
        Refusal::Stopped => (0, "Server stopped"),
        Refusal::NoAnswer | Refusal::NoRoute | Refusal::Client(_) | Refusal::Disk => {
            (0, "Transfer failed")
        }
    };
    error_packet(code, text)
}

/// The options that were asked for and are agreed to.
fn oack(r: &Request, size: Option<u64>) -> Option<Vec<u8>> {
    let mut p = vec![0, 6];
    let mut add = |key: &str, n: u64| {
        p.extend(key.as_bytes());
        p.push(0);
        p.extend(n.to_string().as_bytes());
        p.push(0);
    };
    if let Some(n) = r.block {
        add("blksize", n as u64);
    }
    if let Some(n) = r.window {
        add("windowsize", n as u64);
    }
    if let Some(n) = r.timeout {
        add("timeout", u64::from(n));
    }
    if let Some(n) = size.filter(|_| r.size.is_some()) {
        add("tsize", n);
    }
    (p.len() > 2).then_some(p)
}

fn ack(block: u64) -> [u8; 4] {
    let [a, b] = (block as u16).to_be_bytes();
    [0, 4, a, b]
}

/// Local text as the network wants it: a line ends with CR LF, a lone CR is CR NUL.
fn to_netascii(from: &[u8], to: &mut VecDeque<u8>) {
    for &b in from {
        match b {
            b'\n' => to.extend(b"\r\n"),
            b'\r' => to.extend(b"\r\0"),
            b => to.push_back(b),
        }
    }
}

/// And back. `cr`: the last piece ended with a CR.
fn from_netascii(from: &[u8], cr: &mut bool, to: &mut Vec<u8>) {
    for &b in from {
        if std::mem::take(cr) {
            match b {
                b'\n' => {
                    to.push(b'\n');
                    continue;
                }
                0 => {
                    to.push(b'\r');
                    continue;
                }
                _ => to.push(b'\r'),
            }
        }
        if b == b'\r' {
            *cr = true;
        } else {
            to.push(b);
        }
    }
}

/// Runs disk work beside the servers' thread.
pub(crate) async fn disk<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Refusal> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| Refusal::Disk)
}

/// The file, block by block.
struct Source {
    share: Arc<Share>,
    file: Option<Open>,
    offset: u64,
    ready: VecDeque<u8>,
    end: bool,
    mode: Mode,
}

impl Source {
    async fn block(&mut self, size: usize) -> Result<Vec<u8>, Refusal> {
        while self.ready.len() < size && !self.end {
            let file = self.file.take().ok_or(Refusal::Disk)?;
            let (share, at) = (Arc::clone(&self.share), self.offset);
            let (file, r) = disk(move || {
                let mut buf = vec![0; CHUNK];
                let r = share.read(&file, at, &mut buf).map(|n| {
                    buf.truncate(n);
                    buf
                });
                (file, r)
            })
            .await?;
            self.file = Some(file);
            let got = r?;
            self.offset += got.len() as u64;
            self.end = got.is_empty();
            match self.mode {
                Mode::Octet => self.ready.extend(&got),
                Mode::Netascii => to_netascii(&got, &mut self.ready),
            }
        }
        let n = size.min(self.ready.len());
        Ok(self.ready.drain(..n).collect())
    }
}

/// One client's socket and its patience.
struct Line {
    sock: UdpSocket,
    buf: Vec<u8>,
    wait: Duration,
    fixed: bool,
    tries: u32,
    heard: bool,
    until: Instant,
}

enum Heard {
    Ack(u16),
    /// Length of the data in `buf`, from byte 4 on.
    Data(u16, usize),
    Nothing,
}

impl Line {
    fn new(sock: UdpSocket, r: &Request) -> Line {
        Line {
            sock,
            buf: vec![0; r.block.unwrap_or(BLOCK).max(MAX_REQUEST) + 5],
            wait: r
                .timeout
                .map_or(WAIT, |t| Duration::from_secs(u64::from(t))),
            fixed: r.timeout.is_some(),
            tries: 0,
            heard: false,
            until: Instant::now() + MAX_TIME,
        }
    }

    async fn send(&self, p: &[u8]) -> Result<(), Refusal> {
        use std::io::ErrorKind::{
            HostUnreachable, NetworkDown, NetworkUnreachable, PermissionDenied, WouldBlock,
        };
        match self.sock.send(p).await {
            Ok(_) => Ok(()),
            Err(e) if gone(&e) => Err(Refusal::NoAnswer),
            Err(e) => match e.kind() {
                HostUnreachable | NetworkDown | NetworkUnreachable | PermissionDenied => {
                    Err(Refusal::NoRoute)
                }
                // A full queue of the network card is a lost packet like any other.
                WouldBlock => Ok(()),
                _ if matches!(e.raw_os_error(), Some(55 | 105)) => Ok(()),
                _ => Err(Refusal::NoRoute),
            },
        }
    }

    /// The next packet of this client before `deadline`.
    async fn hear(&mut self, deadline: Instant) -> Result<Heard, Refusal> {
        loop {
            let got =
                tokio::time::timeout_at(deadline.min(self.until), self.sock.recv(&mut self.buf));
            let n = match got.await {
                Err(_) if Instant::now() >= self.until => return Err(Refusal::TooLong),
                Err(_) => return Ok(Heard::Nothing),
                Ok(Ok(n)) => n,
                Ok(Err(e)) if gone(&e) => return Err(Refusal::NoAnswer),
                Ok(Err(_)) => return Err(Refusal::Disk),
            };
            let p = &self.buf[..n];
            if n < 4 {
                continue;
            }
            let block = u16::from_be_bytes([p[2], p[3]]);
            match p[1] {
                _ if p[0] != 0 => {}
                3 => return Ok(Heard::Data(block, n - 4)),
                4 => return Ok(Heard::Ack(block)),
                5 => {
                    let text = p[4..].split(|b| *b == 0).next().unwrap_or_default();
                    let text = crate::shown(&String::from_utf8_lossy(text));
                    return Err(Refusal::Client(text));
                }
                // A request again: the first answer is still on its way.
                _ => {}
            }
        }
    }

    fn deadline(&self) -> Instant {
        Instant::now() + self.wait
    }

    /// Nothing came: again, a few times, and more slowly.
    fn again(&mut self) -> Result<(), Refusal> {
        self.tries += 1;
        if self.tries >= if self.heard { TRIES } else { FIRST_TRIES } {
            return Err(Refusal::NoAnswer);
        }
        if !self.fixed {
            self.wait = (self.wait * 2).min(LONGEST_WAIT);
        }
        Ok(())
    }

    fn progress(&mut self) {
        self.heard = true;
        self.tries = 0;
        if !self.fixed {
            self.wait = WAIT;
        }
    }
}

/// "Port unreachable": the program at the other end has left.
fn gone(e: &std::io::Error) -> bool {
    use std::io::ErrorKind::{ConnectionRefused, ConnectionReset};
    matches!(e.kind(), ConnectionRefused | ConnectionReset)
}

/// To the client. Returns the bytes sent.
async fn send_file(
    line: &mut Line,
    r: &Request,
    size: Option<u64>,
    mut source: Source,
    follow: &mut Follow,
) -> Result<(), Refusal> {
    let block = r.block.unwrap_or(BLOCK);
    let window = r.window.unwrap_or(1);
    if let Some(p) = oack(r, size) {
        line.send(&p).await?;
        let mut deadline = line.deadline();
        loop {
            match line.hear(deadline).await? {
                Heard::Ack(0) => break,
                Heard::Nothing => {
                    line.again()?;
                    line.send(&p).await?;
                    deadline = line.deadline();
                }
                _ => {}
            }
        }
        line.progress();
    }
    // Blocks sent and not answered yet, the first of them being number `base`.
    let mut flight: VecDeque<Vec<u8>> = VecDeque::new();
    let mut base: u64 = 1;
    let mut last = false;
    let mut done: u64 = 0;
    // One "I have only this much" starts the window again; its doubles don't.
    let mut restarted = false;
    let mut packet = Vec::with_capacity(block + 4);
    loop {
        while flight.len() < window && !last {
            let b = source.block(block).await?;
            last = b.len() < block;
            flight.push_back(b);
        }
        if flight.is_empty() {
            return Ok(());
        }
        for (i, b) in flight.iter().enumerate() {
            packet.clear();
            packet.extend([0, 3]);
            packet.extend(((base + i as u64) as u16).to_be_bytes());
            packet.extend(b);
            line.send(&packet).await?;
        }
        let deadline = line.deadline();
        loop {
            match line.hear(deadline).await? {
                Heard::Ack(n) => {
                    let new = usize::from(n.wrapping_sub((base - 1) as u16));
                    if new == 0 && window > 1 && !restarted {
                        restarted = true;
                        break;
                    }
                    if new == 0 || new > flight.len() {
                        continue;
                    }
                    done += flight.drain(..new).map(|b| b.len() as u64).sum::<u64>();
                    base += new as u64;
                    // Part of a window: the rest didn't arrive in order and goes again (RFC 7440).
                    restarted = false;
                    line.progress();
                    follow.at(done);
                    break;
                }
                Heard::Nothing => {
                    line.again()?;
                    break;
                }
                Heard::Data(..) => {}
            }
        }
    }
}

/// From the client. Returns the last block's number.
async fn take_file(
    line: &mut Line,
    r: &Request,
    file: Incoming,
    follow: &mut Follow,
) -> Result<u64, Refusal> {
    let block = r.block.unwrap_or(BLOCK);
    let window = r.window.unwrap_or(1) as u64;
    let hello = oack(r, r.size).unwrap_or_else(|| ack(0).to_vec());
    line.send(&hello).await?;
    let mut deadline = line.deadline();
    let mut file = Some(file);
    let mut waiting: Vec<u8> = Vec::with_capacity(CHUNK + 2 * block);
    let mut offset = 0;
    let (mut got, mut answered) = (0u64, 0u64);
    let mut done = 0u64;
    let mut cr = false;
    // "I have only this much" was said, and nothing in order came since.
    let mut complained = false;
    loop {
        match line.hear(deadline).await? {
            Heard::Data(n, len) if n == (got + 1) as u16 && len <= block => {
                got += 1;
                done += len as u64;
                let data = &line.buf[4..4 + len];
                match r.mode {
                    Mode::Octet => waiting.extend_from_slice(data),
                    Mode::Netascii => from_netascii(data, &mut cr, &mut waiting),
                }
                let last = len < block;
                if last && std::mem::take(&mut cr) {
                    waiting.push(b'\r');
                }
                if waiting.len() >= CHUNK || last {
                    let data = std::mem::replace(&mut waiting, Vec::with_capacity(CHUNK));
                    let mut f = file.take().ok_or(Refusal::Disk)?;
                    let at = offset;
                    offset += data.len() as u64;
                    let back = disk(move || {
                        f.write(at, &data)?;
                        if last {
                            f.place().map(|()| None)
                        } else {
                            Ok(Some(f))
                        }
                    });
                    file = back.await??;
                }
                line.progress();
                follow.at(done);
                if last || got - answered >= window {
                    line.send(&ack(got)).await?;
                    answered = got;
                }
                complained = false;
                if last {
                    break;
                }
                deadline = line.deadline();
            }
            Heard::Data(..) => {
                // One is missing, or our answer was lost.
                if window == 1 || !complained {
                    complained = true;
                    answered = got;
                    if got == 0 {
                        line.send(&hello).await?;
                    } else {
                        line.send(&ack(got)).await?;
                    }
                }
            }
            Heard::Ack(_) => {}
            Heard::Nothing => {
                line.again()?;
                complained = false;
                answered = got;
                if got == 0 {
                    line.send(&hello).await?;
                } else {
                    line.send(&ack(got)).await?;
                }
                deadline = line.deadline();
            }
        }
    }
    Ok(got)
}

/// The last answer may have got lost: then the client sends its last block once more.
async fn linger(line: &mut Line, got: u64) {
    let until = Instant::now() + LINGER;
    let mut left = TRIES;
    while let Ok(Heard::Data(..)) = line.hear(until).await {
        left -= 1;
        if left == 0 || line.send(&ack(got)).await.is_err() {
            break;
        }
    }
}

async fn socket_for(ip: IpAddr, peer: SocketAddr) -> std::io::Result<UdpSocket> {
    let s = UdpSocket::bind((ip, 0)).await?;
    s.connect(peer).await?;
    Ok(s)
}

/// Who is being served, by address and port: a request that comes again meanwhile is the same one.
type Busy = Arc<Mutex<HashSet<SocketAddr>>>;

struct Served {
    busy: Busy,
    peer: SocketAddr,
}

impl Drop for Served {
    fn drop(&mut self) {
        if let Ok(mut b) = self.busy.lock() {
            b.remove(&self.peer);
        }
    }
}

async fn transfer(hub: Arc<Hub>, share: Arc<Share>, r: Request, sock: UdpSocket, served: Served) {
    let client = served.peer.ip();
    let mut line = Line::new(sock, &r);
    let mut follow = hub.follow(Kind::Tftp, client, &r.name, r.write);
    let result = async {
        let names = split(&r.name)?;
        if names.is_empty() {
            return Err(Refusal::Denied);
        }
        if r.write {
            // The size of a text file changes on the way.
            let size = r.size;
            let file = disk(move || Incoming::new(&share, names, size)).await??;
            follow.t.total = r.size.filter(|n| *n > 0);
            follow.begin();
            take_file(&mut line, &r, file, &mut follow).await.map(Some)
        } else {
            let file = {
                let share = Arc::clone(&share);
                disk(move || share.look(&names)).await??
            };
            if file.meta.directory {
                return Err(Refusal::Denied);
            }
            let size = (r.mode == Mode::Octet).then_some(file.meta.size);
            follow.t.total = size;
            follow.begin();
            let source = Source {
                share,
                file: Some(file),
                offset: 0,
                ready: VecDeque::new(),
                end: false,
                mode: r.mode,
            };
            send_file(&mut line, &r, size, source, &mut follow)
                .await
                .map(|()| None)
        }
    };
    match result.await {
        Ok(last) => {
            follow.end(State::Done);
            // The client may ask for the next file from the same port at once.
            drop(served);
            if let Some(last) = last {
                linger(&mut line, last).await;
            }
        }
        Err(why) => {
            if !matches!(why, Refusal::Client(_) | Refusal::NoAnswer) {
                let _ = line.send(&error_for(&why)).await;
            }
            follow.end(State::Failed(why));
        }
    }
}

/// Windows tells as an error of the socket that one packet was longer than the buffer (10040), or that an earlier answer
/// reached nobody (10054). Anybody can cause these, as often as he likes.
fn of_one_packet(e: &std::io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(10040 | 10054))
}

/// Answers requests until something breaks for good; what broke is returned. Dropping the future ends every transfer.
pub(crate) async fn serve(sock: UdpDoor, hub: Arc<Hub>, share: Arc<Share>) -> io::Error {
    let mut transfers = JoinSet::new();
    let busy: Busy = Arc::default();
    let mut buf = vec![0; MAX_REQUEST];
    let mut broken = 0;
    loop {
        while transfers.try_join_next().is_some() {}
        let (n, peer) = match sock.recv_from(&mut buf).await {
            Ok(r) => {
                broken = 0;
                r
            }
            Err(e) if of_one_packet(&e) => continue,
            Err(e) => {
                broken += 1;
                if broken > 100 {
                    return e;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
                continue;
            }
        };
        let client = peer.ip();
        if peer.port() == 0 || clients::nobody(client) {
            continue;
        }
        let request = parse_request(&buf[..n]);
        let (name, write) = match &request {
            Some(r) => (r.name.clone(), r.write),
            None => (String::new(), false),
        };
        // Not a word to somebody who shouldn't be asking.
        if !hub.may_come(client) {
            hub.refused(Kind::Tftp, client, &name, write, Refusal::Outside);
            continue;
        }
        if busy.lock().is_ok_and(|b| b.contains(&peer)) {
            continue;
        }
        let refuse = match &request {
            // An error is never answered with an error.
            None if buf[..n].starts_with(&[0, 5]) => continue,
            None => Some(Refusal::Protocol),
            Some(_) => None,
        };
        let Ok(line) = socket_for(hub.ip, peer).await else {
            hub.refused(Kind::Tftp, client, &name, write, Refusal::Busy);
            continue;
        };
        let seat = hub.seat(client);
        let refuse = refuse.or_else(|| seat.is_none().then_some(Refusal::Busy));
        match (request, seat, refuse) {
            (Some(r), Some(seat), None) => {
                if let Ok(mut b) = busy.lock() {
                    b.insert(peer);
                }
                let served = Served {
                    busy: Arc::clone(&busy),
                    peer,
                };
                let (hub, share) = (Arc::clone(&hub), Arc::clone(&share));
                transfers.spawn(async move {
                    let _seat = seat;
                    transfer(hub, share, r, line, served).await;
                });
            }
            (_, _, why) => {
                let why = why.unwrap_or(Refusal::Protocol);
                let _ = line.send(&error_for(&why)).await;
                hub.refused(Kind::Tftp, client, &name, write, why);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rrq(name: &str, mode: &str, options: &[(&str, &str)]) -> Vec<u8> {
        let mut p = vec![0, 1];
        for s in [name, mode]
            .into_iter()
            .chain(options.iter().flat_map(|(a, b)| [*a, *b]))
        {
            p.extend(s.as_bytes());
            p.push(0);
        }
        p
    }

    #[test]
    fn requests_and_their_options() {
        let r = parse_request(&rrq(
            "fw.bin",
            "OCTET",
            &[
                ("BLKSIZE", "1468"),
                ("tsize", "0"),
                ("windowsize", "8"),
                ("timeout", "2"),
                ("x", "1"),
            ],
        ))
        .expect("request");
        assert_eq!(
            (r.block, r.size, r.window, r.timeout, r.write),
            (Some(1468), Some(0), Some(8), Some(2), false)
        );
        // Cut to what is allowed here; values that can't be are left out.
        let r = parse_request(&rrq(
            "a",
            "netascii",
            &[("blksize", "65464"), ("windowsize", "9999")],
        ));
        let r = r.expect("request");
        assert_eq!((r.block, r.window), (Some(MAX_BLOCK), Some(8)));
        assert_eq!(r.mode, Mode::Netascii);
        let odd = [
            ("blksize", "7"),
            ("windowsize", "0"),
            ("timeout", "0"),
            ("tsize", "-1"),
        ];
        let r = parse_request(&rrq("a", "octet", &odd)).expect("request");
        assert_eq!(
            (r.block, r.window, r.timeout, r.size),
            (None, None, None, None)
        );
        assert_eq!(oack(&r, Some(5)), None);
        // Not requests: no end of a string, no mode, mail, another packet, nothing.
        for bad in [
            &b"\0\x01name"[..],
            b"\0\x01name\0",
            b"\0\x01name\0octet",
            b"\0\x01name\0mail\0",
            b"\0\x01\0octet\0",
            b"\0\x03\0\x01",
            b"\0",
            b"",
        ] {
            assert_eq!(parse_request(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_answer_has_only_what_was_asked_for() {
        let r = parse_request(&rrq("a", "octet", &[("tsize", "0")])).expect("request");
        assert_eq!(
            oack(&r, Some(1234)).expect("oack"),
            b"\0\x06tsize\x001234\0"
        );
        assert_eq!(oack(&r, None), None);
    }

    #[test]
    fn text_there_and_back() {
        let text = b"line 1\nline\r2\r\nend\r";
        let mut net = VecDeque::new();
        to_netascii(text, &mut net);
        let net: Vec<u8> = net.into();
        assert_eq!(net, b"line 1\r\nline\r\x002\r\0\r\nend\r\0");
        for cut in 0..net.len() {
            let (mut back, mut cr) = (Vec::new(), false);
            from_netascii(&net[..cut], &mut cr, &mut back);
            from_netascii(&net[cut..], &mut cr, &mut back);
            assert_eq!((back.as_slice(), cr), (&text[..], false), "cut at {cut}");
        }
    }
}
