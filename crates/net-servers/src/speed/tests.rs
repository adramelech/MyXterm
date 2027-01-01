use super::flow::{Count, Meter, noise, pour};
use super::wire::{Head, hello_back, results, sum};
use super::*;
use crate::clients::Net;
use crate::{Clients, Common, Event, Service, Services};
use serde_json::{Value, json};
use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpStream, UdpSocket};
use std::sync::{Arc, mpsc::channel};
use std::time::{Duration, Instant};

struct Up {
    _run: crate::Run,
    at: SocketAddr,
    board: Arc<Board>,
}

fn up() -> Up {
    // Both ports must be the same one, so the system can't choose it.
    let ip = IpAddr::from([127, 0, 0, 1]);
    for _ in 0..20 {
        let l = std::net::TcpListener::bind((ip, 0)).expect("port");
        let port = l.local_addr().expect("address").port();
        drop(l);
        let board = Arc::new(Board::default());
        let s = Speed {
            port,
            longest: 30,
            udp_rate: 20_000_000,
            board: Arc::clone(&board),
        };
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
            return Up {
                _run: run,
                at: at[0].addr,
                board,
            };
        }
    }
    panic!("no port");
}

/// Our own client against `at`: the finished test.
fn ask(at: SocketAddr, plan: Plan) -> Test {
    let board = Arc::new(Board::default());
    let (tx, rx) = channel();
    let run = client::start(
        at.ip().to_string(),
        at.port(),
        plan,
        Arc::clone(&board),
        move || {
            let _ = tx.send(());
        },
    )
    .expect("start");
    loop {
        rx.recv_timeout(Duration::from_secs(30)).expect("news");
        let t = board.look(|t| t[0].clone());
        if t.now != Now::Running {
            drop(run);
            return t;
        }
    }
}

#[test]
fn tcp_both_ways() {
    let up = up();
    for reverse in [false, true] {
        let plan = Plan {
            reverse,
            streams: 3,
            time: 2,
            len: 32 << 10,
            ..Plan::tcp()
        };
        let t = ask(up.at, plan);
        let Now::Done { sent, received } = t.now else {
            panic!("{:?}", t.now);
        };
        assert!(received.bytes > 1_000_000 && sent.bytes >= received.bytes);
        assert!((1.5..3.5).contains(&received.seconds), "{received:?}");
        assert!(t.seconds.len() >= 2 && t.seconds[0].bytes > 0);
        // The server hears "done" a moment after the client has said it.
        let end = Instant::now() + Duration::from_secs(5);
        while up.board.look(|all| !matches!(all[0].now, Now::Done { .. })) {
            assert!(Instant::now() < end, "the server's page never says it");
            std::thread::sleep(Duration::from_millis(10));
        }
        up.board.look(|all| {
            assert_eq!(all[0].plan, plan);
            assert_eq!(all[0].peer, Some(up.at.ip()));
        });
    }
}

#[test]
fn udp_both_ways_at_a_rate() {
    let up = up();
    for reverse in [false, true] {
        let plan = Plan {
            udp: true,
            reverse,
            streams: 2,
            time: 2,
            len: UDP_LEN,
            // More than the server allows for its own packets.
            rate: if reverse { 1 << 40 } else { 4_000_000 },
            ..Plan::tcp()
        };
        let t = ask(up.at, plan);
        let Now::Done { sent, received } = t.now else {
            panic!("{:?}", t.now);
        };
        let want = if reverse { 20e6 } else { 8e6 };
        assert!((0.5..1.3).contains(&(sent.rate() / want)), "{sent:?}");
        assert!(received.packets > 0 && received.lost <= received.packets);
        assert!(sent.packets * u64::from(UDP_LEN) == sent.bytes);
    }
}

/// The control connection of a client that does what it likes.
fn raw(up: &Up, cookie: u8) -> TcpStream {
    let mut s = TcpStream::connect(up.at).expect("connect");
    s.set_read_timeout(Some(Duration::from_secs(10)))
        .expect("limit");
    s.write_all(&[cookie; 37]).expect("send");
    s
}

fn hear(s: &mut TcpStream) -> i8 {
    let mut b = [0];
    s.read_exact(&mut b).map_or(0, |()| b[0] as i8)
}

fn put(s: &mut TcpStream, v: &Value) {
    let t = v.to_string();
    let len = u32::try_from(t.len()).expect("short");
    s.write_all(&len.to_be_bytes()).expect("send");
    s.write_all(t.as_bytes()).expect("send");
}

