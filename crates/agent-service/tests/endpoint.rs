//! The stdio bridge of crates/mcp against the real endpoint and service (macOS and Linux): handshake, pairing, version
//! skew, and a tool call end to end over the Unix socket.
#![cfg(unix)]

mod common;

use common::*;
use myxterm_agent_policy::audit::{AuditLog, AuditWriter, Retention};
use myxterm_agent_policy::grants::{Grant, Grants};
use myxterm_agent_service::connect::NoSecrets;
use myxterm_agent_service::server::serve;
use myxterm_agent_service::{Config, Event, LiveProfile, Profiles, Service};
use myxterm_mcp::bridge::Bridge;
use myxterm_mcp::tools::ToolCall;
use myxterm_mcp::unix::UnixConnector;
use myxterm_mcp::wire::{self, ErrorCode, IPC_VERSION, Status, ToApp, ToBridge};
use serde_json::Value;
use std::io::Write;
use std::sync::{Arc, Mutex};

/// [`One`], but every lookup first takes `gate`: a test that holds it stalls a `run_command` before its request exists.
struct Gated(Arc<Mutex<()>>);
impl Profiles for Gated {
    fn live(&self, id: &str) -> Option<LiveProfile> {
        drop(self.0.lock());
        One.live(id)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bridge_reaches_the_service_over_the_socket() {
    let dir = tempfile::tempdir().unwrap();
    let service = service(dir.path(), Arc::default());
    let socket = dir.path().join("run").join("a.sock");
    let _server = serve(
        service.clone(),
        socket.clone(),
        tokio::runtime::Handle::current(),
    )
    .unwrap();

    // stdin stays open until both answers are out (a client that ends stdin is gone, and so are its answers).
    let run_bridge = |client: &'static str| {
        let socket = socket.clone();
        tokio::task::spawn_blocking(move || {
            let (mut feed, stdin) = std::os::unix::net::UnixStream::pair().unwrap();
            let out = Out::default();
            let out2 = out.clone();
            let t = std::thread::spawn(move || {
                Bridge::new(client.into(), UnixConnector::new(socket), None)
                    .run(std::io::BufReader::new(stdin), Box::new(out2))
                    .unwrap();
            });
            feed.write_all(concat!(
                r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#,
                "\n",
                r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_profiles","arguments":{}}}"#,
                "\n"
            ).as_bytes())
            .unwrap();
            let lines = || {
                let text = String::from_utf8(out.0.lock().unwrap().clone()).unwrap();
                text.lines()
                    .map(|l| serde_json::from_str::<Value>(l).unwrap())
                    .collect::<Vec<_>>()
            };
            for _ in 0..500 {
                if lines().len() >= 2 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            drop(feed);
            t.join().unwrap();
            lines()
        })
    };
    let lines = run_bridge("opencode-7f3a").await.unwrap();
    let m = meta(&lines[1]);
    assert_eq!(m["status"], "ok", "{m}");
    assert_eq!(m["profiles"][0]["profile_id"], "p1");
    assert_eq!(m["profiles"][0]["environment"], "LAB");
    assert!(
        m["profiles"][0].get("address").is_none(),
        "addresses hidden by default"
    );

    let lines = run_bridge("claude-code-91c0").await.unwrap();
    assert_eq!(meta(&lines[1])["error"], "unknown_client");

    // A bridge of another version, newer or older (review 3b-3 M2: the agent program kept its old MCP server across
    // an update), gets a typed refusal before anything else, with a well-formed nonce so only the version differs.
    for version in [99, IPC_VERSION - 1] {
        let mut s = std::os::unix::net::UnixStream::connect(&socket).unwrap();
        wire::write_frame(
            &mut s,
            &serde_json::json!({"type": "hello", "ipc_version": version, "client_id": "opencode-7f3a", "nonce_b": "00".repeat(32)}),
        )
        .unwrap();
        let body = wire::read_frame(&mut s, wire::PRE_AUTH_MAX)
            .unwrap()
            .unwrap();
        assert_eq!(
            wire::parse::<ToBridge>(&body).unwrap(),
            ToBridge::Refused {
                code: ErrorCode::AppRestartNeeded
            },
            "version {version}"
        );
    }
}

fn read(s: &mut std::os::unix::net::UnixStream) -> ToBridge {
    let body = wire::read_frame(s, wire::FRAME_MAX).unwrap().unwrap();
    wire::parse::<ToBridge>(&body).unwrap()
}

/// The agent cancels its `run_command` call before it got a request id: the card goes (review M5), and the call is
/// answered once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_mcp_cancel_of_a_waiting_run_command_withdraws_its_card() {
    let dir = tempfile::tempdir().unwrap();
    let events: Arc<Mutex<Vec<Event>>> = Arc::default();
    let service = service(dir.path(), events.clone());
    let socket = dir.path().join("run").join("a.sock");
    let _server = serve(service, socket.clone(), tokio::runtime::Handle::current()).unwrap();
    let ev = events.clone();
    tokio::task::spawn_blocking(move || {
        let mut s = std::os::unix::net::UnixStream::connect(&socket).unwrap();
        wire::write_frame(
            &mut s,
            &ToApp::Hello {
                ipc_version: IPC_VERSION,
                client_id: "opencode-7f3a".into(),
                nonce_b: "ab".repeat(32),
            },
        )
        .unwrap();
        assert!(matches!(read(&mut s), ToBridge::Challenge { .. }));
        wire::write_frame(&mut s, &ToApp::Proof { proof: None }).unwrap();
        assert_eq!(read(&mut s), ToBridge::Welcome);
        wire::write_frame(
            &mut s,
            &ToApp::Call {
                call: 7,
                request: ToolCall::RunCommand {
                    profile_id: "p1".into(),
                    command: "uptime".into(),
                    timeout_s: 10,
                    max_output_bytes: 32 * 1024,
                    wait_s: 30,
                    reason: None,
                    expected: None,
                },
                progress: false,
            },
        )
        .unwrap();
        let card = (0..500)
            .find_map(|_| {
                let found = ev.lock().unwrap().iter().find_map(|e| match e {
                    Event::Approval(c) => Some(c.request_id.clone()),
                    _ => None,
                });
                if found.is_none() {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                found
            })
            .expect("a card");
        wire::write_frame(&mut s, &ToApp::Cancel { call: 7 }).unwrap();
        match read(&mut s) {
            ToBridge::Result { call, result } => {
                assert_eq!(call, 7);
                assert_eq!(result.status, Status::Cancelled);
            }
            other => panic!("{other:?}"),
        }
        let ended = (0..200).any(|_| {
            let hit =
                ev.lock().unwrap().iter().any(
                    |e| matches!(e, Event::RequestEnded { request_id } if *request_id == card),
                );
            if !hit {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            hit
        });
        assert!(ended, "the card was withdrawn");
        // No second answer for call 7.
        s.set_read_timeout(Some(std::time::Duration::from_millis(500)))
            .unwrap();
        assert!(wire::read_frame(&mut s, wire::FRAME_MAX).is_err());
    })
    .await
    .unwrap();
}

/// Connects and completes the handshake as the paired client.
fn connect(socket: &std::path::Path) -> std::os::unix::net::UnixStream {
    let mut s = std::os::unix::net::UnixStream::connect(socket).unwrap();
    wire::write_frame(
        &mut s,
        &ToApp::Hello {
            ipc_version: IPC_VERSION,
            client_id: "opencode-7f3a".into(),
            nonce_b: "ab".repeat(32),
        },
    )
    .unwrap();
    assert!(matches!(read(&mut s), ToBridge::Challenge { .. }));
    wire::write_frame(&mut s, &ToApp::Proof { proof: None }).unwrap();
    assert_eq!(read(&mut s), ToBridge::Welcome);
    s
}

fn run_call(call: u64, command: &str) -> ToApp {
    ToApp::Call {
        call,
        request: ToolCall::RunCommand {
            profile_id: "p1".into(),
            command: command.into(),
            timeout_s: 10,
            max_output_bytes: 32 * 1024,
            wait_s: 30,
            reason: None,
            expected: None,
        },
        progress: false,
    }
}

fn wait_for(what: impl Fn() -> bool) -> bool {
    (0..300).any(|_| {
        let hit = what();
        if !hit {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        hit
    })
}

/// The MCP cancel arrives while the `run_command` has no request yet; the request it then creates is withdrawn at
/// once and never shows a card the human could approve (step-2 recheck R5).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_mcp_cancel_before_the_request_exists_withdraws_it_when_it_appears() {
    let dir = tempfile::tempdir().unwrap();
    let events: Arc<Mutex<Vec<Event>>> = Arc::default();
    let gate = Arc::new(Mutex::new(()));
    let service = service_with(dir.path(), events.clone(), Arc::new(Gated(gate.clone())));
    let socket = dir.path().join("run").join("a.sock");
    let _server = serve(service, socket.clone(), tokio::runtime::Handle::current()).unwrap();
    let ev = events.clone();
    tokio::task::spawn_blocking(move || {
        let mut s = connect(&socket);
        let held = gate.lock().unwrap();
        wire::write_frame(&mut s, &run_call(7, "uptime")).unwrap();
        wire::write_frame(&mut s, &ToApp::Cancel { call: 7 }).unwrap();
        match read(&mut s) {
            ToBridge::Result { call, result } => {
                assert_eq!(call, 7);
                assert_eq!(result.status, Status::Cancelled);
            }
            other => panic!("{other:?}"),
        }
        drop(held);
        // The request is created after the cancel and ends without the human doing anything.
        assert!(wait_for(|| {
            ev.lock()
                .unwrap()
                .iter()
                .any(|e| matches!(e, Event::RequestEnded { .. }))
        }));
        s.set_read_timeout(Some(std::time::Duration::from_millis(500)))
            .unwrap();
        assert!(
            wire::read_frame(&mut s, wire::FRAME_MAX).is_err(),
            "answered once"
        );
    })
    .await
    .unwrap();
}

/// A ninth call of one connection is answered `busy` at once; the eight in flight keep waiting (step-2 review M7).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_ninth_call_in_flight_is_busy() {
    let dir = tempfile::tempdir().unwrap();
    let service = service(dir.path(), Arc::default());
    let socket = dir.path().join("run").join("a.sock");
    let _server = serve(service, socket.clone(), tokio::runtime::Handle::current()).unwrap();
    tokio::task::spawn_blocking(move || {
        let mut s = connect(&socket);
        // The same command joins one waiting request: eight calls wait on its card.
        for call in 1..=9 {
            wire::write_frame(&mut s, &run_call(call, "uptime")).unwrap();
        }
        match read(&mut s) {
            ToBridge::Result { call, result } => {
                assert_eq!(call, 9);
                assert_eq!(result.error, Some(ErrorCode::Busy));
            }
            other => panic!("{other:?}"),
        }
        s.set_read_timeout(Some(std::time::Duration::from_millis(300)))
            .unwrap();
        assert!(
            wire::read_frame(&mut s, wire::FRAME_MAX).is_err(),
            "the eight still wait"
        );
    })
    .await
    .unwrap();
}

/// A bridge that stops reading loses its connection; the service and other bridges are not held up, and its waiting
/// request is withdrawn (step-2 review M7).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bridge_that_stops_reading_is_disconnected() {
    let dir = tempfile::tempdir().unwrap();
    let events: Arc<Mutex<Vec<Event>>> = Arc::default();
    let service = service(dir.path(), events.clone());
    let socket = dir.path().join("run").join("a.sock");
    let _server = serve(service, socket.clone(), tokio::runtime::Handle::current()).unwrap();
    let ev = events.clone();
    tokio::task::spawn_blocking(move || {
        let mut stalled = connect(&socket);
        wire::write_frame(&mut stalled, &run_call(1, "uptime")).unwrap();
        assert!(wait_for(|| {
            ev.lock()
                .unwrap()
                .iter()
                .any(|e| matches!(e, Event::Approval(_)))
        }));
        // Calls whose answers are never read: list_profiles answers at once (or `limit`, or `busy`).
        stalled
            .set_write_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        for call in 2..20_000u64 {
            let frame = ToApp::Call {
                call,
                request: ToolCall::ListProfiles {
                    filter: None,
                    limit: 100,
                    cursor: None,
                },
                progress: false,
            };
            if wire::write_frame(&mut stalled, &frame).is_err() {
                break;
            }
        }
        // Its waiting request goes with the connection.
        assert!(
            wait_for(|| {
                ev.lock()
                    .unwrap()
                    .iter()
                    .any(|e| matches!(e, Event::RequestEnded { .. }))
            }),
            "the stalled connection was closed"
        );
        // Another bridge is served as usual.
        let mut other = connect(&socket);
        wire::write_frame(
            &mut other,
            &ToApp::Call {
                call: 1,
                request: ToolCall::ListProfiles {
                    filter: None,
                    limit: 100,
                    cursor: None,
                },
                progress: false,
            },
        )
        .unwrap();
        assert!(matches!(read(&mut other), ToBridge::Result { call: 1, .. }));
    })
    .await
    .unwrap();
}

/// p50, p95 and max of `d`, in microseconds, as one line the benchmark notes copy.
fn report(name: &str, mut d: Vec<std::time::Duration>) {
    d.sort();
    let us = |x: std::time::Duration| x.as_micros();
    let at = |q: f64| d[((d.len() as f64 * q) as usize).min(d.len() - 1)];
    println!(
        "BENCH {name}: n={} p50={}us p95={}us max={}us",
        d.len(),
        us(at(0.5)),
        us(at(0.95)),
        us(*d.last().unwrap())
    );
}

/// Step-3 addendum 7.3, spans 2 and 3 (benchmark, not a gate; run with
/// `cargo test --release -p myxterm-agent-service --test endpoint -- --ignored --nocapture latency`):
/// a stdin line to the card event through the real bridge and socket (audit sync included), and a rejection to the
/// agent's answer line. 55 clients of 5 calls each: the service pauses a client after 5 rejections and allows 30
/// requests per client per minute; the first call of each warms up its connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "benchmark"]
async fn latency_through_the_bridge() {
    use std::time::{Duration, Instant};
    const CLIENTS: usize = 55;
    let dir = tempfile::tempdir().unwrap();
    let (etx, erx) = std::sync::mpsc::channel::<(Instant, Event)>();
    let etx = Mutex::new(etx);
    let clients: Vec<String> = (0..CLIENTS).map(|i| format!("bench-{i}")).collect();
    let grants = clients
        .iter()
        .enumerate()
        .map(|(i, c)| Grant {
            id: format!("g{i}"),
            client: c.clone(),
            ..grant()
        })
        .collect();
    let service = Arc::new(Service::new(
        Config {
            known_hosts: vec![],
        },
        Grants::new(grants).unwrap(),
        Arc::new(One),
        Arc::new(NoSecrets),
        AuditWriter::spawn(
            AuditLog::open(&dir.path().join("agents"), Retention::default()).unwrap(),
        )
        .unwrap(),
        move |e| {
            let _ = etx.lock().unwrap().send((Instant::now(), e));
        },
        tokio::runtime::Handle::current(),
    ));
    service.allow_this_run(&service.review().digest).unwrap();
    for c in &clients {
        service.pair_client(c);
    }
    let socket = dir.path().join("run").join("a.sock");
    let _server = serve(
        service.clone(),
        socket.clone(),
        tokio::runtime::Handle::current(),
    )
    .unwrap();
    let svc = service.clone();
    tokio::task::spawn_blocking(move || {
        let (mut to_card, mut reject_to_answer) = (Vec::new(), Vec::new());
        for client in clients {
            let (mut feed, stdin) = std::os::unix::net::UnixStream::pair().unwrap();
            let out = Out::default();
            let out2 = out.clone();
            let sock = socket.clone();
            let t = std::thread::spawn(move || {
                Bridge::new(client, UnixConnector::new(sock), None)
                    .run(std::io::BufReader::new(stdin), Box::new(out2))
                    .unwrap();
            });
            let line_with_id = |id: u64| -> Option<Instant> {
                let text = String::from_utf8(out.0.lock().unwrap().clone()).unwrap();
                text.lines()
                    .any(|l| serde_json::from_str::<Value>(l).is_ok_and(|v| v["id"] == id))
                    .then(Instant::now)
            };
            feed.write_all(concat!(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#, "\n").as_bytes()).unwrap();
            for k in 0..5u64 {
                let id = 100 + k;
                let line = format!(
                    r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"run_command","arguments":{{"profile_id":"p1","command":"true {k}","wait_s":25}}}}}}"#
                );
                let t0 = Instant::now();
                feed.write_all(format!("{line}\n").as_bytes()).unwrap();
                let (at, c) = loop {
                    let Ok((at, e)) = erx.recv_timeout(Duration::from_secs(5)) else {
                        panic!(
                            "no card; the bridge wrote: {}",
                            String::from_utf8_lossy(&out.0.lock().unwrap())
                        );
                    };
                    if let Event::Approval(c) = e {
                        break (at, c);
                    }
                };
                svc.card_presented(&c.request_id, c.render);
                let t2 = Instant::now();
                svc.decide(
                    &c.request_id,
                    c.render,
                    myxterm_agent_service::UserDecision::Reject { note: None },
                )
                .unwrap();
                let t3 = loop {
                    if let Some(t) = line_with_id(id) {
                        break t;
                    }
                    std::thread::yield_now();
                };
                if k >= 1 {
                    to_card.push(at - t0);
                    reject_to_answer.push(t3 - t2);
                }
            }
            drop(feed);
            t.join().unwrap();
        }
        report("stdin line -> card event (bridge, socket, audit sync)", to_card);
        report("reject -> agent's answer line", reject_to_answer);
    })
    .await
    .unwrap();
}

