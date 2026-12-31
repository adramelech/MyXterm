//! Opening the ports.
//!
//! macOS lets every user open a port below 1024, but only on all addresses at once; on one address it wants an
//! administrator. All addresses is what nobody chose. So there every TFTP packet that wasn't sent to the chosen address, on
//! its network card, is dropped unread ([`UdpDoor`]), and the address of every TCP connection is looked at ([`TcpDoor`]). Tying the socket to
//! the card (`IP_BOUND_IF`) alone is not enough.

use crate::guest::{Guest, Places};
use crate::hub::{Hub, whom};
use crate::{Kind, Refusal, StartError};
use socket2::{Domain, Protocol, Socket, Type};
use std::collections::HashMap;
use std::io::{self, ErrorKind};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::Semaphore;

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

impl Door {
    pub(crate) fn local_addr(&self) -> io::Result<SocketAddr> {
        match self {
            Door::Tcp(d) => d.listener.local_addr(),
            Door::Udp(d) => d.local_addr(),
        }
    }
}

pub(crate) fn open(
    ip: IpAddr,
    card: &str,
    kind: Kind,
    via: Via,
    port: u16,
) -> Result<Door, StartError> {
    let door = || match via {
        Via::Udp => {
            let (s, everywhere) = socket(ip, port, card, via)?;
            Ok(Door::Udp(UdpDoor::new(s, ip, card, everywhere)?))
        }
        Via::Tcp => {
            let (s, _) = socket(ip, port, card, via)?;
            s.listen(64)?;
            let listener = TcpListener::from_std(s.into())?;
            Ok(Door::Tcp(TcpDoor::new(kind, listener)))
        }
    };
    door().map_err(|e| why(e, kind, ip, port))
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
    /// `None`: this client has `most` already.
    fn take(&self, whom: IpAddr, most: usize) -> Option<Arc<()>> {
        let mut all = self.0.lock().unwrap_or_else(|p| p.into_inner());
        all.retain(|_, m| Arc::strong_count(m) > 1);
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
}

impl TcpDoor {
    fn new(kind: Kind, listener: TcpListener) -> TcpDoor {
        TcpDoor {
            kind,
            listener,
            all: OnceLock::new(),
            each: Marks::default(),
            unsigned: Marks::default(),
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
            let ip = peer.ip();
            // macOS, a port below 1024: the socket is open on all addresses.
            if !stream.local_addr().is_ok_and(|a| a.ip() == hub.ip) {
                continue;
            }
            if !hub.may_come(ip) {
                hub.refused(self.kind, ip, "", false, Refusal::Outside);
                continue;
            }
            let Some(own) = self.each.take(whom(ip), limits.each) else {
                continue;
            };
            let unsigned = match &limits.sign_in {
                Some(s) => match self.unsigned.take(whom(ip), s.each) {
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

/// A UDP port. It gives only what was sent to the chosen address.
pub struct UdpDoor {
    sock: UdpSocket,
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
            #[cfg(target_os = "macos")]
            only,
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.sock.local_addr()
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
    use std::net::Ipv4Addr;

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
            let at = door.local_addr().expect("address");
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
