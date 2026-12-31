//! The longest time of a whole test, whatever its steps add up to (code review R1, C-S6). In a file of its own, because it
//! puts itself in the place of [`greet`]: the only difference is a shorter limit.

use super::super::{Now, Plan, Why, client};
use super::*;
use crate::clients::Net;
use crate::{Clients, Common, Services};
use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::sync::mpsc::channel;

/// For the first connection, in place of more than an hour. Not for the next one, which waits longer than this ([`BREAK`]).
const SHORT: Limits = Limits {
    total: Some(Duration::from_millis(700)),
    ..LIMITS
};

struct Short(Speed);

impl Service for Short {
    fn kind(&self) -> Kind {
        Kind::Iperf
    }

    fn wants(&self) -> Vec<(Via, u16)> {
        self.0.wants()
    }

    fn serve(self: Box<Self>, doors: Vec<Door>, hub: Arc<Hub>) -> Serving {
        Box::pin(async move {
            let (mut tcp, mut udp) = (None, None);
            for d in doors {
                match d {
                    Door::Tcp(d) => tcp = Some(d),
                    Door::Udp(d) => udp = Some(Arc::new(d)),
                }
            }
            let (tcp, udp) = (tcp.expect("door"), udp.expect("door"));
            let (tx, rx) = mpsc::channel(4);
            let greet = async {
                let mut limits = SHORT;
                loop {
                    let mut g = tcp.accept(&hub, &limits).await.expect("guest");
                    limits = LIMITS;
                    let mut c = [0; COOKIE];
                    if g.stream.read_exact(&mut c).await.is_ok() {
                        let _ = tx.send((c, g.ip, g.stream, g.leash)).await;
                    }
                }
            };
            tokio::select! {
                e = greet => e,
                e = tests(&self.0, &hub, udp, rx) => e,
            }
        })
    }
}

/// A client that asks for 20 seconds and does everything right is cut at the limit, and the next one is heard.
#[test]
fn a_whole_test_has_a_longest_time() {
    let longest = LIMITS.total.expect("a limit");
    assert!(longest > Duration::from_secs(super::super::MAX_TIME.into()));

    let ip = IpAddr::from([127, 0, 0, 1]);
    let board = Arc::new(Board::default());
    let mut up = None;
    // Both ports must be the same one, so the system can't choose it.
    for _ in 0..20 {
        let l = std::net::TcpListener::bind((ip, 0)).expect("port");
        let port = l.local_addr().expect("address").port();
        drop(l);
        let s = Short(Speed {
            port,
            longest: 30,
            udp_rate: 20_000_000,
            board: Arc::clone(&board),
        });
        let own = Net {
            addr: ip,
            prefix: 8,
        };
        let common = Common {
            ip,
            card: "lo0".into(),
            clients: Clients::parse("", own, false).expect("clients"),
            stop_after: None,
        };
        let (tx, rx) = channel();
        let run = crate::start(
            common,
            || Ok(vec![Box::new(s) as Box<dyn Service>] as Services),
            move |e| {
                let _ = tx.send(e);
            },
        )
        .expect("thread");
        if let Ok(Event::Listening(at)) = rx.recv_timeout(Duration::from_secs(20)) {
            up = Some((run, at[0].addr));
            break;
        }
    }
    let (_run, at) = up.expect("no port");

    let began = std::time::Instant::now();
    let plan = Plan {
        time: 20,
        ..Plan::tcp()
    };
    let theirs = Arc::new(Board::default());
    let _client = client::start(ip.to_string(), at.port(), plan, theirs, || {}).expect("start");
    let end = |t: Option<&super::super::Test>| t.map(|t| t.now.clone());
    let now = loop {
        let now = board.look(|all| end(all.front()));
        match now {
            Some(now) if now != Now::Running => break now,
            _ => assert!(began.elapsed() < Duration::from_secs(15), "it goes on"),
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(now, Now::Failed(Why::Stopped));

    let mut next = TcpStream::connect(at).expect("connect");
    next.set_read_timeout(Some(Duration::from_secs(10)))
        .expect("limit");
    next.write_all(&[7; COOKIE]).expect("send");
    let mut said = [0];
    next.read_exact(&mut said).expect("an answer");
    assert_eq!(said[0], wire::PARAMS);
}
