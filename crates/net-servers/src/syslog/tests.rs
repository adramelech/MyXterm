//! The receiver over real sockets of this computer.

use super::*;
use crate::{Clients, Common, End, Run, clients::Net};
use std::io::Write as _;
use std::net::{Ipv4Addr, SocketAddr, TcpStream, UdpSocket};
use std::sync::mpsc::{Receiver, channel};
use std::time::Instant;

const HOME: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

struct Up {
    run: Run,
    events: Receiver<Event>,
    store: Arc<Store>,
    udp: SocketAddr,
    tcp: SocketAddr,
}

fn up(clients: &str, file: Option<PathBuf>) -> Up {
    let own = Net {
        addr: HOME,
        prefix: 8,
    };
    let common = Common {
        ip: HOME,
        card: "lo0".into(),
        clients: Clients::parse(clients, own, false).expect("clients"),
        stop_after: None,
    };
    let store = Arc::new(Store::default());
    let syslog = Syslog {
        port: 0,
        udp: true,
        tcp: true,
        store: Arc::clone(&store),
        file,
    };
    let (tx, events) = channel();
    let run = crate::start(
        common,
        || Ok(vec![Box::new(syslog)]),
        move |e| {
            let _ = tx.send(e);
        },
    )
    .expect("thread");
    let at = match events.recv_timeout(Duration::from_secs(20)) {
        Ok(Event::Listening(at)) => at,
        other => panic!("{other:?}"),
    };
    Up {
        run,
        events,
        store,
        udp: at[0].addr,
        tcp: at[1].addr,
    }
}

impl Up {
    fn until(&self, came: u64) -> Vec<Arc<Message>> {
        let end = Instant::now() + Duration::from_secs(20);
        while self.store.counts().came < came {
            assert!(Instant::now() < end, "{:?}", self.store.counts());
            std::thread::sleep(Duration::from_millis(5));
        }
        self.store.news(None, &Filter::default()).messages
    }
}

#[test]
fn messages_come_both_ways_and_nobody_gets_an_answer() {
    let dir = tempfile::tempdir().expect("folder");
    let file = dir.path().join("net.log");
    let up = up("", Some(file.clone()));
    let c = UdpSocket::bind((HOME, 0)).expect("socket");
    c.send_to(
        b"<189>45: *Mar  1 00:46:01.123: %LINK-3-UPDOWN: Gi0/1 down",
        up.udp,
    )
    .expect("send");
    up.until(1);
    let mut s = TcpStream::connect(up.tcp).expect("connect");
    s.write_all(b"5 <1>ab<2>line\n<3>no end").expect("send");
    up.until(3);
    s.shutdown(std::net::Shutdown::Write).expect("end");
    let all = up.until(4);
    let texts: Vec<_> = all.iter().map(|m| m.text()).collect();
    assert_eq!(texts, ["Gi0/1 down", "ab", "line", "no end"]);
    assert_eq!(all[0].program(), "%LINK-3-UPDOWN");
    c.set_read_timeout(Some(Duration::from_millis(300)))
        .expect("time-out");
    assert!(c.recv_from(&mut [0; 100]).is_err());
    let mut back = Vec::new();
    std::io::Read::read_to_end(&mut s, &mut back).expect("closed");
    assert!(back.is_empty());
    let end = Instant::now() + Duration::from_secs(20);
    while std::fs::read_to_string(&file)
        .expect("file")
        .lines()
        .count()
        < 4
    {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A flood fills neither the page's queue nor the memory, and Stop still works.
#[test]
fn a_flood_of_messages_leaves_the_page_in_peace() {
    let up = up("", None);
    let c = UdpSocket::bind((HOME, 0)).expect("socket");
    let mut s = TcpStream::connect(up.tcp).expect("connect");
    let began = Instant::now();
    let line = [&[b'x'; 200][..], b"\n"].concat().repeat(100);
    for i in 0..300 {
        for _ in 0..50 {
            let _ = c.send_to(format!("<11>flood {i}").as_bytes(), up.udp);
        }
        s.write_all(&line).expect("send");
    }
    up.until(30_000);
    up.run.stop();
    let mut fresh = 0;
    loop {
        match up
            .events
            .recv_timeout(Duration::from_secs(20))
            .expect("an end")
        {
            Event::Fresh => fresh += 1,
            Event::Ended(e) => break assert_eq!(e, End::Stopped),
            e => panic!("{e:?}"),
        }
    }
    let quarters = began.elapsed().as_millis() / 250;
    assert!(fresh > 0 && fresh <= quarters + 2, "{fresh} in {quarters}");
}

#[test]
fn a_stranger_is_not_heard() {
    let up = up("192.0.2.0/24", None);
    let c = UdpSocket::bind((HOME, 0)).expect("socket");
    c.send_to(b"<11>lie", up.udp).expect("send");
    let mut s = TcpStream::connect(up.tcp).expect("connect");
    let _ = s.write_all(b"<11>lie\n");
    for _ in 0..2 {
        match up.events.recv_timeout(Duration::from_secs(20)) {
            Ok(Event::Transfer(t)) => {
                assert_eq!((t.kind, t.client), (Kind::Syslog, HOME));
            }
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(up.store.counts().came, 0);
}
