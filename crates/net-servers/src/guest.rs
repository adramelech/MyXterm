//! One client's TCP connection. Whoever serves it can hang: a library may stop to read, a disk may not answer. So its
//! end never depends on the one who serves: [`Leash::hold`] drops that work when the time is over, when too much came
//! before the sign-in, and when the person presses Disconnect.

use crate::bind::Limits;
use crate::{Event, Hub, Kind};
use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::task::{Context, Poll, Waker};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::{Notify, OwnedSemaphorePermit};
use tokio::time::Instant;

/// Why a connection was over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Left {
    /// By itself: the client went, or its work was done.
    Gone,
    /// No sign-in in time, or too much data before it.
    NoSignIn,
    /// Nothing came and nothing went for too long.
    Silent,
    TooLong,
    /// A person pressed Disconnect.
    Cut,
    /// The servers stopped.
    Stopped,
}

/// Somebody signed in, or left after that.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuestNews {
    pub id: u64,
    pub kind: Kind,
    pub ip: IpAddr,
    /// `None`: just signed in.
    pub left: Option<Left>,
}

/// A client that is signed in now, for the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Present {
    pub id: u64,
    pub kind: Kind,
    pub ip: IpAddr,
    pub since: Duration,
    /// How long nothing came from it.
    pub idle: Duration,
}

/// What a connection takes from the limits.
pub(crate) struct Places {
    pub _all: OwnedSemaphorePermit,
    pub _own: Arc<()>,
    /// Goes back at the sign-in.
    pub unsigned: Option<Arc<()>>,
}

struct Shared {
    id: u64,
    kind: Kind,
    ip: IpAddr,
    hub: Arc<Hub>,
    limits: Limits,
    now: Mutex<Now>,
    /// The end may have come nearer.
    look: Notify,
}

struct Now {
    places: Option<Places>,
    began: Instant,
    signed_in: Option<Instant>,
    /// Bytes from the client, and to it.
    came: u64,
    went: u64,
    last_came: Instant,
    last: Instant,
    left: Option<Left>,
    /// Who waits to read, and to write: the end must reach them, also when the stream was given to a task that nobody
    /// can stop.
    wait: [Option<Waker>; 2],
}

impl Shared {
    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// When it ends if nothing happens, and why; `None`: never.
    fn end(&self, n: &Now) -> Option<(Instant, Left)> {
        let l = &self.limits;
        if let (Some(s), None) = (&l.sign_in, n.signed_in) {
            return Some(match n.came > s.bytes || n.went > s.bytes {
                true => (n.began, Left::NoSignIn),
                false => (n.began + s.time, Left::NoSignIn),
            });
        }
        let total = l.total.map(|t| (n.began + t, Left::TooLong));
        let silent = l.silent.map(|t| (n.last + t, Left::Silent));
        total.into_iter().chain(silent).min_by_key(|(at, _)| *at)
    }

    /// The first reason counts. The places are free from here on, whoever still holds the stream.
    fn leave(&self, why: Left) {
        let (told, wait) = {
            let mut n = self.now();
            if n.left.is_some() {
                return;
            }
            n.left = Some(why);
            n.places = None;
            (n.signed_in.is_some(), std::mem::take(&mut n.wait))
        };
        wait.into_iter().flatten().for_each(Waker::wake);
        self.hub.guests.remove(self.id);
        self.look.notify_one();
        if told {
            self.tell(Some(why));
        }
    }

    fn tell(&self, left: Option<Left>) {
        self.hub.tell(Event::Guest(GuestNews {
            id: self.id,
            kind: self.kind,
            ip: self.ip,
            left,
        }));
    }
}

/// Ends or lengthens a connection from outside; may be copied.
#[derive(Clone)]
pub struct Leash(Arc<Shared>);

/// Says at last that the client left, however the work ended.
struct Leaves<'a>(&'a Shared);

impl Drop for Leaves<'_> {
    fn drop(&mut self) {
        self.0.leave(Left::Stopped);
    }
}

