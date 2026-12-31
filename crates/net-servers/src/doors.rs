//! Which ports of this computer are open now, for the whole program. A tunnel of one of our own SSH sessions may end at
//! such a port: then a far computer is the client, and the server only sees "this computer". So whoever connects a
//! tunnel asks here first ([`at`]).

use crate::Kind;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

static OPEN: Mutex<Vec<(u64, Kind, SocketAddr)>> = Mutex::new(Vec::new());

/// Takes its entry off the list when it is dropped.
pub(crate) struct Listed(u64);

pub(crate) fn list(kind: Kind, addr: SocketAddr) -> Listed {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut open = OPEN.lock().unwrap_or_else(|p| p.into_inner());
    open.push((id, kind, addr));
    Listed(id)
}

impl Drop for Listed {
    fn drop(&mut self) {
        let mut open = OPEN.lock().unwrap_or_else(|p| p.into_inner());
        open.retain(|(id, ..)| *id != self.0);
    }
}

/// The server that a connection to `to` would reach.
pub fn at(to: SocketAddr) -> Option<Kind> {
    let open = OPEN.lock().unwrap_or_else(|p| p.into_inner());
    // "0.0.0.0" as a target means this computer.
    let same = |a: &SocketAddr| {
        a.port() == to.port()
            && (a.ip() == crate::clients::plain(to.ip()) || to.ip().is_unspecified())
    };
    open.iter().find(|(.., a)| same(a)).map(|(_, k, _)| *k)
}
