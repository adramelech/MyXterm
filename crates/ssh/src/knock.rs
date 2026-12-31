//! Port knocking (SSH-114): packets to a row of ports before the connection, for servers that open their SSH port only then.
//!
//! No raw packets: a TCP knock is a connection attempt nobody waits for, a UDP knock one empty datagram. Whether a port
//! answered is never told to anyone, so a session file that somebody else wrote can't scan with this. Knocks and the
//! connection go to one address: the name is looked up once, and an address that doesn't answer is followed by the next
//! one, knocked on again.

use crate::timeline::{Place, Recorder, StepKind};
use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;
use tokio::net::{TcpSocket, TcpStream, UdpSocket};
use tokio::time::{Instant, sleep_until, timeout};

/// Most ports of one row.
pub const MAX_KNOCKS: usize = 16;
/// The pause between two knocks. Faster ones can arrive in another order.
pub const PAUSES: std::ops::RangeInclusive<Duration> =
    Duration::from_millis(50)..=Duration::from_secs(5);
/// Most time between the last knock and the connection.
pub const MAX_WAIT: Duration = Duration::from_secs(10);
/// A system repeats its first packet after about a second. The row must not hear one twice.
const TCP_LIFE: Duration = Duration::from_millis(800);
/// How long an address is tried without knocks while another connection to it is open.
const OPEN_ALREADY: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Knock {
    Tcp(u16),
    Udp(u16),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Family {
    #[default]
    Any,
    V4,
    V6,
}

/// What comes before the connection to a host. Its `Debug` text has no ports.
#[derive(Clone, PartialEq, Eq)]
pub struct Knocks {
    row: Vec<Knock>,
    pause: Duration,
    /// After the last one: the server needs time to open the port.
    wait: Duration,
    family: Family,
}

impl std::fmt::Debug for Knocks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Knocks({})", self.row.len())
    }
}

impl Knocks {
    /// `None` for a row that is empty, too long or has a port 0. The times are brought into their limits.
    pub fn new(row: Vec<Knock>, pause: Duration, wait: Duration, family: Family) -> Option<Knocks> {
        let zero = |k: &Knock| matches!(k, Knock::Tcp(0) | Knock::Udp(0));
        if row.is_empty() || row.len() > MAX_KNOCKS || row.iter().any(zero) {
            return None;
        }
        Some(Knocks {
            row,
            pause: pause.clamp(*PAUSES.start(), *PAUSES.end()),
            wait: wait.min(MAX_WAIT),
            family,
        })
    }

    fn fits(&self, ip: IpAddr) -> bool {
        match self.family {
            Family::Any => true,
            Family::V4 => {
                ip.is_ipv4() || matches!(ip, IpAddr::V6(a) if a.to_ipv4_mapped().is_some())
            }
            Family::V6 => matches!(ip, IpAddr::V6(a) if a.to_ipv4_mapped().is_none()),
        }
    }
}

/// Why a host with a row was not knocked on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotKnocked {
    /// The knocks would come from this computer, the connection from the proxy.
    Proxy,
    /// ... from the host before.
    Jump,
    /// Another connection to that address is open, and the port still took one more.
    AlreadyOpen,
}

impl NotKnocked {
    /// For the copied text (English in every language).
    pub fn words(self) -> &'static str {
        match self {
            NotKnocked::Proxy => "the connection goes through a proxy",
            NotKnocked::Jump => "the connection goes through another host",
            NotKnocked::AlreadyOpen => "the port was open: another connection to it is up",
        }
    }
}

/// Many computers, or none: no address to knock on.
fn one_host(ip: IpAddr) -> bool {
    let v4 = |a: Ipv4Addr| !(a.is_broadcast() || a.is_multicast() || a.is_unspecified());
    match ip {
        IpAddr::V4(a) => v4(a),
        IpAddr::V6(a) => {
            !(a.is_multicast() || a.is_unspecified()) && a.to_ipv4_mapped().is_none_or(v4)
        }
    }
}

/// Addresses with a connection that a row opened, and how many. A server can use one row to open and to close.
static OPEN: Mutex<Option<HashMap<SocketAddr, usize>>> = Mutex::new(None);

