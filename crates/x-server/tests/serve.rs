//! Real sockets for the pair, in-memory streams for the remote side, a stand-in for the server process.

use myxterm_x_server::*;
use std::net::TcpStream as StdStream;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};
use tokio::time::{Instant, sleep, timeout};
use zeroize::Zeroizing;

const REMOTE: [u8; 16] = [7; 16];
const INNER: [u8; 16] = [9; 16];

/// Takes every connection, checks the inner cookie, then echoes.
struct Echo {
    cookie: Cookie,
    answer: Result<(), HandInError>,
    taken: AtomicUsize,
    seen: Arc<Mutex<Vec<u8>>>,
    ended: Mutex<Option<&'static str>>,
}

fn echo(answer: Result<(), HandInError>) -> Arc<Echo> {
    Arc::new(Echo {
        cookie: Zeroizing::new(INNER),
        answer,
        taken: AtomicUsize::new(0),
        seen: Arc::default(),
        ended: Mutex::new(None),
    })
}

impl Server for Echo {
    fn cookie(&self) -> &Cookie {
        &self.cookie
    }
    async fn hand_in(&self, end: StdStream) -> Result<(), HandInError> {
        self.answer?;
        self.taken.fetch_add(1, Ordering::SeqCst);
        let seen = self.seen.clone();
        let mut s = tokio::net::TcpStream::from_std(end).unwrap();
        tokio::spawn(async move {
            let mut head = [0u8; 48];
            if s.read_exact(&mut head).await.is_ok() {
                *seen.lock().unwrap() = head.to_vec();
                let (mut r, mut w) = s.split();
                let _ = tokio::io::copy(&mut r, &mut w).await;
            }
        });
        Ok(())
    }
    fn end(&self, why: &'static str) {
        *self.ended.lock().unwrap() = Some(why);
    }
}

fn setup(order: u8, name: &[u8], cookie: &[u8]) -> Vec<u8> {
    let pad = |v: &mut Vec<u8>| v.resize(v.len().next_multiple_of(4), 0);
    let mut p = vec![order, 0, 11, 0, 0, 0];
    p.extend((name.len() as u16).to_le_bytes());
    p.extend((cookie.len() as u16).to_le_bytes());
    p.extend([0, 0]);
    p.extend(name);
    pad(&mut p);
    p.extend(cookie);
    pad(&mut p);
    p
}

fn good() -> Vec<u8> {
    setup(b'l', b"MIT-MAGIC-COOKIE-1", &REMOTE)
}

struct Run {
    far: DuplexStream,
    task: tokio::task::JoinHandle<Outcome>,
}

fn start(server: &Arc<Echo>, gate: &Arc<Gate>) -> Run {
    let (far, near) = duplex(4096);
    let (server, gate) = (server.clone(), gate.clone());
    let task =
        tokio::spawn(async move { serve(near, &Zeroizing::new(REMOTE), &*server, &gate).await });
    Run { far, task }
}

#[tokio::test]
async fn the_right_cookie_gets_in_and_is_swapped() {
    let (s, g) = (echo(Ok(())), Arc::new(Gate::default()));
    let mut r = start(&s, &g);
    r.far.write_all(&good()).await.unwrap();
    r.far.write_all(b"hello").await.unwrap();
    let mut b = [0u8; 5];
    r.far.read_exact(&mut b).await.unwrap();
    assert_eq!(&b, b"hello");
    assert_eq!(g.count(), (0, 1));
    r.far.shutdown().await.unwrap(); // a half-close is passed on, the answer still comes back
    let mut rest = Vec::new();
    r.far.read_to_end(&mut rest).await.unwrap();
    assert_eq!(r.task.await.unwrap(), Outcome::Served);
    assert_eq!(g.count(), (0, 0));
    let seen = s.seen.lock().unwrap().clone();
    assert_eq!(seen[32..], INNER);
    assert!(!seen.windows(16).any(|w| w == REMOTE));
}

