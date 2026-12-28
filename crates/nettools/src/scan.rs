//! Network scanner (TOOL-101): which computers of one IPv4 network answer, their names, hardware addresses and which TCP
//! ports of a list are open.
//!
//! It is a stock-taking of one's own network, not an attack tool:
//! - only whole TCP connections (`connect`), the system's own ARP table and the system's own `ping`; no raw packets, no
//!   administrator rights, no half-open probes, nothing sent over an open connection;
//! - the first line is read where the server speaks first anyway (SSH, FTP, SMTP), at most 100 characters;
//! - at most [`MAX_HOSTS`] addresses, [`MAX_PORTS`] ports, [`RATE`] connections a second and [`IN_FLIGHT`] at once, one
//!   port over all hosts before the next;
//! - in the own network [`ARP_RATE`] new addresses a second, for the sake of the switch.
//!
//! In what order: one connection to every address (in the same network that makes the system ask for its hardware
//! address, so also a computer that drops everything is found by the ARP table), `ping` for those that said nothing,
//! names, then the ports of those that are there.

use crate::own::Own;
use crate::{Ctx, Event, Os, Outcome, Run, ping, validate};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;
use tokio::io::AsyncReadExt;

/// Most addresses in one scan: a /20.
pub const MAX_HOSTS: u32 = 4096;
/// From here on the user is asked once more: a /24.
pub const ASK_ABOVE: u32 = 256;
pub const MAX_PORTS: usize = 32;
/// Most addresses of the internet, or of a provider's network, in one scan.
pub const MAX_FOREIGN: u32 = 256;
/// Connections begun in a second.
pub const RATE: u32 = 200;
/// New addresses a second in the own network. Each makes the system ask for the hardware address, and Linux and Windows
/// ask three times, a second apart, for one that nobody has (measured). Switches with ARP inspection turn a port off that
/// sends more than 15 such questions a second (Cisco's default), so 12.
pub const ARP_RATE: u32 = 4;
/// After so many addresses of the own network the ARP table is read.
const ARP_PART: usize = 64;
/// Connections open at once. A program started from the macOS desktop may have 256 files open in all, before MyXterm
/// raises that.
pub const IN_FLIGHT: usize = if cfg!(windows) { 128 } else { 48 };
/// Wait for one connection. Windows tries a port that refuses three times, for about 2 seconds, before it says so.
const WAIT: Duration = Duration::from_millis(if cfg!(windows) { 2500 } else { 800 });
/// Wait for the first line of a server that speaks first.
const LINE_WAIT: Duration = Duration::from_millis(700);
const LINE_MAX: usize = 100;
/// Ports whose servers greet before the client says anything.
const SPEAKS_FIRST: [u16; 4] = [21, 22, 25, 2222];
/// The first connection to every address.
const KNOCK: u16 = 443;
const PINGS: usize = 16;
const NAMES: usize = 8;
const NAME_WAIT: Duration = Duration::from_secs(4);
/// So many names in a row without any answer in time: this computer's resolver is not there.
const NAMES_GIVE_UP: u32 = 8;
/// Never longer than this, whatever was asked for.
const MAX_TIME: Duration = Duration::from_secs(30 * 60);

pub const DEFAULT_PORTS: &str = "22, 23, 80, 443, 3389, 5900, 8080, 8443";

/// What to scan, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub hosts: Vec<Ipv4Addr>,
    pub ports: Vec<u16>,
    pub names: bool,
    /// The user has to say yes to this first.
    pub ask: Option<Ask>,
}

/// Why the user has to say yes once more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    /// More than [`ASK_ABOVE`] addresses.
    Many(u32),
    /// So many addresses of the internet or of a provider's network, from this one on: they are somebody's.
    Foreign(u32, Ipv4Addr),
}

impl Plan {
    /// How long it takes at worst, about.
    pub fn time_limit(&self) -> Duration {
        let hosts = self.hosts.len() as u64;
        let slow = |n: u64, wait: Duration, at_once: usize| {
            wait.as_millis() as u64 * n.div_ceil(at_once as u64) + n * 1000 / u64::from(RATE)
        };
        let ms = slow(hosts, WAIT, IN_FLIGHT)
            + hosts * 1000 / u64::from(ARP_RATE)
            + hosts.div_ceil(PINGS as u64) * 1500
            + slow(hosts * self.ports.len() as u64, WAIT + LINE_WAIT, IN_FLIGHT)
            + if self.names { hosts * 500 + 40_000 } else { 0 };
        Duration::from_millis(ms + 10_000).min(MAX_TIME)
    }
}

/// Private, link-local and documentation addresses, and this computer.
fn private(a: Ipv4Addr) -> bool {
    let o = a.octets();
    a.is_private()
        || a.is_loopback()
        || a.is_link_local()
        || a.is_documentation()
        || (o[0] == 198 && o[1] & 0xFE == 18)
}

