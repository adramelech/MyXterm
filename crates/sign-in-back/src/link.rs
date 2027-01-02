//! Which port a link waits on. The text comes from a server: only the exact forms below count, everything else is a link
//! like any other.

/// The name of the loopback as the link has it. The server is asked for the same one (review S4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Host {
    /// Whichever family the command listens on.
    Localhost,
    V4,
    V6,
}

impl Host {
    /// As the SSH server is asked for it.
    pub fn name(self) -> &'static str {
        match self {
            Host::Localhost => "localhost",
            Host::V4 => "127.0.0.1",
            Host::V6 => "::1",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Family {
    /// A sign-in page elsewhere that sends its answer to the loopback. `page` is the host of that page, whole.
    Redirect { page: String },
    /// The address itself is on the server's loopback. Nothing says that it is a sign-in.
    Loopback,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wait {
    pub port: u16,
    pub host: Host,
    pub family: Family,
}

/// The longest address looked at; a link in the terminal is shorter.
const LONGEST: usize = 8 * 1024;

/// The parameters in which providers take the address of the answer.
const PARAMETERS: [&str; 3] = ["redirect_uri", "redirect_url", "redirect"];

/// What `uri` waits on, if it is one of the two forms: a web page with the loopback in a redirect parameter, or
/// `http://` on the loopback itself. The port is written out and isn't one of the system's (below 1024).
pub fn waits_on(uri: &str) -> Option<Wait> {
    if uri.len() > LONGEST || !uri.bytes().all(|b| b.is_ascii_graphic()) {
        return None;
    }
    if let Some((host, port)) = loopback(uri) {
        let family = Family::Loopback;
        return Some(Wait { port, host, family });
    }
    let rest = strip(uri, "https://").or_else(|| strip(uri, "http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let page = page(authority)?;
    let query = rest.split('#').next()?.split_once('?')?.1;
    let mut found: Option<&str> = None;
    for pair in query.split('&') {
        let Some((name, value)) = pair.split_once('=') else {
            continue;
        };
        if !PARAMETERS.contains(&name) {
            continue;
        }
        // Two that differ: nobody knows which one the page takes.
        if found.is_some_and(|f| f != value) {
            return None;
        }
        found = Some(value);
    }
    let (host, port) = loopback(&decoded(found?)?)?;
    let family = Family::Redirect { page };
    Some(Wait { port, host, family })
}

/// `http://` on exactly one of the three names of the loopback, with a port.
fn loopback(uri: &str) -> Option<(Host, u16)> {
    let rest = strip(uri, "http://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let (host, port) = authority.rsplit_once(':')?;
    let host = match host {
        "127.0.0.1" => Host::V4,
        "[::1]" => Host::V6,
        h if h.eq_ignore_ascii_case("localhost") => Host::Localhost,
        _ => return None,
    };
    if port.len() > 5 || port.starts_with('0') || !port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port = port.parse().ok().filter(|p| *p >= 1024)?;
    Some((host, port))
}

/// The host of the sign-in page, as plain letters: nothing that hides another one.
fn page(authority: &str) -> Option<String> {
    let host = match authority.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => h,
        Some(_) => return None,
        None => authority,
    };
    let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_');
    let fine = !host.is_empty() && host.len() <= 253 && host.bytes().all(plain);
    fine.then(|| host.to_ascii_lowercase())
}

fn strip<'a>(uri: &'a str, scheme: &str) -> Option<&'a str> {
    let head = uri.get(..scheme.len())?;
    head.eq_ignore_ascii_case(scheme)
        .then(|| &uri[scheme.len()..])
}

/// Percent escapes taken out once. What is then still not plain text is no address.
fn decoded(value: &str) -> Option<String> {
    let mut out = String::with_capacity(value.len());
    let mut bytes = value.bytes();
    while let Some(b) = bytes.next() {
        let b = match b {
            b'%' => {
                let hex = |b: Option<u8>| char::from(b?).to_digit(16);
                let (high, low) = (hex(bytes.next())?, hex(bytes.next())?);
                u8::try_from(high * 16 + low).ok()?
            }
            b => b,
        };
        if !b.is_ascii_graphic() {
            return None;
        }
        out.push(char::from(b));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn port(uri: &str) -> Option<u16> {
        waits_on(uri).map(|w| w.port)
    }

    #[test]
    fn the_port_of_a_redirect_is_found() {
        let w = waits_on(
            "https://OIDC.example/authorize?response_type=code&redirect_uri=http%3A%2F%2F127.0.0.1%3A45123%2Foauth%2Fcallback&state=ab%2Bc",
        );
        let page = "oidc.example".to_owned();
        assert_eq!(
            w,
            Some(Wait {
                port: 45123,
                host: Host::V4,
                family: Family::Redirect { page }
            })
        );
        let plain = "https://login.example/a?redirect_uri=http://localhost:8400&x=1";
        assert_eq!(
            waits_on(plain).map(|w| (w.port, w.host)),
            Some((8400, Host::Localhost))
        );
        let v6 = "https://login.example:8443/a?redirect_url=http%3a%2f%2f%5b::1%5d%3a9000%2f";
        assert_eq!(
            waits_on(v6).map(|w| (w.port, w.host)),
            Some((9000, Host::V6))
        );
    }

    #[test]
    fn an_address_on_the_loopback_is_the_other_family() {
        let w = waits_on("http://127.0.0.1:53682/auth?state=x").expect("waits");
        assert_eq!((w.port, w.family), (53682, Family::Loopback));
        assert_eq!(port("http://LOCALHOST:8000"), Some(8000));
        assert_eq!(port("http://[::1]:8000/"), Some(8000));
    }

    #[test]
    fn anything_else_is_an_ordinary_link() {
        for uri in [
            "https://example.com/",
            "https://example.com/?redirect_uri=https%3A%2F%2Fapp.example%2Fback",
            // No port, a port of the system, none at all.
            "http://localhost/",
            "http://localhost:80/",
            "http://localhost:1023/",
            "http://localhost:0/",
            "http://localhost:65536/",
            "http://localhost:08000/",
            "http://localhost:+8000/",
            "http://localhost:/",
            // Names that only look like the loopback, or are another way to write it.
            "http://localhost.evil.example:8000/",
            "http://127.0.0.1.evil.example:8000/",
            "http://127.1:8000/",
            "http://127.0.0.2:8000/",
            "http://0.0.0.0:8000/",
            "http://2130706433:8000/",
            "http://localhost.:8000/",
            "http://127.0.0.1@evil.example:8000/",
            "http://a@127.0.0.1:8000/",
            "http://127.0.0.1:8000@evil.example/",
            "http://127.0.0.1\\:8000/",
            "https://127.0.0.1:8000/",
            "ftp://127.0.0.1:8000/",
            // Encoded twice, cut, with a control character.
            "https://a.example/?redirect_uri=http%253A%252F%252F127.0.0.1%253A8000",
            "https://a.example/?redirect_uri=http%3A%2F%2F127.0.0.1%3",
            "https://a.example/?redirect_uri=http%3A%2F%2F127.0.0.1%3A8000%0d",
            // Only in the query, by exactly these names.
            "https://a.example/#redirect_uri=http%3A%2F%2F127.0.0.1%3A8000",
            "https://a.example/redirect_uri=http%3A%2F%2F127.0.0.1%3A8000",
            "https://a.example/?my_redirect_uri=http%3A%2F%2F127.0.0.1%3A8000",
            // A page whose host isn't plain to read.
            "https://good.example@evil.example/?redirect=http://localhost:8000",
            "https://ex%61mple.com/?redirect=http://localhost:8000",
            "https://g\u{f6}\u{f6}d.example/?redirect=http://localhost:8000",
            "",
            "http://",
        ] {
            assert_eq!(waits_on(uri), None, "{uri}");
        }
    }

    #[test]
    fn two_parameters_that_differ_say_nothing() {
        let one = "redirect_uri=http%3A%2F%2F127.0.0.1%3A8000";
        let other = "redirect=http%3A%2F%2F127.0.0.1%3A9000";
        let evil = "redirect_uri=https%3A%2F%2Fapp.example";
        let link = |q: &str| format!("https://a.example/?{q}");
        assert_eq!(port(&link(&format!("{one}&{one}"))), Some(8000));
        assert_eq!(port(&link(&format!("{one}&{other}"))), None);
        assert_eq!(port(&link(&format!("{evil}&{one}"))), None);
    }

    /// Random changes to real forms: no panic, and never a port below 1024 or a page with odd characters.
    #[test]
    fn changed_links_never_break_the_rules() {
        let seeds = [
            "https://oidc.example/a?redirect_uri=http%3A%2F%2F127.0.0.1%3A45123%2Fcb&state=1",
            "http://127.0.0.1:53682/auth?state=x",
            "https://a.example/?redirect=http://[::1]:8000",
        ];
        let mut x = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = move |n: usize| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % n as u64) as usize
        };
        for i in 0..60_000 {
            let mut b = seeds[i % seeds.len()].as_bytes().to_vec();
            for _ in 0..=next(4) {
                let at = next(b.len());
                match next(3) {
                    0 => b[at] = next(256) as u8,
                    1 => drop(b.remove(at)),
                    _ => b.insert(at, b"%:/@[]?#&=.0"[next(12)]),
                }
            }
            let s = String::from_utf8_lossy(&b);
            if let Some(w) = waits_on(&s) {
                assert!(w.port >= 1024, "{s}");
                if let Family::Redirect { page } = w.family {
                    assert!(!page.contains(['@', '%', '\\', '/']), "{s}");
                }
            }
        }
    }

    #[test]
    fn a_long_address_is_not_read() {
        let long = format!("http://localhost:8000/{}", "a".repeat(LONGEST));
        assert_eq!(waits_on(&long), None);
    }
}
