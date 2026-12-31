//! Many sessions at once from a list of hosts (SESS-117): `core1, admin@core2:2222, 10.0.0.1-20, 10.0.1.0/28,
//! sw-[01-24].example.org, edge-[1-3]=192.0.2.[1-3]`. Separated by spaces, line breaks, commas or semicolons.
//!
//! The text is typed or pasted, so it is untrusted: every host and user is checked as an import's, and the number of
//! sessions is capped before anything is expanded.

use crate::putty::{check_host, check_user};
use crate::{Entry, Kind};
use std::net::{Ipv4Addr, Ipv6Addr};

/// Most sessions one list makes.
pub const MAX: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub name: String,
    pub host: String,
    pub user: Option<String>,
    pub port: Option<u16>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// Not a host name or address.
    Host,
    User,
    Port,
    /// A range that can't be read, or runs backwards.
    Range,
    /// `names=hosts` with a different number on each side.
    Names,
    /// Past [`MAX`]; nothing after it was read.
    TooMany,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Parsed {
    pub items: Vec<Item>,
    /// The parts that were not understood, as typed.
    pub problems: Vec<(String, Why)>,
}

pub fn parse(text: &str) -> Parsed {
    let mut out = Parsed::default();
    for part in split(text) {
        match read(part, MAX - out.items.len()) {
            Ok(items) => {
                for i in items {
                    if !out.items.contains(&i) {
                        out.items.push(i);
                    }
                }
            }
            Err(why) => {
                out.problems.push((part.chars().take(80).collect(), why));
                if why == Why::TooMany {
                    break;
                }
            }
        }
    }
    out
}

/// The parts of the list; a comma inside `[ ]` belongs to the range.
fn split(text: &str) -> impl Iterator<Item = &str> {
    let mut depth = 0usize;
    text.split(move |c: char| {
        match c {
            '[' => depth += 1,
            ']' => depth = depth.saturating_sub(1),
            // A bracket nobody closed ends with its line.
            '\n' | '\r' => depth = 0,
            _ => {}
        }
        c.is_whitespace() || c == ';' || (c == ',' && depth == 0)
    })
    .filter(|p| !p.is_empty())
}

fn read(part: &str, room: usize) -> Result<Vec<Item>, Why> {
    let (names, rest) = match part.split_once('=') {
        Some((n, r)) => (Some(expand(n, room)?), r),
        None => (None, part),
    };
    let (user, rest) = match rest.rsplit_once('@') {
        Some((u, r)) if !u.is_empty() => {
            check_user(u).map_err(|_| Why::User)?;
            (Some(u.to_owned()), r)
        }
        Some(_) => return Err(Why::User),
        None => (None, rest),
    };
    let (host, port) = host_port(rest)?;
    let hosts = expand(host, room)?;
    let names = names.unwrap_or_else(|| hosts.clone());
    if names.len() != hosts.len() {
        return Err(Why::Names);
    }
    if hosts.len() > room {
        return Err(Why::TooMany);
    }
    names
        .into_iter()
        .zip(hosts)
        .map(|(name, host)| {
            check_host(&host).map_err(|_| Why::Host)?;
            let odd = |c: char| matches!(c, '[' | ']' | '/' | '\\' | '=');
            if host.contains(odd) || name.is_empty() || name.starts_with('-') || name.contains(odd)
            {
                return Err(Why::Host);
            }
            Ok(Item {
                name,
                host,
                user: user.clone(),
                port,
            })
        })
        .collect()
}

/// Host and port; an IPv6 address comes out without its brackets.
fn host_port(s: &str) -> Result<(&str, Option<u16>), Why> {
    let port = |p: &str| match p.parse::<u16>() {
        Ok(n) if n > 0 && p.bytes().all(|b| b.is_ascii_digit()) => Ok(Some(n)),
        _ => Err(Why::Port),
    };
    if s.parse::<Ipv6Addr>().is_ok() {
        return Ok((s, None));
    }
    if let Some((v6, rest)) = s.strip_prefix('[').and_then(|r| r.split_once(']'))
        && v6.parse::<Ipv6Addr>().is_ok()
    {
        return match rest.strip_prefix(':') {
            Some(p) => Ok((v6, port(p)?)),
            None if rest.is_empty() => Ok((v6, None)),
            None => Err(Why::Host),
        };
    }
    match s.split_once(':') {
        Some((h, p)) => Ok((h, port(p)?)),
        None => Ok((s, None)),
    }
}