/// 100.64.0.0/10 (RFC 6598): a provider's customers, or a tailnet.
fn shared(a: Ipv4Addr) -> bool {
    a.octets()[0] == 100 && a.octets()[1] & 0xC0 == 64
}

/// This computer is in a tailnet: it has such an address, and on a tunnel, not on its line to the provider.
fn in_tailnet(own: &[Own]) -> bool {
    own.iter().any(|o| {
        matches!(o.ip, IpAddr::V4(a) if shared(a))
            && crate::own::tunnel(&o.card)
            && !o.card.starts_with("ppp")
    })
}

fn range(part: &str) -> Result<(u32, u32), String> {
    let bad = || {
        format!(
            "\u{201c}{}\u{201d} isn't a network. Write 192.0.2.0/24, 192.0.2.10-50 or one address.",
            crate::shown(part, 60)
        )
    };
    let ip = |s: &str| s.trim().parse::<Ipv4Addr>().map_err(|_| bad());
    if let Some((a, p)) = part.split_once('/') {
        let p: u32 = p.trim().parse().map_err(|_| bad())?;
        if p > 32 {
            return Err(bad());
        }
        let mask = if p == 0 { 0 } else { u32::MAX << (32 - p) };
        let first = u32::from(ip(a)?) & mask;
        let last = first | !mask;
        // The network's own address and the one for everybody are nobody's.
        return Ok(if p <= 30 {
            (first + 1, last - 1)
        } else {
            (first, last)
        });
    }
    if let Some((a, b)) = part.split_once('-') {
        let first = ip(a)?;
        let last = match b.trim().parse::<u8>() {
            Ok(n) => {
                let o = first.octets();
                Ipv4Addr::new(o[0], o[1], o[2], n)
            }
            Err(_) => ip(b)?,
        };
        if last < first {
            return Err(bad());
        }
        return Ok((u32::from(first), u32::from(last)));
    }
    let one = u32::from(ip(part)?);
    Ok((one, one))
}

/// Reads the fields. `net`: networks, ranges and addresses, separated by commas or spaces. `own`: this computer's
/// addresses ([`crate::own::addresses`]).
pub fn plan(net: &str, ports: &str, names: bool, own: &[Own]) -> Result<Plan, String> {
    // "10 - 50" is one range.
    let net = net.trim().replace(" - ", "-").replace('\u{2013}', "-");
    let mut hosts: BTreeSet<Ipv4Addr> = BTreeSet::new();
    for part in net.split([',', ';', ' ', '\t']).filter(|p| !p.is_empty()) {
        let (first, last) = range(part)?;
        if last - first >= MAX_HOSTS || hosts.len() as u32 + (last - first) >= MAX_HOSTS {
            return Err(format!(
                "That is more than {MAX_HOSTS} addresses (a /20): scan it in parts."
            ));
        }
        for a in (first..=last).map(Ipv4Addr::from) {
            if a.is_multicast() || a.octets()[0] == 0 || a.octets()[0] >= 240 {
                return Err(format!("{a} can't be the address of a computer."));
            }
            hosts.insert(a);
        }
    }
    if hosts.is_empty() {
        return Err("Enter a network such as 192.0.2.0/24.".into());
    }
    let ports = match ports.trim() {
        "" => Vec::new(),
        p => validate::ports(p)?,
    };
    if ports.len() > MAX_PORTS {
        return Err(format!("At most {MAX_PORTS} ports in one scan."));
    }
    let tailnet = in_tailnet(own);
    let mut foreign = (hosts.iter()).filter(|h| !private(**h) && !(tailnet && shared(**h)));
    let ask = match foreign.next() {
        Some(first) => {
            let n = 1 + foreign.count() as u32;
            if n > MAX_FOREIGN {
                return Err(format!(
                    "{n} of these addresses, from {first} on, are not of a private network. At most {MAX_FOREIGN} such addresses in one scan."
                ));
            }
            Some(Ask::Foreign(n, *first))
        }
        None => {
            let n = hosts.len() as u32;
            (n > ASK_ABOVE).then_some(Ask::Many(n))
        }
    };
    Ok(Plan {
        hosts: hosts.into_iter().collect(),
        ports,
        names,
        ask,
    })
}

/// The network to offer for an address of this computer: its own one, or the /24 around it when that is bigger.
pub fn suggested(own: &Own) -> Option<String> {
    let IpAddr::V4(a) = own.ip else { return None };
    let p = own.prefix.max(24);
    (p < 31).then(|| {
        let first = Ipv4Addr::from(u32::from(a) & (u32::MAX << (32 - p)));
        format!("{first}/{p}")
    })
}

/// What says that a computer is there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Seen {
    /// Only this computer's ARP table knows it: it was there minutes ago, and may still be.
    Arp,
    Ping,
    /// It took or refused a connection.
    Tcp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Open {
    pub port: u16,
    /// The first line of a server that speaks first.
    pub line: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub ip: Ipv4Addr,
    pub seen: Seen,
    /// It is this computer.
    pub own: bool,
    pub name: Option<String>,
    pub mac: Option<[u8; 6]>,
    pub open: Vec<Open>,
}

