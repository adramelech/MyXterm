//! `ssh://` and `telnet://` links that another program hands to MyXterm (SESS-004).
//!
//! Whoever wrote the link is a stranger: a web page, a mail, a chat. So only a scheme, a user name, a host and a port are
//! read, each of them strictly, and everything else is left out: a password above all, then paths, queries and
//! parameters. What is read is shown on a card; nothing here connects.

#[cfg(target_os = "macos")]
pub mod mac;
pub mod register;

/// The option MyXterm is started with for a link. It counts only as the very first argument, and then nothing after the
/// link is read: a link that breaks out of its quotes adds no option.
pub const OPTION: &str = "--link";

/// Longer is no link that somebody means.
pub const LONGEST: usize = 600;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scheme {
    Ssh,
    Telnet,
}

impl Scheme {
    pub const ALL: [Scheme; 2] = [Scheme::Ssh, Scheme::Telnet];

    pub fn name(self) -> &'static str {
        match self {
            Scheme::Ssh => "ssh",
            Scheme::Telnet => "telnet",
        }
    }

    pub fn port(self) -> u16 {
        match self {
            Scheme::Ssh => 22,
            Scheme::Telnet => 23,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub scheme: Scheme,
    /// Never for Telnet, where the server asks.
    pub user: Option<String>,
    /// A name or an address, IPv6 without brackets.
    pub host: String,
    pub port: Option<u16>,
    /// There was a password in it. It was not kept.
    pub had_password: bool,
}

impl Link {
    /// `None`: no such link, or one with something in it that no user or host name has.
    pub fn read(text: &str) -> Option<Link> {
        let text = text.trim();
        if text.len() > LONGEST || !text.is_ascii() || text.contains(|c: char| c.is_control()) {
            return None;
        }
        let (scheme, rest) = text.split_once("://")?;
        let scheme = (Scheme::ALL.into_iter()).find(|s| s.name().eq_ignore_ascii_case(scheme))?;
        let place = rest.split(['/', '?', '#']).next()?;
        let (who, place) = match place.rsplit_once('@') {
            Some((w, p)) => (Some(w), p),
            None => (None, place),
        };
        // `user:password` and `user;fingerprint=…`.
        let who = who.map(|w| w.split(';').next().unwrap_or(w));
        let (user, had_password) = match who.map(|w| (w.split_once(':'), w)) {
            Some((Some((u, _)), _)) => (Some(u), true),
            Some((None, w)) => (Some(w), false),
            None => (None, false),
        };
        let user = match user {
            None | Some("") => None,
            Some(u) => Some(decoded(u).filter(|u| is_user(u))?),
        };
        let (host, port) = if let Some(rest) = place.strip_prefix('[') {
            let (h, after) = rest.split_once(']')?;
            h.parse::<std::net::Ipv6Addr>().ok()?;
            (
                h,
                if after.is_empty() {
                    None
                } else {
                    Some(after.strip_prefix(':')?)
                },
            )
        } else {
            match place.split_once(':') {
                Some((h, p)) => (h, Some(p)),
                None => (place, None),
            }
        };
        let port = match port {
            None | Some("") => None,
            Some(p) if p.bytes().all(|b| b.is_ascii_digit()) => {
                Some(p.parse::<u16>().ok().filter(|p| *p > 0)?)
            }
            Some(_) => return None,
        };
        let name = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
        let ok = host.contains(':') || host.chars().all(name);
        if host.is_empty() || host.len() > 253 || host.starts_with('-') || !ok {
            return None;
        }
        Some(Link {
            scheme,
            user: user.filter(|_| scheme == Scheme::Ssh),
            host: host.to_owned(),
            port,
            had_password,
        })
    }

    pub fn port(&self) -> u16 {
        self.port.unwrap_or(self.scheme.port())
    }

    /// `ops@web.example:22`: exactly where it leads, the port always said.
    pub fn target(&self) -> String {
        let user = self.user.as_ref().map(|u| format!("{u}@"));
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        format!("{}{host}:{}", user.unwrap_or_default(), self.port())
    }

    /// The link again from what was read, for the MyXterm that is running. An empty password says that there was one.
    pub fn clean(&self) -> String {
        let user = (self.user.as_deref().unwrap_or_default()).replace('\\', "%5C");
        let user = user.replace('@', "%40");
        let who = match (user.is_empty(), self.had_password) {
            (true, false) => String::new(),
            (_, true) => format!("{user}:@"),
            (false, false) => format!("{user}@"),
        };
        let here = Link {
            user: None,
            ..self.clone()
        };
        format!("{}://{who}{}", self.scheme.name(), here.target())
    }
}

/// `%5C` and the like.
fn decoded(text: &str) -> Option<String> {
    let mut out = Vec::new();
    let mut bytes = text.bytes();
    while let Some(b) = bytes.next() {
        out.push(match b {
            b'%' => {
                let (a, b) = (bytes.next()?, bytes.next()?);
                let digit = |b: u8| char::from(b).to_digit(16);
                u8::try_from(digit(a)? * 16 + digit(b)?).ok()?
            }
            b => b,
        });
    }
    String::from_utf8(out).ok()
}

/// As the connection box takes them.
fn is_user(u: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '\\' | '@');
    !u.is_empty() && u.len() <= 255 && !u.starts_with('-') && u.chars().all(plain)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(text: &str) -> String {
        Link::read(text).expect(text).target()
    }

    #[test]
    fn a_link_leads_where_it_says() {
        for (link, to) in [
            ("ssh://web.example", "web.example:22"),
            ("SSH://ops@web.example:2222/", "ops@web.example:2222"),
            ("ssh://ops@web.example:", "ops@web.example:22"),
            ("ssh://CORP%5Cops@192.0.2.7", "CORP\\ops@192.0.2.7:22"),
            (
                "ssh://ops%40target@gate.example",
                "ops@target@gate.example:22",
            ),
            (
                "ssh://ops;fingerprint=ssh-rsa-00@h.example/x?y#z",
                "ops@h.example:22",
            ),
            ("ssh://[2001:db8::7]:2222", "[2001:db8::7]:2222"),
            ("telnet://192.0.2.7", "192.0.2.7:23"),
            ("telnet://ops:secret@192.0.2.7:2323/", "192.0.2.7:2323"),
        ] {
            assert_eq!(target(link), to);
        }
    }

    #[test]
    fn a_password_is_dropped_and_said() {
        let l = Link::read("ssh://ops:hunter2@web.example").unwrap();
        assert!(l.had_password);
        assert!(!format!("{l:?} {} {}", l.clean(), l.target()).contains("hunter2"));
        assert!(Link::read(&l.clean()).unwrap().had_password);
    }

    #[test]
    fn it_reads_its_own_words_again() {
        for text in [
            "ssh://web.example",
            "ssh://CORP%5Cops@web.example:2222",
            "ssh://a%40b:x@[2001:db8::7]",
            "telnet://x:y@192.0.2.7:2323",
        ] {
            let l = Link::read(text).unwrap();
            let port = Some(l.port());
            assert_eq!(Link::read(&l.clean()), Some(Link { port, ..l }));
        }
    }

    #[test]
    fn nothing_else_is_a_link() {
        for bad in [
            "",
            "ssh",
            "ssh:web.example",
            "ssh://",
            "ssh:///etc/passwd",
            "https://web.example",
            "file:///etc/passwd",
            "ssh://-oProxyCommand=calc",
            "ssh://%2DoProxyCommand%3Dcalc@web.example",
            "ssh://-l@web.example",
            "ssh://ops@-web.example",
            "ssh://a b@web.example",
            "ssh://a%20b@web.example",
            "ssh://a%0Ab@web.example",
            "ssh://a%zz@web.example",
            "ssh://a%4@web.example",
            "ssh://$(id)@web.example",
            "ssh://web.example%00",
            "ssh://web`id`.example",
            "ssh://web.example\" --new",
            "ssh://web.example:0",
            "ssh://web.example:65536",
            "ssh://web.example:+22",
            "ssh://web.example:22:23",
            "ssh://2001:db8::7",
            "ssh://[fe80::1%25en0]",
            "ssh://[web.example]",
            "ssh://[2001:db8::7]22",
            // Letters that look like others.
            "ssh://w\u{435}b.example",
            "ssh://web.example\u{202e}",
        ] {
            assert_eq!(Link::read(bad), None, "{bad}");
        }
        assert_eq!(Link::read(&format!("ssh://{}", "a".repeat(700))), None);
        assert_eq!(Link::read(&format!("ssh://{}", "a".repeat(254))), None);
    }
}
