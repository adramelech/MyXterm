//! A receiver for the messages of switches, firewalls and servers (RFC 3164, 5424, 5426, 6587), to watch while one works
//! on them. It is no log server: the messages are in memory, and go with the page.
//!
//! It never answers, so nobody can use it against others. A sender can write what it likes, also under a false address:
//! what is shown is text, never a link and never a command.

mod frame;
mod keep;
mod parse;
mod store;

pub use keep::{MAX_FILE, line_of, write_all};
pub use parse::{MAX_MESSAGE, Message, SEVERITIES};
pub use store::{Counts, Filter, MAX_MESSAGES, MAX_SENDERS, News, Seen, Store};

use crate::bind::Limits;
use crate::guest::Guest;
use crate::tftp::of_one_packet;
use crate::{Door, Event, Hub, Kind, Refusal, Service, Serving, TcpDoor, UdpDoor, Via};
use frame::Frames;
use keep::Keep;
use std::io;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::sync::Notify;
use tokio::task::JoinSet;

pub const PORT: u16 = 514;
/// What the page offers when the system keeps port 514 for itself.
pub const OTHER_PORT: u16 = 1514;

/// A device keeps its connection and may say nothing for a day, so silence ends nothing.
const LIMITS: Limits = Limits {
    all: 32,
    each: 8,
    sign_in: None,
    silent: None,
    total: None,
};
/// The page hears of new messages four times a second at most.
const PAUSE: Duration = Duration::from_millis(250);

pub struct Syslog {
    pub port: u16,
    pub udp: bool,
    pub tcp: bool,
    /// The page's own, so that it can still be read after the end.
    pub store: Arc<Store>,
    /// Also into this new file.
    pub file: Option<PathBuf>,
}

impl Service for Syslog {
    fn kind(&self) -> Kind {
        Kind::Syslog
    }

    fn wants(&self) -> Vec<(Via, u16)> {
        let udp = self.udp.then_some((Via::Udp, self.port));
        let tcp = self.tcp.then_some((Via::Tcp, self.port));
        udp.into_iter().chain(tcp).collect()
    }

    fn serve(self: Box<Self>, doors: Vec<Door>, hub: Arc<Hub>) -> Serving {
        Box::pin(async move {
            let keep = match self.file {
                Some(p) => match Keep::open(p) {
                    Ok(k) => Some(k),
                    Err(e) => return e,
                },
                None => None,
            };
            let to = Arc::new(Sink {
                store: self.store,
                keep,
                bell: Notify::new(),
            });
            let mut all = JoinSet::new();
            for d in doors {
                let (hub, to) = (Arc::clone(&hub), Arc::clone(&to));
                match d {
                    Door::Udp(d) => all.spawn(packets(d, hub, to)),
                    Door::Tcp(d) => all.spawn(connections(d, hub, to)),
                };
            }
            all.spawn(async move {
                loop {
                    to.bell.notified().await;
                    hub.tell(Event::Fresh);
                    tokio::time::sleep(PAUSE).await;
                }
            });
            match all.join_next().await {
                Some(Ok(e)) => e,
                _ => io::Error::other("internal error"),
            }
        })
    }
}

struct Sink {
    store: Arc<Store>,
    keep: Option<Keep>,
    bell: Notify,
}

impl Sink {
    fn put(&self, from: IpAddr, raw: &[u8], cut: bool) {
        if let (Some(m), Some(k)) = (self.store.put(from, raw, cut), &self.keep) {
            k.put(m);
        }
        self.bell.notify_one();
    }
}

async fn packets(door: UdpDoor, hub: Arc<Hub>, to: Arc<Sink>) -> io::Error {
    // A burst is what a failing network sends.
    door.make_deep();
    let mut buf = vec![0; 64 << 10];
    let (mut broken, mut in_a_row) = (0, 0u32);
    loop {
        match door.recv_from(&mut buf).await {
            Ok((n, from)) => {
                broken = 0;
                let from = from.ip();
                if hub.may_come(from) {
                    to.put(from, frame::packet(&buf[..n]), false);
                } else if !crate::clients::nobody(from) {
                    hub.refused(Kind::Syslog, from, "", true, Refusal::Outside);
                }
            }
            Err(e) if of_one_packet(&e) => {}
            Err(e) => {
                broken += 1;
                if broken > 100 {
                    return e;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        // A flood must not keep Stop waiting.
        in_a_row += 1;
        if in_a_row.is_multiple_of(64) {
            tokio::task::yield_now().await;
        }
    }
}

async fn connections(door: TcpDoor, hub: Arc<Hub>, to: Arc<Sink>) -> io::Error {
    let mut open = JoinSet::new();
    loop {
        while open.try_join_next().is_some() {}
        match door.accept(&hub, &LIMITS).await {
            Ok(g) => open.spawn(connection(g, Arc::clone(&to))),
            Err(e) => return e,
        };
    }
}

async fn connection(guest: Guest, to: Arc<Sink>) {
    let Guest {
        ip,
        mut stream,
        leash,
    } = guest;
    let work = async move {
        let (mut frames, mut buf) = (Frames::default(), vec![0; 8 << 10]);
        while let Ok(n @ 1..) = stream.read(&mut buf).await {
            frames.push(&buf[..n], |m, cut| to.put(ip, m, cut));
            tokio::task::yield_now().await;
        }
        frames.end(|m, cut| to.put(ip, m, cut));
    };
    leash.hold(work).await;
}

#[cfg(test)]
mod tests;