/// What a scan reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// `done` of `all` connections, pings or names of this part of the work.
    Progress { part: Part, done: u32, all: u32 },
    /// New, or more is known about it.
    Host(Box<Found>),
    /// The resolver doesn't answer; no names.
    NoNames,
    /// macOS keeps this program from the local network.
    LocalNetwork,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Looking,
    Pinging,
    Names,
    Ports,
}

/// How a connection ended.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Knock {
    Open(Option<String>),
    Refused,
    Silent,
    /// The system has no way there, or isn't allowed to use it.
    NoWay,
    /// This program may open no more files and connections: nothing was tried.
    NoRoom,
}

async fn knock(to: SocketAddr, read: bool) -> Knock {
    use std::io::ErrorKind::{ConnectionAborted, ConnectionRefused, ConnectionReset};
    match tokio::time::timeout(WAIT, tokio::net::TcpStream::connect(to)).await {
        Err(_) => Knock::Silent,
        Ok(Ok(s)) => Knock::Open(if read { first_line(s).await } else { None }),
        Ok(Err(e)) => match e.kind() {
            ConnectionRefused | ConnectionReset | ConnectionAborted => Knock::Refused,
            // EHOSTUNREACH: a router said so, or macOS for a program without the Local Network permission.
            _ if matches!(e.raw_os_error(), Some(65)) && cfg!(target_os = "macos") => Knock::NoWay,
            // ENFILE, EMFILE; WSAEMFILE.
            _ if matches!(e.raw_os_error(), Some(23 | 24)) && cfg!(unix) => Knock::NoRoom,
            _ if matches!(e.raw_os_error(), Some(10024)) && cfg!(windows) => Knock::NoRoom,
            _ => Knock::Silent,
        },
    }
}

/// Reads what a server says unasked, up to the end of the first line.
async fn first_line(mut s: tokio::net::TcpStream) -> Option<String> {
    let mut buf = [0u8; 256];
    let mut len = 0;
    let _ = tokio::time::timeout(LINE_WAIT, async {
        while len < buf.len() && !buf[..len].contains(&b'\n') {
            match s.read(&mut buf[len..]).await {
                Ok(n) if n > 0 => len += n,
                _ => break,
            }
        }
    })
    .await;
    let line = buf[..len].split(|b| *b == b'\n').next()?;
    // These greetings are ASCII by their standards; anything else is somebody's idea of a joke.
    let text: String = (line.trim_ascii().iter().take(LINE_MAX))
        .map(|b| match b {
            0x20..=0x7E => char::from(*b),
            _ => '\u{b7}',
        })
        .collect();
    (!text.is_empty()).then_some(text)
}

/// Runs one connection per item, `rate` a second, reporting the progress. `Err` when stopped.
async fn knock_all(
    progress: &mut Progress<'_>,
    rate: u32,
    items: Vec<SocketAddr>,
    mut done: impl FnMut(SocketAddr, Knock),
) -> Result<(), Outcome> {
    let mut pace = tokio::time::interval(Duration::from_secs(1) / rate);
    pace.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut items = items.into_iter();
    let mut left = true;
    let mut set = tokio::task::JoinSet::new();
    let ctx = progress.ctx;
    ctx.guard(async {
        loop {
            tokio::select! {
                r = set.join_next(), if !set.is_empty() => {
                    match r {
                        // Better no answer than "nobody is there".
                        Some(Ok((_, Knock::NoRoom))) => return Err(Outcome::Failed(
                            "MyXterm has too many files and connections open. Close some tabs and scan again.".into(),
                        )),
                        Some(Ok((to, k))) => done(to, k),
                        _ => {}
                    }
                    progress.one();
                }
                _ = pace.tick(), if left && set.len() < IN_FLIGHT => match items.next() {
                    Some(to) => {
                        let read = SPEAKS_FIRST.contains(&to.port());
                        set.spawn(async move { (to, knock(to, read).await) });
                    }
                    None => left = false,
                },
                else => return Ok(()),
            }
        }
    })
    .await?
}

/// Reports at most every 150 ms, and the end.
struct Progress<'a> {
    ctx: &'a Ctx,
    part: Part,
    done: u32,
    all: u32,
    last: Option<std::time::Instant>,
}

impl<'a> Progress<'a> {
    fn new(ctx: &'a Ctx, part: Part, all: u32) -> Self {
        let mut p = Progress {
            ctx,
            part,
            done: 0,
            all,
            last: None,
        };
        p.say();
        p
    }

    fn one(&mut self) {
        self.done += 1;
        if self.done == self.all
            || self
                .last
                .is_none_or(|t| t.elapsed() > Duration::from_millis(150))
        {
            self.say();
        }
    }

