//! This computer's own addresses, with the size of the network each is in.

use std::net::{IpAddr, Ipv4Addr};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Own {
    /// The network card's name, as the system gives it.
    pub card: String,
    pub ip: IpAddr,
    pub prefix: u8,
}

/// Most addresses told; a container host has hundreds of cards.
const MAX: usize = 64;

/// Whether an address is one to offer: no loopback, nothing that only works with a zone, no address the system made up
/// because nobody gave it one.
fn useful(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => !(a.is_loopback() || a.is_link_local() || a.is_unspecified()),
        IpAddr::V6(a) => {
            !(a.is_loopback() || a.is_unspecified() || a.segments()[0] & 0xFFC0 == 0xFE80)
        }
    }
}

/// IPv4 before IPv6, then by card. Asks the system: call it off the UI thread.
pub fn addresses() -> Vec<Own> {
    let Ok(cards) = sysinfo::Networks::new_with_refreshed_list() else {
        return Vec::new();
    };
    let mut out: Vec<Own> = Vec::new();
    for (name, card) in &cards {
        let useful = card.ip_networks().iter().filter(|n| useful(n.addr));
        out.extend(useful.map(|n| Own {
            card: name.to_string_lossy().into_owned(),
            ip: n.addr,
            prefix: n.prefix,
        }));
    }
    out.sort_by(|a, b| (a.ip.is_ipv6(), &a.card, a.ip).cmp(&(b.ip.is_ipv6(), &b.card, b.ip)));
    out.dedup();
    out.truncate(MAX);
    out
}

/// What a card is, by its name: 0 an ordinary one, 1 one for virtual machines or containers inside this computer, 2 a
/// tunnel (VPN), whose network is the company's or somebody else's.
///
/// By the usual names only: a Windows VPN connection has the name that its user gave it.
pub fn card_kind(card: &str) -> u8 {
    let c = card.to_lowercase();
    let base = c.trim_end_matches(|d: char| d.is_ascii_digit());
    let short = [
        "utun", "tun", "tap", "wg", "wt", "ppp", "ipsec", "gpd", "cscotun", "zt", "nebula",
    ];
    let words = [
        "tailscale",
        "wireguard",
        "openvpn",
        "zerotier",
        "netbird",
        "wintun",
        "tap-windows",
        "vpn",
    ];
    if short.contains(&base) || c.starts_with("zt") || words.iter().any(|w| c.contains(w)) {
        return 2;
    }
    let inner = [
        "docker",
        "br-",
        "veth",
        "virbr",
        "vmnet",
        "vboxnet",
        "bridge",
        "lxc",
        "lxdbr",
        "cni",
        "podman",
        "vethernet",
    ];
    u8::from(inner.iter().any(|w| c.starts_with(w)))
}

/// A tunnel: no hardware addresses there, and mostly not one's own network.
pub fn tunnel(card: &str) -> bool {
    card_kind(card) == 2
}

/// "This computer only", with the card's name where a name is needed (macOS, a port below 1024).
pub fn loopback() -> Own {
    Own {
        card: if cfg!(target_os = "linux") {
            "lo"
        } else {
            "lo0"
        }
        .into(),
        ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        prefix: 8,
    }
}

/// The address the system would use to reach the rest of the world, the best guess for "my network". Sends nothing: a UDP
/// socket only asks for the route.
pub fn main_address() -> Option<IpAddr> {
    let s = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    s.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    s.local_addr().ok().map(|a| a.ip()).filter(|ip| useful(*ip))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_by_their_names() {
        for t in [
            "utun4",
            "tun0",
            "wg0",
            "ppp0",
            "tailscale0",
            "Tailscale",
            "OpenVPN TAP-Windows6",
            "ztabc12345",
            "Company VPN",
        ] {
            assert!(tunnel(t), "{t}");
        }
        for (k, c) in [
            (0, "en0"),
            (0, "eth0"),
            (0, "wlan0"),
            (0, "wlp3s0"),
            (0, "Ethernet 2"),
            (0, "WLAN"),
            (0, "br0"),
            (1, "docker0"),
            (1, "br-0a1b2c"),
            (1, "vEthernet (WSL)"),
        ] {
            assert_eq!(card_kind(c), k, "{c}");
        }
    }

    #[test]
    fn only_addresses_worth_offering() {
        for no in [
            "127.0.0.1",
            "169.254.7.7",
            "0.0.0.0",
            "::1",
            "fe80::1",
            "::",
        ] {
            assert!(!useful(no.parse().expect("address")), "{no}");
        }
        for yes in ["192.0.2.1", "10.0.0.1", "2001:db8::1", "fd00::1"] {
            assert!(useful(yes.parse().expect("address")), "{yes}");
        }
        let own = addresses();
        assert!(
            own.iter()
                .all(|a| !a.card.is_empty() && a.prefix <= if a.ip.is_ipv4() { 32 } else { 128 })
        );
        // Where the system names a way out, its address is one of these.
        if let Some(ip) = main_address() {
            assert!(own.iter().any(|a| a.ip == ip), "{ip} in {own:?}");
        }
    }
}
