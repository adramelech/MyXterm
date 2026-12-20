//! The stdio bridge of crates/mcp against the real endpoint and service on Windows (design 5.2, threat T2): a tool
//! call end to end over the named pipe, pairing, refusals that must arrive, the name held by someone else, and stop.
//!
//! A bridge of another user is in the server's own unit tests (it needs a test-only way to name the accepted user).
#![cfg(windows)]

mod common;

use common::*;
use myxterm_agent_service::server::serve;
use myxterm_mcp::bridge::Bridge;
use myxterm_mcp::windows::PipeConnector;
use myxterm_mcp::wire::{self, ErrorCode, IPC_VERSION, ToApp, ToBridge};
use serde_json::Value;
use std::io::Read;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

fn pipe() -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    format!(
        r"\\.\pipe\myxterm-agents-test-{}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    )
}

/// The bridge's stdin.
struct Lines(mpsc::Receiver<Vec<u8>>, Vec<u8>);
impl Read for Lines {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.1.is_empty() {
            match self.0.recv() {
                Ok(b) => self.1 = b,
                Err(_) => return Ok(0),
            }
        }
        let n = out.len().min(self.1.len());
        out[..n].copy_from_slice(&self.1[..n]);
        self.1.drain(..n);
        Ok(n)
    }
}

/// Runs a bridge for `client` that initializes and lists profiles; returns its output lines.
fn list_profiles(name: &str, client: &str) -> Vec<Value> {
    let (feed, stdin) = mpsc::channel::<Vec<u8>>();
    let out = Out::default();
    let out2 = out.clone();
    let (name, client) = (name.to_string(), client.to_string());
    let t = std::thread::spawn(move || {
        Bridge::new(client, PipeConnector::new(name).unwrap(), None)
            .run(
                std::io::BufReader::new(Lines(stdin, Vec::new())),
                Box::new(out2),
            )
            .unwrap();
    });
    feed.send(concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_profiles","arguments":{}}}"#,
        "\n"
    ).as_bytes().to_vec())
    .unwrap();
    let lines = || {
        let text = String::from_utf8(out.0.lock().unwrap().clone()).unwrap();
        text.lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .collect::<Vec<_>>()
    };
    for _ in 0..1000 {
        if lines().len() >= 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(feed);
    t.join().unwrap();
    lines()
}

/// Connects as this user's bridge and sends a hello; returns the stream for the caller to read the answer.
fn hello(name: &str) -> myxterm_agent_pipe::Stream {
    let user = myxterm_agent_pipe::current_user_sid().unwrap();
    let mut s = myxterm_agent_pipe::connect(name, &user, Duration::from_secs(5)).unwrap();
    s.control.set_read_timeout(Some(Duration::from_secs(3)));
    wire::write_frame(
        &mut s.writer,
        &ToApp::Hello {
            ipc_version: IPC_VERSION,
            client_id: "opencode-7f3a".into(),
            nonce_b: "ab".repeat(32),
        },
    )
    .unwrap();
    s
}

