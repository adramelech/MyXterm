//! The side that waits for iperf3's client.

use super::flow::{Meter, Out, clock, drain, gone, noise, packets, pour, together};
use super::wire::{self, COOKIE, Cookie, Head, Plan};
use super::{Board, Entry, Now, Why};
use crate::bind::Limits;
use crate::guest::{Guest, Leash, Stream};
use crate::{Door, Event, Hub, Kind, Refusal, Service, Serving, TcpDoor, UdpDoor, Via, clients};
use serde_json::Value;
use std::io::{self, ErrorKind};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt as _;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::{Instant, interval_at, sleep, sleep_until, timeout};

const LIMITS: Limits = Limits {
    all: 40,
    each: 20,
    sign_in: None,
    silent: None,
    total: Some(Duration::from_secs(super::MAX_TIME as u64 + 120)),
};
/// For every step of the talk.
#[cfg(not(test))]
const STEP: Duration = Duration::from_secs(10);
#[cfg(test)]
const STEP: Duration = Duration::from_secs(2);
/// Between two tests: nobody keeps this computer busy without a break.
const BREAK: Duration = Duration::from_secs(1);

/// A server for iperf3's client: one test at a time.
pub struct Speed {
    pub port: u16,
    /// The longest test, in seconds.
    pub longest: u32,
    /// Bits in a second that UDP is sent with, all streams together: nothing else holds it back.
    pub udp_rate: u64,
    pub board: Arc<Board>,
}

impl Service for Speed {
    fn kind(&self) -> Kind {
        Kind::Iperf
    }

    fn wants(&self) -> Vec<(Via, u16)> {
        vec![(Via::Tcp, self.port), (Via::Udp, self.port)]
    }

    fn serve(self: Box<Self>, doors: Vec<Door>, hub: Arc<Hub>) -> Serving {
        Box::pin(async move {
            let (mut tcp, mut udp) = (None, None);
            for d in doors {
                match d {
                    Door::Tcp(d) => tcp = Some(d),
                    Door::Udp(d) => udp = Some(Arc::new(d)),
                }
            }
            let (Some(tcp), Some(udp)) = (tcp, udp) else {
                return ErrorKind::NotConnected.into();
            };
            udp.make_deep();
            let (tx, rx) = mpsc::channel(4);
            tokio::select! {
                e = greet(tcp, &hub, tx) => e,
                e = tests(&self, &hub, udp, rx) => e,
            }
        })
    }
}

type Come = (Cookie, IpAddr, Stream, Leash);
type Coming = mpsc::Receiver<Come>;

/// Every connection begins with the client's cookie.
async fn greet(door: TcpDoor, hub: &Arc<Hub>, tx: mpsc::Sender<Come>) -> io::Error {
    let mut open = JoinSet::new();
    loop {
        tokio::select! {
            g = door.accept(hub, &LIMITS) => {
                let Guest { ip, mut stream, leash } = match g {
                    Ok(g) => g,
                    Err(e) => return e,
                };
                let tx = tx.clone();
                open.spawn(async move {
                    let mut c = [0; COOKIE];
                    if let Ok(Ok(_)) = timeout(STEP, stream.read_exact(&mut c)).await {
                        let _ = tx.send((c, ip, stream, leash)).await;
                    }
                });
            }
            Some(_) = open.join_next() => {}
        }
    }
}

async fn tests(s: &Speed, hub: &Arc<Hub>, udp: Arc<UdpDoor>, mut rx: Coming) -> io::Error {
    while let Some((cookie, ip, mut control, leash)) = rx.recv().await {
        let test = One {
            s,
            hub,
            udp: &udp,
            ip,
            cookie,
        };
        // Not longer than [`LIMITS`] say, whatever the steps add up to.
        let work = async {
            if test.run(&mut control, &mut rx).await.is_err() {
                // It may hear the reason, or be gone.
                let _ = timeout(STEP, wire::put(&mut control, wire::SERVER_GOES)).await;
            }
        };
        leash.hold(work).await;
        drop(control);
        hub.tell(Event::Fresh);
        sleep(BREAK).await;
    }
    ErrorKind::BrokenPipe.into()
}

/// Another client while a test runs.
fn busy(mut s: Stream) {
    // Not waited for: a byte has room in an empty queue.
    let _ = at_once(wire::put(&mut s, wire::BUSY));
}

