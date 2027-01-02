//! One port of this computer's loopback, only if nobody has it (review M4). The usual way to listen sets SO_REUSEADDR on
//! macOS and Linux, and on macOS that takes the connections away from a program that listens on every address.

use crate::link::Host;
use socket2::{Domain, Protocol, Socket, Type};
use std::io::{Error, ErrorKind};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener};

/// Why the port can't be had.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Taken {
    /// A program of this computer has it.
    InUse,
    /// The system doesn't give it (reserved, not allowed, no such address).
    Refused,
}

/// Listens on `port` of the loopback: for `localhost` in both families, as a browser tries them in an order of its own.
/// A computer without the IPv6 loopback does with the other one.
pub fn listen(host: Host, port: u16) -> Result<Vec<TcpListener>, Taken> {
    let v4 = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let v6 = SocketAddr::from((Ipv6Addr::LOCALHOST, port));
    let one = |a| bind(a).map_err(|e| why(&e));
    match host {
        Host::V4 => Ok(vec![one(v4)?]),
        Host::V6 => Ok(vec![one(v6)?]),
        Host::Localhost => {
            let mut all = vec![one(v4)?];
            match bind(v6) {
                Ok(l) => all.push(l),
                Err(e) if missing(&e) => {}
                Err(e) => return Err(why(&e)),
            }
            Ok(all)
        }
    }
}

fn why(e: &Error) -> Taken {
    match e.kind() {
        ErrorKind::AddrInUse => Taken::InUse,
        _ => Taken::Refused,
    }
}

/// This computer has no such address, or not the whole family.
fn missing(e: &Error) -> bool {
    /// EAFNOSUPPORT of Linux, macOS and Windows.
    const NO_FAMILY: [i32; 3] = [97, 47, 10047];
    e.kind() == ErrorKind::AddrNotAvailable
        || e.raw_os_error().is_some_and(|n| NO_FAMILY.contains(&n))
}

fn bind(addr: SocketAddr) -> std::io::Result<TcpListener> {
    // Windows gives out the loopback's port beside a program that has it on every address. Asking for every address
    // finds that program. It is given back at once, and never listens: no question of the firewall.
    #[cfg(windows)]
    {
        let every = match addr {
            SocketAddr::V4(_) => SocketAddr::from((Ipv4Addr::UNSPECIFIED, addr.port())),
            SocketAddr::V6(_) => SocketAddr::from((Ipv6Addr::UNSPECIFIED, addr.port())),
        };
        drop(socket(every, false)?);
    }
    unshared(addr, 16)
}

/// The port of a local forward or a SOCKS proxy, on whatever address the person chose, only if nobody has it (BUG-350).
/// May wait a moment for a program that has the port and is slow to answer.
#[cfg(unix)]
pub fn for_forward(addr: SocketAddr) -> std::io::Result<TcpListener> {
    unshared(addr, 1024)
}

/// Windows has no SO_REUSEADDR set here, so the usual way takes a port from nobody who listens on the same address.
#[cfg(windows)]
pub fn for_forward(addr: SocketAddr) -> std::io::Result<TcpListener> {
    let l = TcpListener::bind(addr)?;
    l.set_nonblocking(true)?;
    Ok(l)
}

fn unshared(addr: SocketAddr, waiting: i32) -> std::io::Result<TcpListener> {
    let s = match socket(addr, false) {
        // A closed connection keeps the port for up to a minute: a second sign-in would find it taken by the first one.
        #[cfg(unix)]
        Err(e) if e.kind() == ErrorKind::AddrInUse && nobody_listens(addr) => socket(addr, true)?,
        s => s?,
    };
    // Set after the port is ours it takes none from anybody. Linux lets the next one have the port beside what is left of
    // this one's connections only if this one had it, too.
    #[cfg(unix)]
    s.set_reuse_address(true)?;
    s.listen(waiting)?;
    s.set_nonblocking(true)?;
    Ok(s.into())
}

/// Only a clear refusal counts: a program that is slow to take connections still has the port.
#[cfg(unix)]
fn nobody_listens(addr: SocketAddr) -> bool {
    let tried = std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(300));
    tried.is_err_and(|e| e.kind() == ErrorKind::ConnectionRefused)
}

/// `reuse`: SO_REUSEADDR, only after [`nobody_listens`].
fn socket(addr: SocketAddr, reuse: bool) -> std::io::Result<Socket> {
    let s = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
    // Every address (a forward's choice) stays as the system has it: on most, IPv4 comes in there too.
    if addr.is_ipv6() && !addr.ip().is_unspecified() {
        s.set_only_v6(true)?;
    }
    #[cfg(windows)]
    alone(&s)?;
    if reuse {
        s.set_reuse_address(true)?;
    }
    s.bind(&addr.into())?;
    Ok(s)
}

