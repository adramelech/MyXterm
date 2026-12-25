//! TCP port check: a full `connect()` with a timeout to one host, up to 64 ports, 16 at a time. A reachability
//! check, not a scanner: no SYN/half-open probes, no host ranges, no service fingerprinting.

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Connections in flight at once.
pub const CONCURRENCY: usize = 16;
/// Default wait for one connection.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, PartialEq)]
pub enum PortState {
    /// The handshake completed (connect time in ms).
    Open(f64),
    /// The host answered with a reset: nothing listens there.
    Closed,
    /// No answer before the timeout: a firewall drops it, or the host is down.
    Filtered,
    /// Anything else (network unreachable, no route …).
    Error(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct PortResult {
    pub port: u16,
    pub state: PortState,
}

/// Hard limit for one run: name lookup, then every batch timing out, plus slack.
pub fn time_limit(ports: usize, per_port: Duration) -> Duration {
    let batches = ports.div_ceil(CONCURRENCY).max(1) as u32;
    crate::dns::LOOKUP_TIMEOUT + per_port * batches + Duration::from_secs(5)
}

/// Most hosts of one [`crate::hosts_check`].
pub const MAX_HOSTS: usize = 1000;

/// What became of one host of [`crate::hosts_check`].
#[derive(Debug, Clone, PartialEq)]
pub enum HostState {
    /// It accepted the connection (connect time in ms).
    Answers(f64),
    /// The host is there and refused: nothing listens on that port.
    Refused,
    /// No answer in time.
    Silent,
    /// The name has no address, or can't be a host name.
    NoName,
    Error(String),
}

/// Hard limit for one [`crate::hosts_check`]: each host may wait for its name and for two addresses.
pub fn hosts_time_limit(hosts: usize, per_host: Duration) -> Duration {
    let batches = hosts.div_ceil(CONCURRENCY).max(1) as u32;
    (crate::dns::LOOKUP_TIMEOUT + per_host * 2) * batches + Duration::from_secs(5)
}

/// Looks `host` up and connects to its first IPv4 address, and to its first IPv6 address when that didn't answer.
pub async fn host_state(host: &str, port: u16, timeout: Duration) -> HostState {
    let Ok(target) = crate::validate::target(host) else {
        return HostState::NoName;
    };
    let lookup = tokio::net::lookup_host((target.as_str(), port));
    let addrs: Vec<SocketAddr> =
        match tokio::time::timeout(crate::dns::LOOKUP_TIMEOUT, lookup).await {
            Ok(Ok(a)) => a.collect(),
            _ => return HostState::NoName,
        };
    let four = addrs.iter().find(|a| a.is_ipv4());
    let six = addrs.iter().find(|a| a.is_ipv6());
    let mut best = HostState::NoName;
    for a in four.into_iter().chain(six) {
        let now = match probe(*a, timeout).await {
            PortState::Open(ms) => return HostState::Answers(ms),
            PortState::Closed => HostState::Refused,
            PortState::Filtered => HostState::Silent,
            PortState::Error(e) => HostState::Error(e),
        };
        // A refusal says the host is there; "no IPv6 here" after it says nothing.
        let known = matches!(best, HostState::Refused | HostState::Silent);
        if !known || now == HostState::Refused {
            best = now;
        }
    }
    best
}

/// Runs `f` on every item with at most `cap` futures in flight; `done` sees each result as it completes.
pub async fn for_each_bounded<T, R, F, Fut>(
    items: Vec<T>,
    cap: usize,
    f: F,
    mut done: impl FnMut(R),
) where
    T: Send + 'static,
    R: Send + 'static,
    F: Fn(T) -> Fut,
    Fut: Future<Output = R> + Send + 'static,
{
    let sem = Arc::new(tokio::sync::Semaphore::new(cap.max(1)));
    let mut set = tokio::task::JoinSet::new();
    for item in items {
        // Wait for a slot before spawning, so no more than `cap` tasks exist at once.
        let Ok(permit) = sem.clone().acquire_owned().await else {
            break;
        };
        let fut = f(item);
        set.spawn(async move {
            let r = fut.await;
            drop(permit);
            r
        });
        // Report what already finished while the queue is still filling.
        while let Some(Ok(r)) = set.try_join_next() {
            done(r);
        }
    }
    while let Some(r) = set.join_next().await {
        if let Ok(r) = r {
            done(r);
        }
    }
}

/// Connects to `addr` and classifies the outcome.
pub async fn probe(addr: SocketAddr, timeout: Duration) -> PortState {
    let t0 = Instant::now();
    match tokio::time::timeout(timeout, tokio::net::TcpStream::connect(addr)).await {
        Ok(Ok(stream)) => {
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            drop(stream);
            PortState::Open(ms)
        }
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::ConnectionRefused => PortState::Closed,
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::TimedOut => PortState::Filtered,
        Ok(Err(e)) => PortState::Error(e.to_string()),
        Err(_) => PortState::Filtered,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    #[test]
    fn a_host_answers_refuses_or_has_no_name() {
        rt().block_on(async {
            // Windows asks a port that refuses three times, for about 2 seconds, before it says so.
            let t = Duration::from_secs(8);
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = l.local_addr().unwrap().port();
            assert!(matches!(
                host_state("127.0.0.1", port, t).await,
                HostState::Answers(_)
            ));
            drop(l);
            assert_eq!(host_state("127.0.0.1", port, t).await, HostState::Refused);
            assert_eq!(
                host_state("-oProxyCommand=x", 22, t).await,
                HostState::NoName
            );
            assert_eq!(
                host_state("no-such-host.invalid", 22, t).await,
                HostState::NoName
            );
        });
    }

    #[test]
    fn many_hosts_are_checked_and_too_many_refused() {
        use crate::{Event, Outcome, hosts_check};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let (tx, rx) = std::sync::mpsc::channel();
        let hosts = vec![("127.0.0.1".to_string(), port); 40];
        let _run = hosts_check(hosts, Duration::from_secs(2), move |e| {
            let _ = tx.send(e);
        })
        .unwrap();
        let mut seen = std::collections::HashSet::new();
        loop {
            match rx.recv_timeout(Duration::from_secs(20)).unwrap() {
                Event::Host {
                    index,
                    state: HostState::Answers(_),
                } => assert!(seen.insert(index)),
                Event::Finished(o) => {
                    assert_eq!(o, Outcome::Done);
                    break;
                }
                e => panic!("{e:?}"),
            }
        }
        assert_eq!(seen.len(), 40);
        let many = vec![(String::new(), 1); MAX_HOSTS + 1];
        assert!(hosts_check(many, Duration::from_secs(1), |_| {}).is_err());
    }

    #[test]
    fn concurrency_never_exceeds_the_cap() {
        let live = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let mut seen = Vec::new();
        rt().block_on(for_each_bounded(
            (0..64u16).collect(),
            CONCURRENCY,
            |i| {
                let (live, peak) = (live.clone(), peak.clone());
                async move {
                    let now = live.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(now, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(5 + u64::from(i % 3))).await;
                    live.fetch_sub(1, Ordering::SeqCst);
                    i
                }
            },
            |i| seen.push(i),
        ));
        assert_eq!(peak.load(Ordering::SeqCst), CONCURRENCY);
        seen.sort_unstable();
        assert_eq!(seen, (0..64).collect::<Vec<_>>());
    }

    #[test]
    fn open_and_closed_on_loopback() {
        rt().block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let open = listener.local_addr().unwrap();
            assert!(matches!(
                probe(open, DEFAULT_TIMEOUT).await,
                PortState::Open(_)
            ));
            // A port that was just free: bind, read the number, close.
            let closed = {
                let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                l.local_addr().unwrap()
            };
            assert_eq!(probe(closed, DEFAULT_TIMEOUT).await, PortState::Closed);
        });
    }
}
