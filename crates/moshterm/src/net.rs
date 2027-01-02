//! The UDP side: a socket that isn't tied to one network, and a new one when nothing comes any more.

use myxterm_mosh::Millis;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use tokio::net::UdpSocket;

/// Without a packet for so long a new socket is tried: a router may hold a way for the old one that leads nowhere. Then
/// once more after a longer time, and never again until this computer's network changes.
const NEW_SOCKET: [u64; 2] = [10_000, 30_000];
/// More than any datagram we read (`limits::MAX_DATAGRAM`), so that a longer one is seen as too long.
pub(crate) const BUFFER: usize = 4096;

pub(crate) struct Net {
    peer: SocketAddr,
    socket: UdpSocket,
    /// The one before: an answer may still be on its way to it.
    old: Option<UdpSocket>,
    made: u64,
    /// How many were made since the last packet or change of network.
    tries: usize,
}

/// The address as we compare it: an IPv4 one written as IPv6 is the same place.
fn plain(a: SocketAddr) -> (IpAddr, u16, u32) {
    let scope = match a {
        SocketAddr::V6(v) if v.ip().to_ipv4_mapped().is_none() => v.scope_id(),
        _ => 0,
    };
    (a.ip().to_canonical(), a.port(), scope)
}

fn bind(peer: SocketAddr) -> io::Result<UdpSocket> {
    let any: IpAddr = match peer {
        SocketAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
        SocketAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
    };
    let s = std::net::UdpSocket::bind((any, 0))?;
    s.set_nonblocking(true)?;
    UdpSocket::from_std(s)
}

impl Net {
    /// Call it inside the runtime. `ssh`: where the checked SSH connection went; UDP goes to the same address.
    pub(crate) fn new(ssh: SocketAddr, port: u16, now: Millis) -> io::Result<Net> {
        let (ip, _, scope) = plain(ssh);
        let mut peer = SocketAddr::new(ip, port);
        if let SocketAddr::V6(v) = &mut peer {
            v.set_scope_id(scope);
        }
        Ok(Net {
            peer,
            socket: bind(peer)?,
            old: None,
            made: now.0,
            tries: 0,
        })
    }

    pub(crate) fn peer(&self) -> SocketAddr {
        self.peer
    }

    /// An error is a lost packet: no network right now, a full buffer. What matters is sent again anyway.
    pub(crate) fn send(&self, packet: &[u8]) {
        let _ = self.socket.try_send_to(packet, self.peer);
    }

    /// When [`Net::renew`] has something to do. `heard`: the last fresh packet.
    pub(crate) fn renew_at(&self, heard: Millis) -> Option<Millis> {
        let tries = if heard.0 > self.made { 0 } else { self.tries };
        let wait = NEW_SOCKET.get(tries)?;
        Some(Millis(heard.0.max(self.made) + wait))
    }

    /// This computer's network changed: the count begins again.
    pub(crate) fn moved(&mut self, now: Millis) {
        (self.made, self.tries) = (now.0, 0);
    }

    pub(crate) fn renew(&mut self, heard: Millis, now: Millis) {
        if self.renew_at(heard).is_none_or(|t| now < t) {
            return;
        }
        if heard.0 > self.made {
            self.tries = 0;
        }
        self.tries += 1;
        self.made = now.0;
        if let Ok(new) = bind(self.peer) {
            self.old = Some(std::mem::replace(&mut self.socket, new));
        }
    }

    /// Waits for a packet from the server; from anywhere else it is dropped unseen. `None`: an error, which says
    /// nothing about the session (an ICMP answer, a network that went away).
    pub(crate) async fn receive(&self, into: &mut [u8]) -> Option<usize> {
        loop {
            let (buffer, second) = into.split_at_mut(into.len() / 2);
            let old = async {
                match &self.old {
                    Some(s) => s.recv_from(second).await,
                    None => std::future::pending().await,
                }
            };
            let (r, from_old) = tokio::select! {
                r = self.socket.recv_from(buffer) => (r, false),
                r = old => (r, true),
            };
            match r {
                Ok((n, from)) if plain(from) == plain(self.peer) => {
                    if from_old {
                        let half = into.len() / 2;
                        into.copy_within(half..half + n, 0);
                    }
                    return Some(n);
                }
                Ok(_) => {}
                Err(_) => return None,
            }
        }
    }

    /// The same without waiting, for what came meanwhile.
    pub(crate) fn receive_more(&self, into: &mut [u8]) -> Option<usize> {
        match self.socket.try_recv_from(into) {
            Ok((n, from)) if plain(from) == plain(self.peer) => Some(n),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_place() {
        let p = |t: &str| plain(t.parse().unwrap());
        assert_eq!(p("[::ffff:192.0.2.1]:60001"), p("192.0.2.1:60001"));
        assert_ne!(p("192.0.2.1:60001"), p("192.0.2.1:60002"));
        assert_ne!(p("192.0.2.1:60001"), p("192.0.2.2:60001"));
        assert_ne!(p("[fe80::1%4]:60001"), p("[fe80::1%5]:60001"));
        assert_eq!(p("[fe80::1%4]:60001"), p("[fe80::1%4]:60001"));
    }

    #[tokio::test]
    async fn only_the_server_is_heard_also_on_the_old_socket() {
        let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let other = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let at = server.local_addr().unwrap();
        let mut net = Net::new("127.0.0.1:22".parse().unwrap(), at.port(), Millis(0)).unwrap();
        assert_eq!(net.peer(), at);
        let mut b = [0; BUFFER];
        // The first try of a new socket may not be writable yet.
        net.socket.writable().await.unwrap();
        net.send(b"one");
        let (n, first) = server.recv_from(&mut b).await.unwrap();
        assert_eq!(&b[..n], b"one");
        other.send_to(b"liar", first).await.unwrap();
        server.send_to(b"yes", first).await.unwrap();
        assert_eq!(net.receive(&mut b).await, Some(3));
        assert_eq!(&b[..3], b"yes");

        net.renew(Millis(5_000), Millis(14_999));
        assert!(net.old.is_none());
        net.renew(Millis(5_000), Millis(15_000));
        assert!(net.old.is_some());
        assert_eq!(net.renew_at(Millis(5_000)), Some(Millis(45_000)));
        net.socket.writable().await.unwrap();
        net.send(b"two");
        let (_, second) = server.recv_from(&mut b).await.unwrap();
        assert_ne!(first.port(), second.port());
        server.send_to(b"late", first).await.unwrap();
        assert_eq!(net.receive(&mut b).await, Some(4));
        assert_eq!(&b[..4], b"late");

        // A host that is gone gets no third one, unless the network here changes.
        net.renew(Millis(5_000), Millis(45_000));
        assert_eq!(net.renew_at(Millis(5_000)), None);
        net.moved(Millis(100_000));
        assert_eq!(net.renew_at(Millis(5_000)), Some(Millis(110_000)));
        net.renew(Millis(5_000), Millis(110_000));
        net.renew(Millis(5_000), Millis(140_000));
        assert_eq!(net.renew_at(Millis(5_000)), None);
        assert_eq!(
            net.renew_at(Millis(150_000)),
            Some(Millis(160_000)),
            "it was heard again"
        );
    }
}
