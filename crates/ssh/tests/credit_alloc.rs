//! Counting-allocator check for the F-COR-1 credit path (FLOW_CONTROL_R1 M7, constitution section 4): taking queued
//! data from a channel reader returns window credit to russh (counter + session wake-up), and russh's session task
//! then sends WINDOW_ADJUST. Neither side allocates: the counter sees every thread of the client (the test thread and
//! the runtime's workers), not only the consuming one (issue #338). The in-process test server is a fixture and is
//! left out. The server sends exactly one window and then holds the channel open, so no data and no EOF/close reach
//! the client while counting: the receive path is not part of this check.

mod support;

use myxterm_ssh::{
    AgentSource, CHANNEL_WINDOW, ChannelEvent, ConnectConfig, HopConfig, KnownHosts, connect,
};
use russh::MethodKind;
use std::future::Future;
use std::pin::pin;
use std::sync::atomic::Ordering;
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};
use support::*;

#[global_allocator]
static GLOBAL: myxterm_alloc_count::Counting = myxterm_alloc_count::Counting;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn taking_queued_data_and_crediting_allocates_nothing() {
    let mut serial = myxterm_alloc_count::serial();
    let key = ed25519(150);
    let server = TestServer::start(
        50,
        ServerOpts {
            methods: vec![MethodKind::PublicKey],
            accepted_key: Some(key.public_key().clone()),
            pattern: true,
            ..Default::default()
        },
    );
    let d = tempfile::tempdir().unwrap();
    let kh = d.path().join("known_hosts");
    KnownHosts::add(&kh, "127.0.0.1", server.port(), &server.host_key, false).unwrap();
    let id = write_key(d.path(), "id", &key);
    let mut c = ConnectConfig::new(
        HopConfig::new("127.0.0.1", server.port(), "tester").with_identity_file(id),
        vec![kh],
    );
    c.agent = AgentSource::Disabled;
    let conn = connect(c, ScriptBroker::new(vec![])).await.unwrap();
    let w = u64::from(CHANNEL_WINDOW);
    let mut flood = conn
        .exec_command(&format!("pattern {w} 32768 hold"))
        .await
        .unwrap();
    // Paused until one full window is queued here (packets of 32 KiB; russh joins those that come faster than they are
    // moved here, so their number varies).
    let t = Instant::now();
    while server.sent.load(Ordering::SeqCst) < w || flood.reader.buffered() < w as usize {
        assert!(t.elapsed() < Duration::from_secs(5), "window never filled");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // The last event is in the queue before the client's task that put it there is back to waiting.
    tokio::time::sleep(Duration::from_millis(200)).await;

    let adjusts = server.adjusts.load(Ordering::SeqCst);

    // Take all of it (several quarter-window credits) by polling once per event, synchronously, then
    // wait (still counting) until russh has sent the WINDOW_ADJUST and a little longer. The test thread only sleeps
    // meanwhile; russh's session task runs on the runtime's workers.
    let mut cx = Context::from_waker(Waker::noop());
    let mut taken = 0usize;
    let mut unexpected = None;
    let mut credited = false;
    let n = myxterm_alloc_count::count(&mut serial, || {
        while taken < w as usize {
            let mut fut = pin!(flood.reader.recv());
            match fut.as_mut().poll(&mut cx) {
                Poll::Ready(Some(ChannelEvent::Data(d))) => taken += d.len(),
                _ => {
                    unexpected = Some(taken);
                    return;
                }
            }
        }
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(5) {
            if server.adjusts.load(Ordering::SeqCst) > adjusts {
                credited = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        std::thread::sleep(Duration::from_millis(100));
    });
    assert_eq!(
        unexpected, None,
        "queued data expected after {taken:?} bytes"
    );
    assert_eq!(taken, w as usize);
    assert!(credited, "the WINDOW_ADJUST never reached the server");
    assert!(n.is_zero(), "allocation on the take-and-credit path: {n}");
}
