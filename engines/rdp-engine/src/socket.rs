//! The connection's socket: the TLS stream writes to it, and with shared folders the session loop asks it for room.
//!
//! A socket takes megabytes at once; a key press after them would wait until they are on the line. With folders shared,
//! little may wait there unsent ([`limit`]) and folder data is written only when there is room ([`room`]), so the backlog
//! stays in the helper, where keys and the mouse go first (review RDP_FOLDERS_GATEWAY_R1 M6).

use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;

/// Bytes that may wait unsent.
#[cfg(unix)]
const UNSENT: u32 = 4 << 10;
/// Windows has no limit for unsent bytes alone: the whole send buffer is small there.
#[cfg(windows)]
const SEND_BUFFER: usize = 64 << 10;

/// A shared `TcpStream` as a stream.
pub struct Wire(pub Arc<TcpStream>);

impl AsyncRead for Wire {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        loop {
            ready!(self.0.poll_read_ready(cx))?;
            match self.0.try_read(buf.initialize_unfilled()) {
                Ok(n) => {
                    buf.advance(n);
                    return Poll::Ready(Ok(()));
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Poll::Ready(Err(e)),
            }
        }
    }
}

impl AsyncWrite for Wire {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        loop {
            // Without asking tokio first: after [`room`] said no, tokio takes the socket for full, and a key press would
            // wait for the folder data before it although the socket still takes it.
            match socket2::SockRef::from(&*self.0).send(data) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                r => return Poll::Ready(r),
            }
            ready!(self.0.poll_write_ready(cx))?;
            match self.0.try_write(data) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                r => return Poll::Ready(r),
            }
        }
    }

    /// Nothing is buffered here.
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        let r = socket2::SockRef::from(&*self.0).shutdown(std::net::Shutdown::Write);
        Poll::Ready(match r {
            Err(e) if e.kind() == io::ErrorKind::NotConnected => Ok(()),
            r => r,
        })
    }
}

/// Keeps the backlog in the socket small. Without it (an old system) everything still works, only keys may wait longer.
pub fn limit(tcp: &TcpStream) {
    #[cfg(unix)]
    let _ = myxterm_send_room::limit_unsent(tcp, UNSENT);
    #[cfg(windows)]
    let _ = socket2::SockRef::from(tcp).set_send_buffer_size(SEND_BUFFER);
    #[cfg(not(any(unix, windows)))]
    let _ = tcp;
}

/// Resolves when the socket takes more without a backlog, or is broken (the next write says so).
#[cfg(unix)]
pub async fn room(tcp: &TcpStream) {
    while tcp.writable().await.is_ok() {
        // "No" clears tokio's readiness, so that the next round waits for the system's event.
        let r = tcp.try_io(tokio::io::Interest::WRITABLE, || {
            if myxterm_send_room::has_room(tcp) {
                Ok(())
            } else {
                Err(io::ErrorKind::WouldBlock.into())
            }
        });
        if r.is_ok() {
            return;
        }
    }
}

