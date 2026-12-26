//! The devices of this computer's tailnet (SESS-110), from what `tailscale status --json` prints. The question goes to
//! the Tailscale program on this computer; nothing is sent anywhere.
//!
//! Every name in the answer was chosen by somebody who has a device in the tailnet. [`Device::address`] is a checked
//! host name or address, the only part that a session gets; the rest is for showing, without control characters.

#![forbid(unsafe_code)]

use serde::Deserialize;
use std::collections::BTreeMap;
use std::net::IpAddr;

/// What `tailscale` is asked.
pub const ARGS: [&str; 2] = ["status", "--json"];
/// Most bytes of an answer to read.
pub const MAX_ANSWER: usize = 8 * 1024 * 1024;
/// Most devices shown.
pub const MAX_DEVICES: usize = 2000;
const MAX_TEXT: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// The name people know it by: its part of the tailnet's names, else what the device calls itself. The whole name
    /// for a device of another tailnet, so that it doesn't look like one of this one.
    pub name: String,
    /// Where a session goes: its name in the tailnet when names work there, else its address.
    pub address: String,
    pub ip: IpAddr,
    /// Everything a saved session may have as its host when it goes to this device, in small letters.
    pub hosts: Vec<String>,
    /// Another person's: of another tailnet, or of somebody a device of this one is shared with.
    pub shared: bool,
    /// Its key is no longer valid: nothing reaches it until it signs in again.
    pub expired: bool,
    /// "linux", "windows", "macOS", "iOS"; as Tailscale says it.
    pub os: String,
    /// Whose it is; empty for a tagged device of this tailnet.
    pub owner: String,
    pub tags: Vec<String>,
    pub online: bool,
    /// This computer itself.
    pub this: bool,
    /// It answers SSH through Tailscale itself.
    pub ssh: bool,
}

impl Device {
    /// A phone or a television: nothing to sign in to.
    pub fn is_mobile(&self) -> bool {
        ["ios", "android", "tvos"]
            .iter()
            .any(|o| self.os.eq_ignore_ascii_case(o))
    }

