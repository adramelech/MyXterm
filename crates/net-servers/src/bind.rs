//! Opening the ports.
//!
//! macOS lets every user open a port below 1024, but only on all addresses at once; on one address it wants an
//! administrator. All addresses is what nobody chose. So there every TFTP packet that wasn't sent to the chosen address, on
//! its network card, is dropped unread ([`Door`]), and HTTP looks at the address of every connection. Tying the socket to
//! the card (`IP_BOUND_IF`) alone is not enough.

use crate::{Proto, StartError};
use socket2::{Domain, Protocol, Socket, Type};
use std::io::{self, ErrorKind};
use std::net::{IpAddr, SocketAddr};
use tokio::net::UdpSocket;

fn why(e: io::Error, proto: Proto, ip: IpAddr, port: u16) -> StartError {
    match e.kind() {
        // Windows also says "denied" (10013) for a port that Hyper-V or another service has set aside.
        ErrorKind::PermissionDenied => StartError::PortReserved(proto, port),
        ErrorKind::AddrInUse => StartError::PortTaken(proto, port),
        ErrorKind::AddrNotAvailable => StartError::NoAddress(ip),
        _ => StartError::Other(e.to_string()),
    }
}

fn make(ip: IpAddr, proto: Proto) -> io::Result<Socket> {
    let domain = if ip.is_ipv4() {
        Domain::IPV4
    } else {
        Domain::IPV6
    };
    let s = match proto {
        Proto::Tftp => Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?,
        Proto::Http => Socket::new(domain, Type::STREAM, Some(Protocol::TCP))?,
    };
    if ip.is_ipv6() {
        s.set_only_v6(true)?;
    }
    // Not on Windows, where it would let another program take the port over.
    #[cfg(unix)]
    if proto == Proto::Http {
        s.set_reuse_address(true)?;
    }
    s.set_nonblocking(true)?;
    Ok(s)
}

/// `true`: open on all addresses, because the system gives this port only so.
fn socket(ip: IpAddr, port: u16, card: &str, proto: Proto) -> io::Result<(Socket, bool)> {
    let s = make(ip, proto)?;
    match s.bind(&SocketAddr::new(ip, port).into()) {
        Err(e) if e.kind() == ErrorKind::PermissionDenied && cfg!(target_os = "macos") => {
            match everywhere(ip, port, card, proto)? {
                Some(s) => Ok((s, true)),
                None => Err(e),
            }
        }
        r => r.map(|()| (s, false)),
    }
}

/// Open on all addresses and tied to `card`; `None`: there is no such card. What comes in must still be checked.
#[cfg(target_os = "macos")]
fn everywhere(ip: IpAddr, port: u16, card: &str, proto: Proto) -> io::Result<Option<Socket>> {
    let Some(n) = card_number(card) else {
        return Ok(None);
    };
    let s = make(ip, proto)?;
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
fn everywhere(_: IpAddr, _: u16, _: &str, _: Proto) -> io::Result<Option<Socket>> {
    Ok(None)
}

#[cfg(target_os = "macos")]
fn card_number(card: &str) -> Option<std::num::NonZeroU32> {
    nix::net::if_::if_nametoindex(card)
        .ok()
        .and_then(std::num::NonZeroU32::new)
}

/// The TFTP port. It gives only what was sent to the chosen address.
pub struct Door {
    sock: UdpSocket,
    #[cfg(target_os = "macos")]
    only: Option<only::Only>,
}

impl Door {
    fn new(s: Socket, ip: IpAddr, card: &str, everywhere: bool) -> io::Result<Door> {
        #[cfg(target_os = "macos")]
        let only = match everywhere {
            true => Some(only::Only::new(&s, ip, card)?),
            false => None,
        };
        #[cfg(not(target_os = "macos"))]
        let _ = (ip, card, everywhere);
        Ok(Door {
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

pub fn udp(ip: IpAddr, port: u16, card: &str) -> Result<Door, StartError> {
    socket(ip, port, card, Proto::Tftp)
        .and_then(|(s, everywhere)| Door::new(s, ip, card, everywhere))
        .map_err(|e| why(e, Proto::Tftp, ip, port))
}

/// Of its connections only those to the chosen address may be answered: see `http::serve`.
pub fn tcp(ip: IpAddr, port: u16, card: &str) -> Result<tokio::net::TcpListener, StartError> {
    socket(ip, port, card, Proto::Http)
        .and_then(|(s, _)| {
            s.listen(64)?;
            tokio::net::TcpListener::from_std(s.into())
        })
        .map_err(|e| why(e, Proto::Http, ip, port))
}

/// As [`udp`] opens a port below 1024 on macOS, for any port.
#[cfg(all(test, target_os = "macos"))]
pub fn udp_everywhere(ip: IpAddr, card: &str) -> Door {
    let s = everywhere(ip, 0, card, Proto::Tftp).expect("socket");
    Door::new(s.expect("card"), ip, card, true).expect("door")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn a_failed_open_says_what_to_do() {
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let e = |k: ErrorKind| why(io::Error::from(k), Proto::Tftp, ip, 69);
        assert_eq!(
            e(ErrorKind::PermissionDenied),
            StartError::PortReserved(Proto::Tftp, 69)
        );
        assert_eq!(
            e(ErrorKind::AddrInUse),
            StartError::PortTaken(Proto::Tftp, 69)
        );
        assert_eq!(e(ErrorKind::AddrNotAvailable), StartError::NoAddress(ip));
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn port_69_works_on_macos_without_an_administrator() {
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let s = match udp(ip, 69, "lo0") {
            Ok(s) => s,
            Err(StartError::PortTaken(..)) => return,
            Err(e) => panic!("{e:?}"),
        };
        let c = std::net::UdpSocket::bind("127.0.0.1:0").expect("client");
        c.send_to(b"x", "127.0.0.1:69").expect("send");
        let mut b = [0; 4];
        let got = tokio::time::timeout(std::time::Duration::from_secs(5), s.recv_from(&mut b));
        assert_eq!(got.await.expect("in time").expect("packet").0, 1);
        assert!(udp(ip, 69, "no-such-card").is_err());
    }
}