/// The connection ended: end of stream or a broken pipe, never a read timeout on a connection that stayed open.
fn closed(s: &mut myxterm_agent_pipe::Stream) -> bool {
    loop {
        match wire::read_frame(&mut s.reader, 1 << 20) {
            Ok(Some(_)) => continue,
            Ok(None) => return true,
            Err(e) => return e.kind() != std::io::ErrorKind::TimedOut,
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bridge_reaches_the_service_over_the_pipe() {
    let dir = tempfile::tempdir().unwrap();
    let service = service(dir.path(), Arc::default());
    let name = pipe();
    let _server = serve(service, name.clone(), tokio::runtime::Handle::current()).unwrap();
    let n = name.clone();
    let lines = tokio::task::spawn_blocking(move || list_profiles(&n, "opencode-7f3a"))
        .await
        .unwrap();
    let m = meta(&lines[1]);
    assert_eq!(m["status"], "ok", "{m}");
    assert_eq!(m["profiles"][0]["profile_id"], "p1");
    let lines = tokio::task::spawn_blocking(move || list_profiles(&name, "claude-code-91c0"))
        .await
        .unwrap();
    assert_eq!(meta(&lines[1])["error"], "unknown_client");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_name_held_by_another_process_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let service = service(dir.path(), Arc::default());
    let name = pipe();
    let _first = serve(
        service.clone(),
        name.clone(),
        tokio::runtime::Handle::current(),
    )
    .unwrap();
    let e = serve(
        service.clone(),
        name.clone(),
        tokio::runtime::Handle::current(),
    )
    .err()
    .unwrap();
    assert_eq!(e.kind(), std::io::ErrorKind::AddrInUse, "{e}");
    // Someone else created the name first (a squatter).
    let name = pipe();
    let _squat = myxterm_agent_pipe::Listener::bind(&name, 4, Duration::from_secs(5)).unwrap();
    let e = serve(service, name, tokio::runtime::Handle::current())
        .err()
        .unwrap();
    assert_eq!(e.kind(), std::io::ErrorKind::AddrInUse, "{e}");
}

/// Review M1: a refusal is the last thing the app writes before it lets the connection go; the bridge must still read
/// it (a disconnect would discard it and the bridge would say "MyXterm is not running"). Repeated, since losing it
/// is a race.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refusals_always_reach_the_bridge() {
    let dir = tempfile::tempdir().unwrap();
    let service = service(dir.path(), Arc::default());
    let name = pipe();
    let _server = serve(service, name.clone(), tokio::runtime::Handle::current()).unwrap();
    tokio::task::spawn_blocking(move || {
        let user = myxterm_agent_pipe::current_user_sid().unwrap();
        for i in 0..100 {
            let mut s = myxterm_agent_pipe::connect(&name, &user, Duration::from_secs(5)).unwrap();
            s.control.set_read_timeout(Some(Duration::from_secs(5)));
            let (hello, want) = if i % 2 == 0 {
                (
                    serde_json::json!({"type": "hello", "ipc_version": IPC_VERSION, "client_id": "claude-code-91c0", "nonce_b": "ab".repeat(32)}),
                    ErrorCode::UnknownClient,
                )
            } else {
                (
                    serde_json::json!({"type": "hello", "ipc_version": 99, "client_id": "opencode-7f3a", "nonce_b": "ab".repeat(32)}),
                    ErrorCode::AppRestartNeeded,
                )
            };
            wire::write_frame(&mut s.writer, &hello).unwrap();
            let body = wire::read_frame(&mut s.reader, wire::PRE_AUTH_MAX)
                .unwrap()
                .unwrap_or_else(|| panic!("round {i}: the refusal was lost"));
            assert_eq!(
                wire::parse::<ToBridge>(&body).unwrap(),
                ToBridge::Refused { code: want },
                "round {i}"
            );
        }
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stopping_the_server_closes_its_bridges_and_frees_the_name() {
    let dir = tempfile::tempdir().unwrap();
    let service = service(dir.path(), Arc::default());
    let name = pipe();
    let server = serve(service, name.clone(), tokio::runtime::Handle::current()).unwrap();
    tokio::task::spawn_blocking(move || {
        let mut bridge = hello(&name);
        let challenge = wire::read_frame(&mut bridge.reader, wire::PRE_AUTH_MAX)
            .unwrap()
            .unwrap();
        assert!(matches!(
            wire::parse::<ToBridge>(&challenge).unwrap(),
            ToBridge::Challenge { proof: None, .. }
        ));
        wire::write_frame(&mut bridge.writer, &ToApp::Proof { proof: None }).unwrap();
        let welcome = wire::read_frame(&mut bridge.reader, wire::PRE_AUTH_MAX)
            .unwrap()
            .unwrap();
        assert_eq!(
            wire::parse::<ToBridge>(&welcome).unwrap(),
            ToBridge::Welcome
        );
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            drop(server);
            let _ = tx.send(());
        });
        rx.recv_timeout(Duration::from_secs(2))
            .expect("dropping the server returned");
        assert!(closed(&mut bridge), "the bridge connection was closed");
        drop(bridge);
        // Every instance goes with the server (the connection's own thread lets go of its end just after): the name
        // can be served again.
        let again = (0..200).any(|_| {
            let ok = myxterm_agent_pipe::Listener::bind(&name, 4, Duration::from_secs(5)).is_ok();
            if !ok {
                std::thread::sleep(Duration::from_millis(10));
            }
            ok
        });
        assert!(again, "the name was freed");
    })
    .await
    .unwrap();
}