fn with_open<R>(f: impl FnOnce(&mut HashMap<SocketAddr, usize>) -> R) -> R {
    let mut open = OPEN.lock().unwrap_or_else(PoisonError::into_inner);
    f(open.get_or_insert_with(HashMap::new))
}

/// Held as long as the connection is.
#[derive(Debug)]
pub(crate) struct Opened(SocketAddr);

impl Opened {
    fn new(to: SocketAddr) -> Opened {
        with_open(|o| *o.entry(to).or_default() += 1);
        Opened(to)
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        with_open(|o| {
            if let Some(n) = o.get_mut(&self.0) {
                *n -= 1;
                if *n == 0 {
                    o.remove(&self.0);
                }
            }
        });
    }
}

/// One knock. What comes of it is nobody's business, and an error is no failure: a server drops these packets.
async fn knock(ip: IpAddr, k: Knock, life: Duration) {
    match k {
        Knock::Tcp(port) => {
            let socket = match ip {
                IpAddr::V4(_) => TcpSocket::new_v4(),
                IpAddr::V6(_) => TcpSocket::new_v6(),
            };
            if let Ok(s) = socket {
                let _ = timeout(life, s.connect((ip, port).into())).await;
            }
        }
        Knock::Udp(port) => {
            // Not connected, and a new one each time: an answer to the last knock can't fail this one.
            let any: IpAddr = match ip {
                IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
                IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
            };
            if let Ok(s) = UdpSocket::bind((any, 0)).await {
                let _ = s.send_to(&[], (ip, port)).await;
            }
        }
    }
}

async fn knock_all(ip: IpAddr, k: &Knocks) {
    let life = k.pause.min(TCP_LIFE);
    for (i, one) in k.row.iter().enumerate() {
        let next = Instant::now() + k.pause;
        knock(ip, *one, life).await;
        if i + 1 < k.row.len() {
            sleep_until(next).await;
        }
    }
    tokio::time::sleep(k.wait).await;
}

