//! F-COR-1 before/after numbers (FLOW_CONTROL_R1 M7), in-process russh server on loopback. Ignored by default:
//! `cargo test -p myxterm-ssh --test flow_bench -- --ignored --nocapture --test-threads=1`. "receipt" is russh's
//! upstream behaviour (window re-opened on arrival; the engine's 16 MiB cap is then the only bound), "consumer" is the
//! shipped consumer-driven window. Same build, same machine. Results: benchmarks/results/2026-12-02-ssh-flow-control.

mod support;

use myxterm_ssh::{
    AgentSource, ChannelEvent, ConnectConfig, Connection, HopConfig, KnownHosts, Pty, connect,
};
use russh::MethodKind;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use support::*;
use tokio::io::AsyncReadExt;

fn mib() -> u64 {
    std::env::var("MXT_BENCH_MIB")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(64)
}

fn sftp_server() -> Option<std::path::PathBuf> {
    [
        "/usr/libexec/sftp-server",
        "/usr/lib/openssh/sftp-server",
        "/usr/lib/ssh/sftp-server",
        "/usr/libexec/openssh/sftp-server",
    ]
    .into_iter()
    .map(std::path::PathBuf::from)
    .find(|p| p.exists())
}

async fn conn(seed: u8, receipt: bool) -> (TestServer, Connection, tempfile::TempDir) {
    let key = ed25519(seed + 100);
    let server = TestServer::start(
        seed,
        ServerOpts {
            methods: vec![MethodKind::PublicKey],
            accepted_key: Some(key.public_key().clone()),
            pattern: true,
            sftp_server: sftp_server(),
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
    c.test_receipt_window = receipt;
    let conn = connect(c, ScriptBroker::new(vec![])).await.unwrap();
    (server, conn, d)
}

fn rss_kib() -> u64 {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse()
        .unwrap_or(0)
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[v.len() / 2]
}

fn pct(v: &[Duration], p: f64) -> Duration {
    let mut v = v.to_vec();
    v.sort();
    v[((v.len() as f64 - 1.0) * p).round() as usize]
}

async fn drain(c: &Connection, bytes: u64) -> f64 {
    let mut e = c
        .exec_command(&format!("pattern {bytes} 32768"))
        .await
        .unwrap();
    let t = Instant::now();
    let mut got = 0u64;
    while let Some(ev) = e.reader.recv().await {
        if let ChannelEvent::Data(d) = ev {
            got += d.len() as u64;
        }
    }
    assert_eq!(got, bytes);
    got as f64 / (1 << 20) as f64 / t.elapsed().as_secs_f64()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn flow_control_before_after() {
    let bytes = mib() << 20;
    println!(
        "| mode | exec MiB/s (median of 3) | SFTP MiB/s (median of 3) | echo p50 / p99 during a flood | RSS growth, paused 128 MiB flood | paused flood channel |"
    );
    println!("|---|---|---|---|---|---|");
    for (i, receipt) in [true, false].into_iter().enumerate() {
        let (server, c, d) = conn(60 + i as u8, receipt).await;
        // Exec throughput.
        let mut runs = Vec::new();
        for _ in 0..3 {
            runs.push(drain(&c, bytes).await);
        }
        let exec = median(runs);
        // SFTP download throughput.
        let sftp = if sftp_server().is_some() {
            let file = d.path().join("big");
            std::fs::write(&file, vec![0x5au8; bytes as usize]).unwrap();
            let s = c.open_sftp().await.unwrap();
            let mut runs = Vec::new();
            let mut buf = vec![0u8; 256 * 1024];
            for _ in 0..3 {
                let mut f = s.open(file.to_str().unwrap()).await.unwrap();
                let t = Instant::now();
                let mut got = 0u64;
                loop {
                    let n = f.read(&mut buf).await.unwrap();
                    if n == 0 {
                        break;
                    }
                    got += n as u64;
                }
                assert_eq!(got, bytes);
                runs.push(got as f64 / (1 << 20) as f64 / t.elapsed().as_secs_f64());
            }
            format!("{:.0}", median(runs))
        } else {
            "n/a".into()
        };
        // Echo latency on a shell while another channel floods (consumed as fast as possible).
        let mut shell = c.open_shell(Pty::new("xterm", 80, 24)).await.unwrap();
        let c2 = std::sync::Arc::new(c);
        let flooder = {
            let c3 = c2.clone();
            tokio::spawn(async move { drain(&c3, bytes).await })
        };
        let mut lat = Vec::new();
        for _ in 0..200 {
            let t = Instant::now();
            shell.write(b"e").await.unwrap();
            loop {
                match shell.recv().await {
                    Some(ChannelEvent::Data(_)) => break,
                    Some(_) => {}
                    None => panic!("shell closed"),
                }
            }
            lat.push(t.elapsed());
        }
        flooder.await.unwrap();
        // RSS while a 128 MiB flood is paused for 3 s (nobody reads).
        let base = rss_kib();
        let sent0 = server.sent.load(Ordering::SeqCst);
        let mut paused = c2
            .exec_command(&format!("pattern {} 32768", 128u64 << 20))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_secs(3)).await;
        let grown = rss_kib().saturating_sub(base);
        let state = match paused.reader.close_reason() {
            None => format!(
                "open, {} KiB queued, server sent {} KiB",
                paused.reader.buffered() / 1024,
                (server.sent.load(Ordering::SeqCst) - sent0) / 1024
            ),
            Some(r) => format!("closed: {r:?}"),
        };
        while paused.reader.recv().await.is_some() {}
        println!(
            "| {} | {exec:.0} | {sftp} | {:.2} ms / {:.2} ms | {} MiB | {state} |",
            if receipt {
                "receipt (upstream)"
            } else {
                "consumer (F-COR-1)"
            },
            pct(&lat, 0.5).as_secs_f64() * 1e3,
            pct(&lat, 0.99).as_secs_f64() * 1e3,
            grown / 1024,
        );
        drop(server);
    }
}

/// How long a sign-in takes with each finite-field group (RUSSH_0_67_R1 S2): the exchange runs on a thread that all
/// connections share. Client and test server are both in this process, so the time has both halves of the exchange.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn finite_field_sign_in_times() {
    println!("| key exchange | connect and sign in, median of 7 (min to max) |\n|---|---|");
    for kex in [
        russh::kex::CURVE25519,
        russh::kex::DH_G14_SHA256,
        russh::kex::DH_G16_SHA512,
        russh::kex::DH_G18_SHA512,
    ] {
        let key = ed25519(150);
        let server = TestServer::start(
            50,
            ServerOpts {
                methods: vec![MethodKind::PublicKey],
                accepted_key: Some(key.public_key().clone()),
                kex: Some(vec![kex]),
                ..Default::default()
            },
        );
        let d = tempfile::tempdir().unwrap();
        let kh = d.path().join("known_hosts");
        KnownHosts::add(&kh, "127.0.0.1", server.port(), &server.host_key, false).unwrap();
        let id = write_key(d.path(), "id", &key);
        let mut took = Vec::new();
        for _ in 0..7 {
            let mut c = ConnectConfig::new(
                HopConfig::new("127.0.0.1", server.port(), "tester").with_identity_file(id.clone()),
                vec![kh.clone()],
            );
            c.agent = AgentSource::Disabled;
            let t = Instant::now();
            connect(c, ScriptBroker::new(vec![])).await.unwrap();
            took.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        let (min, max) = took
            .iter()
            .fold((f64::MAX, 0.0f64), |(a, b), t| (a.min(*t), b.max(*t)));
        println!(
            "| {} | {:.0} ms ({min:.0} to {max:.0}) |",
            kex.as_ref(),
            median(took)
        );
    }
}
