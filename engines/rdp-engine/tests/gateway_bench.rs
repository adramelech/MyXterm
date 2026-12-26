//! What a gateway's tunnel costs over the bytes it carries: throughput each way, and one key press. The counterpart is a plain
//! copy through the same in-memory pipe; TLS and the network are left out, because a direct connection has them too.
//! `benchmarks/rdp-gateway/run.sh`; the numbers are in docs/performance/PERFORMANCE_BUDGET.md.

#[path = "../src/gateway/packet.rs"]
#[allow(dead_code)]
mod packet;
#[path = "../src/gateway/tunnel.rs"]
#[allow(dead_code)]
mod tunnel;
#[path = "../src/gateway/ws.rs"]
#[allow(dead_code)]
mod ws;

// What `tunnel` takes from src/gateway.rs, for the end of a session.
fn closed_text(_: u32) -> String {
    unreachable!()
}
fn ends_normally(_: u32) -> bool {
    unreachable!()
}

use std::time::Instant;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, DuplexStream};

const PIPE: usize = 256 << 10;
const PIECE: usize = 16 << 10;
const TOTAL: usize = 512 << 20;

/// A server's frame with one data packet.
fn frame(n: usize) -> Vec<u8> {
    let mut f = vec![0x82, 126];
    f.extend((n as u16 + 10).to_be_bytes());
    f.extend(packet::data_head(n as u16));
    f.extend(vec![5; n]);
    f
}

/// MiB per second and thread for `TOTAL` bytes of `piece` from `far` to what `read` takes them with.
async fn drained(
    mut far: DuplexStream,
    piece: Vec<u8>,
    mut near: impl tokio::io::AsyncRead + Unpin,
) -> f64 {
    let turns = TOTAL / PIECE;
    let start = Instant::now();
    tokio::join!(
        async {
            for _ in 0..turns {
                far.write_all(&piece).await.unwrap();
            }
        },
        async {
            let mut buf = vec![0; PIECE];
            for _ in 0..turns {
                near.read_exact(&mut buf).await.unwrap();
            }
        }
    );
    TOTAL as f64 / (1 << 20) as f64 / start.elapsed().as_secs_f64()
}

async fn sent(mut far: DuplexStream, mut near: impl tokio::io::AsyncWrite + Unpin) -> f64 {
    let turns = TOTAL / PIECE;
    let start = Instant::now();
    tokio::join!(
        async {
            let piece = vec![9; PIECE];
            for _ in 0..turns {
                near.write_all(&piece).await.unwrap();
            }
            near.flush().await.unwrap();
            drop(near);
        },
        async {
            let mut buf = vec![0; 64 << 10];
            while far.read(&mut buf).await.unwrap() > 0 {}
        }
    );
    TOTAL as f64 / (1 << 20) as f64 / start.elapsed().as_secs_f64()
}

fn open(near: DuplexStream) -> tunnel::Tunnel<DuplexStream> {
    let mut t = tunnel::Tunnel::new(near, &[]).unwrap();
    t.open();
    t
}

#[test]
#[ignore = "a measurement"]
fn tunnel_cost() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    rt.block_on(async {
        let pipe = || tokio::io::duplex(PIPE);
        for round in 1..=3 {
            let (far, near) = pipe();
            let plain_in = drained(far, vec![5; PIECE], near).await;
            let (far, near) = pipe();
            let tunnel_in = drained(far, frame(PIECE), open(near)).await;
            let (far, near) = pipe();
            let plain_out = sent(far, near).await;
            let (far, near) = pipe();
            let tunnel_out = sent(far, open(near)).await;
            println!("round {round}: to here {tunnel_in:.0} MiB/s (plain {plain_in:.0}), to the server {tunnel_out:.0} MiB/s (plain {plain_out:.0})");
        }
        // A key press: some 40 bytes of RDP inside TLS.
        let (mut far, near) = pipe();
        let mut t = open(near);
        let (mut times, mut buf) = (Vec::new(), [0; 40 + 10 + 6]);
        for _ in 0..20_000 {
            let start = Instant::now();
            t.write_all(&[7; 40]).await.unwrap();
            t.flush().await.unwrap();
            times.push(start.elapsed());
            far.read_exact(&mut buf).await.unwrap();
        }
        times.sort();
        println!("a key press into the tunnel: p50 {:?}, p99 {:?}", times[10_000], times[19_800]);
    });
}