/// Turning agents off returns at once even when the socket file was deleted under the server, and closes the bridge
/// connections it had accepted (step-3d review M1, S2).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stopping_the_server_never_hangs_and_closes_its_bridges() {
    let dir = tempfile::tempdir().unwrap();
    let service = service(dir.path(), Arc::default());
    let socket = dir.path().join("run").join("a.sock");
    let server = serve(service, socket.clone(), tokio::runtime::Handle::current()).unwrap();
    tokio::task::spawn_blocking(move || {
        let mut bridge = connect(&socket);
        std::fs::remove_file(&socket).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            drop(server);
            let _ = tx.send(());
        });
        rx.recv_timeout(std::time::Duration::from_secs(2))
            .expect("dropping the server returned");
        // macOS refuses a socket option on a connection its peer already closed (EINVAL): that is closed too.
        match bridge.set_read_timeout(Some(std::time::Duration::from_secs(2))) {
            Ok(()) => assert!(closed(&mut bridge), "the bridge connection was closed"),
            Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => {}
            Err(e) => panic!("set_read_timeout: {e}"),
        }
        // Nothing listens any more.
        assert!(std::os::unix::net::UnixStream::connect(&socket).is_err());
    })
    .await
    .unwrap();
}

/// The connection ended: end of stream or a reset, never a read timeout on a connection that stayed open.
fn closed(s: &mut std::os::unix::net::UnixStream) -> bool {
    loop {
        match wire::read_frame(s, 1 << 20) {
            Ok(Some(_)) => continue,
            Ok(None) => return true,
            Err(e) => {
                return !matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                );
            }
        }
    }
}

/// A bridge still in its handshake when the server stops is closed once the handshake ends (step-3d recheck R2).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bridge_mid_handshake_at_stop_is_closed_too() {
    let dir = tempfile::tempdir().unwrap();
    let service = service(dir.path(), Arc::default());
    let socket = dir.path().join("run").join("a.sock");
    let server = serve(service, socket.clone(), tokio::runtime::Handle::current()).unwrap();
    tokio::task::spawn_blocking(move || {
        let mut s = std::os::unix::net::UnixStream::connect(&socket).unwrap();
        s.set_read_timeout(Some(std::time::Duration::from_secs(3)))
            .unwrap();
        // Accepted and in its handshake (waiting for the hello) when the server stops.
        std::thread::sleep(std::time::Duration::from_millis(100));
        drop(server);
        let _ = wire::write_frame(
            &mut s,
            &ToApp::Hello {
                ipc_version: IPC_VERSION,
                client_id: "opencode-7f3a".into(),
                nonce_b: "ab".repeat(32),
            },
        );
        let _ = wire::read_frame(&mut s, 1 << 20);
        let _ = wire::write_frame(&mut s, &ToApp::Proof { proof: None });
        assert!(closed(&mut s), "closed after its handshake");
    })
    .await
    .unwrap();
}