    fn say(&mut self) {
        self.last = Some(std::time::Instant::now());
        self.ctx.emit(Event::Scan(Step::Progress {
            part: self.part,
            done: self.done,
            all: self.all,
        }));
    }
}

/// Which command prints the ARP table. Linux has it as a file.
fn arp_command(os: Os) -> ping::Invocation {
    match os {
        Os::Windows => ping::Invocation {
            program: crate::system32("ARP.EXE"),
            args: vec!["-a".into()],
            c_locale: false,
        },
        _ => ping::Invocation {
            program: crate::find_program(&["/usr/sbin/arp"], "arp"),
            args: vec!["-an".into()],
            c_locale: true,
        },
    }
}

/// `address, hardware address` of one line, whatever the system: the two are recognised by their form, because the words
/// around them differ by system and language.
fn arp_line(line: &str) -> Option<(Ipv4Addr, [u8; 6])> {
    let mut words = line.split_whitespace();
    let ip = words.find_map(|w| w.trim_matches(['(', ')']).parse::<Ipv4Addr>().ok())?;
    let mac = words.find_map(hardware)?;
    // Nobody's, everybody's and groups.
    let real = mac != [0; 6] && mac[0] & 1 == 0;
    (real && !ip.is_multicast() && !ip.is_broadcast()).then_some((ip, mac))
}

/// `0:1c:7f:db:ea:aa` (macOS drops zeroes) or `00-1c-7f-db-ea-aa`.
fn hardware(word: &str) -> Option<[u8; 6]> {
    let mut out = [0; 6];
    let mut n = 0;
    for g in word.split([':', '-']) {
        if n == 6 || g.is_empty() || g.len() > 2 {
            return None;
        }
        out[n] = u8::from_str_radix(g, 16).ok()?;
        n += 1;
    }
    (n == 6).then_some(out)
}

/// Linux: `address type flags hardware-address mask card`; flag 2 says the entry is complete.
fn proc_arp(text: &str) -> HashMap<Ipv4Addr, [u8; 6]> {
    let complete = |l: &&str| {
        l.split_whitespace()
            .nth(2)
            .and_then(|f| u32::from_str_radix(f.trim_start_matches("0x"), 16).ok())
            .is_some_and(|f| f & 2 != 0)
    };
    text.lines()
        .skip(1)
        .take(20_000)
        .filter(complete)
        .filter_map(arp_line)
        .collect()
}

/// `None`: it can't be read here (`arp` is missing or fails, or `/proc/net/arp` is closed).
async fn arp_table(ctx: &Ctx) -> Result<Option<HashMap<Ipv4Addr, [u8; 6]>>, Outcome> {
    if Os::current() == Os::Linux {
        let text = std::fs::read_to_string("/proc/net/arp");
        return Ok(text.ok().map(|t| proc_arp(&t)));
    }
    let mut out = HashMap::new();
    let inv = arp_command(Os::current());
    let run = crate::run_process_up_to(20_000, ctx, &inv, |l| {
        out.extend(arp_line(l));
    });
    match run.await {
        Err(e @ (Outcome::Stopped | Outcome::TimedOut)) => Err(e),
        // No table is no reason to stop.
        Err(_) => Ok(None),
        Ok(_) => Ok(Some(out)),
    }
}

/// Whether a silent address is asked with ping.
fn to_ask(near: bool, table_read: bool, found: bool) -> bool {
    !near || !table_read || found
}

async fn answers_ping(ctx: Ctx, ip: Ipv4Addr) -> bool {
    let Ok(target) = validate::target(&ip.to_string()) else {
        return false;
    };
    let os = Os::current();
    let opts = ping::PingOptions {
        count: 1,
        wait_ms: 1000,
    };
    let mut parser = ping::Parser::new(os);
    let mut yes = false;
    let inv = ping::command(os, &target, opts);
    let _ = crate::run_process(&ctx, &inv, |l| {
        yes |= matches!(parser.line(l), ping::Line::Reply { .. });
    })
    .await;
    yes
}

struct Table<'a> {
    ctx: &'a Ctx,
    own: BTreeSet<Ipv4Addr>,
    found: BTreeMap<Ipv4Addr, Found>,
}

impl Table<'_> {
    fn there(&mut self, ip: Ipv4Addr, seen: Seen, change: impl FnOnce(&mut Found)) {
        let own = self.own.contains(&ip);
        let new = !self.found.contains_key(&ip);
        let f = self.found.entry(ip).or_insert(Found {
            ip,
            seen,
            own,
            name: None,
            mac: None,
            open: Vec::new(),
        });
        let old = f.clone();
        f.seen = f.seen.max(seen);
        change(f);
        if new || *f != old {
            self.ctx.emit(Event::Scan(Step::Host(Box::new(f.clone()))));
        }
    }
}

/// Looks at everything in `plan`. `own`: this computer's addresses ([`crate::own::addresses`]).
pub fn scan(plan: Plan, notify: impl Fn(Event) + Send + Sync + 'static) -> Result<Run, String> {
    let limit = plan.time_limit();
    crate::spawn("scan", limit, notify, move |ctx| async move {
        match run(&ctx, plan).await {
            Ok(()) => Outcome::Done,
            Err(o) => o,
        }
    })
}

