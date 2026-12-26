//! Opening the ports.
//!
//! macOS lets every user open a port below 1024, but only on all addresses at once; on one address it wants an
//! administrator. All addresses is what nobody chose. So there the socket is tied to the one network card first
//! (`IP_BOUND_IF`) and opened after that: packets from other cards never reach it.

use crate::{Proto, StartError};
use socket2::{Domain, Protocol, Socket, Type};
use std::io::{self, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

fn why(e: io::Error, proto: Proto, ip: IpAddr, port: u16) -> StartError {
    match e.kind() {
        // Windows also says "denied" (10013) for a port that Hyper-V or another service has set aside.
        ErrorKind::PermissionDenied => StartError::PortReserved(proto, port),
        ErrorKind::AddrInUse => StartError::PortTaken(proto, port),
        ErrorKind::AddrNotAvailable => StartError::NoAddress(ip),
        _ => StartError::Other(e.to_string()),
    }
}

fn socket(ip: IpAddr, port: u16, card: &str, proto: Proto) -> io::Result<Socket> {
    let make = || -> io::Result<Socket> {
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
    };
    let s = make()?;
    match s.bind(&SocketAddr::new(ip, port).into()) {
        Err(e) if e.kind() == ErrorKind::PermissionDenied && cfg!(target_os = "macos") => {
            let s = make()?;
            match on_card(&s, ip, card)? {
                true => {
                    let all = match ip {
                        IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
                        IpAddr::V6(_) => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
                    };
                    s.bind(&SocketAddr::new(all, port).into())?;
                    Ok(s)
                }
                false => Err(e),
            }
        }
        r => r.map(|()| s),
    }
}

/// Ties `s` to `card`; `false`: that can't be done here.
#[cfg(target_os = "macos")]
fn on_card(s: &Socket, ip: IpAddr, card: &str) -> io::Result<bool> {
    let Some(n) = nix::net::if_::if_nametoindex(card)
        .ok()
        .and_then(std::num::NonZeroU32::new)
    else {
        return Ok(false);
    };
    match ip {
        IpAddr::V4(_) => s.bind_device_by_index_v4(Some(n))?,
        IpAddr::V6(_) => s.bind_device_by_index_v6(Some(n))?,
    }
    Ok(true)
}

#[cfg(not(target_os = "macos"))]
fn on_card(_: &Socket, _: IpAddr, _: &str) -> io::Result<bool> {
    Ok(false)
}

pub fn udp(ip: IpAddr, port: u16, card: &str) -> Result<tokio::net::UdpSocket, StartError> {
    socket(ip, port, card, Proto::Tftp)
        .and_then(|s| tokio::net::UdpSocket::from_std(s.into()))
        .map_err(|e| why(e, Proto::Tftp, ip, port))
}

pub fn tcp(ip: IpAddr, port: u16, card: &str) -> Result<tokio::net::TcpListener, StartError> {
    socket(ip, port, card, Proto::Http)
        .and_then(|s| {
            s.listen(64)?;
            tokio::net::TcpListener::from_std(s.into())
        })
        .map_err(|e| why(e, Proto::Http, ip, port))
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// On this card only, though the socket is open on "all addresses": a packet through another card doesn't arrive.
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