/// The send buffer itself is the bound.
#[cfg(not(unix))]
pub async fn room(tcp: &TcpStream) {
    let _ = tcp.writable().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read as _;
    use std::time::{Duration, Instant};
    use tokio::io::AsyncWriteExt as _;

    /// The other end of a line of 2 Mbit/s: takes 1250 bytes every 5 ms.
    struct Line {
        peer: std::net::TcpStream,
        taken: u64,
        peeked: Vec<u8>,
    }

    impl Line {
        /// How much of `written` hasn't left the writer's socket. (What lies in the reader's buffer has: macOS lets that
        /// grow to hundreds of kilobytes whatever it is told, so it can't be made small instead.)
        fn unsent(&mut self, written: u64) -> u64 {
            let arrived = self.peer.peek(&mut self.peeked).unwrap_or(0) as u64;
            written.saturating_sub(self.taken + arrived)
        }
    }

    /// What the session loop does during a copy: folder data in slices, keys first. The time from a key press until it is
    /// on the line, sorted: what it waited for the loop, and what is before it in the socket at the line's speed.
    /// `limited`: the bound of this module. `load`: folder data at all. `gateway`: through a gateway's tunnel (without its
    /// TLS, which adds 22 bytes to a packet).
    fn key_times(limited: bool, load: bool, gateway: bool, keys: u8) -> Vec<Duration> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        // Windows sometimes lets the reader's buffer grow until it holds everything, and then nothing waits at all.
        #[cfg(windows)]
        socket2::SockRef::from(&listener)
            .set_recv_buffer_size(SEND_BUFFER)
            .unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let tcp = rt
            .block_on(TcpStream::connect(listener.local_addr().unwrap()))
            .unwrap();
        let (peer, _) = listener.accept().unwrap();
        peer.set_nonblocking(true).unwrap();
        let line = Arc::new(std::sync::Mutex::new(Line {
            peer,
            taken: 0,
            peeked: vec![0; 8 << 20],
        }));
        let reader = std::thread::spawn({
            let line = Arc::downgrade(&line);
            move || {
                let start = Instant::now();
                let mut buf = [0; 1250];
                while let Some(line) = line.upgrade() {
                    let taken = {
                        let mut l = line.lock().unwrap();
                        let n = l.peer.read(&mut buf).unwrap_or(0);
                        l.taken += n as u64;
                        l.taken
                    };
                    drop(line);
                    let due = start + Duration::from_micros(taken * 4);
                    let wait = due.saturating_duration_since(Instant::now());
                    std::thread::sleep(wait.max(Duration::from_millis(1)));
                }
            }
        });
        let mut times: Vec<Duration> = rt.block_on(async {
            let tcp = Arc::new(tcp);
            tcp.set_nodelay(true).unwrap();
            if limited {
                limit(&tcp);
            }
            let written = Arc::new(std::sync::atomic::AtomicU64::new(0));
            let counted = Counted(Wire(tcp.clone()), written.clone());
            let mut w: Box<dyn AsyncWrite + Unpin> = if gateway {
                let mut t = crate::gateway::tunnel::Tunnel::new(counted, &[]).unwrap();
                t.open();
                Box::new(t)
            } else {
                Box::new(counted)
            };
            let written = || written.load(std::sync::atomic::Ordering::Relaxed);
            let (tx, mut rx) = tokio::sync::mpsc::channel(16);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(1)).await;
                for _ in 0..keys {
                    tx.send(Instant::now()).await.unwrap();
                    tokio::time::sleep(Duration::from_millis(15)).await;
                }
            });
            let mut times = Vec::new();
            let slice = [0; crate::folders::SLICE];
            loop {
                tokio::select! {
                    key = rx.recv() => match key {
                        Some(at) => {
                            w.write_all(&[1]).await.unwrap();
                            w.flush().await.unwrap();
                            let before = line.lock().unwrap().unsent(written());
                            times.push(at.elapsed() + Duration::from_micros(before * 4));
                        }
                        None => break times,
                    },
                    _ = async {
                        if limited { room(&tcp).await } else { tcp.writable().await.unwrap() }
                    }, if load && rx.is_empty() => {
                        // As the session loop: one slice, then the next choice.
                        w.write_all(&slice).await.unwrap();
                        w.flush().await.unwrap();
                    }
                }
            }
        });
        drop(line);
        reader.join().unwrap();
        times.sort();
        times
    }

    /// Counts what goes to the line, a tunnel's own bytes included.
    struct Counted(Wire, Arc<std::sync::atomic::AtomicU64>);

    impl AsyncRead for Counted {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            Pin::new(&mut self.0).poll_read(cx, buf)
        }
    }

    impl AsyncWrite for Counted {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            data: &[u8],
        ) -> Poll<io::Result<usize>> {
            let n = ready!(Pin::new(&mut self.0).poll_write(cx, data))?;
            (self.1).fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
            Poll::Ready(Ok(n))
        }
        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.0).poll_flush(cx)
        }
        fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.0).poll_shutdown(cx)
        }
    }

    fn p99(t: &[Duration]) -> Duration {
        t[(t.len() * 99).div_ceil(100) - 1]
    }

    /// R1 M6: a key press during a large copy doesn't queue behind it.
    #[cfg(unix)]
    #[test]
    fn keys_overtake_folder_data_on_a_slow_line() {
        let (with, without) = (
            key_times(true, true, false, 40),
            key_times(false, true, false, 40),
        );
        assert!(
            p99(&with) * 2 < p99(&without),
            "with the bound {:?}, without {:?}",
            p99(&with),
            p99(&without)
        );
    }

    /// The same on Windows. There the unsent bytes swing between one and two send buffers (measured on Windows 11 and 10:
    /// the middle key 0.39 s with the bound, 0.65 s without it), so twice as fast is not to be had, and the bound is
    /// two buffers. The middle key: one that waited for a busy machine doesn't count.
    #[cfg(windows)]
    #[test]
    fn keys_overtake_folder_data_on_a_slow_line() {
        let with = key_times(true, true, false, 40);
        let bound = Duration::from_micros(4 * 2 * SEND_BUFFER as u64);
        let middle = with[with.len() / 2];
        assert!(
            middle < bound,
            "{middle:?}, the bound is {bound:?}, all: {with:?}"
        );
    }

    /// The numbers for docs/performance/PERFORMANCE_BUDGET.md:
    /// `cargo test --release key_latency -- --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement"]
    fn key_latency() {
        // The one-time work of the first calls.
        key_times(true, true, true, 10);
        for (name, limited, load, gateway) in [
            ("no folder data", true, false, false),
            ("folder data, bounded", true, true, false),
            ("folder data, not bounded", false, true, false),
            ("gateway, no folder data", true, false, true),
            ("gateway, folder data, bounded", true, true, true),
        ] {
            let t = key_times(limited, load, gateway, 200);
            println!("{name}: p50 {:?}, p99 {:?}", t[t.len() / 2], p99(&t));
        }
    }
}
