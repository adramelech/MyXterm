//! Which ports of this computer are open now, for the whole program. A tunnel of one of our own SSH sessions may end at
//! such a port: then a far computer is the client, and the server only sees "this computer". So whoever connects a
//! tunnel asks here first ([`at`]).

use crate::Kind;
use std::net::SocketAddr;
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

/// Whether a tunnel from the SSH server `host` may connect to `to`: anywhere but to our own servers, and to these after
/// a person said yes on their page ([`crate::Run::allow_tunnel`]). A tunnel that waits is told to the page (review R1, M9).
pub fn tunnel_may(to: SocketAddr, host: &str, port: u16) -> bool {
    // Asked without the lock on the list: whoever is told may look at it.
    find(to).is_none_or(|(kind, tunnels)| tunnels.ask(kind, host, port))
}
