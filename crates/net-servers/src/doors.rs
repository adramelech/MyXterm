//! Which ports of this computer are open now, for the whole program. A tunnel of one of our own SSH sessions may end at
//! such a port: then a far computer is the client, and the server only sees "this computer". So whoever connects a
//! tunnel asks here first ([`at`]).

use crate::Kind;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

static OPEN: Mutex<Vec<One>> = Mutex::new(Vec::new());

struct One {
    id: u64,
    kind: Kind,
    addr: SocketAddr,
    /// Of its run.
    tunnels: Arc<Tunnels>,
}

fn all() -> MutexGuard<'static, Vec<One>> {
    OPEN.lock().unwrap_or_else(|p| p.into_inner())
}

/// Hosts that came to a run through a tunnel, at most.
const MAX_TUNNELS: usize = 16;

/// A far host whose tunnel ends at one of our servers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tunnel {
    /// The SSH server that the tunnel comes from.
    pub host: String,
    pub port: u16,
    pub kind: Kind,
    /// A person said yes, for this run.
    pub allowed: bool,
}

/// What tunnels brought to one run.
pub(crate) struct Tunnels {
    seen: Mutex<Vec<Tunnel>>,
    told: Box<dyn Fn() + Send + Sync>,
}

impl Tunnels {
    pub fn new(told: impl Fn() + Send + Sync + 'static) -> Tunnels {
        Tunnels {
            seen: Mutex::default(),
            told: Box::new(told),
        }
    }

    fn seen(&self) -> MutexGuard<'_, Vec<Tunnel>> {
        self.seen.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn list(&self) -> Vec<Tunnel> {
        self.seen().clone()
    }

    /// The person's yes counts for the host and for all servers of the run.
    pub fn allow(&self, host: &str, port: u16) {
        for t in self.seen().iter_mut() {
            t.allowed |= t.host == host && t.port == port;
        }
    }

    fn ask(&self, kind: Kind, host: &str, port: u16) -> bool {
        let new = {
            let mut seen = self.seen();
            if let Some(t) = seen.iter().find(|t| t.host == host && t.port == port) {
                return t.allowed;
            }
            let room = seen.len() < MAX_TUNNELS;
            if room {
                seen.push(Tunnel {
                    host: host.into(),
                    port,
                    kind,
                    allowed: false,
                });
            }
            room
        };
        if new {
            (self.told)();
        }
        false
    }
}

/// Takes its entry off the list when it is dropped.
pub(crate) struct Listed(u64);

pub(crate) fn list(kind: Kind, addr: SocketAddr, tunnels: &Arc<Tunnels>) -> Listed {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    all().push(One {
        id,
        kind,
        addr,
        tunnels: Arc::clone(tunnels),
    });
    Listed(id)
}

impl Drop for Listed {
    fn drop(&mut self) {
        all().retain(|o| o.id != self.0);
    }
}

fn find(to: SocketAddr) -> Option<(Kind, Arc<Tunnels>)> {
    // "0.0.0.0" as a target means this computer.
    let same = |o: &&One| {
        o.addr.port() == to.port()
            && (o.addr.ip() == crate::clients::plain(to.ip()) || to.ip().is_unspecified())
    };
    let open = all();
    let one = open.iter().find(same)?;
    Some((one.kind, Arc::clone(&one.tunnels)))
}

/// The server that a connection to `to` would reach.
pub fn at(to: SocketAddr) -> Option<Kind> {
    find(to).map(|(kind, _)| kind)
}

/// What may become of a tunnel's connection.
pub enum May {
    /// It doesn't lead to our servers.
    Elsewhere,
    /// A person has to say yes first, on the servers' page ([`crate::Run::allow_tunnel`]).
    Waits,
    Comes(Coming),
}

/// Whether a connection from the SSH server `host` may go on to `to` (review R1, M9). `by`: where that server says it
/// came from. One that waits is told to the page.
pub fn tunnel(to: SocketAddr, host: &str, port: u16, by: Option<IpAddr>) -> May {
    let Some((kind, tunnels)) = find(to) else {
        return May::Elsewhere;
    };
    // Asked without the lock on the list: whoever is told may look at it.
    if !tunnels.ask(kind, host, port) {
        return May::Waits;
    }
    let far = Far {
        host: host.into(),
        port,
        by,
    };
    stand_in(far).map_or(May::Waits, |ip| May::Comes(Coming(ip)))
}