/// What isn't there is refused with iperf3's own error state, not ignored.
#[test]
fn what_is_not_here_is_refused() {
    let up = up();
    for (v, code, why) in [
        (json!({"tcp": true, "bidirectional": 1}), 13, Why::NotHere),
        (json!({"sctp": true}), 13, Why::NotHere),
        (json!({}), 13, Why::NotHere),
        (json!({"tcp": true, "parallel": 17}), 6, Why::TooManyStreams),
        (json!({"tcp": true, "len": 2_000_000}), 7, Why::BlockSize),
        (json!({"udp": true, "len": 8}), 7, Why::BlockSize),
        (json!({"tcp": true, "time": 31}), 5, Why::TooLong(30)),
        (
            json!({"tcp": true, "time": 25, "omit": 6}),
            5,
            Why::TooLong(30),
        ),
    ] {
        let mut s = raw(&up, b'a');
        assert_eq!(hear(&mut s), 9);
        put(&mut s, &v);
        assert_eq!(hear(&mut s), -2, "{v}");
        let mut n = [0; 4];
        s.read_exact(&mut n).expect("number");
        assert_eq!(i32::from_be_bytes(n), code, "{v}");
        up.board.look(|t| assert_eq!(t[0].now, Now::Failed(why)));
    }
}

#[test]
fn nonsense_ends_and_the_next_test_works() {
    let up = up();
    // Far too long, and nothing that could be read.
    for head in [u32::MAX, 1 << 20, 5] {
        let mut s = raw(&up, b'a');
        assert_eq!(hear(&mut s), 9);
        s.write_all(&head.to_be_bytes()).expect("send");
        s.write_all(b"hello").expect("send");
        assert_eq!(hear(&mut s), 11, "the server gives up");
        assert_eq!(hear(&mut s), 0);
    }
    // One that says nothing more, and one without a whole cookie: the next one waits for a few seconds only.
    let _quiet = raw(&up, b'b');
    let _short = TcpStream::connect(up.at).expect("connect");
    let mut half = raw(&up, b'c');
    assert_eq!(hear(&mut half), 9);
    put(&mut half, &json!({"tcp": true, "time": 1}));
    assert_eq!(hear(&mut half), 10);
    // A stream with another cookie is another client.
    let mut other = raw(&up, b'd');
    assert_eq!(hear(&mut other), -1);
    assert_eq!(hear(&mut half), 11, "no streams in time");
    std::thread::sleep(Duration::from_millis(1200));
    let plan = Plan {
        time: 1,
        ..Plan::tcp()
    };
    assert!(matches!(ask(up.at, plan).now, Now::Done { .. }));
}

/// Review R1, S17: the flood goes only to where the control connection comes from, and ends with it.
#[test]
fn reverse_udp_ends_with_the_control_connection() {
    let up = up();
    let mut s = raw(&up, b'a');
    assert_eq!(hear(&mut s), 9);
    put(
        &mut s,
        &json!({"udp": true, "reverse": true, "time": 20, "len": 100}),
    );
    assert_eq!(hear(&mut s), 10);
    let u = UdpSocket::bind("127.0.0.1:0").expect("socket");
    u.set_read_timeout(Some(Duration::from_millis(500)))
        .expect("limit");
    u.connect(up.at).expect("connect");
    let mut p = [0; 200];
    u.send(b"anything").expect("send");
    assert!(
        u.recv(&mut p).is_err(),
        "no answer to what is no first packet"
    );
    u.send(&0x3637_3839_u32.to_be_bytes()).expect("send");
    assert_eq!(u.recv(&mut p).expect("answer"), 4);
    assert_eq!(p[..4], 0x3938_3736_u32.to_be_bytes());
    assert_eq!(hear(&mut s), 1);
    assert_eq!(hear(&mut s), 2);
    assert_eq!(u.recv(&mut p).expect("data"), 100);
    drop(s);
    let began = Instant::now();
    while u.recv(&mut p).is_ok() {
        assert!(began.elapsed() < Duration::from_secs(5), "it goes on");
    }
    up.board
        .look(|t| assert_eq!(t[0].now, Now::Failed(Why::Gone)));
}

#[test]
fn the_client_says_why() {
    let plan = Plan {
        time: 1,
        ..Plan::tcp()
    };
    let l = std::net::TcpListener::bind("127.0.0.1:0").expect("port");
    let at = l.local_addr().expect("address");
    let told = |bytes: &'static [u8]| {
        let l = l.try_clone().expect("clone");
        let far = std::thread::spawn(move || {
            let (mut s, _) = l.accept().expect("client");
            s.read_exact(&mut [0; 37]).expect("cookie");
            s.write_all(bytes).expect("send");
            // Until it goes.
            let _ = s.read(&mut [0; 9]);
        });
        let t = ask(at, plan);
        far.join().expect("far side");
        t.now
    };
    assert_eq!(told(&[0xff]), Now::Failed(Why::Busy));
    assert_eq!(
        told(&[0xfe, 0, 0, 0, 13, 0, 0, 0, 0]),
        Now::Failed(Why::NotHere)
    );
    assert_eq!(
        told(&[0xfe, 0, 0, 0, 7, 0, 0, 0, 0]),
        Now::Failed(Why::Refused(7))
    );
    assert_eq!(told(b"SSH-2.0-x\r\n"), Now::Failed(Why::Protocol));
    drop(l);
    assert_eq!(ask(at, plan).now, Now::Failed(Why::NoConnection));
}

