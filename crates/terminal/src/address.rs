//! A host address found in the terminal's text, and the ways to open it (TERM-151). Remote text can say anything, so an
//! address is only ever offered on a card that shows the exact target of each choice; nothing here opens anything.

/// The ways to open an address, in the order the card offers them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    Ssh,
    Telnet,
    Web,
    Ping,
}

impl How {
    pub const ALL: [How; 4] = [How::Ssh, How::Telnet, How::Web, How::Ping];

    /// The key that chooses it on the card.
    pub fn key(self) -> &'static str {
        match self {
            How::Ssh => "enter",
            How::Telnet => "t",
            How::Web => "w",
            How::Ping => "p",
        }
    }

    pub fn of_key(key: &str) -> Option<How> {
        How::ALL.into_iter().find(|h| h.key() == key)
    }
}

/// `192.0.2.7`, `192.0.2.7:2222`, `2001:db8::7`, `[2001:db8::7]:22` or `name.example:8443`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    /// Without brackets.
    pub host: String,
    pub port: Option<u16>,
}

impl Address {
    pub fn parse(text: &str) -> Option<Address> {
        let port = |p: &str| p.parse::<u16>().ok().filter(|p| *p > 0);
        let (host, port) = if let Some(rest) = text.strip_prefix('[') {
            let (host, after) = rest.split_once(']')?;
            host.parse::<std::net::Ipv6Addr>().ok()?;
            match after.strip_prefix(':') {
                Some(p) => (host, Some(port(p)?)),
                None if after.is_empty() => (host, None),
                None => return None,
            }
        } else if text.parse::<std::net::Ipv6Addr>().is_ok() {
            (text, None)
        } else {
            match text.split_once(':') {
                Some((h, p)) => (h, Some(port(p)?)),
                None => (text, None),
            }
        };
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':');
        (!host.is_empty() && host.len() <= 253 && !host.starts_with('-') && host.chars().all(plain))
            .then(|| Address {
                host: host.to_owned(),
                port,
            })
    }

    /// The port `how` uses: the one in the text, else the usual one. Ping has none.
    pub fn port_for(&self, how: How) -> Option<u16> {
        let usual = match how {
            How::Ssh => 22,
            How::Telnet => 23,
            How::Web => 443,
            How::Ping => return None,
        };
        Some(self.port.unwrap_or(usual))
    }

    /// Whether a web page at this address is asked for without encryption: only on the ports known for that.
    pub fn plain_http(&self) -> bool {
        matches!(
            self.port,
            Some(80 | 3000 | 5000 | 8000 | 8008 | 8080 | 8888)
        )
    }

    /// Exactly what `how` opens, as the card shows it.
    pub fn target(&self, how: How) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        match (how, self.port_for(how)) {
            (_, None) => self.host.clone(),
            (How::Web, Some(p)) if self.plain_http() => format!("http://{host}:{p}/"),
            (How::Web, Some(443)) => format!("https://{host}/"),
            (How::Web, Some(p)) => format!("https://{host}:{p}/"),
            (_, Some(p)) => format!("{host}:{p}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(text: &str) -> Vec<String> {
        let a = Address::parse(text).expect(text);
        How::ALL.iter().map(|h| a.target(*h)).collect()
    }

    #[test]
    fn each_way_shows_its_exact_target() {
        assert_eq!(
            all("192.0.2.7"),
            [
                "192.0.2.7:22",
                "192.0.2.7:23",
                "https://192.0.2.7/",
                "192.0.2.7"
            ]
        );
        assert_eq!(
            all("web.example:8080"),
            [
                "web.example:8080",
                "web.example:8080",
                "http://web.example:8080/",
                "web.example"
            ]
        );
        assert_eq!(all("192.0.2.7:8006")[2], "https://192.0.2.7:8006/");
        assert_eq!(
            all("[2001:db8::7]:2222"),
            [
                "[2001:db8::7]:2222",
                "[2001:db8::7]:2222",
                "https://[2001:db8::7]:2222/",
                "2001:db8::7"
            ]
        );
        assert_eq!(all("2001:db8::7")[0], "[2001:db8::7]:22");
    }

    #[test]
    fn nothing_but_an_address_is_taken() {
        for bad in [
            "",
            "-oProxyCommand=x",
            "a b",
            "user@host",
            "host:0",
            "host:99999",
            "host:22/path",
            "[192.0.2.7]:22",
            "[2001:db8::7]x",
            "h\u{0456}st:22",
            "host;reboot",
        ] {
            assert_eq!(Address::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn every_way_has_its_own_key() {
        for h in How::ALL {
            assert_eq!(How::of_key(h.key()), Some(h));
            // C copies and Escape closes, on every card.
            assert!(!["c", "escape"].contains(&h.key()));
        }
        assert_eq!(How::of_key("x"), None);
    }
}
