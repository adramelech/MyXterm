//! Opening the ports.
//!
//! macOS lets every user open a port below 1024, but only on all addresses at once; on one address it wants an
//! administrator. All addresses is what nobody chose. So there every TFTP packet that wasn't sent to the chosen address, on
//! its network card, is dropped unread ([`UdpDoor`]), and the address of every TCP connection is looked at ([`TcpDoor`]). Tying the socket to
//! the card (`IP_BOUND_IF`) alone is not enough.

use crate::doors::{self, Listed};
use crate::guest::{Guest, Places};
use crate::hub::{Hub, whom};
use crate::{Kind, Refusal, StartError, clients};
use socket2::{Domain, Protocol, SockRef, Socket, Type};
use std::collections::HashMap;
use std::io::{self, ErrorKind};
use std::net::{IpAddr, SocketAddr};
use std::ops::RangeInclusive;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::Semaphore;
use tokio::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Via {
    Tcp,
    Udp,
}

/// An open port. Only [`crate::start`] opens them, so what it checks holds for every server.
pub enum Door {
    Tcp(TcpDoor),
    Udp(UdpDoor),
}

/// A port that is ours, but nobody gets through it yet: first it must be on the list of open ports. A tunnel of our own
/// that found it open and not on the list would bring a far host in as "this computer" (code review R1, C-M3).
pub(crate) struct Bound {
    sock: Socket,
    everywhere: bool,
    kind: Kind,
    via: Via,
    pub addr: SocketAddr,
}

pub(crate) fn bind(
    ip: IpAddr,
    card: &str,
    kind: Kind,
    via: Via,
    port: u16,
) -> Result<Bound, StartError> {
    let bound = || {
        let (sock, everywhere) = socket(ip, port, card, via)?;
        let port = local(&sock)?.port();
        let addr = SocketAddr::new(ip, port);
        Ok(Bound {
            sock,
            everywhere,
            kind,
            via,
            addr,
        })
    };
    bound().map_err(|e| why(e, kind, ip, port))
}

fn local(s: &Socket) -> io::Result<SocketAddr> {
    let at = s.local_addr()?.as_socket();
    at.ok_or_else(|| ErrorKind::AddrNotAvailable.into())
}

impl Bound {
    /// Opens it. `listed`: its entry on the list, which stays as long as the door.
    pub fn listen(self, card: &str, listed: Listed) -> Result<Door, StartError> {
        let (ip, kind, port) = (self.addr.ip(), self.kind, self.addr.port());
        let door = || match self.via {
            Via::Udp => {
                let mut d = UdpDoor::new(self.sock, ip, card, self.everywhere)?;
                d.listed = Some(listed);
                Ok(Door::Udp(d))
            }
            Via::Tcp => {
                self.sock.listen(64)?;
                let listener = TcpListener::from_std(self.sock.into())?;
                Ok(Door::Tcp(TcpDoor::new(kind, listener, listed)))
            }
        };
        door().map_err(|e| why(e, kind, ip, port))
    }
}

fn why(e: io::Error, kind: Kind, ip: IpAddr, port: u16) -> StartError {
    match e.kind() {
        // Windows also says "denied" (10013) for a port that Hyper-V or another service has set aside.
        ErrorKind::PermissionDenied => StartError::PortReserved(kind, port),
        ErrorKind::AddrInUse => StartError::PortTaken(kind, port),
        ErrorKind::AddrNotAvailable => StartError::NoAddress(ip),
        _ => StartError::Other(e.to_string()),
    }
}

fn make(ip: IpAddr, via: Via) -> io::Result<Socket> {
    let domain = if ip.is_ipv4() {
        Domain::IPV4
    } else {
        Domain::IPV6
    };
    let s = match via {
        Via::Udp => Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?,
        Via::Tcp => Socket::new(domain, Type::STREAM, Some(Protocol::TCP))?,
    };
    if ip.is_ipv6() {
        s.set_only_v6(true)?;
    }
    // Not on Windows, where it would let another program take the port over.
    #[cfg(unix)]
    if via == Via::Tcp {
        s.set_reuse_address(true)?;
    }
    // Nor may another program open the same port on purpose.
    #[cfg(windows)]
    s.set_exclusive_address(true)?;
    s.set_nonblocking(true)?;
    Ok(s)
}