/// Every address or name `s` stands for, at most `room`.
fn expand(s: &str, room: usize) -> Result<Vec<String>, Why> {
    if let Some(v4) = ipv4_range(s)? {
        let (from, to) = v4;
        let n = u64::from(to - from) + 1;
        if n > room as u64 {
            return Err(Why::TooMany);
        }
        return Ok((from..=to).map(|a| Ipv4Addr::from(a).to_string()).collect());
    }
    // Each `[…]` multiplies what is there so far.
    let mut out = vec![String::new()];
    let mut rest = s;
    while let Some((before, after)) = rest.split_once('[') {
        let (inside, after) = after.split_once(']').ok_or(Why::Range)?;
        let choices = choices(inside, room)?;
        if out.len() * choices.len() > room {
            return Err(Why::TooMany);
        }
        out = (out.iter())
            .flat_map(|o| choices.iter().map(move |c| format!("{o}{before}{c}")))
            .collect();
        rest = after;
    }
    for o in &mut out {
        o.push_str(rest);
    }
    Ok(out)
}

/// `10.0.0.1-20`, `10.0.0.250-10.0.1.5` or `10.0.0.0/28` (without the network's own and the broadcast address), first
/// and last. `None`: something else, such as a name with a dash.
fn ipv4_range(s: &str) -> Result<Option<(u32, u32)>, Why> {
    if let Some((a, bits)) = s.split_once('/') {
        let Ok(a) = a.parse::<Ipv4Addr>() else {
            return Err(Why::Host);
        };
        let bits: u32 = bits.parse().map_err(|_| Why::Range)?;
        // Wider than any list may be; also keeps the shifts below in range.
        if bits < 16 {
            return Err(if bits < 33 { Why::TooMany } else { Why::Range });
        }
        if bits > 32 {
            return Err(Why::Range);
        }
        let host = (1u32 << (32 - bits)) - 1;
        let net = u32::from(a) & !host;
        return Ok(Some(if host > 1 {
            (net + 1, net + host - 1)
        } else {
            (net, net + host)
        }));
    }
    let Some((a, b)) = s.split_once('-') else {
        return Ok(None);
    };
    let Ok(a) = a.parse::<Ipv4Addr>() else {
        return Ok(None);
    };
    let from = u32::from(a);
    let to = match b.parse::<u8>() {
        Ok(last) => (from & !0xff) | u32::from(last),
        Err(_) => u32::from(b.parse::<Ipv4Addr>().map_err(|_| Why::Range)?),
    };
    if to < from {
        return Err(Why::Range);
    }
    Ok(Some((from, to)))
}

/// The inside of `[ ]`: `01-24`, `a-f`, `1,3,7-9`. A leading zero keeps the width.
fn choices(inside: &str, room: usize) -> Result<Vec<String>, Why> {
    let mut out = Vec::new();
    for c in inside.split(',') {
        let c = c.trim();
        let plain = |s: &str| !s.is_empty() && s.chars().all(char::is_alphanumeric);
        match c.split_once('-') {
            None if plain(c) => out.push(c.to_owned()),
            Some((a, b)) if plain(a) && plain(b) => {
                if let (Ok(from), Ok(to)) = (a.parse::<u32>(), b.parse::<u32>()) {
                    if to < from {
                        return Err(Why::Range);
                    }
                    if (to - from) as usize >= room {
                        return Err(Why::TooMany);
                    }
                    let width = if a.starts_with('0') { a.len() } else { 0 };
                    out.extend((from..=to).map(|n| format!("{n:0width$}")));
                } else if let ([a], [b]) = (a.as_bytes(), b.as_bytes())
                    && a.is_ascii_alphabetic()
                    && b.is_ascii_alphabetic()
                    && a.is_ascii_lowercase() == b.is_ascii_lowercase()
                    && a <= b
                {
                    out.extend((*a..=*b).map(|c| (c as char).to_string()));
                } else {
                    return Err(Why::Range);
                }
            }
            _ => return Err(Why::Range),
        }
        if out.len() > room {
            return Err(Why::TooMany);
        }
    }
    Ok(out)
}