#[tokio::test]
async fn everything_else_is_refused_and_never_reaches_the_server() {
    let (s, g) = (echo(Ok(())), Arc::new(Gate::default()));
    let name = b"MIT-MAGIC-COOKIE-1";
    let mut one_bit = REMOTE;
    one_bit[15] ^= 1;
    for p in [
        setup(b'l', b"", b""),
        setup(b'l', name, &[0; 16]),
        setup(b'l', name, &one_bit),
        setup(b'l', name, &INNER),
        setup(b'l', name, &REMOTE[..8]),
        setup(b'l', name, &[7; 17]),
        setup(b'l', b"MIT-MAGIC-COOKIE-2", &REMOTE),
        setup(b'l', b"XC-QUERY-SECURITY-1", &REMOTE),
    ] {
        let mut r = start(&s, &g);
        r.far.write_all(&p).await.unwrap();
        let mut a = Vec::new();
        r.far.read_to_end(&mut a).await.unwrap();
        assert_eq!(a[0], 0);
        assert_eq!(&a[8..8 + usize::from(a[1])], b"MyXterm: no valid cookie");
        assert!(matches!(r.task.await.unwrap(), Outcome::Refused(_)));
    }
    let mut r = start(&s, &g);
    r.far.write_all(&setup(b'B', name, &REMOTE)).await.unwrap();
    let mut a = Vec::new();
    r.far.read_to_end(&mut a).await.unwrap();
    assert_eq!(a[2..4], [0, 11]); // in the client's byte order
    assert_eq!(s.taken.load(Ordering::SeqCst), 0);
    assert_eq!(g.count(), (0, 0));
}

#[tokio::test]
async fn clients_that_stay_never_lock_the_right_one_out() {
    let (s, g) = (echo(Ok(())), Arc::new(Gate::default()));
    let mut stay = Vec::new();
    for i in 0..200 {
        let mut r = start(&s, &g);
        let p = setup(b'l', b"MIT-MAGIC-COOKIE-1", &[0; 16]);
        match i % 3 {
            0 => {}
            1 => r.far.write_all(&good()[..30]).await.unwrap(),
            _ => r.far.write_all(&p).await.unwrap(),
        }
        stay.push(r);
    }
    sleep(Duration::from_millis(50)).await;
    assert!(g.count().0 <= PENDING);
    let mut r = start(&s, &g);
    r.far.write_all(&good()).await.unwrap();
    r.far.write_all(b"x").await.unwrap();
    timeout(Duration::from_secs(1), r.far.read_u8())
        .await
        .expect("the right cookie waited")
        .unwrap();
    let t = Instant::now();
    for r in stay {
        timeout(CLIENT_TIME + Duration::from_secs(1), r.task)
            .await
            .expect("still there")
            .unwrap();
    }
    assert!(t.elapsed() < CLIENT_TIME + Duration::from_secs(1));
    assert_eq!(g.count(), (0, 1));
}