/// What the future gives if it needn't wait.
fn at_once<T>(f: impl Future<Output = T>) -> Option<T> {
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    match std::pin::pin!(f).poll(&mut cx) {
        std::task::Poll::Ready(t) => Some(t),
        std::task::Poll::Pending => None,
    }
}

/// One stream of a UDP test.
struct ToOne(Arc<UdpDoor>, SocketAddr);

impl Out for ToOne {
    fn send(&self, p: &[u8]) -> impl Future<Output = io::Result<usize>> + Send {
        self.0.send_to(p, self.1)
    }
}

struct One<'a> {
    s: &'a Speed,
    hub: &'a Arc<Hub>,
    udp: &'a Arc<UdpDoor>,
    ip: IpAddr,
    cookie: Cookie,
}

/// Exactly the same address. Everywhere else a client is its whole IPv6 network ([`crate::hub::whom`]), but where packets
/// go must not be what a made-up sender claims (code review R1, C-M2).
pub(super) fn same(a: IpAddr, b: IpAddr) -> bool {
    clients::plain(a) == clients::plain(b)
}

/// A step that must not take long.
async fn step<T>(f: impl Future<Output = io::Result<T>>) -> Result<T, Why> {
    match timeout(STEP, f).await {
        Ok(Ok(t)) => Ok(t),
        Ok(Err(e)) if e.kind() == ErrorKind::InvalidData => Err(Why::Protocol),
        Ok(Err(_)) => Err(Why::Gone),
        Err(_) => Err(Why::Silent),
    }
}