/// Whether sessions of this kind have a host and can be made from a list.
pub fn fits(kind: Kind) -> bool {
    match kind {
        Kind::Ssh | Kind::Mosh | Kind::Telnet | Kind::Rdp | Kind::Vnc | Kind::Ftp => true,
        Kind::Local | Kind::Serial | Kind::Web | Kind::S3 | Kind::Rlogin => false,
    }
}

/// `model` for each item: its settings and sign-in, without what belongs to that one session (notes, port forwards,
/// place and star in the list). A user or port in the list wins over the model's.
pub fn entries(items: &[Item], model: &Entry) -> Vec<Entry> {
    let mut model = model.clone();
    model.id.clear();
    model.notes = None;
    model.agent_notes = None;
    model.favorite = false;
    model.order = None;
    model.ssh.forwards.clear();
    model.desktop.shared_folders.clear();
    (items.iter())
        .map(|i| {
            let mut e = model.clone();
            e.name = i.name.clone();
            e.host = i.host.clone();
            if i.user.is_some() {
                // A saved sign-in has a user of its own, which is not this one.
                if i.user != model.user {
                    e.credential = None;
                }
                e.user = i.user.clone();
            }
            if i.port.is_some() {
                e.port = i.port;
            }
            e
        })
        .collect()
}