/// Somebody who came through a tunnel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Far {
    /// The SSH server.
    pub host: String,
    pub port: u16,
    /// Where it came from, as that server says; `None`: it said no address.
    pub by: Option<IpAddr>,
}

/// Everybody who came through a tunnel since the program started. To the servers they all have the address of this
/// computer, so each gets one of its own that stands for it: `100::n`, from the block that no real packet comes from
/// (RFC 6666). So a limit on one of them hits neither the others nor the person who sits here.
static FAR: Mutex<Vec<Far>> = Mutex::new(Vec::new());
/// After this many the others count as "an unknown one" of their server, and a new server gets nobody in.
const MAX_FAR: usize = 1024;
/// Of one server: it can make up as many as it likes.
const MAX_FAR_EACH: usize = 64;
const STANDS_IN: [u16; 7] = [0x0100, 0, 0, 0, 0, 0, 0];

fn far() -> MutexGuard<'static, Vec<Far>> {
    FAR.lock().unwrap_or_else(|p| p.into_inner())
}

fn numbered(n: usize) -> Option<IpAddr> {
    let [a, b, c, d, e, f, g] = STANDS_IN;
    let n = u16::try_from(n + 1).ok()?;
    Some(Ipv6Addr::new(a, b, c, d, e, f, g, n).into())
}

fn stand_in(who: Far) -> Option<IpAddr> {
    let mut all = far();
    let find = |all: &[Far], who: &Far| all.iter().position(|f| f == who);
    if let Some(n) = find(&all, &who) {
        return numbered(n);
    }
    let unknown = Far {
        by: None,
        ..who.clone()
    };
    // Its first entry, so there is always one to fall back to, and one that counts for all of them.
    if find(&all, &unknown).is_none() {
        if all.len() >= MAX_FAR {
            return None;
        }
        all.push(unknown.clone());
    }
    let same = |f: &&Far| f.host == who.host && f.port == who.port;
    if who.by.is_some() && all.len() < MAX_FAR && all.iter().filter(same).count() < MAX_FAR_EACH {
        all.push(who);
        return numbered(all.len() - 1);
    }
    find(&all, &unknown).and_then(numbered)
}

/// Whether `ip` only stands for somebody behind a tunnel.
pub(crate) fn stands_in(ip: IpAddr) -> bool {
    matches!(ip, IpAddr::V6(a) if a.segments()[..7] == STANDS_IN)
}

/// Who that is. Everything that shows a client's address must ask this first: never show [`Guest::ip`](crate::Guest)
/// of such a one, and never call it "this computer".
pub fn who(ip: IpAddr) -> Option<Far> {
    let IpAddr::V6(a) = ip else {
        return None;
    };
    let n = usize::from(a.segments()[7]).checked_sub(1)?;
    stands_in(ip).then(|| far().get(n).cloned())?
}

/// A client's address in words that need no translation, for a file or a log.
pub fn named(ip: IpAddr) -> String {
    let Some(f) = who(ip) else {
        return ip.to_string();
    };
    let by = f.by.map_or_else(|| "?".into(), |b| b.to_string());
    format!("through {}: {by}", f.host)
}

/// The address that counts for everybody from the same tunnel.
pub(crate) fn all_of(ip: IpAddr) -> Option<IpAddr> {
    let f = who(ip)?;
    stand_in(Far { by: None, ..f })
}

/// The local ends of tunnels that lead to our servers now, and who comes by them.
static ENDS: Mutex<Option<HashMap<SocketAddr, IpAddr>>> = Mutex::new(None);

/// One connection that may come. The server must know who it is before it sees it: say the local address with
/// [`Coming::by`], then connect.
pub struct Coming(IpAddr);

/// The connection's local address is known as a tunnel's as long as this lives.
pub struct Announced(SocketAddr);

impl Coming {
    pub fn by(self, through: SocketAddr) -> Announced {
        let mut ends = ENDS.lock().unwrap_or_else(|p| p.into_inner());
        ends.get_or_insert_default().insert(through, self.0);
        Announced(through)
    }
}

impl Drop for Announced {
    fn drop(&mut self) {
        let mut ends = ENDS.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(e) = ends.as_mut() {
            e.remove(&self.0);
        }
    }
}

/// Who comes by the connection from `peer`: its address, or the one that stands for it.
pub(crate) fn real(peer: SocketAddr) -> IpAddr {
    let ends = ENDS.lock().unwrap_or_else(|p| p.into_inner());
    let found = ends.as_ref().and_then(|e| e.get(&peer).copied());
    found.unwrap_or_else(|| peer.ip())
}
