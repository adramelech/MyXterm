//! Review R1, M2: a connection where nothing moves any more is ended, and its place is free.

use crate::client_for_tests::{Freezes, Trusting};
use myxterm_net_servers::{
    Clients, Common, Door, Event, Guest, Hub, Kind, Limits, Service, Services, Serving, SignIn,
    Via, clients::Net,
};
use russh::keys::PrivateKey;
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::server::{Auth, ChannelOpenHandle, Msg, Session};
use russh::{Channel, ChannelId, client, server};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::task::JoinSet;

const HOME: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const LIMITS: Limits = Limits {
    all: 1,
    each: 1,
    sign_in: Some(SignIn {
        time: Duration::from_secs(10),
        bytes: 128 << 10,
        each: 1,
    }),
    silent: Some(Duration::from_secs(4)),
    total: None,
};

/// Sessions of russh that are still there, and how far they came.
#[derive(Default)]
struct Seen {
    alive: AtomicUsize,
    answers: AtomicUsize,
    /// The channels are kept outside the work: what must not be done.
    leak: AtomicBool,
    leaked: Mutex<Vec<Channel<Msg>>>,
}

struct Alive(Arc<Seen>);

impl Drop for Alive {
    fn drop(&mut self) {
        self.0.alive.fetch_sub(1, Ordering::SeqCst);
    }
}

struct Handler {
    seen: Alive,
    leash: myxterm_net_servers::Leash,
    channels: mpsc::Sender<Channel<Msg>>,
}

impl server::Handler for Handler {
    type Error = russh::Error;

    async fn auth_password(&mut self, _: &str, _: &str) -> Result<Auth, Self::Error> {
        self.leash.signed_in();
        Ok(Auth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.seen.0.leak.load(Ordering::SeqCst) {
            self.seen.0.leaked.lock().expect("list").push(channel);
            reply.accept().await;
        } else if self.channels.try_send(channel).is_ok() {
            reply.accept().await;
        }
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        _: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)
    }
}

/// Answers each 20 bytes with 32 KiB, as `read` does.
async fn answers(c: Channel<Msg>, seen: Arc<Seen>) {
    let mut s = c.into_stream();
    let (mut ask, answer) = ([0; 20], vec![7; 32 << 10]);
    while s.read_exact(&mut ask).await.is_ok() {
        if s.write_all(&answer).await.is_err() || s.flush().await.is_err() {
            return;
        }
        seen.answers.fetch_add(1, Ordering::SeqCst);
    }
}

async fn one(guest: Guest, config: Arc<server::Config>, seen: Arc<Seen>) {
    let Guest { stream, leash, .. } = guest;
    seen.alive.fetch_add(1, Ordering::SeqCst);
    let (tx, mut channels) = mpsc::channel(4);
    let handler = Handler {
        seen: Alive(Arc::clone(&seen)),
        leash: leash.clone(),
        channels: tx,
    };
    let work = async move {
        let Ok(mut session) = server::run_stream(config, stream, handler).await else {
            return;
        };
        let mut open = JoinSet::new();
        loop {
            tokio::select! {
                _ = &mut session => return,
                Some(c) = channels.recv() => drop(open.spawn(answers(c, Arc::clone(&seen)))),
            }
        }
    };
    leash.hold(work).await;
}

struct Ssh(Arc<Seen>);

impl Service for Ssh {
    fn kind(&self) -> Kind {
        Kind::Ssh
    }

    fn wants(&self) -> Vec<(Via, u16)> {
        vec![(Via::Tcp, 0)]
    }

    fn serve(self: Box<Self>, mut doors: Vec<Door>, hub: Arc<Hub>) -> Serving {
        let config = Arc::new(server::Config {
            keys: vec![PrivateKey::from(Ed25519Keypair::from_seed(&[5; 32]))],
            ..server::Config::default()
        });
        Box::pin(async move {
            let Some(Door::Tcp(door)) = doors.pop() else {
                return std::io::ErrorKind::NotFound.into();
            };
            let mut open = JoinSet::new();
            loop {
                match door.accept(&hub, &LIMITS).await {
                    Ok(g) => drop(open.spawn(one(g, Arc::clone(&config), Arc::clone(&self.0)))),
                    Err(e) => return e,
                }
            }
        })
    }
}

pub(crate) fn common() -> Common {
    let own = Net {
        addr: HOME,
        prefix: 8,
    };
    Common {
        ip: HOME,
        card: "lo0".into(),
        clients: Clients::parse("", own, false).expect("clients"),
        stop_after: None,
    }
}

/// 1,000 requests, and nobody reads an answer. Returns how many sessions of russh are left after the time.
async fn flood(at: SocketAddr, seen: &Arc<Seen>, wait: Duration) -> (usize, Duration) {
    let frozen = Arc::new((AtomicBool::new(false), Mutex::new(None)));
    let stream = Freezes {
        sock: TcpStream::connect(at).await.expect("connect"),
        frozen: Arc::clone(&frozen),
    };
    let config = Arc::new(client::Config::default());
    let mut s = client::connect_stream(config, stream, Trusting)
        .await
        .expect("ssh");
    let ok = s.authenticate_password("me", "x").await.expect("sign-in");
    assert!(ok.success());
    let c = s.channel_open_session().await.expect("channel");
    c.request_subsystem(true, "sftp").await.expect("subsystem");
    tokio::time::sleep(Duration::from_millis(300)).await;
    frozen.0.store(true, Ordering::SeqCst);
    let sends = async {
        for _ in 0..1000 {
            if c.data(&[1u8; 20][..]).await.is_err() {
                break;
            }
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(3), sends).await;
    let began = Instant::now();
    while seen.alive.load(Ordering::SeqCst) > 0 && began.elapsed() < wait {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    (seen.alive.load(Ordering::SeqCst), began.elapsed())
}

#[test]
fn a_session_where_nothing_moves_is_ended_and_its_place_is_free() {
    let seen = Arc::new(Seen::default());
    let ssh = Ssh(Arc::clone(&seen));
    let (tx, events) = channel();
    let run = myxterm_net_servers::start(
        common(),
        || Ok(vec![Box::new(ssh) as Box<dyn Service>] as Services),
        move |e| {
            let _ = tx.send(e);
        },
    )
    .expect("thread");
    let at = match events.recv_timeout(Duration::from_secs(20)) {
        Ok(Event::Listening(at)) => at[0].addr,
        other => panic!("{other:?}"),
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    let limit = Duration::from_secs(15);
    for _ in 0..2 {
        // There is one place only: the second round shows that it was given back.
        seen.answers.store(0, Ordering::SeqCst);
        let (left, after) = rt.block_on(flood(at, &seen, limit));
        let answers = seen.answers.load(Ordering::SeqCst);
        eprintln!("{answers} answers written, {left} sessions left after {after:?}");
        assert!(answers < 1000, "nothing was stuck: the test shows nothing");
        assert_eq!(left, 0);
    }
    // What the rule of this crate is for: a channel kept elsewhere keeps the session for good.
    seen.leak.store(true, Ordering::SeqCst);
    let (left, _) = rt.block_on(flood(at, &seen, Duration::from_secs(10)));
    eprintln!("with a channel kept outside: {left} left");
    assert_eq!(left, 1, "the standstill is real");
    seen.leaked.lock().expect("list").clear();
    let began = Instant::now();
    while seen.alive.load(Ordering::SeqCst) > 0 {
        assert!(began.elapsed() < limit);
        std::thread::sleep(Duration::from_millis(20));
    }
    run.stop();
}