#[tokio::test(start_paused = true)]
async fn one_deadline_for_the_whole_check() {
    let (s, g) = (echo(Ok(())), Arc::new(Gate::default()));
    let mut r = start(&s, &g);
    let t = Instant::now();
    for b in good() {
        if r.far.write_all(&[b]).await.is_err() {
            break;
        }
        sleep(Duration::from_millis(200)).await;
    }
    assert!(matches!(r.task.await.unwrap(), Outcome::Refused("")));
    assert!(t.elapsed() < CLIENT_TIME + Duration::from_millis(400));
    assert_eq!(s.taken.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn no_more_than_the_cap_and_places_come_back() {
    let (s, g) = (echo(Ok(())), Arc::new(Gate::default()));
    let mut held = Vec::new();
    for _ in 0..LIVE {
        let mut r = start(&s, &g);
        r.far.write_all(&good()).await.unwrap();
        r.far.write_all(b"x").await.unwrap();
        r.far.read_u8().await.unwrap();
        held.push(r);
    }
    let mut r = start(&s, &g);
    r.far.write_all(&good()).await.unwrap();
    assert_eq!(r.far.read_u8().await.unwrap(), 0);
    assert!(matches!(r.task.await.unwrap(), Outcome::Refused(_)));
    for r in held {
        r.task.abort(); // dropped in the middle: the places come back too
        let _ = r.task.await;
    }
    assert_eq!(g.count(), (0, 0));
}

#[tokio::test]
async fn a_server_that_breaks_the_rules_is_ended() {
    let g = Arc::new(Gate::default());
    for (answer, ended) in [(HandInError::Broken, true), (HandInError::Refused, false)] {
        let s = echo(Err(answer));
        let mut r = start(&s, &g);
        r.far.write_all(&good()).await.unwrap();
        let o = r.task.await.unwrap();
        assert_eq!(o == Outcome::NoServer, ended);
        assert_eq!(s.ended.lock().unwrap().is_some(), ended);
    }
}

#[tokio::test(start_paused = true)]
async fn the_answer_has_a_time_limit_and_only_two_values() {
    for (byte, want) in [
        (Some(1), Ok(())),
        (Some(0), Err(HandInError::Refused)),
        (Some(7), Err(HandInError::Broken)),
        (None, Err(HandInError::Broken)),
    ] {
        let (mut far, near) = duplex(4096);
        let mut c = Control::new(near);
        let peer = tokio::spawn(async move {
            let mut b = [0u8; SOCKET_INFO];
            far.read_exact(&mut b).await.unwrap();
            if let Some(b) = byte {
                far.write_u8(b).await.unwrap();
            }
            sleep(Duration::from_secs(60)).await;
        });
        let t = Instant::now();
        assert_eq!(c.send(&[1; SOCKET_INFO]).await, want);
        assert!(t.elapsed() <= ANSWER_TIME + Duration::from_millis(10));
        if want == Err(HandInError::Broken) {
            assert_eq!(c.send(&[1; SOCKET_INFO]).await, want); // never used again
        }
        peer.abort();
    }
}

#[tokio::test]
async fn the_pair_is_one_connection() {
    let (mut a, b) = checked_pair().await.unwrap();
    assert_eq!(a.local_addr().unwrap(), b.peer_addr().unwrap());
    let mut b = tokio::net::TcpStream::from_std(b).unwrap();
    a.write_all(b"ok").await.unwrap();
    let mut r = [0u8; 2];
    b.read_exact(&mut r).await.unwrap();
    assert_eq!(&r, b"ok");
}

async fn mode_check(names: &'static [&'static str], mode: Mode) -> bool {
    let (mut far, mut near) = duplex(65536);
    tokio::spawn(async move {
        let mut b = [0u8; 48];
        far.read_exact(&mut b).await.unwrap();
        assert_eq!(b[32..], INNER);
        far.write_all(&[1, 0, 11, 0, 0, 0, 2, 0]).await.unwrap();
        far.write_all(&[0; 8]).await.unwrap();
        far.read_exact(&mut b[..4]).await.unwrap();
        assert_eq!(b[..4], [99, 0, 1, 0]);
        let mut list = Vec::new();
        for n in names {
            list.push(n.len() as u8);
            list.extend(n.as_bytes());
        }
        list.resize(list.len().next_multiple_of(4), 0);
        let mut r = [0u8; 32];
        r[0] = 1;
        r[1] = names.len() as u8;
        r[4] = (list.len() / 4) as u8;
        far.write_all(&r).await.unwrap();
        far.write_all(&list).await.unwrap();
        let _ = far.read_u8().await;
    });
    verify_mode(&mut near, &Zeroizing::new(INNER), mode, ANSWER_TIME).await
}

#[tokio::test]
async fn a_limited_server_must_really_be_limited() {
    assert!(mode_check(&["BIG-REQUESTS", "XC-MISC"], Mode::Limited).await);
    // What the build before the fix answered: its "limited" clients were trusted.
    assert!(
        !mode_check(
            &["BIG-REQUESTS", "XC-MISC", "RENDER", "SECURITY"],
            Mode::Limited
        )
        .await
    );
    assert!(!mode_check(&["BIG-REQUESTS"], Mode::Limited).await);
    assert!(mode_check(&["BIG-REQUESTS", "XC-MISC", "RENDER"], Mode::Full).await);
    assert!(!mode_check(&["BIG-REQUESTS", "XC-MISC"], Mode::Full).await);
    assert!(!mode_check(&["RENDER", "XTEST"], Mode::Full).await);
}

#[test]
fn the_start_block_is_what_the_server_reads() {
    let c = Zeroizing::new(INNER);
    let s = [[5u8; SOCKET_INFO]; 5];
    let m = Mark::new("web01", false);
    let b = start_block(Mode::Limited, &c, &m, &s, b"xkm").unwrap();
    assert_eq!(b.len(), START_SIZE + 3);
    assert_eq!(START_SIZE, 3304); // sizeof(HandedStart) in the server's handed.c
    assert_eq!(&b[..4], b"MHX3");
    assert_eq!(b[8..16], [1, 0, 0, 0, 3, 0, 0, 0]);
    assert_eq!(b[16..20], SERVER_BUILD.to_le_bytes());
    assert_eq!(b[20..36], INNER);
    assert_eq!(b[36..40], [b'w', 0, b'e', 0]);
    assert_eq!(b[162..164], [0, 0]); // the mark always ends
    assert_eq!(b[164], 5);
    assert!(start_block(Mode::Full, &c, &m, &s, b"").is_none());
    assert!(start_block(Mode::Full, &c, &m, &s, &vec![0; KEYMAP_MAX + 1]).is_none());
}

#[test]
fn the_log_is_bounded_and_harmless() {
    let mut t = LogText::default();
    let l = t.feed(b"\x1b]0;x\x07\x9b31m ok\r\n\n").unwrap();
    assert_eq!(l, ["?]0;x??31m ok"]);
    let mut all = 0;
    while let Some(l) = t.feed(&[b'a'; 5000]) {
        all += l.len();
    }
    assert_eq!(all, 0); // one endless line is never shown and never grows
    let mut t = LogText::default();
    let l = t.feed(&[&[b'a'; 999][..], b"\n"].concat()).unwrap();
    assert_eq!(l[0].len(), 200);
}
