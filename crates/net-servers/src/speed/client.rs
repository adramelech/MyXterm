//! The side that asks: a test against any iperf3 server. A person starts it; it runs on a thread of its own.

use super::flow::{Count, Meter, clock, drain, gone, noise, packets, pour, together};
use super::wire::{self, COOKIE, Cookie, Head, Plan};
use super::{Board, Entry, Now, Sum, Why};
use crate::bind::deep;
use std::io::{self, ErrorKind};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::{Instant, interval_at, sleep_until, timeout};

const STEP: Duration = Duration::from_secs(10);

/// A test that goes on. It ends when this is dropped.
pub struct Run(watch::Sender<bool>);

impl Run {
    pub fn stop(&self) {
        let _ = self.0.send(true);
    }
}

/// Tests the way to `host`. The course and the result are on `board`; `told` says that there is something new, and
/// once more after the end.
pub fn start(
    host: String,
    port: u16,
    plan: Plan,
    board: Arc<Board>,
    told: impl Fn() + Send + Sync + 'static,
) -> io::Result<Run> {
    let (tx, mut rx) = watch::channel(false);
    let plan = Plan {
        streams: plan.streams.clamp(1, wire::MAX_STREAMS),
        time: plan.time.clamp(1, wire::MAX_TIME),
        ..plan
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    std::thread::Builder::new()
        .name("speed test".into())
        .spawn(move || {
            {
                let entry = Entry {
                    board: &board,
                    number: board.begin(None, plan),
                };
                told();
                let now = rt.block_on(async {
                    tokio::select! {
                        // An error: the other end was dropped.
                        _ = rx.wait_for(|stop| *stop) => Now::Failed(Why::Stopped),
                        r = test(&host, port, plan, &board, entry.number, &told) => match r {
                            Ok((sent, received)) => Now::Done { sent, received },
                            Err(e) => Now::Failed(e),
                        },
                    }
                });
                board.end(entry.number, now);
            }
            // A name that is still being looked up must not hold the thread.
            rt.shutdown_background();
            told();
        })?;
    Ok(Run(tx))
}

async fn step<T>(f: impl Future<Output = io::Result<T>>) -> Result<T, Why> {
    match timeout(STEP, f).await {
        Ok(Ok(t)) => Ok(t),
        Ok(Err(e)) if e.kind() == ErrorKind::InvalidData => Err(Why::Protocol),
        Ok(Err(_)) => Err(Why::Gone),
        Err(_) => Err(Why::Silent),
    }
}

/// 36 signs that no other test has, and a zero.
fn cookie() -> Result<Cookie, Why> {
    let mut c = [0; COOKIE];
    getrandom::fill(&mut c[..COOKIE - 1]).map_err(|_| Why::Stopped)?;
    for b in &mut c[..COOKIE - 1] {
        *b = b"abcdefghijklmnopqrstuvwxyz234567"[usize::from(*b & 31)];
    }
    Ok(c)
}

async fn connect(host: &str, port: u16) -> Result<TcpStream, Why> {
    let all = timeout(STEP, tokio::net::lookup_host((host, port))).await;
    let all: Vec<SocketAddr> = all
        .map_err(|_| Why::NoName)?
        .map_err(|_| Why::NoName)?
        .take(4)
        .collect();
    if all.is_empty() {
        return Err(Why::NoName);
    }
    for at in all {
        if let Ok(Ok(s)) = timeout(STEP / 2, TcpStream::connect(at)).await {
            return Ok(s);
        }
    }
    Err(Why::NoConnection)
}

/// The next state, or why the server gives up.
async fn state(s: &mut TcpStream) -> Result<u8, Why> {
    match step(s.read_u8()).await? {
        wire::BUSY => Err(Why::Busy),
        wire::ERROR => {
            let n = step(s.read_i32()).await.unwrap_or(0);
            Err(if n == 13 {
                Why::NotHere
            } else {
                Why::Refused(n)
            })
        }
        wire::SERVER_GOES => Err(Why::Gone),
        n => Ok(n),
    }
}

async fn wait_for(s: &mut TcpStream, want: u8) -> Result<(), Why> {
    match state(s).await? {
        n if n == want => Ok(()),
        _ => Err(Why::Protocol),
    }
}

async fn test(
    host: &str,
    port: u16,
    plan: Plan,
    board: &Board,
    number: u64,
    told: &(impl Fn() + Send + Sync),
) -> Result<(Sum, Sum), Why> {
    let mut control = connect(host, port).await?;
    let _ = control.set_nodelay(true);
    let to = control.peer_addr().map_err(|_| Why::Gone)?;
    board.change(number, |t| t.peer = Some(to.ip()));
    told();
    let cookie = cookie()?;
    step(control.write_all(&cookie)).await?;
    wait_for(&mut control, wire::PARAMS).await?;
    step(wire::put_json(&mut control, &plan.to_json())).await?;
    // Nothing is sent to it before it says so (review R1, S17).
    wait_for(&mut control, wire::STREAMS).await?;
    let mut meter = Meter::new(plan.streams as usize);
    let mut work = JoinSet::new();
    let (mut tcp, mut udp) = (Vec::new(), Vec::new());
    for _ in 0..plan.streams {
        if plan.udp {
            udp.push(Arc::new(packet_stream(&control, to).await?));
        } else {
            let mut s = step(TcpStream::connect(to)).await?;
            deep(&s, plan.window);
            step(s.write_all(&cookie)).await?;
            tcp.push(s);
        }
    }
    wait_for(&mut control, wire::START).await?;
    wait_for(&mut control, wire::RUNNING).await?;
    meter.begin();
    let block = noise(if plan.udp || plan.reverse {
        0
    } else {
        plan.len as usize
    });
    let (stop, stopped) = watch::channel(false);
    for (mut s, c) in tcp.into_iter().zip(&meter.counts) {
        let c = Arc::clone(c);
        match plan.reverse {
            true => work.spawn(drain(s, plan.len as usize, c)),
            false => {
                let (block, mut stopped) = (Arc::clone(&block), stopped.clone());
                work.spawn(async move {
                    tokio::select! {
                        () = pour(&mut s, block, plan.rate, c) => {}
                        _ = stopped.wait_for(|s| *s) => {}
                    }
                    // Nothing more goes out.
                    drop(stopped);
                    // Open until the server has said that it counted.
                    std::future::pending().await
                })
            }
        };
    }
    drop(stopped);
    for (s, c) in udp.iter().zip(&meter.counts) {
        let (s, c) = (Arc::clone(s), Arc::clone(c));
        match plan.reverse {
            true => work.spawn(hear(s, c)),
            false => work.spawn(packets(s, plan, true, c)),
        };
    }
    let second = Duration::from_secs(1);
    let began = Instant::now();
    let all = Duration::from_secs(u64::from(plan.time) + u64::from(plan.omit));
    let mut ticks = interval_at(began + second, second);
    let mut left_out = plan.omit;
    let mut seconds = 0;
    loop {
        tokio::select! {
            biased;
            n = control.read_u8() => return Err(match n {
                Ok(wire::ERROR) => Why::Refused(step(control.read_i32()).await.unwrap_or(0)),
                _ => Why::Gone,
            }),
            _ = ticks.tick() => {
                seconds += 1;
                board.second(number, meter.second());
                told();
                if left_out > 0 {
                    left_out -= 1;
                    if left_out == 0 {
                        meter.begin();
                    }
                }
                if seconds >= plan.time + plan.omit {
                    break;
                }
            }
            () = sleep_until(began + all + second) => break,
        }
    }
    let own = if plan.reverse {
        // A server that sends must get rid of what it has begun, so its data is still read.
        meter.sums()
    } else {
        // What goes out until the end counts: the server counts it, too.
        if plan.udp {
            work.shutdown().await;
        } else {
            let _ = stop.send(true);
            let _ = timeout(Duration::from_secs(1), stop.closed()).await;
        }
        meter.sums()
    };
    step(wire::put(&mut control, wire::END)).await?;
    wait_for(&mut control, wire::RESULTS).await?;
    let theirs = step(async {
        wire::put_json(&mut control, &wire::results(&own, !plan.reverse)).await?;
        wire::get_json(&mut control).await
    });
    let theirs = wire::sum(&theirs.await?, &plan).ok_or(Why::Protocol)?;
    wait_for(&mut control, wire::SHOW).await?;
    let _ = step(wire::put(&mut control, wire::DONE)).await;
    let own = together(&own);
    if plan.udp && [own.packets, theirs.packets].contains(&0) {
        return Err(Why::NoUdp);
    }
    Ok(match plan.reverse {
        true => (theirs, own),
        false => (own, theirs),
    })
}

/// A socket of its own for a stream, and the server's answer to its first packet.
async fn packet_stream(control: &TcpStream, to: SocketAddr) -> Result<UdpSocket, Why> {
    let s = async {
        let from = SocketAddr::new(control.local_addr()?.ip(), 0);
        let s = UdpSocket::bind(from).await?;
        s.connect(to).await?;
        s.send(&wire::hello()).await?;
        let mut p = [0; 64];
        // Whatever it says: older servers have another word for it.
        s.recv(&mut p).await?;
        Ok(s)
    };
    step(s).await.map_err(|_| Why::NoUdp)
}

async fn hear(s: Arc<UdpSocket>, count: Arc<Count>) {
    let mut p = vec![0; 64 << 10];
    loop {
        match s.recv(&mut p).await {
            Ok(n) => {
                if let Some(h) = Head::read(&p[..n], true) {
                    count.came(n, h, clock());
                }
            }
            Err(e) if gone(&e) => return,
            Err(_) => tokio::time::sleep(Duration::from_millis(1)).await,
        }
    }
}