/// Takes out what is saved already (same kind, host, user and port); returns how many.
pub fn drop_known(entries: &mut Vec<Entry>, saved: &[Entry]) -> usize {
    fn key(e: &Entry) -> (&'static str, String, Option<&str>, Option<u16>) {
        (
            e.kind.name(),
            e.host.to_lowercase(),
            e.user.as_deref(),
            e.port,
        )
    }
    let saved: std::collections::HashSet<_> = saved.iter().map(key).collect();
    let before = entries.len();
    entries.retain(|e| !saved.contains(&key(e)));
    before - entries.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hosts(s: &str) -> Vec<String> {
        let p = parse(s);
        assert_eq!(p.problems, [], "{s}");
        p.items.into_iter().map(|i| i.host).collect()
    }

    fn why(s: &str) -> Why {
        let p = parse(s);
        assert!(p.items.is_empty(), "{s}: {p:?}");
        p.problems[0].1
    }

    #[test]
    fn lists_and_ranges_become_hosts() {
        assert_eq!(hosts("a, b;c\nd  e,,"), ["a", "b", "c", "d", "e"]);
        assert_eq!(hosts("10.0.0.8-10"), ["10.0.0.8", "10.0.0.9", "10.0.0.10"]);
        assert_eq!(hosts("10.0.0.255-10.0.1.1").len(), 3);
        assert_eq!(hosts("10.0.0.5/30"), ["10.0.0.5", "10.0.0.6"]);
        assert_eq!(hosts("10.0.0.4/31"), ["10.0.0.4", "10.0.0.5"]);
        assert_eq!(hosts("10.0.0.4/32"), ["10.0.0.4"]);
        assert_eq!(
            hosts("sw-[08-10].lab"),
            ["sw-08.lab", "sw-09.lab", "sw-10.lab"]
        );
        assert_eq!(hosts("r[1,3]-[a-b]"), ["r1-a", "r1-b", "r3-a", "r3-b"]);
        assert_eq!(hosts("web-01.example.org"), ["web-01.example.org"]);
        // The same twice is one.
        assert_eq!(hosts("a a 10.0.0.1 10.0.0.1-2").len(), 3);
    }

    #[test]
    fn user_port_name_and_ipv6() {
        let p = parse("edge-[1-2]=admin@192.0.2.[1-2]:2222 [2001:db8::1]:22 2001:db8::2");
        assert_eq!(p.problems, []);
        assert_eq!(
            p.items[1],
            Item {
                name: "edge-2".into(),
                host: "192.0.2.2".into(),
                user: Some("admin".into()),
                port: Some(2222)
            }
        );
        assert_eq!(
            (p.items[2].host.as_str(), p.items[2].port),
            ("2001:db8::1", Some(22))
        );
        assert_eq!(
            (p.items[3].host.as_str(), p.items[3].port),
            ("2001:db8::2", None)
        );
    }

    #[test]
    fn what_cannot_be_read_is_named_and_the_rest_stays() {
        let p = parse("good 10.0.0.9-3 also-good");
        assert_eq!(p.items.len(), 2);
        assert_eq!(p.problems, [("10.0.0.9-3".to_owned(), Why::Range)]);
        assert_eq!(why("host:0"), Why::Port);
        assert_eq!(why("host:ssh"), Why::Port);
        assert_eq!(why("@host"), Why::User);
        assert_eq!(why("-oProxyCommand=x"), Why::Host);
        assert_eq!(why("-oX@host"), Why::User);
        assert_eq!(why("x=-oX"), Why::Host);
        assert_eq!(why("sw[1-"), Why::Range);
        assert_eq!(why("sw[9-1]"), Why::Range);
        assert_eq!(why("sw[a-Z]"), Why::Range);
        assert_eq!(why("a[1-3]=10.0.0.1-2"), Why::Names);
        assert_eq!(why("10.0.0.0/33"), Why::Range);
        assert_eq!(why("http://host/x"), Why::Port);
    }

    #[test]
    fn a_list_never_grows_past_the_limit() {
        for s in [
            "10.0.0.0/8",
            "10.0.0.0/16",
            "0.0.0.0-255.255.255.255",
            "x[0-4294967295]",
            "x[0-99][0-99][0-99][0-99][0-99]",
            "x[0-499]y[0-1]",
        ] {
            assert_eq!(why(s), Why::TooMany, "{s}");
        }
        assert_eq!(parse("x[1-500]").items.len(), MAX);
        let p = parse("x[1-499] a b c");
        assert_eq!(p.items.len(), MAX);
        assert_eq!(p.problems, [("b".to_owned(), Why::TooMany)]);
    }

    #[test]
    fn the_model_gives_its_settings_and_nothing_of_its_own() {
        let mut model = Entry {
            id: "s-1".into(),
            name: "core1".into(),
            host: "core1".into(),
            user: Some("admin".into()),
            port: Some(2222),
            credential: Some("cred".into()),
            environment: Some("prod".into()),
            notes: Some("rack 4".into()),
            agent_notes: Some("careful".into()),
            favorite: true,
            order: Some(3),
            ..Default::default()
        };
        model.ssh.compression = true;
        model.ssh.forwards = vec![crate::SessionForward {
            kind: crate::ForwardKind::Dynamic,
            bind: "127.0.0.1".into(),
            port: 1080,
            to_host: String::new(),
            to_port: 0,
            network: false,
        }];
        let mut made = entries(&parse("core1 core2 root@core3:22").items, &model);
        let b = &made[1];
        assert_eq!(
            (b.name.as_str(), b.host.as_str(), b.id.as_str()),
            ("core2", "core2", "")
        );
        assert_eq!((b.user.as_deref(), b.port), (Some("admin"), Some(2222)));
        assert_eq!(b.credential.as_deref(), Some("cred"));
        assert_eq!(b.environment.as_deref(), Some("prod"));
        assert!(b.ssh.compression && b.ssh.forwards.is_empty());
        assert!(b.notes.is_none() && b.agent_notes.is_none() && !b.favorite && b.order.is_none());
        // Another user never signs in with the model's saved password.
        assert_eq!(
            (made[2].user.as_deref(), made[2].credential.as_deref()),
            (Some("root"), None)
        );
        assert_eq!(drop_known(&mut made, &[model]), 1);
        assert_eq!(made.len(), 2);
    }
}