impl Leash {
    /// It may stay: the short limits before the sign-in are over, and the page hears of it.
    pub fn signed_in(&self) {
        {
            let mut n = self.0.now();
            if n.signed_in.is_some() || n.left.is_some() {
                return;
            }
            n.signed_in = Some(Instant::now());
            if let Some(p) = &mut n.places {
                p.unsigned = None;
            }
        }
        self.0.look.notify_one();
        self.0.tell(None);
    }

    /// One more connection of the same client, which ends with this one and counts as its sign of life.
    pub(crate) fn also(&self, sock: TcpStream) -> Stream {
        Stream {
            sock,
            of: Arc::clone(&self.0),
        }
    }

    pub fn cut(&self) {
        self.0.leave(Left::Cut);
    }

    /// Does `work` as long as the client may stay. `work` should own the connection: it is dropped at the end, and
    /// what it started must end with it. `None`: it was cut short.
    pub async fn hold<T>(&self, work: impl Future<Output = T>) -> Option<T> {
        let leaves = Leaves(&self.0);
        let done = tokio::select! {
            biased;
            () = self.over() => None,
            t = work => Some(t),
        };
        if done.is_some() {
            self.0.leave(Left::Gone);
        }
        drop(leaves);
        done
    }

    async fn over(&self) {
        loop {
            let end = {
                let n = self.0.now();
                if n.left.is_some() {
                    return;
                }
                self.0.end(&n)
            };
            let time = async {
                match end {
                    Some((at, _)) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                () = self.0.look.notified() => {}
                () = time => {
                    // Something may have come meanwhile.
                    let now_end = self.0.end(&self.0.now());
                    if let Some((at, why)) = now_end
                        && at <= Instant::now()
                    {
                        self.0.leave(why);
                        return;
                    }
                }
            }
        }
    }
}

/// The connection's bytes, counted. After the end it only gives errors, also to a task that is waiting for it.
pub struct Stream {
    sock: TcpStream,
    of: Arc<Shared>,
}

impl Stream {
    /// Buffers of about `bytes` in the system: see [`crate::bind::deep`].
    pub(crate) fn make_deep(&self, bytes: u32) {
        crate::bind::deep(&self.sock, bytes);
    }

    /// The far end of the connection itself, with its port: for "this computer only" it tells which program that is. For
    /// a guest of a tunnel it is the tunnel's own end, not [`Guest::ip`].
    pub fn peer(&self) -> Option<SocketAddr> {
        self.sock.peer_addr().ok()
    }

    /// Whether it may still be used. If so, the end wakes `cx`; `way`: 0 to read, 1 to write.
    fn alive(&self, way: usize, cx: &Context<'_>) -> io::Result<()> {
        let mut n = self.of.now();
        if n.left.is_some() {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        let w = &mut n.wait[way];
        if !w.as_ref().is_some_and(|w| w.will_wake(cx.waker())) {
            *w = Some(cx.waker().clone());
        }
        Ok(())
    }

    fn count(&self, came: usize, went: usize) {
        if came + went == 0 {
            return;
        }
        let too_much = {
            let mut n = self.of.now();
            n.came = n.came.saturating_add(came as u64);
            n.went = n.went.saturating_add(went as u64);
            n.last = Instant::now();
            if came > 0 {
                n.last_came = n.last;
            }
            let s = self.of.limits.sign_in.as_ref();
            n.signed_in.is_none() && s.is_some_and(|s| n.came > s.bytes || n.went > s.bytes)
        };
        if too_much {
            self.of.leave(Left::NoSignIn);
        }
    }
}

impl AsyncRead for Stream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.alive(0, cx)?;
        let before = buf.filled().len();
        let r = Pin::new(&mut self.sock).poll_read(cx, buf);
        self.count(buf.filled().len() - before, 0);
        r
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.alive(1, cx)?;
        let r = Pin::new(&mut self.sock).poll_write(cx, buf);
        if let Poll::Ready(Ok(n)) = &r {
            self.count(0, *n);
        }
        r
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.sock).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.sock).poll_shutdown(cx)
    }
}

/// A client's connection. Give all of it to the work inside [`Leash::hold`].
pub struct Guest {
    pub ip: IpAddr,
    pub stream: Stream,
    pub leash: Leash,
}