#[test]
fn a_test_can_be_stopped() {
    let up = up();
    let board = Arc::new(Board::default());
    let (tx, rx) = channel();
    let plan = Plan {
        time: 20,
        ..Plan::tcp()
    };
    let run = client::start(
        "127.0.0.1".into(),
        up.at.port(),
        plan,
        Arc::clone(&board),
        move || {
            let _ = tx.send(());
        },
    )
    .expect("start");
    while board.look(|t| t.front().is_none_or(|t| t.seconds.is_empty())) {
        rx.recv_timeout(Duration::from_secs(10)).expect("news");
    }
    run.stop();
    while rx.recv_timeout(Duration::from_secs(10)).is_ok() {}
    board.look(|t| assert_eq!(t[0].now, Now::Failed(Why::Stopped)));
}

/// Numbers from the far side are checked before anybody sees them.
#[test]
fn wild_numbers_are_no_result() {
    let plan = Plan::tcp();
    let one = |s: Value| sum(&json!({"streams": [s]}), &plan);
    let good = one(
        json!({"bytes": 1.25e10, "packets": 5, "errors": -1, "jitter": 0.001, "end_time": 10.02}),
    );
    let good = good.expect("result");
    assert_eq!(
        (good.bytes, good.packets, good.lost),
        (12_500_000_000, 5, 0)
    );
    assert_eq!((good.jitter_ms, good.seconds), (1.0, 10.02));
    for bad in [
        json!({}),
        json!({"bytes": -1}),
        json!({"bytes": 1e300}),
        json!({"bytes": "many"}),
    ] {
        assert_eq!(one(bad.clone()), None, "{bad}");
    }
    let odd =
        one(json!({"bytes": 8, "packets": 5, "errors": 50, "end_time": 1e9})).expect("result");
    assert_eq!((odd.lost, odd.seconds), (5, 10.0));
    assert_eq!(sum(&json!({"streams": []}), &plan), None);
    let many: Vec<_> = (0..17).map(|_| json!({"bytes": 1})).collect();
    assert_eq!(sum(&json!({"streams": many}), &plan), None);
    // What we write ourselves can be read, with iperf3's numbers for the streams.
    let own = [Sum {
        bytes: 5,
        seconds: 3.0,
        ..Sum::default()
    }; 3];
    let v = results(&own, true);
    assert_eq!(sum(&v, &plan).map(|s| s.bytes), Some(15));
    let ids: Vec<_> = (0..3).map(|i| v["streams"][i]["id"].as_u64()).collect();
    assert_eq!(ids, [Some(1), Some(3), Some(4)]);
}

#[test]
fn lost_and_late_packets() {
    let c = Count::default();
    let head = |number, sent| Head { sent, number };
    for (n, sent, came) in [
        (1, 0.0, 5.0),
        (2, 0.1, 5.1),
        (5, 0.2, 5.2),
        (4, 0.15, 5.2),
        (6, 0.3, 5.3),
    ] {
        c.came(100, head(n, sent), came);
    }
    c.came(100, head(u64::MAX, 0.0), 5.4);
    let mut m = Meter::new(0);
    m.counts.push(Arc::new(c));
    let s = m.second();
    assert_eq!((s.packets, s.lost, s.bytes), (6, 1, 600));
    let mut p = [0; 20];
    for long in [false, true] {
        let h = head(77, 1_700_000_000.25);
        h.write(&mut p, long);
        assert_eq!(Head::read(&p, long), Some(h));
    }
    assert_eq!(Head::read(&p[..11], false), None);
    assert_eq!(Head::read(&p[..15], true), None);
    // Both orders of bytes, new and old words.
    assert_eq!(hello_back(b"9876"), Some(*b"6789"));
    assert_eq!(hello_back(b"6789"), Some(*b"9876"));
    let old = 123_456_789_u32.to_le_bytes();
    assert_eq!(hello_back(&old), Some(987_654_321_u32.to_le_bytes()));
    assert_eq!(hello_back(b"987"), None);
}

#[tokio::test(start_paused = true)]
async fn a_rate_is_kept() {
    let (a, mut b) = tokio::io::duplex(1 << 20);
    let count = Arc::new(Count::default());
    let work = pour(a, noise(1000), 8_000_000, Arc::clone(&count));
    let read = async {
        let mut buf = vec![0; 1 << 16];
        while tokio::io::AsyncReadExt::read(&mut b, &mut buf)
            .await
            .is_ok()
        {}
    };
    tokio::select! {
        () = work => {}
        () = read => {}
        () = tokio::time::sleep(Duration::from_secs(10)) => {}
    }
    let mut m = Meter::new(0);
    m.counts.push(count);
    let bytes = m.second().bytes;
    assert!((9_900_000..10_100_000).contains(&bytes), "{bytes}");
}

/// Code review R1, C-M2: a neighbour in the same IPv6 network must not name somebody else as the one who gets the packets.
#[test]
fn packets_go_to_the_one_who_asked_and_to_no_neighbour() {
    let same = |a: &str, b: &str| {
        super::server::same(a.parse().expect("address"), b.parse().expect("address"))
    };
    assert!(same("2001:db8::1", "2001:db8::1"));
    assert!(!same("2001:db8::1", "2001:db8::2"));
    assert!(same("::ffff:192.0.2.1", "192.0.2.1"));
    assert!(!same("192.0.2.1", "192.0.2.2"));
}