async fn run(ctx: &Ctx, plan: Plan) -> Result<(), Outcome> {
    let own = tokio::task::spawn_blocking(crate::own::addresses)
        .await
        .unwrap_or_default();
    let mut t = Table {
        ctx,
        own: (own.iter())
            .filter_map(|o| match o.ip {
                IpAddr::V4(a) => Some(a),
                IpAddr::V6(_) => None,
            })
            .chain([Ipv4Addr::LOCALHOST])
            .collect(),
        found: BTreeMap::new(),
    };
    // In the same network, with hardware addresses: not a tunnel.
    let near = |ip: Ipv4Addr| {
        (own.iter().filter(|o| !crate::own::tunnel(&o.card))).any(|o| match o.ip {
            IpAddr::V4(a) if (1..=32).contains(&o.prefix) => {
                (u32::from(a) ^ u32::from(ip)) >> (32 - u32::from(o.prefix)) == 0
            }
            _ => false,
        })
    };

    // One connection each. The own network slowly and in parts, so that what only the ARP table knows is seen soon, and
    // because Linux keeps only about a thousand unanswered questions.
    let mut nobody: Vec<Ipv4Addr> = Vec::new();
    let mut no_way = 0;
    let mut table_read = true;
    let all = plan.hosts.len() as u32;
    let (here, far): (Vec<Ipv4Addr>, Vec<Ipv4Addr>) =
        plan.hosts.iter().copied().partition(|ip| near(*ip));
    let mut progress = Progress::new(ctx, Part::Looking, all);
    let parts =
        (here.chunks(ARP_PART).map(|p| (p, true))).chain(far.chunks(256).map(|p| (p, false)));
    for (part, here) in parts {
        let items = (part.iter())
            .map(|ip| SocketAddr::new(IpAddr::V4(*ip), KNOCK))
            .collect();
        let rate = if here { ARP_RATE } else { RATE };
        knock_all(&mut progress, rate, items, |to, k| {
            let IpAddr::V4(ip) = to.ip() else { return };
            match k {
                Knock::Open(_) | Knock::Refused => t.there(ip, Seen::Tcp, |_| {}),
                Knock::NoWay => {
                    no_way += 1;
                    nobody.push(ip);
                }
                Knock::Silent | Knock::NoRoom => nobody.push(ip),
            }
        })
        .await?;
        if here {
            let table = arp_table(ctx).await?;
            table_read &= table.is_some();
            let table = table.unwrap_or_default();
            for ip in part {
                if let Some(mac) = table.get(ip) {
                    t.there(*ip, Seen::Arp, |f| f.mac = Some(*mac));
                }
            }
        }
    }
    if no_way == all
        && t.found.keys().all(|ip| t.own.contains(ip))
        && plan.hosts.iter().any(|h| near(*h))
    {
        ctx.emit(Event::Scan(Step::LocalNetwork));
    }

    // In this network a computer that isn't in the ARP table isn't there; elsewhere, or without the table, only its answer
    // tells.
    let ask: Vec<Ipv4Addr> = (nobody.iter().copied())
        .filter(|ip| to_ask(near(*ip), table_read, t.found.contains_key(ip)))
        .collect();
    if !ask.is_empty() {
        let mut progress = Progress::new(ctx, Part::Pinging, ask.len() as u32);
        let each = ctx.clone();
        ctx.guard(crate::port::for_each_bounded(
            ask,
            PINGS,
            move |ip| {
                let ctx = each.clone();
                async move { (ip, answers_ping(ctx, ip).await) }
            },
            |(ip, yes)| {
                if yes {
                    t.there(ip, Seen::Ping, |_| {});
                }
                progress.one();
            },
        ))
        .await?;
    }

    // A small network behind a router: also the ports of those that neither took a connection nor answered ping.
    let mut hosts: Vec<Ipv4Addr> = t.found.keys().copied().collect();
    if all <= ASK_ABOVE {
        hosts.extend(
            nobody
                .iter()
                .filter(|ip| !near(**ip) && !t.found.contains_key(ip)),
        );
    }
    let items: Vec<SocketAddr> = (plan.ports.iter())
        .flat_map(|p| hosts.iter().map(|h| SocketAddr::new(IpAddr::V4(*h), *p)))
        .collect();
    if !items.is_empty() {
        let mut progress = Progress::new(ctx, Part::Ports, items.len() as u32);
        knock_all(&mut progress, RATE, items, |to, k| {
            let IpAddr::V4(ip) = to.ip() else { return };
            match k {
                Knock::Open(line) => t.there(ip, Seen::Tcp, |f| {
                    f.open.push(Open {
                        port: to.port(),
                        line,
                    });
                    f.open.sort_by_key(|o| o.port);
                }),
                Knock::Refused => t.there(ip, Seen::Tcp, |_| {}),
                Knock::Silent | Knock::NoWay | Knock::NoRoom => {}
            }
        })
        .await?;
    }
    if plan.names && !t.found.is_empty() {
        names(ctx, &mut t).await?;
    }
    Ok(())
}