/// Buffers of about `bytes` in the system, 2 MiB at most, because anybody near can ask for them; 0: its own choice. It may
/// give less.
pub(crate) fn deep(s: &TcpStream, bytes: u32) {
    if bytes > 0 {
        let (s, n) = (SockRef::from(s), bytes.min(2 << 20) as usize);
        let _ = s.set_recv_buffer_size(n);
        let _ = s.set_send_buffer_size(n);
    }
}

/// `true`: open on all addresses, because the system gives this port only so.
fn socket(ip: IpAddr, port: u16, card: &str, via: Via) -> io::Result<(Socket, bool)> {
    let s = make(ip, via)?;
    match s.bind(&SocketAddr::new(ip, port).into()) {
        Err(e) if e.kind() == ErrorKind::PermissionDenied && cfg!(target_os = "macos") => {
            match everywhere(ip, port, card, via)? {
                Some(s) => Ok((s, true)),
                None => Err(e),
            }
        }
        r => r.map(|()| (s, false)),
    }
}

/// Open on all addresses and tied to `card`; `None`: there is no such card. What comes in must still be checked.
#[cfg(target_os = "macos")]
fn everywhere(ip: IpAddr, port: u16, card: &str, via: Via) -> io::Result<Option<Socket>> {
    let Some(n) = card_number(card) else {
        return Ok(None);
    };
    let s = make(ip, via)?;
    let all: IpAddr = match ip {
        IpAddr::V4(_) => {
            s.bind_device_by_index_v4(Some(n))?;
            std::net::Ipv4Addr::UNSPECIFIED.into()
        }
        IpAddr::V6(_) => {
            s.bind_device_by_index_v6(Some(n))?;
            std::net::Ipv6Addr::UNSPECIFIED.into()
        }
    };
    s.bind(&SocketAddr::new(all, port).into())?;
    Ok(Some(s))
}

#[cfg(not(target_os = "macos"))]
fn everywhere(_: IpAddr, _: u16, _: &str, _: Via) -> io::Result<Option<Socket>> {
    Ok(None)
}

#[cfg(target_os = "macos")]
fn card_number(card: &str) -> Option<std::num::NonZeroU32> {
    nix::net::if_::if_nametoindex(card)
        .ok()
        .and_then(std::num::NonZeroU32::new)
}

/// Connections without a sign-in at one door, all clients together. Each costs the most memory a stranger can take.
const UNSIGNED: usize = 6;

/// What a server lets one client have before it signed in.
#[derive(Clone, Copy, Debug)]
pub struct SignIn {
    pub time: Duration,
    /// Bytes at most, each way.
    pub bytes: u64,
    /// Such connections with one client.
    pub each: usize,
}

/// Open connections and their time. Those that never said a word are among them.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub all: usize,
    pub each: usize,
    /// `None`: this protocol has no sign-in.
    pub sign_in: Option<SignIn>,
    /// Without a byte either way.
    pub silent: Option<Duration>,
    pub total: Option<Duration>,
}

/// Each connection holds a copy of its client's mark; no longer than there are connections.
#[derive(Default)]
struct Marks(Mutex<HashMap<IpAddr, Arc<()>>>);

impl Marks {
    /// `None`: this client has `most` already, or everybody together `all`.
    fn take(&self, whom: IpAddr, most: usize, together: usize) -> Option<Arc<()>> {
        let mut all = self.0.lock().unwrap_or_else(|p| p.into_inner());
        all.retain(|_, m| Arc::strong_count(m) > 1);
        if all
            .values()
            .map(|m| Arc::strong_count(m) - 1)
            .sum::<usize>()
            >= together
        {
            return None;
        }
        let mark = Arc::clone(all.entry(whom).or_default());
        (Arc::strong_count(&mark) <= most + 1).then_some(mark)
    }
}

