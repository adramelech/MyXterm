//! Moving a session's bytes through a gateway's tunnel allocates nothing once it runs (constitution section 4). A test binary
//! of its own, because the helper's allocator is the capped one.

// Only the moving of data is used here; the setup is tested in src/gateway/tests.rs.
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

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

#[global_allocator]
static GLOBAL: myxterm_alloc_count::Counting = myxterm_alloc_count::Counting;

const N: usize = 9000;

#[test]
fn data_through_the_tunnel_allocates_nothing() {
    let mut serial = myxterm_alloc_count::serial();
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (mut far, near) = tokio::io::duplex(256 << 10);
    let mut t = tunnel::Tunnel::new(near, &[]).unwrap();
    t.open();
    // A data packet in one frame of the server's: the frame's head, the packet's, the bytes.
    let mut frame = vec![0x82, 126];
    frame.extend((N as u16 + 10).to_be_bytes());
    frame.extend([0xA, 0, 0, 0]);
    frame.extend((N as u32 + 10).to_le_bytes());
    frame.extend((N as u16).to_le_bytes());
    frame.extend([5; N]);
    let mut buf = vec![0; N + 10 + 8];
    let mut turn = || {
        rt.block_on(async {
            far.write_all(&frame).await.unwrap();
            t.read_exact(&mut buf[..N]).await.unwrap();
            t.write_all(&[9; N]).await.unwrap();
            t.flush().await.unwrap();
            far.read_exact(&mut buf).await.unwrap();
        })
    };
    turn();
    turn();
    let n = myxterm_alloc_count::count(&mut serial, || {
        for _ in 0..100 {
            turn();
        }
    });
    assert!(n.is_zero(), "{n}");
}