/// SO_EXCLUSIVEADDRUSE: no other program can take the port beside this one.
#[cfg(windows)]
#[allow(unsafe_code)]
fn alone(s: &Socket) -> std::io::Result<()> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{SO_EXCLUSIVEADDRUSE, SOL_SOCKET, setsockopt};
    let on: i32 = 1;
    // SAFETY: the socket is open for the whole call, and the value is one i32 that outlives it, with its size. The
    // function keeps no pointer.
    let r = unsafe {
        setsockopt(
            s.as_raw_socket() as _,
            SOL_SOCKET,
            SO_EXCLUSIVEADDRUSE,
            (&raw const on).cast(),
            size_of::<i32>() as i32,
        )
    };
    if r == 0 {
        Ok(())
    } else {
        Err(Error::last_os_error())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A port that was free a moment ago in both families.
    fn free() -> u16 {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port");
        l.local_addr().expect("its address").port()
    }

    /// A program whose queue is full answers no connection, and still has its port.
    #[cfg(unix)]
    #[test]
    fn a_program_that_is_slow_to_answer_still_has_its_port() {
        let s = Socket::new(Domain::IPV4, Type::STREAM, None).expect("socket");
        s.bind(&SocketAddr::from((Ipv4Addr::LOCALHOST, 0)).into())
            .expect("bind");
        s.listen(1).expect("listen");
        let at = TcpListener::from(s);
        let addr = at.local_addr().expect("its address");
        let wait = std::time::Duration::from_millis(200);
        let mut held = Vec::new();
        while let Ok(c) = std::net::TcpStream::connect_timeout(&addr, wait) {
            held.push(c);
            assert!(held.len() < 1000, "the queue never fills");
        }
        assert!(!nobody_listens(addr));
        assert!(matches!(listen(Host::V4, addr.port()), Err(Taken::InUse)));
        drop((held, at));
    }

    fn has_v6() -> bool {
        TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).is_ok()
    }

    #[test]
    fn it_listens_on_the_loopback_only() {
        for (host, most) in [(Host::V4, 1), (Host::Localhost, 2)] {
            let all = listen(host, free()).expect("free");
            assert!((1..=most).contains(&all.len()));
            for l in all {
                assert!(l.local_addr().expect("address").ip().is_loopback());
            }
        }
    }

    /// The case of a development server: somebody listens on every address, as the usual way to listen does it.
    #[test]
    fn a_port_that_somebody_has_is_never_taken() {
        let v4 = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).expect("v4");
        let port = v4.local_addr().expect("address").port();
        assert_eq!(listen(Host::V4, port).err(), Some(Taken::InUse));
        assert_eq!(listen(Host::Localhost, port).err(), Some(Taken::InUse));
        drop(v4);
        if has_v6() {
            let s = Socket::new(Domain::IPV6, Type::STREAM, None).expect("v6");
            s.set_only_v6(true).expect("v6 only");
            #[cfg(unix)]
            s.set_reuse_address(true).expect("as the usual way");
            let every = SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0));
            s.bind(&every.into()).expect("bind");
            s.listen(1).expect("listen");
            let at = s.local_addr().expect("address").as_socket().expect("ip");
            assert_eq!(listen(Host::V6, at.port()).err(), Some(Taken::InUse));
            assert_eq!(listen(Host::Localhost, at.port()).err(), Some(Taken::InUse));
        }
    }

    /// BUG-350: on macOS a forward took the browser's requests away from a program that has the port on every address.
    #[test]
    fn a_forward_takes_no_port_from_a_program_that_listens() {
        #[cfg(unix)]
        {
            let every = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).expect("v4");
            let port = every.local_addr().expect("address").port();
            let e = for_forward(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).err();
            assert_eq!(e.map(|e| e.kind()), Some(ErrorKind::AddrInUse));
        }
        // The same address, and the port again as soon as it is free, with what is left of a connection.
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, free()));
        for _ in 0..2 {
            let l = for_forward(addr).expect("free");
            let e = for_forward(addr).err();
            assert_eq!(e.map(|e| e.kind()), Some(ErrorKind::AddrInUse));
            l.set_nonblocking(false).expect("waits");
            let mut client = std::net::TcpStream::connect(addr).expect("up");
            // The question whether somebody listens may have come before it.
            let mine = client.local_addr().expect("address");
            while l.accept().expect("comes").1 != mine {}
            let _ = std::io::Read::read(&mut client, &mut [0u8; 1]);
        }
        // Port 0 and every address, as a tunnel may ask for.
        let any = for_forward(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))).expect("any");
        assert_ne!(any.local_addr().expect("address").port(), 0);
    }

    #[test]
    fn a_second_one_on_the_same_port_is_refused() {
        let port = free();
        let first = listen(Host::V4, port).expect("free");
        assert_eq!(listen(Host::V4, port).err(), Some(Taken::InUse));
        drop(first);
        assert!(listen(Host::V4, port).is_ok(), "free again at once");
    }

    /// The side that closes first keeps the connection for a while, and with it the port.
    /// On Windows SO_REUSEADDR takes a port from a program that has it, unless that one asked to be alone.
    #[cfg(windows)]
    #[test]
    fn nobody_else_gets_the_port_beside_it() {
        let port = free();
        let _l = listen(Host::V4, port).expect("free");
        let s = Socket::new(Domain::IPV4, Type::STREAM, None).expect("socket");
        s.set_reuse_address(true).expect("set");
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        assert!(s.bind(&addr.into()).is_err());
    }

    #[test]
    fn a_port_is_free_again_after_it_was_used() {
        let port = free();
        for _ in 0..2 {
            let l = listen(Host::V4, port).expect("free").remove(0);
            l.set_nonblocking(false).expect("waits");
            let mut browser = std::net::TcpStream::connect(("127.0.0.1", port)).expect("up");
            drop(l.accept().expect("comes"));
            let mut end = [0u8; 1];
            let _ = std::io::Read::read(&mut browser, &mut end);
        }
        assert!(listen(Host::V4, port).is_ok());
    }
}