    pub fn is_windows(&self) -> bool {
        self.os.eq_ignore_ascii_case("windows")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// The tailnet's name, and its devices: online first, then by name.
    Devices {
        tailnet: String,
        list: Vec<Device>,
        more: bool,
    },
    /// Tailscale is there but not connected.
    NotConnected(Why),
    NotUnderstood,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    Stopped,
    /// This computer isn't signed in to a tailnet.
    SignedOut,
    /// An administrator has to let this computer in first.
    NotApproved,
    Starting,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Status {
    backend_state: String,
    #[serde(rename = "Self")]
    this: Option<Node>,
    current_tailnet: Option<Tailnet>,
    #[serde(default)]
    peer: Option<BTreeMap<String, serde_json::Value>>,
    #[serde(default)]
    user: Option<BTreeMap<String, User>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Tailnet {
    #[serde(default)]
    name: String,
    #[serde(default, rename = "MagicDNSEnabled")]
    names: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct User {
    #[serde(default)]
    login_name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Node {
    #[serde(default)]
    host_name: Option<String>,
    #[serde(default, rename = "DNSName")]
    dns_name: Option<String>,
    #[serde(default, rename = "OS")]
    os: Option<String>,
    #[serde(default, rename = "UserID")]
    user_id: i64,
    #[serde(default, rename = "TailscaleIPs")]
    ips: Option<Vec<String>>,
    #[serde(default)]
    tags: Option<Vec<String>>,
    #[serde(default)]
    online: bool,
    #[serde(default)]
    expired: bool,
    #[serde(default)]
    sharee_node: bool,
    #[serde(default, rename = "sshHostKeys")]
    ssh: Option<Vec<String>>,
}

/// `text` for showing: no control characters, none that turn text around or can't be seen, not too long.
fn shown(text: &str) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{00AD}' | '\u{061C}' | '\u{180E}' | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}' | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}' | '\u{E0000}'..='\u{E01EF}'
                | '\u{FE00}'..='\u{FE0F}' | '\u{115F}' | '\u{1160}' | '\u{3164}' | '\u{FFA0}')
    };
    // Marks over the letter before them: a pile of them reaches into the rows above.
    let mark = |c: char| {
        matches!(c, '\u{0300}'..='\u{036F}' | '\u{1AB0}'..='\u{1AFF}' | '\u{1DC0}'..='\u{1DFF}'
            | '\u{20D0}'..='\u{20FF}' | '\u{FE20}'..='\u{FE2F}')
    };
    let mut marks = 0;
    let clean: String = text
        .chars()
        .filter(|c| !hidden(*c))
        .filter(|c| {
            marks = if mark(*c) { marks + 1 } else { 0 };
            marks <= 2
        })
        .take(MAX_TEXT)
        .collect();
    clean.trim().to_owned()
}

/// A full host name as DNS has it, without the dot at its end. Nothing that a program could read as an address:
/// `10.0.0.5.`, `127.1.` and `2130706433.` are none, nor is a single word.
fn host_name(name: &str) -> Option<&str> {
    let n = name.strip_suffix('.').unwrap_or(name);
    let part = |p: &str| {
        !p.is_empty()
            && p.len() <= 63
            && !p.starts_with('-')
            && !p.ends_with('-')
            && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    let last = n.rsplit_once('.')?.1;
    (n.len() <= 253
        && n.split('.').all(part)
        && last.bytes().any(|b| b.is_ascii_alphabetic())
        // `0x7f.0x1`: a number too.
        && !(last.len() > 1 && last[..2].eq_ignore_ascii_case("0x")))
    .then_some(n)
}

/// `tail1.ts.net` of `web.tail1.ts.net`.
fn network(name: &str) -> &str {
    name.split_once('.').map_or("", |(_, net)| net)
}

/// `own`: the network of this computer's own name.
fn device(
    n: Node,
    this: bool,
    names: bool,
    own: Option<&str>,
    users: &BTreeMap<String, User>,
) -> Option<Device> {
    let ips: Vec<IpAddr> = (n.ips.unwrap_or_default().iter().take(20))
        .filter_map(|i| i.parse().ok())
        .collect();
    // IPv4 first: that is the one people know and every program takes.
    let ip = *(ips.iter().find(|i| i.is_ipv4())).or(ips.first())?;
    let dns_name = n.dns_name.unwrap_or_default();
    let dns = host_name(&dns_name);
    let elsewhere = |d: &str| own.is_some_and(|o| !network(d).eq_ignore_ascii_case(o));
    let shared = !this && (n.sharee_node || dns.is_some_and(elsewhere));
    let short = dns.and_then(|d| d.split('.').next());
    let mut hosts: Vec<String> = ips.iter().map(IpAddr::to_string).collect();
    // The first word alone finds a device of this tailnet only.
    hosts.extend((dns.into_iter().chain(short.filter(|_| !shared))).map(str::to_lowercase));
    let tags: Vec<String> = (n.tags.unwrap_or_default().iter().take(20))
        .map(|t| shown(t.strip_prefix("tag:").unwrap_or(t)))
        .collect();
    let owner = (users.get(&n.user_id.to_string()))
        .filter(|_| shared || tags.is_empty())
        .map(|u| shown(&u.login_name))
        .unwrap_or_default();
    let name = match if shared { dns } else { short } {
        Some(s) => s.to_owned(),
        None => Some(shown(&n.host_name.unwrap_or_default()))
            .filter(|h| !h.is_empty())
            .unwrap_or_else(|| ip.to_string()),
    };
    Some(Device {
        name,
        address: match dns {
            Some(d) if names => d.to_owned(),
            _ => ip.to_string(),
        },
        ip,
        hosts,
        shared,
        expired: n.expired && !this,
        os: shown(&n.os.unwrap_or_default()),
        owner,
        tags,
        online: n.online || this,
        this,
        ssh: n.ssh.is_some_and(|k| !k.is_empty()),
    })
}

/// One of the hundreds of ways out that Tailscale's Mullvad add-on puts among the devices: nothing to connect to.
fn is_exit_of_mullvad(n: &Node) -> bool {
    (n.dns_name.as_deref()).is_some_and(|d| d.trim_end_matches('.').ends_with(".mullvad.ts.net"))
}

/// Reads what `tailscale status --json` printed.
pub fn parse(output: &[u8]) -> Answer {
    let Ok(s) = serde_json::from_slice::<Status>(output) else {
        return Answer::NotUnderstood;
    };
    match s.backend_state.as_str() {
        "Running" => {}
        "Stopped" => return Answer::NotConnected(Why::Stopped),
        "NeedsLogin" | "NoState" => return Answer::NotConnected(Why::SignedOut),
        "NeedsMachineAuth" => return Answer::NotConnected(Why::NotApproved),
        "Starting" => return Answer::NotConnected(Why::Starting),
        _ => return Answer::NotUnderstood,
    }
    let users = s.user.unwrap_or_default();
    let names = s.current_tailnet.as_ref().is_some_and(|t| t.names);
    let own = (s.this.as_ref())
        .and_then(|n| host_name(n.dns_name.as_deref()?))
        .map(|d| network(d).to_owned());
    // A device in a form this version doesn't know is left out; the others are listed all the same.
    let peers = (s.peer.unwrap_or_default().into_values())
        .filter_map(|n| serde_json::from_value::<Node>(n).ok())
        .filter(|n| !is_exit_of_mullvad(n));
    let mut list: Vec<Device> = (s.this.into_iter().map(|n| (n, true)))
        .chain(peers.map(|n| (n, false)))
        .filter_map(|(n, this)| device(n, this, names, own.as_deref(), &users))
        .collect();
    list.sort_by_cached_key(|d| (!d.online, d.name.to_lowercase(), d.ip));
    let more = list.len() > MAX_DEVICES;
    list.truncate(MAX_DEVICES);
    Answer::Devices {
        tailnet: s
            .current_tailnet
            .map(|t| shown(&t.name))
            .unwrap_or_default(),
        list,
        more,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(host: &str, dns: &str, ip: &str, rest: &str) -> String {
        format!(
            r#"{{"HostName":"{host}","DNSName":"{dns}","TailscaleIPs":["fd7a:115c:a1e0::1","{ip}"],"UserID":7{rest}}}"#
        )
    }

    fn status(names: bool, peers: &[String]) -> String {
        let peers: Vec<String> = (peers.iter().enumerate())
            .map(|(i, p)| format!(r#""nodekey:{i}":{p}"#))
            .collect();
        format!(
            r#"{{"Version":"1.90.0","BackendState":"Running","Self":{},"CurrentTailnet":{{"Name":"example.test","MagicDNSEnabled":{names}}},
            "Peer":{{{}}},"User":{{"7":{{"LoginName":"ops@example.test"}}}},"New":[1]}}"#,
            node(
                "This Mac",
                "mac.tail1.ts.net.",
                "100.64.0.1",
                r#","OS":"macOS","Online":false"#
            ),
            peers.join(",")
        )
    }

    fn devices(text: &str) -> Vec<Device> {
        match parse(text.as_bytes()) {
            Answer::Devices { list, .. } => list,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn devices_are_read_online_first() {
        let peers = [
            node(
                "db",
                "db.tail1.ts.net.",
                "100.64.0.3",
                r#","OS":"linux","Online":false,"Tags":["tag:prod"]"#,
            ),
            node(
                "web",
                "web.tail1.ts.net.",
                "100.64.0.2",
                r#","OS":"linux","Online":true,"sshHostKeys":["ssh-ed25519 A"]"#,
            ),
            node(
                "phone",
                "phone.tail1.ts.net.",
                "100.64.0.4",
                r#","OS":"iOS","Online":true"#,
            ),
        ];
        let d = devices(&status(true, &peers));
        let names: Vec<_> = d.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["mac", "phone", "web", "db"]);
        assert!(d[0].this && d[0].online, "this computer is here");
        assert_eq!(
            (d[2].address.as_str(), d[2].ssh),
            ("web.tail1.ts.net", true)
        );
        assert_eq!(d[2].ip.to_string(), "100.64.0.2");
        assert_eq!(d[2].owner, "ops@example.test");
        assert_eq!(
            (d[3].tags.as_slice(), d[3].owner.as_str()),
            (&["prod".to_owned()][..], "")
        );
        assert!(d[1].is_mobile() && !d[2].is_mobile());
        assert_eq!(
            devices(&status(false, &peers))[2].address,
            "100.64.0.2",
            "names don't work there"
        );
        let none = devices(
            r#"{"BackendState":"Running","Self":null,"Peer":null,"User":null,"CurrentTailnet":null}"#,
        );
        assert_eq!(none, []);
    }

    /// S1: a device of somebody else says so, with its whole name and its owner, whatever it calls itself.
    #[test]
    fn a_device_of_another_person_does_not_look_like_an_own_one() {
        let peers = [
            node("db", "db.tail1.ts.net.", "100.64.0.3", ""),
            node(
                "db",
                "db.tail2.ts.net.",
                "100.64.0.4",
                r#","Tags":["tag:prod"],"Expired":true"#,
            ),
            node(
                "lap",
                "lap.tail1.ts.net.",
                "100.64.0.5",
                r#","ShareeNode":true"#,
            ),
            node("exit", "de-1.mullvad.ts.net.", "100.64.0.6", ""),
        ];
        let d = devices(&status(true, &peers));
        let of = |ip: &str| d.iter().find(|d| d.ip.to_string() == ip);
        let (own, other) = (of("100.64.0.3").unwrap(), of("100.64.0.4").unwrap());
        assert_eq!((own.name.as_str(), own.shared), ("db", false));
        assert_eq!(
            (other.name.as_str(), other.shared),
            ("db.tail2.ts.net", true)
        );
        assert_eq!(other.owner, "ops@example.test", "though it has tags");
        assert!(other.expired && !own.expired);
        assert_eq!(
            own.hosts,
            ["fd7a:115c:a1e0::1", "100.64.0.3", "db.tail1.ts.net", "db"]
        );
        assert!(!other.hosts.iter().any(|h| h == "db"));
        assert!(of("100.64.0.5").unwrap().shared);
        assert!(of("100.64.0.6").is_none(), "a way out, no device");
        assert!(d.iter().any(|d| d.this && !d.shared));
    }

    /// REG-262: only a checked name or an address becomes a session's host.
    #[test]
    fn a_hostile_name_never_becomes_an_address() {
        for evil in [
            "-oProxyCommand=x.ts.net.",
            "a b.ts.net.",
            "x;id.ts.net.",
            "a..b.",
            ".",
            "a/b.ts.net.",
            "[x].ts.net",
            "x-.ts.net.",
            "10.0.0.5.",
            "2130706433.",
            "127.1.",
            "127.0x1.",
            "localhost.",
        ] {
            let d = devices(&status(
                true,
                &[node(
                    "\\u202ehost\\u0007",
                    evil,
                    "100.64.0.9",
                    r#","Online":true"#,
                )],
            ));
            let d = d.iter().find(|d| !d.this).unwrap();
            assert_eq!(
                (d.address.as_str(), d.name.as_str()),
                ("100.64.0.9", "host"),
                "{evil}"
            );
        }
        let no_ip = r#"{"HostName":"x","DNSName":"x.ts.net."}"#.to_owned();
        let bad_ip =
            r#"{"HostName":null,"DNSName":"x.ts.net.","TailscaleIPs":["$(id)"]}"#.to_owned();
        let odd = r#"{"HostName":7}"#.to_owned();
        let good = node("web", "web.tail1.ts.net.", "100.64.0.2", "");
        let d = devices(&status(true, &[no_ip, bad_ip, odd, good]));
        let names: Vec<_> = d.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["mac", "web"], "an odd one doesn't lose the others");
        assert_eq!(
            shown("a\u{301}\u{302}\u{303}\u{304}b\u{3164}"),
            "a\u{301}\u{302}b"
        );
    }

    #[test]
    fn why_there_are_no_devices() {
        let of = |s: &str| parse(format!(r#"{{"BackendState":"{s}"}}"#).as_bytes());
        assert_eq!(of("Stopped"), Answer::NotConnected(Why::Stopped));
        assert_eq!(of("NeedsLogin"), Answer::NotConnected(Why::SignedOut));
        assert_eq!(
            of("NeedsMachineAuth"),
            Answer::NotConnected(Why::NotApproved)
        );
        assert_eq!(of("Starting"), Answer::NotConnected(Why::Starting));
        assert_eq!(of("What"), Answer::NotUnderstood);
        for t in ["", "{}", "[]", "failed to connect to local tailscaled"] {
            assert_eq!(parse(t.as_bytes()), Answer::NotUnderstood, "{t}");
        }
        let many: Vec<String> = (0..MAX_DEVICES + 3)
            .map(|i| node("x", &format!("x{i}.ts.net."), "100.64.0.9", ""))
            .collect();
        assert!(
            matches!(parse(status(true, &many).as_bytes()), Answer::Devices { more: true, list, .. } if list.len() == MAX_DEVICES)
        );
    }

    /// The real program of this computer: `cargo test -p myxterm-tailnet -- --ignored`. Prints counts, no names.
    #[test]
    #[ignore = "needs Tailscale on this computer"]
    fn lab_this_computers_own_tailnet() {
        let t = myxterm_local_tool::tailscale().expect("no Tailscale here");
        let r = myxterm_local_tool::ask(
            &t,
            &ARGS.map(str::to_owned),
            None,
            MAX_ANSWER,
            std::time::Duration::from_secs(10),
        )
        .expect("asked");
        assert!(r.ok && !r.cut);
        let Answer::Devices { list, .. } = parse(&r.out) else {
            panic!("no devices");
        };
        println!(
            "{} devices, {} online, {} with a name for their address",
            list.len(),
            list.iter().filter(|d| d.online).count(),
            list.iter()
                .filter(|d| d.address != d.ip.to_string())
                .count()
        );
        assert_eq!(list.iter().filter(|d| d.this).count(), 1);
    }
}