/// Connects to the first of `addrs` that answers, each knocked on first. `limit` is for each connection, without the
/// knocks. Dropping the future stops everything.
pub(crate) async fn connect(
    addrs: &[SocketAddr],
    k: &Knocks,
    limit: Duration,
    timeline: &Recorder,
    place: Place,
) -> io::Result<(TcpStream, Opened)> {
    let mut failed = io::Error::other("the name has no address of the chosen kind to knock on");
    for to in (addrs.iter().copied()).filter(|a| k.fits(a.ip()) && one_host(a.ip())) {
        if with_open(|o| o.contains_key(&to)) {
            timeline.enter(place, StepKind::Tcp);
            if let Ok(Ok(tcp)) = timeout(limit.min(OPEN_ALREADY), TcpStream::connect(to)).await {
                timeline.not_knocked(place, NotKnocked::AlreadyOpen);
                return Ok((tcp, Opened::new(to)));
            }
        }
        timeline.enter(place, StepKind::Knock);
        knock_all(to.ip(), k).await;
        timeline.enter(place, StepKind::Tcp);
        match timeout(limit, TcpStream::connect(to)).await {
            Ok(Ok(tcp)) => return Ok((tcp, Opened::new(to))),
            Ok(Err(e)) => failed = e,
            Err(_) => failed = io::ErrorKind::TimedOut.into(),
        }
    }
    Err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::net::TcpListener;

    fn row(row: Vec<Knock>) -> Knocks {
        let ms = Duration::from_millis;
        Knocks::new(row, ms(50), ms(50), Family::Any).expect("row")
    }

    #[test]
    fn a_row_has_1_to_16_ports_and_says_none_of_them() {
        let new = |r| Knocks::new(r, Duration::ZERO, Duration::from_secs(99), Family::Any);
        assert!(new(vec![]).is_none());
        assert!(new(vec![Knock::Udp(0)]).is_none());
        assert!(new(vec![Knock::Tcp(1); 17]).is_none());
        let k = new(vec![Knock::Tcp(7000); 16]).expect("row");
        assert_eq!((k.pause, k.wait), (*PAUSES.start(), MAX_WAIT));
        assert_eq!(format!("{k:?}"), "Knocks(16)");
    }

    #[test]
    fn only_one_host_of_the_chosen_kind_is_knocked_on() {
        for (ip, one) in [
            ("192.0.2.1", true),
            ("2001:db8::1", true),
            ("0.0.0.0", false),
            ("255.255.255.255", false),
            ("224.0.0.1", false),
            ("::", false),
            ("ff02::1", false),
            ("::ffff:255.255.255.255", false),
        ] {
            assert_eq!(one_host(ip.parse().expect("ip")), one, "{ip}");
        }
        let only = |f| Knocks::new(vec![Knock::Tcp(1)], Duration::ZERO, Duration::ZERO, f);
        let (v4, v6) = (
            "192.0.2.1".parse().expect("ip"),
            "2001:db8::1".parse().expect("ip"),
        );
        let fits = |f| only(f).map(|k| (k.fits(v4), k.fits(v6)));
        assert_eq!(fits(Family::Any), Some((true, true)));
        assert_eq!(fits(Family::V4), Some((true, false)));
        assert_eq!(fits(Family::V6), Some((false, true)));
    }

    /// The row in its order, then the connection, to a server that listens only after the last knock.
    #[tokio::test]
    async fn the_port_opens_after_the_row() {
        let local = "127.0.0.1:0";
        let first = TcpListener::bind(local).await.expect("bind");
        let second = UdpSocket::bind(local).await.expect("bind");
        let target = TcpListener::bind(local).await.expect("bind");
        let to = target.local_addr().expect("addr");
        drop(target);
        let k = row(vec![
            Knock::Tcp(first.local_addr().expect("addr").port()),
            Knock::Udp(second.local_addr().expect("addr").port()),
        ]);
        let heard = Arc::new(Mutex::new(Vec::new()));
        let server = tokio::spawn({
            let heard = heard.clone();
            async move {
                let say = |s| heard.lock().expect("list").push(s);
                first.accept().await.expect("knock 1");
                say("tcp");
                let n = second.recv_from(&mut [0; 8]).await.expect("knock 2").0;
                assert_eq!(n, 0, "an empty datagram");
                say("udp");
                let l = TcpListener::bind(to).await.expect("open");
                l.accept().await.expect("connection");
                say("connected");
            }
        });
        let t = Recorder::off();
        let limit = Duration::from_secs(5);
        let (_tcp, opened) = connect(&[to], &k, limit, &t, Place::Host(0))
            .await
            .expect("in");
        server.await.expect("server");
        assert_eq!(*heard.lock().expect("list"), ["tcp", "udp", "connected"]);
        assert!(with_open(|o| o.contains_key(&to)));
        drop(opened);
        assert!(!with_open(|o| o.contains_key(&to)));
    }

    /// While a connection is up, a second one tries the port first: the row may be what closes it.
    #[tokio::test]
    async fn an_open_port_is_not_knocked_on_again() {
        let knocked = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let target = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let to = target.local_addr().expect("addr");
        let k = row(vec![Knock::Tcp(knocked.local_addr().expect("addr").port())]);
        let (t, limit) = (Recorder::off(), Duration::from_secs(5));
        let _first = connect(&[to], &k, limit, &t, Place::Host(0))
            .await
            .expect("in");
        knocked.accept().await.expect("knocked on for the first");
        let _second = connect(&[to], &k, limit, &t, Place::Host(0))
            .await
            .expect("in");
        let quiet = timeout(Duration::from_millis(200), knocked.accept()).await;
        assert!(quiet.is_err(), "no knock for the second");
    }

    /// Ports that refuse are no failure, and the error is that of the connection.
    #[tokio::test]
    async fn a_refused_knock_is_no_failure() {
        let closed = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = closed.local_addr().expect("addr").port();
        drop(closed);
        let k = row(vec![Knock::Tcp(port), Knock::Udp(port), Knock::Udp(port)]);
        let to: SocketAddr = ([127, 0, 0, 1], port).into();
        let limit = Duration::from_secs(5);
        let e = connect(&[to], &k, limit, &Recorder::off(), Place::Host(0)).await;
        assert_eq!(
            e.expect_err("closed").kind(),
            io::ErrorKind::ConnectionRefused
        );
    }
}
