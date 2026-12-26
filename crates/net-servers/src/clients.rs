//! Who gets an answer. Both protocols have no sign-in, and a TFTP request can carry a false sender: without a rule the
//! server would send files to whatever address on the Internet somebody writes into a packet.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// A network: an address and the length of its prefix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Net {
    pub addr: IpAddr,
    pub prefix: u8,
}

impl Net {
    pub fn holds(&self, ip: IpAddr) -> bool {
        match (self.addr, plain(ip)) {
            (IpAddr::V4(a), IpAddr::V4(b)) => {
                let shift = 32 - u32::from(self.prefix.min(32));
                u32::from(a).checked_shr(shift) == u32::from(b).checked_shr(shift)
            }
            (IpAddr::V6(a), IpAddr::V6(b)) => {
                let shift = 128 - u32::from(self.prefix.min(128));
                u128::from(a).checked_shr(shift) == u128::from(b).checked_shr(shift)
            }
            _ => false,
        }
    }
}

/// See the module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Clients {
    /// Private addresses and the server's own network.
    Near(Net),
    /// Only these.
    Only(Vec<Net>),
}

/// Most networks in one list.
const MAX: usize = 32;

/// An IPv4 address that came as IPv6.
fn plain(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(a) => a.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        v4 => v4,
    }
}

fn private(ip: IpAddr) -> bool {
    match plain(ip) {
        IpAddr::V4(a) => {
            let [x, y, ..] = a.octets();
            a.is_private() || a.is_loopback() || a.is_link_local() || (x == 100 && y & 0xC0 == 64)
        }
        IpAddr::V6(a) => {
            let first = a.segments()[0];
            a.is_loopback() || first & 0xFE00 == 0xFC00 || first & 0xFFC0 == 0xFE80
        }
    }
}

impl Clients {
    pub fn allow(&self, ip: IpAddr) -> bool {
        match self {
            Clients::Near(net) => private(ip) || net.holds(ip),
            Clients::Only(nets) => nets.iter().any(|n| n.holds(ip)),
        }
    }

    /// `192.0.2.7, 10.0.0.0/8`; empty: [`Clients::Near`]. The error is the part that isn't an address.
    pub fn parse(text: &str, own: Net) -> Result<Clients, String> {
        let mut nets = Vec::new();
        for part in text
            .split([',', ';', ' '])
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            let bad = || part.chars().take(60).collect::<String>();
            let (addr, prefix) = match part.split_once('/') {
                Some((a, p)) => (a, Some(p.parse::<u8>().map_err(|_| bad())?)),
                None => (part, None),
            };
            let addr: IpAddr = addr.parse().map_err(|_| bad())?;
            let most = if addr.is_ipv4() { 32 } else { 128 };
            let prefix = prefix.unwrap_or(most);
            if prefix > most || nets.len() == MAX {
                return Err(bad());
            }
            nets.push(Net { addr, prefix });
        }
        Ok(if nets.is_empty() {
            Clients::Near(own)
        } else {
            Clients::Only(nets)
        })
    }
}

/// Never a client: such a sender is made up, and an answer would reach many or nobody.
pub fn nobody(ip: IpAddr) -> bool {
    match plain(ip) {
        IpAddr::V4(a) => a.is_unspecified() || a.is_multicast() || a == Ipv4Addr::BROADCAST,
        IpAddr::V6(a) => a == Ipv6Addr::UNSPECIFIED || a.is_multicast(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().expect("address")
    }

    #[test]
    fn near_is_private_or_the_same_network() {
        let own = Net {
            addr: ip("203.0.113.9"),
            prefix: 25,
        };
        let near = Clients::parse("  ", own).expect("empty");
        for yes in [
            "10.1.2.3",
            "192.168.0.7",
            "172.31.0.1",
            "127.0.0.1",
            "169.254.3.4",
            "100.64.0.1",
            "203.0.113.100",
            "::ffff:10.0.0.1",
            "::1",
            "fe80::1",
            "fd00::7",
        ] {
            assert!(near.allow(ip(yes)), "{yes}");
        }
        for no in [
            "203.0.113.200",
            "198.51.100.1",
            "100.128.0.1",
            "172.32.0.1",
            "2001:db8::1",
            "::ffff:198.51.100.1",
        ] {
            assert!(!near.allow(ip(no)), "{no}");
        }
    }

    #[test]
    fn a_list_is_exactly_that_list() {
        let own = Net {
            addr: ip("10.0.0.1"),
            prefix: 24,
        };
        let only = Clients::parse("192.0.2.7, 198.51.100.0/24 2001:db8::/32", own).expect("list");
        assert!(only.allow(ip("192.0.2.7")) && only.allow(ip("198.51.100.200")));
        assert!(only.allow(ip("2001:db8:1::5")));
        assert!(!only.allow(ip("192.0.2.8")) && !only.allow(ip("10.0.0.2")));
        assert!(
            Clients::parse("0.0.0.0/0", own)
                .expect("all")
                .allow(ip("8.8.8.8"))
        );
        for bad in ["router1", "10.0.0.0/33", "10.0.0.0/x", "10.0.0", "1.2.3.4/"] {
            assert!(Clients::parse(bad, own).is_err(), "{bad}");
        }
    }

    #[test]
    fn made_up_senders() {
        for a in ["0.0.0.0", "255.255.255.255", "224.0.0.1", "::", "ff02::1"] {
            assert!(nobody(ip(a)), "{a}");
        }
        assert!(!nobody(ip("192.0.2.1")));
    }
}