async fn names(ctx: &Ctx, t: &mut Table<'_>) -> Result<(), Outcome> {
    let hosts: Vec<Ipv4Addr> = t.found.keys().copied().collect();
    let mut progress = Progress::new(ctx, Part::Names, hosts.len() as u32);
    let (silent, off) = (
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicBool::new(false)),
    );
    let gave_up = off.clone();
    ctx.guard(crate::port::for_each_bounded(
        hosts,
        NAMES,
        move |ip| {
            let (silent, off) = (silent.clone(), off.clone());
            async move {
                // Each question that isn't answered leaves a waiting thread behind: not one per host.
                if off.load(Ordering::Relaxed) {
                    return (ip, None);
                }
                let ask = tokio::task::spawn_blocking(move || myxterm_name_of::name_of(ip));
                match tokio::time::timeout(NAME_WAIT, ask).await {
                    Ok(name) => {
                        silent.store(0, Ordering::Relaxed);
                        (ip, name.ok().flatten())
                    }
                    Err(_) => {
                        if silent.fetch_add(1, Ordering::Relaxed) + 1 >= NAMES_GIVE_UP {
                            off.store(true, Ordering::Relaxed);
                        }
                        (ip, None)
                    }
                }
            }
        },
        |(ip, name)| {
            if let Some(name) = name {
                t.there(ip, Seen::Arp, |f| f.name = Some(name));
            }
            progress.one();
        },
    ))
    .await?;
    if gave_up.load(Ordering::Relaxed) {
        ctx.emit(Event::Scan(Step::NoNames));
    }
    Ok(())
}

/// `00:1c:7f:db:ea:aa`.
pub fn mac_text(m: [u8; 6]) -> String {
    m.map(|b| format!("{b:02x}")).join(":")
}

/// Who made the network card, for the few prefixes that say something in a network of servers and are common knowledge
/// (printed in the makers' own manuals). The complete IEEE register is not included: 40 000 entries, and its terms for
/// passing it on aren't clear.
pub fn maker(m: [u8; 6]) -> Option<&'static str> {
    Some(match (m[0], m[1], m[2]) {
        (0x00, 0x50, 0x56) | (0x00, 0x0C, 0x29) | (0x00, 0x05, 0x69) => "VMware",
        (0x08, 0x00, 0x27) => "VirtualBox",
        (0x52, 0x54, 0x00) => "QEMU/KVM",
        (0xBC, 0x24, 0x11) => "Proxmox",
        (0x00, 0x15, 0x5D) => "Hyper-V",
        (0x00, 0x16, 0x3E) => "Xen",
        (0x00, 0x1C, 0x42) => "Parallels",
        (0xB8, 0x27, 0xEB) | (0xDC, 0xA6, 0x32) | (0xE4, 0x5F, 0x01) => "Raspberry Pi",
        (0x00, 0x00, 0x0C) => "Cisco",
        (0x00, 0x00, 0x5E) => "VRRP/HSRP",
        _ => return None,
    })
}

