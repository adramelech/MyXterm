//! Review R1, M1: what the worst clients cost in memory. They run in a process of their own, so only the server is counted.
//! All of them come from one address here, and one address gets few places: what one costs is measured and taken times the
//! places there are.

#[path = "../src/client_for_tests.rs"]
mod client_for_tests;

use client_for_tests::{Freezes, Trusting};
use myxterm_net_servers::login::{Gate, Password, USER};
use myxterm_net_servers::share::Share;
use myxterm_net_servers::{Clients, Common, Env, Event, Service, Services, clients::Net};
use myxterm_net_servers_ssh::{HostKey, Ssh};
use russh::client;
use std::io::{BufRead as _, BufReader};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::time::Duration;
use tokio::io::AsyncWriteExt as _;
use tokio::net::TcpStream;

#[global_allocator]
static ALLOC: myxterm_alloc_cap::Capped = myxterm_alloc_cap::Capped::new(1 << 30);

const AT: &str = "MYXTERM_TEST_AT";
const PASSWORD: &str = "MYXTERM_TEST_PASSWORD";
/// As many as one address gets.
const UNSIGNED: usize = 2;
const SIGNED: usize = 4;
/// What a run may cost, whatever its clients do.
const MOST: usize = 160 << 20;

fn serve(dir: &std::path::Path) -> (myxterm_net_servers::Run, String, Arc<Gate>) {
    let home = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let own = Net {
        addr: home,
        prefix: 8,
    };
    let common = Common {
        ip: home,
        card: "lo0".into(),
        clients: Clients::parse("", own, false).expect("clients"),
        stop_after: None,
    };
    let gate = Arc::new(Gate::new(Password::made().expect("password")));
    let ssh = Ssh {
        port: 0,
        share: Some(Arc::new(
            Share::open(dir, &Env::default(), true, false).expect("open"),
        )),
        shell: None,
        gate: Arc::clone(&gate),
        key: None,
        host: HostKey::made().expect("key"),
        old: None,
    };
    let (tx, events) = std::sync::mpsc::channel();
    let run = myxterm_net_servers::start(
        common,
        || Ok(vec![Box::new(ssh) as Box<dyn Service>] as Services),
        move |e| {
            let _ = tx.send(e);
        },
    )
    .expect("thread");
    let at = match events.recv_timeout(Duration::from_secs(20)) {
        Ok(Event::Listening(at)) => at[0].addr.to_string(),
        other => panic!("{other:?}"),
    };
    (run, at, gate)
}

/// The most the server held while `mode` was at it, above what it held before.
#[expect(clippy::disallowed_types, reason = "the client, not the server")]
fn cost(mode: &str, at: &str, gate: &Gate) -> usize {
    let before = ALLOC.budget().in_use();
    let most = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let (m, s) = (Arc::clone(&most), Arc::clone(&stop));
    let looks = std::thread::spawn(move || {
        while !s.load(SeqCst) {
            m.fetch_max(ALLOC.budget().in_use(), SeqCst);
            std::thread::sleep(Duration::from_micros(200));
        }
    });
    let mut child = std::process::Command::new(std::env::current_exe().expect("this program"))
        .args(["--exact", mode, "--ignored", "--nocapture"])
        .env(AT, at)
        .env(PASSWORD, gate.password().show())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("clients");
    let out = BufReader::new(child.stdout.take().expect("output"));
    let ready = out
        .lines()
        .map_while(Result::ok)
        .any(|l| l.contains("READY"));
    std::thread::sleep(Duration::from_secs(1));
    stop.store(true, SeqCst);
    looks.join().expect("thread");
    let _ = child.kill();
    let _ = child.wait();
    assert!(ready, "{mode} came to its end");
    most.load(SeqCst).saturating_sub(before)
}

