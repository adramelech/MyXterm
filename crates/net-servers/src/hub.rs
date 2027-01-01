//! What the servers of one run share: who may come, the seats, and the way to the page.

use crate::clients::{self, Clients};
use crate::doors::{self, Tunnels};
use crate::guest::Guests;
use crate::{
    Event, Kind, MAX_PER_CLIENT, MAX_TRANSFERS, Refusal, State, TOLD_PER_SECOND, Transfer,
};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr, UdpSocket};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub(crate) type Notify = Arc<dyn Fn(Event) + Send + Sync>;

/// Senders remembered at most in one table: a sender's address can be made up.
const MAX_KNOWN: usize = 1024;
/// How long an answer to "does this one come by the chosen card" holds.
const WAY_HOLDS: Duration = Duration::from_secs(30);

pub struct Hub {
    notify: Notify,
    clients: Clients,
    /// The servers' own address.
    pub(crate) ip: IpAddr,
    next: AtomicU64,
    /// Transfers now, by [`whom`].
    now: Mutex<HashMap<IpAddr, usize>>,
    /// Whether an address is reached by the chosen card.
    ways: Mutex<HashMap<IpAddr, (bool, Instant)>>,
    told: Mutex<Told>,
    pub(crate) guests: Arc<Guests>,
    pub(crate) tunnels: Arc<Tunnels>,
}

struct Told {
    since: Instant,
    /// New ones and refused ones in this second.
    count: [u32; 2],
    quiet: u64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Whom a limit counts: one IPv6 computer has a whole /64 to take addresses from.
pub(crate) fn whom(ip: IpAddr) -> IpAddr {
    match clients::plain(ip) {
        // Each of these is somebody else.
        ip if doors::stands_in(ip) => ip,
        IpAddr::V6(a) => Ipv6Addr::from(u128::from(a) >> 64 << 64).into(),
        v4 => v4,
    }
}

/// The address this computer would answer `client` from. Sends nothing: a UDP socket only asks for the route.
fn way_to(client: IpAddr) -> Option<IpAddr> {
    let any: IpAddr = match client {
        IpAddr::V4(_) => std::net::Ipv4Addr::UNSPECIFIED.into(),
        IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
    };
    let s = UdpSocket::bind((any, 0)).ok()?;
    s.connect((client, 9)).ok()?;
    s.local_addr().ok().map(|a| a.ip())
}

/// A transfer's place among [`MAX_TRANSFERS`]; dropping it gives the place back.
pub(crate) struct Seat {
    hub: Arc<Hub>,
    whom: IpAddr,
}

impl Drop for Seat {
    fn drop(&mut self) {
        let mut now = lock(&self.hub.now);
        if let Some(n) = now.get_mut(&self.whom) {
            *n -= 1;
            if *n == 0 {
                now.remove(&self.whom);
            }
        }
    }
}

impl Hub {
    pub(crate) fn new(
        notify: Notify,
        clients: Clients,
        ip: IpAddr,
        guests: Arc<Guests>,
        tunnels: Arc<Tunnels>,
    ) -> Hub {
        Hub {
            notify,
            clients,
            ip,
            next: AtomicU64::new(1),
            now: Mutex::default(),
            ways: Mutex::default(),
            told: Mutex::new(Told {
                since: Instant::now(),
                count: [0; 2],
                quiet: 0,
            }),
            guests,
            tunnels,
        }
    }

    pub(crate) fn number(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed)
    }

    pub(crate) fn tell(&self, e: Event) {
        (self.notify)(e);
    }

    /// Whether this one gets an answer: it is among the clients, and one that nobody named comes by the chosen card. A
    /// socket on one address also takes what another card, a VPN's for example, brings for this address.
    pub(crate) fn may_come(&self, client: IpAddr) -> bool {
        self.may_come_by(client, way_to)
    }

    fn may_come_by(&self, client: IpAddr, way: impl Fn(IpAddr) -> Option<IpAddr>) -> bool {
        if clients::nobody(client) || !self.clients.allow(client) {
            return false;
        }
        let Clients::Near { own, .. } = &self.clients else {
            return true;
        };
        // Two cards may be in one network: then the answer leaves by either.
        if own.holds(client) || clients::plain(client) == self.ip {
            return true;
        }
        let mut ways = lock(&self.ways);
        if let Some((here, at)) = ways.get(&client)
            && at.elapsed() < WAY_HOLDS
        {
            return *here;
        }
        if ways.len() >= MAX_KNOWN {
            ways.clear();
        }
        let here = way(clients::plain(client)) == Some(self.ip);
        ways.insert(client, (here, Instant::now()));
        here
    }

    /// What was only counted since the last word about it.
    pub(crate) fn rest(&self) -> u64 {
        std::mem::take(&mut lock(&self.told).quiet)
    }

    pub(crate) fn seat(self: &Arc<Self>, client: IpAddr) -> Option<Seat> {
        let mut now = lock(&self.now);
        if now.values().sum::<usize>() >= MAX_TRANSFERS {
            return None;
        }
        let whom = whom(client);
        let n = now.entry(whom).or_insert(0);
        if *n >= MAX_PER_CLIENT {
            return None;
        }
        *n += 1;
        Some(Seat {
            hub: Arc::clone(self),
            whom,
        })
    }