/// The address was made up by a phone, a virtual machine or a container and says nothing about a maker.
pub fn made_up(m: [u8; 6]) -> bool {
    m[0] & 2 != 0 && maker(m).is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn networks_ranges_and_addresses() {
        let n = |t: &str| plan(t, "", false, &[]).map(|p| p.hosts);
        assert_eq!(n("192.0.2.0/24").expect("plan").len(), 254);
        assert_eq!(n("192.0.2.77/30").expect("plan").len(), 2);
        assert_eq!(
            n("192.0.2.7").expect("plan"),
            ["192.0.2.7".parse::<Ipv4Addr>().expect("ip")]
        );
        assert_eq!(n("192.0.2.10-12").expect("plan").len(), 3);
        assert_eq!(
            n("192.0.2.10 - 192.0.2.12, 192.0.2.12 198.51.100.1/32")
                .expect("plan")
                .len(),
            4
        );
        assert_eq!(n("10.0.0.0/20").expect("plan").len(), 4094);
        for bad in [
            "",
            "10.0.0.0/19",
            "0.0.0.0/0",
            "10.0.0.0/33",
            "10.0.0.9-3",
            "switch-1",
            "-oX",
            "2001:db8::/64",
            "224.0.0.1",
            "255.255.255.255",
            "0.0.0.1",
            "10.0.0.0/21, 10.1.0.0/21, 10.2.0.0/28",
            "10.0.0.0/\u{1b}[31m",
        ] {
            let e = n(bad).map(|h| h.len()).expect_err(bad);
            assert!(!e.chars().any(char::is_control), "{e:?}");
        }
        assert!(plan("192.0.2.1", "1-33", false, &[]).is_err());
        assert_eq!(
            plan("192.0.2.1", DEFAULT_PORTS, true, &[])
                .expect("plan")
                .ports
                .len(),
            8
        );
    }

    #[test]
    fn a_big_network_and_the_internet_are_asked_about() {
        let on = |card: &str, ip: &str| Own {
            card: card.into(),
            ip: ip.parse().expect("ip"),
            prefix: 32,
        };
        let ask = |t: &str, own: &[Own]| plan(t, "", false, own).expect(t).ask;
        let from = |n, ip: &str| Some(Ask::Foreign(n, ip.parse().expect("ip")));
        assert_eq!(ask("10.0.0.0/24", &[]), None);
        assert_eq!(ask("10.0.0.0/22", &[]), Some(Ask::Many(1022)));
        assert_eq!(ask("10.0.0.1, 1.1.1.1-2", &[]), from(2, "1.1.1.1"));
        // The neighbours on a provider's line, or the own tailnet.
        let line = [on("ppp0", "100.64.9.9"), on("en0", "100.64.9.8")];
        let tailnet = [on("utun4", "100.64.9.9")];
        assert_eq!(ask("100.64.0.0/24", &[]), from(254, "100.64.0.1"));
        assert_eq!(ask("100.64.0.0/24", &line), from(254, "100.64.0.1"));
        assert_eq!(ask("100.64.0.0/24", &tailnet), None);
        assert_eq!(ask("1.1.1.1", &tailnet), from(1, "1.1.1.1"));
        // Never thousands of them, whatever is answered.
        assert!(plan("8.8.8.0/24", "", false, &[]).is_ok());
        let e = plan("8.8.0.0/20", "1-32", false, &[]).expect_err("too many");
        assert!(e.contains("4094") && e.contains("8.8.0.1"), "{e}");
        assert!(plan("100.64.0.0/20", "", false, &line).is_err());
        assert!(plan("100.64.0.0/20", "", false, &tailnet).is_ok());
        let big = plan("10.0.0.0/20", "1-32", true, &[]).expect("plan");
        assert!(big.time_limit() <= MAX_TIME);
    }

    /// Three ARP questions for each address that nobody has: below the 15 a second at which a switch turns the port off.
    #[test]
    fn slow_enough_for_arp_inspection() {
        const { assert!(ARP_RATE * 3 < 15) };
        let (tx, rx) = std::sync::mpsc::channel();
        let shut = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .expect("addr");
        let run = crate::spawn(
            "pace",
            Duration::from_secs(30),
            move |e| {
                let _ = tx.send(e);
            },
            move |ctx| async move {
                let mut p = Progress::new(&ctx, Part::Looking, 5);
                match knock_all(&mut p, ARP_RATE, vec![shut; 5], |_, _| {}).await {
                    Ok(()) => Outcome::Done,
                    Err(o) => o,
                }
            },
        );
        let t = std::time::Instant::now();
        let _run = run.expect("run");
        assert!(rx.iter().any(|e| e == Event::Finished(Outcome::Done)));
        // The first at once, four more a quarter of a second apart.
        assert!(
            t.elapsed() >= Duration::from_millis(950),
            "{:?}",
            t.elapsed()
        );
    }

    #[test]
    fn the_network_offered_is_never_bigger_than_a_24() {
        let own = |ip: &str, prefix| Own {
            card: "en0".into(),
            ip: ip.parse().expect("ip"),
            prefix,
        };
        assert_eq!(
            suggested(&own("10.1.2.3", 16)).as_deref(),
            Some("10.1.2.0/24")
        );
        assert_eq!(
            suggested(&own("10.1.2.99", 27)).as_deref(),
            Some("10.1.2.96/27")
        );
        assert_eq!(suggested(&own("10.1.2.99", 32)), None);
        assert_eq!(suggested(&own("2001:db8::1", 64)), None);
    }

    /// Without the ARP table the silent computers of the own network are asked like all others.
    #[test]
    fn without_the_table_every_silent_address_is_asked() {
        assert!(to_ask(true, false, false));
        assert!(!to_ask(true, true, false), "it isn't there");
        assert!(to_ask(true, true, true) && to_ask(false, true, false));
    }

    #[test]
    fn arp_tables_of_three_systems() {
        let ip = |s: &str| s.parse::<Ipv4Addr>().expect("ip");
        let mac = [0x00, 0x1c, 0x7f, 0xdb, 0xea, 0xaa];
        for l in [
            "? (192.0.2.1) at 0:1c:7f:db:ea:aa on en14 ifscope [ethernet]",
            "  192.0.2.1             00-1c-7f-db-ea-aa     dynamisch",
        ] {
            assert_eq!(arp_line(l), Some((ip("192.0.2.1"), mac)), "{l}");
        }
        for l in [
            "? (192.0.2.9) at (incomplete) on en14 ifscope [ethernet]",
            "Interface: 192.0.2.17 --- 0x5",
            "  192.0.2.255           ff-ff-ff-ff-ff-ff     static",
            "  224.0.0.22            01-00-5e-00-00-16     static",
            "",
        ] {
            assert_eq!(arp_line(l), None, "{l}");
        }
        let linux = "IP address       HW type     Flags       HW address            Mask     Device\n\
            192.0.2.1        0x1         0x2         00:1c:7f:db:ea:aa     *        eth0\n\
            192.0.2.2        0x1         0x0         00:00:00:00:00:00     *        eth0\n\
            192.0.2.3        0x1         0x0         00:1c:7f:db:ea:ab     *        eth0\n";
        assert_eq!(proc_arp(linux), HashMap::from([(ip("192.0.2.1"), mac)]));
    }

    #[test]
    fn makers() {
        assert_eq!(maker([0x52, 0x54, 0, 1, 2, 3]), Some("QEMU/KVM"));
        assert!(!made_up([0x52, 0x54, 0, 1, 2, 3]));
        assert_eq!(maker([0x02, 0x42, 0xac, 1, 2, 3]), None);
        assert!(made_up([0x02, 0x42, 0xac, 1, 2, 3]));
        assert_eq!(
            mac_text([0, 0x1c, 0x7f, 0xdb, 0xea, 0xaa]),
            "00:1c:7f:db:ea:aa"
        );
    }

    fn collect(plan: Plan) -> (Vec<Step>, Option<Outcome>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let run = scan(plan, move |e| {
            let _ = tx.send(e);
        })
        .expect("scan");
        let (mut steps, mut end) = (Vec::new(), None);
        while let Ok(e) = rx.recv_timeout(Duration::from_secs(60)) {
            match e {
                Event::Scan(s) => steps.push(s),
                Event::Finished(o) => {
                    end = Some(o);
                    break;
                }
                _ => {}
            }
        }
        drop(run);
        (steps, end)
    }

    /// REG-277: against this computer: the open port with its first line, cleaned; the closed one not; and no byte is sent.
    #[test]
    fn reg_277_a_real_port_with_its_first_line() {
        use std::io::{Read as _, Write as _};
        let l = std::net::TcpListener::bind("127.0.0.1:0").expect("listen");
        let open = l.local_addr().expect("addr").port();
        let shut = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .expect("addr")
            .port();
        let server = std::thread::spawn(move || {
            let (mut s, _) = l.accept().expect("a connection");
            s.set_read_timeout(Some(Duration::from_secs(5)))
                .expect("time-out");
            let _ = s.write_all(b"SSH-2.0-\x1b[31mCisco-1.25\r\nmore\r\n");
            let mut got = Vec::new();
            let _ = s.read_to_end(&mut got);
            got
        });
        let ports = format!("{open},{shut}");
        let (steps, end) = collect(plan("127.0.0.1", &ports, true, &[]).expect("plan"));
        assert_eq!(end, Some(Outcome::Done));
        let last = steps.iter().rev().find_map(|s| match s {
            Step::Host(f) => Some(f.clone()),
            _ => None,
        });
        let f = last.expect("this computer");
        assert!(f.own && f.seen == Seen::Tcp, "{f:?}");
        assert_eq!(f.open.iter().map(|o| o.port).collect::<Vec<_>>(), [open]);
        assert!(server.join().expect("server").is_empty(), "nothing is sent");
        // Only the ports known to greet are read; the line itself is cleaned.
        assert_eq!(f.open[0].line, None);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        let l = std::net::TcpListener::bind("127.0.0.1:0").expect("listen");
        let at = l.local_addr().expect("addr");
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().expect("a connection");
            let _ = s.write_all(
                "SSH-2.0-\x1b[31m\u{202e}\u{2028}\u{e9}Cisco-1.25\r\nmore\r\n".as_bytes(),
            );
        });
        let Knock::Open(Some(line)) = rt.block_on(knock(at, true)) else {
            panic!("a line");
        };
        assert!(
            line.starts_with("SSH-2.0-") && line.ends_with("Cisco-1.25"),
            "{line:?}"
        );
        assert!(
            line.chars()
                .all(|c| c == '\u{b7}' || matches!(c, ' '..='~')),
            "{line:?}"
        );
    }

    #[test]
    fn stops_at_once() {
        let (tx, rx) = std::sync::mpsc::channel();
        // Loopback, so that nothing leaves this computer; at 200 a second this would take most of a minute.
        let run = scan(
            plan("127.0.0.0/24", "1-32", false, &[]).expect("plan"),
            move |e| {
                let _ = tx.send(e);
            },
        )
        .expect("scan");
        run.stop();
        let t = std::time::Instant::now();
        let end = rx.iter().find_map(|e| match e {
            Event::Finished(o) => Some(o),
            _ => None,
        });
        assert_eq!(end, Some(Outcome::Stopped));
        assert!(t.elapsed() < Duration::from_secs(5));
    }
}