#[test]
fn the_worst_clients_cost_a_bounded_amount() {
    let dir = match cfg!(windows) {
        true => {
            let exe = std::env::current_exe().expect("this program");
            tempfile::tempdir_in(exe.parent().expect("its folder"))
        }
        false => tempfile::tempdir(),
    }
    .expect("folder");
    std::fs::write(dir.path().join("fw"), vec![7; 1 << 20]).expect("file");
    // The longest listing there is.
    for i in 0..5000 {
        std::fs::write(dir.path().join(format!("{i:0>200}")), b"").expect("file");
    }
    let (_run, at, gate) = serve(dir.path());
    let unsigned = cost("unsigned", &at, &gate) / UNSIGNED;
    std::thread::sleep(Duration::from_secs(1));
    let signed = cost("signed", &at, &gate) / SIGNED;
    let all = 6 * unsigned + 16 * signed;
    println!("one without a sign-in: {unsigned}, one with: {signed}, a full server: {all} bytes");
    assert!(
        unsigned > 50 << 10 && signed > 1 << 20,
        "nothing was hostile"
    );
    assert!(all < MOST, "{all} bytes");
}

fn block<T>(f: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(f)
}

async fn ready() {
    println!("READY");
    tokio::time::sleep(Duration::from_secs(30)).await;
}

/// A packet that never ends, as big as the limit lets it be.
#[test]
#[ignore = "a part of the_worst_clients_cost_a_bounded_amount"]
fn unsigned() {
    let Ok(at) = std::env::var(AT) else { return };
    block(async {
        let mut all = Vec::new();
        for _ in 0..UNSIGNED {
            let mut s = TcpStream::connect(&at).await.expect("connect");
            s.write_all(b"SSH-2.0-x\r\n").await.expect("send");
            s.write_all(&(250u32 << 10).to_be_bytes())
                .await
                .expect("send");
            s.write_all(&vec![7; 120 << 10]).await.expect("send");
            all.push(s);
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        ready().await;
    });
}

fn packet(kind: u8, id: u32, rest: &[u8]) -> Vec<u8> {
    let mut b = (rest.len() as u32 + 5).to_be_bytes().to_vec();
    b.push(kind);
    b.extend(id.to_be_bytes());
    b.extend(rest);
    b
}

/// Listings kept open, answers that nobody takes, and as much data as each channel's window lets in.
#[test]
#[ignore = "a part of the_worst_clients_cost_a_bounded_amount"]
fn signed() {
    let (Ok(at), Ok(password)) = (std::env::var(AT), std::env::var(PASSWORD)) else {
        return;
    };
    block(async {
        let mut all = Vec::new();
        for _ in 0..SIGNED {
            let frozen = Arc::new((AtomicBool::new(false), std::sync::Mutex::new(None)));
            let stream = Freezes {
                sock: TcpStream::connect(&at).await.expect("connect"),
                frozen: Arc::clone(&frozen),
            };
            let mut s = client::connect_stream(Arc::default(), stream, Trusting)
                .await
                .expect("session");
            let r = s.authenticate_password(USER, password.clone()).await;
            assert!(r.expect("answer").success());
            let mut channels = Vec::new();
            for _ in 0..4 {
                let c = s.channel_open_session().await.expect("channel");
                c.request_subsystem(true, "sftp").await.expect("ask");
                let path = [&[0, 0, 0, 1][..], b"/"].concat();
                let file = [&[0, 0, 0, 2][..], b"fw", &[0, 0, 0, 1], &[0; 4]].concat();
                let mut first = packet(1, 3, &[]);
                first.extend(packet(3, 1, &file));
                for id in 0..4 {
                    first.extend(packet(11, id, &path));
                }
                c.data_bytes(first).await.expect("send");
                channels.push(c);
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
            frozen.0.store(true, SeqCst);
            for c in &channels {
                let read = [&[0, 0, 0, 4, 0, 0, 0, 1][..], &[0; 8], &[0, 1, 0, 0]].concat();
                let some: Vec<u8> = (0..100).flat_map(|id| packet(5, id, &read)).collect();
                let flood = async {
                    let _ = c.data_bytes(some).await;
                    let _ = c.data_bytes(vec![0; 2 << 20]).await;
                };
                let _ = tokio::time::timeout(Duration::from_millis(500), flood).await;
            }
            all.push((s, channels));
        }
        ready().await;
    });
}