impl Guest {
    pub(crate) fn new(
        hub: &Arc<Hub>,
        kind: Kind,
        ip: IpAddr,
        sock: TcpStream,
        limits: Limits,
        places: Places,
    ) -> Guest {
        let now = Instant::now();
        let of = Arc::new(Shared {
            id: hub.number(),
            kind,
            ip,
            hub: Arc::clone(hub),
            limits,
            now: Mutex::new(Now {
                places: Some(places),
                began: now,
                signed_in: None,
                came: 0,
                went: 0,
                last_came: now,
                last: now,
                left: None,
                wait: [None, None],
            }),
            look: Notify::new(),
        });
        hub.guests.add(of.id, Arc::downgrade(&of));
        Guest {
            ip,
            stream: Stream {
                sock,
                of: Arc::clone(&of),
            },
            leash: Leash(of),
        }
    }
}

/// Every connection of a run. No more than the doors' limits let in.
#[derive(Default)]
pub(crate) struct Guests(Mutex<HashMap<u64, Weak<Shared>>>);

impl Guests {
    fn all(&self) -> MutexGuard<'_, HashMap<u64, Weak<Shared>>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn add(&self, id: u64, of: Weak<Shared>) {
        let mut all = self.all();
        // One that was never held leaves no word.
        all.retain(|_, g| g.strong_count() > 0);
        all.insert(id, of);
    }

    fn remove(&self, id: u64) {
        self.all().remove(&id);
    }

    fn here(&self) -> Vec<Arc<Shared>> {
        self.all().values().filter_map(Weak::upgrade).collect()
    }

    pub fn cut(&self, id: Option<u64>) {
        for g in self.here() {
            if id.is_none_or(|id| id == g.id) {
                g.leave(Left::Cut);
            }
        }
    }

    /// Those who are signed in, the first one first.
    pub fn present(&self) -> Vec<Present> {
        let one = |g: Arc<Shared>| {
            let n = g.now();
            Some(Present {
                id: g.id,
                kind: g.kind,
                ip: g.ip,
                since: n.signed_in?.elapsed(),
                idle: n.last_came.elapsed(),
            })
        };
        let mut all: Vec<_> = self.here().into_iter().filter_map(one).collect();
        all.sort_by_key(|g| g.id);
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clients::{Clients, Net};
    use std::time::Duration;

    /// Code review R2, S4: a client that is never silent is ended all the same.
    #[tokio::test(start_paused = true)]
    async fn the_longest_time_holds_for_the_busiest_client() {
        let ip = IpAddr::from([127, 0, 0, 1]);
        let own = Net {
            addr: ip,
            prefix: 8,
        };
        let hub = Hub::new(
            Arc::new(|_| {}),
            Clients::parse("", own, false).expect("clients"),
            ip,
            Arc::default(),
            Arc::new(crate::doors::Tunnels::new(|| {})),
        );
        let all = Arc::new(tokio::sync::Semaphore::new(1));
        let begin = Instant::now();
        let of = Arc::new(Shared {
            id: 1,
            kind: Kind::Iperf,
            ip,
            hub: Arc::new(hub),
            limits: Limits {
                all: 1,
                each: 1,
                sign_in: None,
                silent: Some(Duration::from_secs(5)),
                total: Some(Duration::from_secs(3600)),
            },
            now: Mutex::new(Now {
                places: Some(Places {
                    _all: Arc::clone(&all).try_acquire_owned().expect("place"),
                    _own: Arc::default(),
                    unsigned: None,
                }),
                began: begin,
                signed_in: None,
                came: 0,
                went: 0,
                last_came: begin,
                last: begin,
                left: None,
                wait: [None, None],
            }),
            look: Notify::new(),
        });
        let busy = async {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                of.now().last = Instant::now();
            }
        };
        let done: Option<()> = Leash(Arc::clone(&of)).hold(busy).await;
        assert!(done.is_none());
        assert_eq!(begin.elapsed().as_secs(), 3600);
        assert_eq!(of.now().left, Some(Left::TooLong));
        assert_eq!(all.available_permits(), 1, "its place is free");
    }
}