/// A TCP port. It gives only clients that may come, to the chosen address.
pub struct TcpDoor {
    kind: Kind,
    listener: TcpListener,
    all: OnceLock<Arc<Semaphore>>,
    each: Marks,
    unsigned: Marks,
    /// After the socket: it is closed first.
    _listed: Listed,
}

impl TcpDoor {
    fn new(kind: Kind, listener: TcpListener, listed: Listed) -> TcpDoor {
        TcpDoor {
            kind,
            listener,
            all: OnceLock::new(),
            each: Marks::default(),
            unsigned: Marks::default(),
            _listed: listed,
        }
    }

    /// The next client; `limits` are the same for all. While every place is taken later ones wait in the system's own
    /// queue. An error: it is broken for good.
    pub async fn accept(&self, hub: &Arc<Hub>, limits: &Limits) -> io::Result<Guest> {
        let all = self
            .all
            .get_or_init(|| Arc::new(Semaphore::new(limits.all)));
        let mut broken = 0;
        loop {
            let place = Arc::clone(all).acquire_owned().await;
            let place = place.map_err(io::Error::other)?;
            let (stream, peer) = match self.listener.accept().await {
                Ok(r) => r,
                Err(e) => {
                    broken += 1;
                    if broken > 100 {
                        return Err(e);
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            };
            broken = 0;
            // Real packets don't come from there, and nobody may look like somebody else.
            if doors::stands_in(peer.ip()) {
                continue;
            }
            // macOS, a port below 1024: the socket is open on all addresses.
            if !stream.local_addr().is_ok_and(|a| a.ip() == hub.ip) {
                continue;
            }
            let ip = doors::take(peer);
            // Whoever comes through a tunnel was let in by a person.
            if !doors::stands_in(ip) && !hub.may_come(ip) {
                hub.refused(self.kind, ip, "", false, Refusal::Outside);
                continue;
            }
            let Some(own) = self.each.take(whom(ip), limits.each, limits.all) else {
                continue;
            };
            let unsigned = match &limits.sign_in {
                Some(s) => match self.unsigned.take(whom(ip), s.each, UNSIGNED) {
                    Some(m) => Some(m),
                    None => continue,
                },
                None => None,
            };
            let places = Places {
                _all: place,
                _own: own,
                unsigned,
            };
            return Ok(Guest::new(hub, self.kind, ip, stream, *limits, places));
        }
    }
}

/// How long one more door is open.
const EXTRA: Duration = Duration::from_secs(10);

/// One more port for one connection of one client, as FTP needs it. It opens on the chosen address only.
pub(crate) struct ExtraDoor {
    listener: TcpListener,
    client: IpAddr,
    until: Instant,
    port: u16,
    _listed: Listed,
}

impl ExtraDoor {
    /// The first port of `ports` that is free, all of them above 1023.
    pub fn open(
        hub: &Hub,
        kind: Kind,
        client: IpAddr,
        mut ports: RangeInclusive<u16>,
    ) -> io::Result<ExtraDoor> {
        let one = |port| -> io::Result<(TcpListener, SocketAddr, Listed)> {
            let s = make(hub.ip, Via::Tcp)?;
            s.bind(&SocketAddr::new(hub.ip, port).into())?;
            let at = local(&s)?;
            // As in [`Bound`]: first the list, then the port.
            let listed = doors::list(kind, at, &hub.tunnels);
            s.listen(1)?;
            Ok((TcpListener::from_std(s.into())?, at, listed))
        };
        let (listener, at, _listed) = ports
            .find_map(|p| one(p).ok())
            .ok_or(ErrorKind::AddrInUse)?;
        Ok(ExtraDoor {
            listener,
            client: clients::plain(client),
            until: Instant::now() + EXTRA,
            port: at.port(),
            _listed,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// When nobody may come any more.
    pub fn until(&self) -> Instant {
        self.until
    }

    /// The client's connection. Others are turned away and take nothing from its time.
    pub async fn accept(self) -> io::Result<TcpStream> {
        let mine = async {
            loop {
                let (s, from) = self.listener.accept().await?;
                if clients::plain(doors::take(from)) == self.client {
                    return Ok(s);
                }
            }
        };
        tokio::time::timeout_at(self.until, mine)
            .await
            .unwrap_or_else(|_| Err(ErrorKind::TimedOut.into()))
    }
}

/// A UDP port. It gives only what was sent to the chosen address.
pub struct UdpDoor {
    sock: UdpSocket,
    listed: Option<Listed>,
    #[cfg(target_os = "macos")]
    only: Option<only::Only>,
}

impl UdpDoor {
    fn new(s: Socket, ip: IpAddr, card: &str, everywhere: bool) -> io::Result<UdpDoor> {
        #[cfg(target_os = "macos")]
        let only = match everywhere {
            true => Some(only::Only::new(&s, ip, card)?),
            false => None,
        };
        #[cfg(not(target_os = "macos"))]
        let _ = (ip, card, everywhere);
        Ok(UdpDoor {
            sock: UdpSocket::from_std(s.into())?,
            listed: None,
            #[cfg(target_os = "macos")]
            only,
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.sock.local_addr()
    }

    /// Asks the system to hold more packets while nobody reads. It may give less than that.
    pub(crate) fn make_deep(&self) {
        let _ = SockRef::from(&self.sock).set_recv_buffer_size(4 << 20);
    }

    /// From this very port. Not when the system gave it only on all addresses: the packet would leave by another one.
    pub(crate) async fn send_to(&self, p: &[u8], to: SocketAddr) -> io::Result<usize> {
        #[cfg(target_os = "macos")]
        if self.only.is_some() {
            return Err(ErrorKind::Unsupported.into());
        }
        self.sock.send_to(p, to).await
    }

    pub async fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        #[cfg(target_os = "macos")]
        if let Some(only) = &self.only {
            return only.recv_from(&self.sock, buf).await;
        }
        self.sock.recv_from(buf).await
    }
}

/// A socket that is open on all addresses hears what was sent to any of them, and `IP_BOUND_IF` doesn't keep the other
/// network cards out: a socket tied to `en0` gets a packet that came in by `lo0` (macOS 26). So the system is asked for
/// each packet's destination and card, and the rest is dropped before anybody reads it.
#[cfg(target_os = "macos")]
mod only {
    use super::card_number;
    use nix::sys::socket::{
        ControlMessageOwned, MsgFlags, SockaddrStorage, recvmsg, setsockopt, sockopt,
    };
    use std::io::{self, ErrorKind, IoSliceMut};
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
    use std::os::fd::AsRawFd;
    use tokio::io::Interest;
    use tokio::net::UdpSocket;

    pub struct Only {
        ip: IpAddr,
        card: u32,
        /// What this computer sends to its own address comes in by `lo0`, whatever card has the address.
        inside: u32,
    }

    impl Only {
        pub fn new(s: &socket2::Socket, ip: IpAddr, card: &str) -> io::Result<Only> {
            match ip {
                IpAddr::V4(_) => setsockopt(s, sockopt::Ipv4PacketInfo, &true)?,
                IpAddr::V6(_) => setsockopt(s, sockopt::Ipv6RecvPacketInfo, &true)?,
            }
            let number = |c| card_number(c).map(u32::from).ok_or(ErrorKind::NotFound);
            Ok(Only {
                ip,
                card: number(card)?,
                inside: number("lo0")?,
            })
        }

        fn meant(&self, to: IpAddr, card: u32) -> bool {
            to == self.ip && (card == self.card || card == self.inside)
        }

        pub async fn recv_from(
            &self,
            sock: &UdpSocket,
            buf: &mut [u8],
        ) -> io::Result<(usize, SocketAddr)> {
            loop {
                sock.readable().await?;
                match sock.try_io(Interest::READABLE, || self.read(sock, buf)) {
                    Ok(Some(got)) => return Ok(got),
                    // A flood of foreign packets must not keep the transfers waiting.
                    Ok(None) => tokio::task::yield_now().await,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                    Err(e) => return Err(e),
                }
            }
        }

        /// `None`: not for this server, or the system didn't say for whom.
        fn read(
            &self,
            sock: &UdpSocket,
            buf: &mut [u8],
        ) -> io::Result<Option<(usize, SocketAddr)>> {
            let mut parts = [IoSliceMut::new(buf)];
            let mut notes = [0; 256];
            let got = recvmsg::<SockaddrStorage>(
                sock.as_raw_fd(),
                &mut parts,
                Some(&mut notes),
                MsgFlags::MSG_DONTWAIT,
            )?;
            let to = got.cmsgs().ok().and_then(|mut all| {
                all.find_map(|n| match n {
                    ControlMessageOwned::Ipv4PacketInfo(i) => Some((
                        Ipv4Addr::from(u32::from_be(i.ipi_addr.s_addr)).into(),
                        i.ipi_ifindex,
                    )),
                    ControlMessageOwned::Ipv6PacketInfo(i) => {
                        Some((Ipv6Addr::from(i.ipi6_addr.s6_addr).into(), i.ipi6_ifindex))
                    }
                    _ => None,
                })
            });
            if !to.is_some_and(|(to, card)| self.meant(to, card)) {
                return Ok(None);
            }
            let from = got.address.as_ref().and_then(|a| {
                let v4 = a.as_sockaddr_in().map(|a| SocketAddr::V4((*a).into()));
                v4.or_else(|| a.as_sockaddr_in6().map(|a| SocketAddr::V6((*a).into())))
            });
            Ok(from.map(|from| (got.bytes, from)))
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn address_and_card_must_both_be_right() {
            let ip = |s: &str| s.parse::<IpAddr>().expect("address");
            let only = Only {
                ip: ip("192.0.2.1"),
                card: 4,
                inside: 1,
            };
            assert!(only.meant(ip("192.0.2.1"), 4));
            assert!(only.meant(ip("192.0.2.1"), 1), "from this computer itself");
            for (to, card) in [
                ("192.0.2.1", 5),
                ("192.0.2.2", 4),
                ("192.0.2.255", 4),
                ("255.255.255.255", 4),
                ("127.0.0.1", 1),
            ] {
                assert!(!only.meant(ip(to), card), "{to} by {card}");
            }
        }
    }
}

/// As [`open`] opens a port below 1024 on macOS, for any port.
#[cfg(all(test, target_os = "macos"))]
pub fn udp_everywhere(ip: IpAddr, card: &str) -> UdpDoor {
    let s = everywhere(ip, 0, card, Via::Udp).expect("socket");
    UdpDoor::new(s.expect("card"), ip, card, true).expect("door")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nobody() -> Arc<doors::Tunnels> {
        Arc::new(doors::Tunnels::new(|| {}))
    }

    fn open(ip: IpAddr, card: &str, kind: Kind, via: Via, port: u16) -> Result<Door, StartError> {
        let b = bind(ip, card, kind, via, port)?;
        let listed = doors::list(kind, b.addr, &nobody());
        b.listen(card, listed)
    }

    fn addr(d: &Door) -> SocketAddr {
        match d {
            Door::Tcp(d) => d.listener.local_addr(),
            Door::Udp(d) => d.local_addr(),
        }
        .expect("address")
    }

    /// Code review R1, C-M3: a tunnel that asks between the two steps gets "yes, it is not ours", so nobody may get
    /// through yet; and as long as somebody can, it is on the list.
    #[tokio::test]
    async fn a_port_is_on_the_list_before_anybody_gets_through() {
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let come = |at| std::net::TcpStream::connect_timeout(&at, Duration::from_secs(5)).is_ok();
        let b = bind(ip, "lo0", Kind::Http, Via::Tcp, 0).expect("port");
        let at = b.addr;
        assert!(!come(at), "bound and closed");
        assert_eq!(doors::at(at), None);
        let listed = doors::list(Kind::Http, at, &nobody());
        assert!(
            !come(at) && doors::at(at) == Some(Kind::Http),
            "listed and closed"
        );
        let door = b.listen("lo0", listed).expect("door");
        assert!(come(at) && doors::at(at) == Some(Kind::Http));
        drop(door);
        assert!(!come(at) && doors::at(at).is_none());
    }

    /// Code review R1, C-S6: 16 streams of nobody we know ask for as much as they like.
    #[tokio::test]
    async fn buffers_by_a_clients_wish_have_an_end() {
        let l = TcpListener::bind("127.0.0.1:0").await.expect("port");
        let at = l.local_addr().expect("address");
        let s = TcpStream::connect(at).await.expect("connect");
        deep(&s, 16 << 20);
        let s = SockRef::from(&s);
        // Linux says twice of what was asked for.
        let most = if cfg!(target_os = "linux") {
            4 << 20
        } else {
            2 << 20
        };
        for n in [s.recv_buffer_size(), s.send_buffer_size()] {
            let n = n.expect("size");
            assert!(n <= most, "{n}");
        }
    }
    use std::net::Ipv4Addr;

    /// Review R1, S13: nobody fills the places of those who are not signed in, alone or with friends.
    #[test]
    fn marks_count_for_each_and_together() {
        let m = Marks::default();
        let ip = |n: u8| IpAddr::from([10, 0, 0, n]);
        let mut held: Vec<_> = (1..=2).map(|_| m.take(ip(1), 2, 6)).collect();
        assert!(held.iter().all(Option::is_some));
        assert!(m.take(ip(1), 2, 6).is_none(), "two for each");
        held.extend([2, 2, 3, 3].map(|n| m.take(ip(n), 2, 6)));
        assert!(held.iter().all(Option::is_some));
        assert!(m.take(ip(4), 2, 6).is_none(), "six together");
        held.remove(0);
        assert!(m.take(ip(4), 2, 6).is_some(), "one went");
    }

    #[test]
    fn a_failed_open_says_what_to_do() {
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let e = |k: ErrorKind| why(io::Error::from(k), Kind::Tftp, ip, 69);
        assert_eq!(
            e(ErrorKind::PermissionDenied),
            StartError::PortReserved(Kind::Tftp, 69)
        );
        assert_eq!(
            e(ErrorKind::AddrInUse),
            StartError::PortTaken(Kind::Tftp, 69)
        );
        assert_eq!(e(ErrorKind::AddrNotAvailable), StartError::NoAddress(ip));
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn port_69_works_on_macos_without_an_administrator() {
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let udp = |card| open(ip, card, Kind::Tftp, Via::Udp, 69);
        let s = match udp("lo0") {
            Ok(Door::Udp(s)) => s,
            Ok(Door::Tcp(_)) => panic!("not asked for"),
            Err(StartError::PortTaken(..)) => return,
            Err(e) => panic!("{e:?}"),
        };
        let c = std::net::UdpSocket::bind("127.0.0.1:0").expect("client");
        c.send_to(b"x", "127.0.0.1:69").expect("send");
        let mut b = [0; 4];
        let got = tokio::time::timeout(std::time::Duration::from_secs(5), s.recv_from(&mut b));
        assert_eq!(got.await.expect("in time").expect("packet").0, 1);
        assert!(udp("no-such-card").is_err());
    }

    /// Windows: another program that asks for it could else open the same port and take the clients.
    #[tokio::test]
    async fn nobody_shares_the_port() {
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        for via in [Via::Tcp, Via::Udp] {
            let door = open(ip, "lo0", Kind::Http, via, 0).expect("door");
            let at = addr(&door);
            let s = make(ip, via).expect("socket");
            #[cfg(windows)]
            {
                s.set_exclusive_address(false).expect("option");
                s.set_reuse_address(true).expect("option");
            }
            assert!(s.bind(&at.into()).is_err(), "{via:?}");
        }
    }
}