    pub fn follow(
        self: &Arc<Self>,
        kind: Kind,
        client: IpAddr,
        name: &str,
        upload: bool,
    ) -> Follow {
        Follow {
            t: Transfer {
                id: self.number(),
                kind,
                client,
                name: crate::shown(name),
                upload,
                done: 0,
                total: None,
                state: State::Running,
            },
            hub: Arc::clone(self),
            last: None,
        }
    }

    /// Whether the page hears of one more transfer; it is counted if it was refused and doesn't.
    fn may_tell(&self, refused: bool) -> bool {
        let quiet = {
            let mut t = lock(&self.told);
            if t.since.elapsed() >= Duration::from_secs(1) {
                t.since = Instant::now();
                t.count = [0; 2];
            }
            let n = &mut t.count[usize::from(refused)];
            if *n >= TOLD_PER_SECOND {
                t.quiet += u64::from(refused);
                return false;
            }
            *n += 1;
            std::mem::take(&mut t.quiet)
        };
        if quiet > 0 {
            (self.notify)(Event::Quiet(quiet));
        }
        true
    }

    /// A request that got nothing.
    pub fn refused(
        self: &Arc<Self>,
        kind: Kind,
        client: IpAddr,
        name: &str,
        upload: bool,
        why: Refusal,
    ) {
        self.follow(kind, client, name, upload)
            .end(State::Failed(why));
    }
}

/// Tells the page how one transfer goes, four times a second at most. A sender's address can be made up, so what never
/// got anywhere is told only as far as [`Hub::may_tell`] allows.
pub struct Follow {
    hub: Arc<Hub>,
    pub(crate) t: Transfer,
    last: Option<Instant>,
}

impl Follow {
    fn tell(&mut self) {
        self.last = Some(Instant::now());
        (self.hub.notify)(Event::Transfer(self.t.clone()));
    }

    /// It began, but the client has not said anything after its request.
    pub fn begin(&mut self) {
        if self.hub.may_tell(false) {
            self.tell();
        }
    }

    /// The size, as far as it is known.
    pub fn of(&mut self, total: u64) {
        self.t.total = Some(total);
    }

    pub fn at(&mut self, done: u64) {
        self.t.done = done;
        if self
            .last
            .is_none_or(|l| l.elapsed() >= Duration::from_millis(250))
        {
            self.tell();
        }
    }

    pub fn end(mut self, state: State) {
        self.t.state = state;
        let nothing = self.last.is_none() && matches!(self.t.state, State::Failed(_));
        if !nothing || self.hub.may_tell(true) {
            self.tell();
        }
    }
}

impl Drop for Follow {
    fn drop(&mut self) {
        // The servers stopped in the middle of it.
        if self.t.state == State::Running {
            self.t.state = State::Failed(Refusal::Stopped);
            if self.last.is_some() {
                self.tell();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clients::Net;

    fn ip(s: &str) -> IpAddr {
        s.parse().expect("address")
    }

    fn hub(text: &str, own: &str) -> Hub {
        let (a, p) = own.split_once('/').expect("network");
        let own = Net {
            addr: ip(a),
            prefix: p.parse().expect("prefix"),
        };
        let clients = Clients::parse(text, own, false).expect("clients");
        Hub::new(
            Arc::new(|_| {}),
            clients,
            ip(a),
            Arc::default(),
            Arc::new(Tunnels::new(|| {})),
        )
    }

    /// Another card, a VPN's for example, brings nobody in; a client that was named may come by any.
    #[test]
    fn a_private_address_behind_another_card_is_a_stranger() {
        let vpn = |_| Some(ip("10.8.0.2"));
        let lan = |_| Some(ip("192.168.1.5"));
        let near = hub("", "192.168.1.5/24");
        assert!(!near.may_come_by(ip("10.8.0.77"), vpn));
        assert!(
            !near.may_come_by(ip("10.8.0.78"), |_| None),
            "no way at all"
        );
        assert!(near.may_come_by(ip("10.9.0.1"), lan), "behind a router");
        assert!(
            near.may_come_by(ip("192.168.1.9"), vpn),
            "both cards in one network"
        );
        assert!(near.may_come_by(ip("192.168.1.5"), vpn), "this computer");
        assert!(!near.may_come_by(ip("8.8.8.8"), lan));
        assert!(!near.may_come_by(ip("224.0.0.1"), lan));
        let named = hub("10.8.0.0/24", "192.168.1.5/24");
        assert!(named.may_come_by(ip("10.8.0.77"), vpn));
        // "This computer only" is not "every private address".
        let home = hub("", "127.0.0.1/8");
        assert!(home.may_come(ip("127.0.0.1")));
        assert!(!home.may_come_by(ip("192.168.1.9"), lan));
    }

    /// Made-up senders fill no memory, and one IPv6 computer doesn't become many.
    #[test]
    fn tables_by_sender_have_an_end() {
        let h = Arc::new(hub("", "10.0.0.5/32"));
        for i in 0..100_000u32 {
            h.may_come_by(IpAddr::V4((0x0A01_0000 + i).into()), |_| None);
        }
        assert!(lock(&h.ways).len() <= MAX_KNOWN);
        let seats: Vec<_> = (1..=MAX_PER_CLIENT + 1)
            .map(|i| h.seat(ip(&format!("fd00::{i:x}"))))
            .collect();
        assert_eq!(seats.iter().flatten().count(), MAX_PER_CLIENT);
        assert!(h.seat(ip("fd00:0:0:1::1")).is_some());
        drop(seats);
        assert!(lock(&h.now).is_empty());
    }
}