impl One<'_> {
    async fn run(&self, control: &mut Stream, rx: &mut Coming) -> Result<(), Why> {
        let wanted = step(async {
            wire::put(control, wire::PARAMS).await?;
            wire::get_json(control).await
        });
        // A port scan and the like: nothing for the list of tests.
        let v = match wanted.await {
            Ok(v) => v,
            Err(e) => {
                let why = match e {
                    Why::Silent => Refusal::NoAnswer,
                    _ => Refusal::Protocol,
                };
                self.hub.refused(Kind::Iperf, self.ip, "", false, why);
                return Err(e);
            }
        };
        let (mut plan, long) = match Plan::from_json(&v, self.s.longest) {
            Ok(p) => p,
            Err(why) => {
                let number = self.s.board.begin(Some(self.ip), Plan::tcp());
                self.s.board.end(number, Now::Failed(why.clone()));
                // It is told already.
                return step(wire::put_error(control, &why)).await;
            }
        };
        if plan.udp && plan.reverse {
            let most = (self.s.udp_rate / u64::from(plan.streams)).max(1);
            plan.rate = match plan.rate {
                0 => most,
                r => r.min(most),
            };
        }
        let entry = Entry {
            board: &self.s.board,
            number: self.s.board.begin(Some(self.ip), plan),
        };
        self.hub.tell(Event::Fresh);
        let now = match self.test(control, rx, plan, long, entry.number).await {
            Ok((sent, received)) => Now::Done { sent, received },
            Err(e) => Now::Failed(e),
        };
        let r = match &now {
            Now::Failed(e) => Err(e.clone()),
            _ => Ok(()),
        };
        self.s.board.end(entry.number, now);
        r
    }

    async fn test(
        &self,
        control: &mut Stream,
        rx: &mut Coming,
        plan: Plan,
        long: bool,
        number: u64,
    ) -> Result<(super::Sum, super::Sum), Why> {
        step(wire::put(control, wire::STREAMS)).await?;
        let mut meter = Meter::new(plan.streams as usize);
        let mut work = JoinSet::new();
        let mut from = Vec::new();
        if plan.udp {
            let got = timeout(STEP, self.first_packets(rx, plan.streams as usize)).await;
            from = got.map_err(|_| Why::NoUdp)?;
        } else {
            let got = timeout(STEP, self.streams(rx, plan)).await;
            let streams = got.map_err(|_| Why::Silent)??;
            step(wire::put(control, wire::START)).await?;
            let block = noise(if plan.reverse { plan.len as usize } else { 0 });
            for (s, count) in streams.into_iter().zip(&meter.counts) {
                let count = Arc::clone(count);
                match plan.reverse {
                    true => work.spawn(pour(s, Arc::clone(&block), plan.rate, count)),
                    false => work.spawn(drain(s, plan.len as usize, count)),
                };
            }
        }
        if plan.udp {
            step(wire::put(control, wire::START)).await?;
            for (to, count) in from.iter().zip(&meter.counts).filter(|_| plan.reverse) {
                let to = ToOne(Arc::clone(self.udp), *to);
                work.spawn(packets(to, plan, long, Arc::clone(count)));
            }
        }
        step(wire::put(control, wire::RUNNING)).await?;
        meter.begin();
        let counts = meter.counts.clone();
        let listen = async {
            match plan.udp {
                true => self.hear(&from, long, plan.reverse, &counts).await,
                false => std::future::pending().await,
            }
        };
        let mut listen = std::pin::pin!(listen);
        let second = Duration::from_secs(1);
        let began = Instant::now();
        let all = Duration::from_secs(u64::from(plan.time) + u64::from(plan.omit));
        let mut ticks = interval_at(began + second, second);
        let mut left_out = plan.omit;
        loop {
            tokio::select! {
                biased;
                state = control.read_u8() => match state {
                    Ok(wire::END) => break,
                    _ => return Err(Why::Gone),
                },
                () = sleep_until(began + all + STEP) => return Err(Why::Silent),
                _ = ticks.tick() => {
                    self.s.board.second(number, meter.second());
                    self.hub.tell(Event::Fresh);
                    if left_out > 0 {
                        left_out -= 1;
                        if left_out == 0 {
                            meter.begin();
                        }
                    }
                }
                Some((_, _, s, _)) = rx.recv() => busy(s),
                () = &mut listen => {}
            }
        }
        let own = meter.sums();
        drop(work);
        let theirs = step(async {
            wire::put(control, wire::RESULTS).await?;
            wire::get_json(control).await
        });
        let theirs: Value = theirs.await?;
        step(wire::put_json(control, &wire::results(&own, plan.reverse))).await?;
        step(wire::put(control, wire::SHOW)).await?;
        // It says "done" and goes. If it only goes, the result is there all the same.
        let _ = timeout(STEP, control.read_u8()).await;
        let theirs = wire::sum(&theirs, &plan).ok_or(Why::Protocol)?;
        let own = together(&own);
        Ok(match plan.reverse {
            true => (own, theirs),
            false => (theirs, own),
        })
    }

    /// The client's data connections: the same cookie from the same address.
    async fn streams(&self, rx: &mut Coming, plan: Plan) -> Result<Vec<Stream>, Why> {
        let mut all = Vec::new();
        while all.len() < plan.streams as usize {
            let (cookie, ip, s, _) = rx.recv().await.ok_or(Why::Gone)?;
            if cookie == self.cookie && same(ip, self.ip) {
                s.make_deep(plan.window);
                all.push(s);
            } else {
                busy(s);
            }
        }
        Ok(all)
    }

    /// The first packet of each stream, from the computer that has the control connection.
    async fn first_packets(&self, rx: &mut Coming, streams: usize) -> Vec<SocketAddr> {
        let mut from: Vec<SocketAddr> = Vec::new();
        let mut p = [0; 64];
        while from.len() < streams {
            tokio::select! {
                Some((_, _, s, _)) = rx.recv() => busy(s),
                got = self.udp.recv_from(&mut p) => {
                    let Ok((n, at)) = got else {
                        // An old packet nobody took: Windows tells it here.
                        tokio::task::yield_now().await;
                        continue;
                    };
                    if !same(at.ip(), self.ip) || from.contains(&at) {
                        continue;
                    }
                    if let Some(answer) = wire::hello_back(&p[..n])
                        && self.udp.send_to(&answer, at).await.is_ok()
                    {
                        from.push(at);
                    }
                }
            }
        }
        from
    }

    /// Counts the packets of the known streams; everything else falls down.
    async fn hear(
        &self,
        from: &[SocketAddr],
        long: bool,
        sending: bool,
        counts: &[Arc<super::flow::Count>],
    ) {
        let mut p = vec![0; 64 << 10];
        loop {
            match self.udp.recv_from(&mut p).await {
                Ok((n, at)) => {
                    let stream = from.iter().position(|f| *f == at);
                    if let (Some(i), Some(h), false) = (stream, Head::read(&p[..n], long), sending)
                    {
                        counts[i].came(n, h, clock());
                    }
                }
                Err(e) if gone(&e) => tokio::task::yield_now().await,
                Err(_) => sleep(Duration::from_millis(1)).await,
            }
        }
    }
}

#[cfg(test)]
#[path = "total_tests.rs"]
mod total_tests;
