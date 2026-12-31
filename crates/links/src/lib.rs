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
    /// A name or an address as [`host_meant`] writes it, IPv6 without brackets.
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
        let host = host_meant(host)?;
        Some(Link {
            scheme,
            user: user.filter(|_| scheme == Scheme::Ssh),
            host,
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

/// The host that a system's resolver takes `text` for, so that it is shown and compared as what it is: `2130706433`,
/// `0x7f.1` and `0177.0.0.1` are all 127.0.0.1, `web.example.` is `web.example`. `None`: a number that is no address.
pub fn host_meant(text: &str) -> Option<String> {
    let text = text.trim();
    let text = text.strip_suffix('.').unwrap_or(text);
    if let Ok(ip) = text.parse::<std::net::Ipv6Addr>() {
        // `::ffff:192.0.2.7` is 192.0.2.7.
        return Some(ip.to_canonical().to_string());
    }
    let last = text.rsplit('.').next().unwrap_or(text);
    let hex = |s: &str| {
        s.strip_prefix('0')
            .and_then(|s| s.strip_prefix(['x', 'X']))
            .is_some_and(|s| s.bytes().all(|b| b.is_ascii_hexdigit()))
    };
    let digits = !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit());
    if !(digits || hex(last)) {
        return (!last.is_empty()).then(|| text.to_owned());
    }
    // As inet_aton reads it: one to four numbers, decimal, octal (`0…`) or hexadecimal (`0x…`); the last one fills what
    // is left.
    let parts: Vec<u32> = (text.split('.').map(number)).collect::<Option<_>>()?;
    let (last, first) = parts.split_last()?;
    if first.len() > 3 || first.iter().any(|n| *n > 255) {
        return None;
    }
    let bits = 32 - 8 * u32::try_from(first.len()).ok()?;
    if u64::from(*last) >= 1 << bits {
        return None;
    }
    let ip = (first.iter().enumerate()).fold(*last, |ip, (i, n)| ip | n << (24 - 8 * i));
    Some(std::net::Ipv4Addr::from(ip).to_string())
}

/// One number of an address, in the bases of [`host_meant`].
fn number(s: &str) -> Option<u32> {
    let (s, base) = match s.strip_prefix('0') {
        None | Some("") => (s, 10),
        Some(rest) => match rest.strip_prefix(['x', 'X']) {
            Some("") => return None,
            Some(hex) => (hex, 16),
            None => (rest, 8),
        },
    };
    // `from_str_radix` takes a plus sign.
    (s.bytes().all(|b| b.is_ascii_alphanumeric()))
        .then(|| u32::from_str_radix(s, base).ok())
        .flatten()
}

/// Whether `a` and `b` name the same host: by what they mean ([`host_meant`]), not letter by letter. Nothing is looked
/// up, so a name and its address are two hosts.
pub fn same_host(a: &str, b: &str) -> bool {
    let meant = |t: &str| host_meant(t).unwrap_or_else(|| t.trim().to_owned());
    a.trim().eq_ignore_ascii_case(b.trim()) || meant(a).eq_ignore_ascii_case(&meant(b))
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
    fn a_number_is_shown_as_the_address_it_means() {
        for (link, to) in [
            ("ssh://2130706433", "127.0.0.1:22"),
            ("ssh://0x7f.1", "127.0.0.1:22"),
            ("ssh://0X7F000001:2222", "127.0.0.1:2222"),
            ("ssh://0177.0.0.1", "127.0.0.1:22"),
            ("ssh://ops@192.000.002.007", "ops@192.0.2.7:22"),
            ("ssh://192.0.519", "192.0.2.7:22"),
            ("telnet://192.0.2.7.", "192.0.2.7:23"),
            ("ssh://0", "0.0.0.0:22"),
            ("ssh://web.example.", "web.example:22"),
            ("ssh://[2001:DB8:0:0::7]", "[2001:db8::7]:22"),
            ("ssh://[::ffff:192.0.2.7]", "192.0.2.7:22"),
            // Names, not numbers.
            ("ssh://db1", "db1:22"),
            ("ssh://1.db", "1.db:22"),
            ("ssh://0xdb.example", "0xdb.example:22"),
            ("ssh://0xyz", "0xyz:22"),
        ] {
            assert_eq!(target(link), to, "{link}");
            let l = Link::read(link).unwrap();
            assert_eq!(target(&l.clean()), to, "{link}, handed over");
        }
        for bad in [
            "ssh://4294967296",
            "ssh://256.0.0.1",
            "ssh://192.0.2.256",
            "ssh://192.0.2.7.1",
            "ssh://192.0..7",
            "ssh://09.0.0.1",
            "ssh://192.0.2.0x",
            "ssh://web.1",
            "ssh://web.0x7f",
            "ssh://.",
            "ssh://web.example..",
        ] {
            assert_eq!(Link::read(bad), None, "{bad}");
        }
    }

    #[test]
    fn hosts_are_compared_by_what_they_mean() {
        for (a, b) in [
            ("web.example", " Web.Example. "),
            ("127.0.0.1", "2130706433"),
            ("0x7f.1", "0177.0.0.1"),
            ("2001:db8::7", "2001:DB8:0::7"),
            ("::ffff:192.0.2.7", "192.0.2.7"),
            // No address and no name, but the same words.
            ("web.1", "WEB.1"),
        ] {
            assert!(same_host(a, b) && same_host(b, a), "{a} {b}");
        }
        for (a, b) in [
            ("web.example", "web2.example"),
            ("192.0.2.7", "192.0.2.70"),
            ("web", "web.example"),
            ("web.example", ""),
        ] {
            assert!(!same_host(a, b), "{a} {b}");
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
