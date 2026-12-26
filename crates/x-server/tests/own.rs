//! The server of one connection, with a stand-in for the process: when it starts, when it doesn't, when it ends.

use myxterm_x_server::*;
use std::net::TcpStream as StdStream;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};
use tokio::sync::oneshot;
use tokio::time::timeout;
use zeroize::Zeroizing;

const REMOTE: [u8; 16] = [7; 16];

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Right,
    /// Offers a Limited client more than it may have.
    Trusts,
    Silent,
    /// Ends by itself before it is ready.
    Dies,
}

/// Plays the server: sockets come over a channel instead of being duplicated.
struct Fake {
    kind: Kind,
    starts: AtomicUsize,
    ends: Arc<AtomicUsize>,
    gone: Mutex<Option<oneshot::Sender<Option<String>>>>,
}

struct FakeProcess {
    sockets: Mutex<Sender<StdStream>>,
    ends: Arc<AtomicUsize>,
    ended: AtomicBool,
}

impl Process for FakeProcess {
    fn duplicate(&self, socket: &StdStream) -> std::io::Result<[u8; SOCKET_INFO]> {
        let _ = self.sockets.lock().unwrap().send(socket.try_clone()?);
        Ok([1; SOCKET_INFO])
    }
    fn end(&self) {
        if !self.ended.swap(true, Ordering::SeqCst) {
            self.ends.fetch_add(1, Ordering::SeqCst);
        }
    }
}

impl Launcher for Fake {
    fn launch(&self, l: &Launch) -> Result<Launched, String> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = channel();
        let (gone_tx, gone) = oneshot::channel();
        *self.gone.lock().unwrap() = Some(gone_tx);
        if self.kind == Kind::Dies {
            self.gone
                .lock()
                .unwrap()
                .take()
                .unwrap()
                .send(Some("it ended".into()))
                .unwrap();
        }
        let control = l.sockets.control.try_clone().unwrap();
        control.set_nonblocking(false).unwrap();
        let kind = self.kind;
        std::thread::spawn(move || serve_fake(kind, control, &rx));
        Ok(Launched {
            process: Arc::new(FakeProcess {
                sockets: Mutex::new(tx),
                ends: self.ends.clone(),
                ended: AtomicBool::new(false),
            }),
            gone,
        })
    }
}

fn serve_fake(kind: Kind, mut control: StdStream, sockets: &Receiver<StdStream>) {
    use std::io::{Read, Write};
    let mut record = [0u8; SOCKET_INFO];
    while control.read_exact(&mut record).is_ok() {
        if matches!(kind, Kind::Silent | Kind::Dies) {
            continue;
        }
        let Ok(mut s) = sockets.recv() else { return };
        let _ = control.write_all(&[1]);
        std::thread::spawn(move || {
            s.set_nonblocking(false).unwrap();
            let mut b = [0u8; 48];
            s.read_exact(&mut b).unwrap();
            s.write_all(&[1, 0, 11, 0, 0, 0, 0, 0]).unwrap();
            let mut q = [0u8; 4];
            while s.read_exact(&mut q).is_ok() {
                let mut names: Vec<&str> = vec!["BIG-REQUESTS", "XC-MISC"];
                if kind == Kind::Trusts {
                    names.push("RENDER");
                }
                let mut list = Vec::new();
                for n in &names {
                    list.push(n.len() as u8);
                    list.extend(n.as_bytes());
                }
                list.resize(list.len().next_multiple_of(4), 0);
                let mut r = vec![0u8; 32];
                r[0] = 1;
                r[1] = names.len() as u8;
                r[4] = (list.len() / 4) as u8;
                r.extend(list);
                s.write_all(&r).unwrap();
            }
        });
    }
}

struct Set {
    own: Arc<Own>,
    fake: Arc<Fake>,
    said: Arc<Mutex<Vec<String>>>,
}

fn set(kind: Kind, ask: Option<bool>) -> Set {
    let fake = Arc::new(Fake {
        kind,
        starts: AtomicUsize::new(0),
        ends: Arc::default(),
        gone: Mutex::new(None),
    });
    let said: Arc<Mutex<Vec<String>>> = Arc::default();
    let to = said.clone();
    let pane = Pane {
        ask: ask.map(|yes| -> Box<dyn Fn() -> Answer + Send + Sync> {
            Box::new(move || Box::pin(async move { yes }))
        }),
        say: Box::new(move |t| to.lock().unwrap().push(t)),
    };
    let own = Own::new(
        Mode::Limited,
        Mark::new("web01", false),
        Zeroizing::new([9; 16]),
        fake.clone(),
        pane,
    );
    Set { own, fake, said }
}

impl Set {
    /// A remote program that shows `cookie`; its first answered byte (0 refused, 1 let in), `None`: closed.
    async fn program(
        &self,
        cookie: [u8; 16],
    ) -> (Option<u8>, DuplexStream, tokio::task::JoinHandle<Outcome>) {
        let (mut far, near) = duplex(4096);
        let own = self.own.clone();
        let task =
            tokio::spawn(async move { own.serve(near, &Zeroizing::new(REMOTE), || {}).await });
        let mut p = vec![b'l', 0, 11, 0, 0, 0, 18, 0, 16, 0, 0, 0];
        p.extend(b"MIT-MAGIC-COOKIE-1\0\0");
        p.extend(cookie);
        far.write_all(&p).await.unwrap();
        let first = timeout(Duration::from_secs(20), far.read_u8())
            .await
            .expect("an answer");
        (first.ok(), far, task)
    }
    fn counts(&self) -> (usize, usize) {
        (
            self.fake.starts.load(Ordering::SeqCst),
            self.fake.ends.load(Ordering::SeqCst),
        )
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn it_starts_at_the_first_right_cookie_and_only_once() {
    let s = set(Kind::Right, None);
    assert_eq!(s.program([0; 16]).await.0, Some(0));
    assert_eq!(s.counts(), (0, 0), "a wrong cookie starts nothing");
    let (a, b, c) = tokio::join!(s.program(REMOTE), s.program(REMOTE), s.program(REMOTE));
    for (first, ..) in [&a, &b, &c] {
        assert_eq!(*first, Some(1));
    }
    assert_eq!(s.counts(), (1, 0));
    drop(a); // the last program may go: the server stays for the next one
    s.own.end();
    assert_eq!(s.counts(), (1, 1));
    assert_eq!(s.program(REMOTE).await.0, Some(0), "never started again");
    assert_eq!(s.counts(), (1, 1));
    assert!(
        s.said.lock().unwrap().is_empty(),
        "the end of a connection says nothing"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_trusts_limited_programs_is_ended() {
    let s = set(Kind::Trusts, None);
    assert_eq!(s.program(REMOTE).await.0, Some(0));
    assert_eq!(s.program(REMOTE).await.0, Some(0));
    assert_eq!(s.counts(), (1, 1), "and there is no second try");
    assert_eq!(s.said.lock().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn prod_starts_nothing_without_a_yes() {
    let s = set(Kind::Right, Some(false));
    assert_eq!(s.program(REMOTE).await.0, Some(0));
    assert_eq!(s.program(REMOTE).await.0, Some(0));
    assert_eq!(s.counts(), (0, 0));
    assert_eq!(s.said.lock().unwrap().len(), 1, "asked once per connection");
    let s = set(Kind::Right, Some(true));
    assert_eq!(s.program(REMOTE).await.0, Some(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_dies_is_reported_once_and_not_restarted() {
    let s = set(Kind::Dies, None);
    assert_eq!(s.program(REMOTE).await.0, Some(0));
    assert_eq!(*s.said.lock().unwrap(), ["it ended"]);
    let s = set(Kind::Right, None);
    let (first, _far, _task) = s.program(REMOTE).await;
    assert_eq!(first, Some(1));
    s.fake
        .gone
        .lock()
        .unwrap()
        .take()
        .unwrap()
        .send(None)
        .unwrap();
    for _ in 0..100 {
        if !s.said.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(s.said.lock().unwrap()[0].contains("stopped"));
    assert_eq!(s.program(REMOTE).await.0, Some(0));
    assert_eq!(s.fake.starts.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_end_of_the_connection_ends_a_server_that_is_still_starting() {
    let s = set(Kind::Silent, None);
    let own = s.own.clone();
    let (_far, near) = {
        let (mut far, near) = duplex(4096);
        let mut p = vec![b'l', 0, 11, 0, 0, 0, 18, 0, 16, 0, 0, 0];
        p.extend(b"MIT-MAGIC-COOKIE-1\0\0");
        p.extend(REMOTE);
        far.write_all(&p).await.unwrap();
        (far, near)
    };
    let task = tokio::spawn(async move { own.serve(near, &Zeroizing::new(REMOTE), || {}).await });
    while s.fake.starts.load(Ordering::SeqCst) == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    task.abort(); // what a revoked grant does to its channels
    let _ = task.await;
    s.own.end();
    assert_eq!(s.counts(), (1, 1));
}

/// Gate R2, M6. In a file's own test process the other tests' servers would be ended as well, so this one runs alone:
/// see [`end_all_child`].
#[test]
fn a_stop_ends_every_running_server() {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "end_all_child", "--ignored", "--nocapture"])
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && said.contains("1 passed"), "{said}");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "ends every server of its process, started by a_stop_ends_every_running_server"]
async fn end_all_child() {
    let (a, b, idle) = (
        set(Kind::Right, None),
        set(Kind::Right, None),
        set(Kind::Right, None),
    );
    let (one, _far, _task) = a.program(REMOTE).await;
    let (two, _far2, _task2) = b.program(REMOTE).await;
    assert_eq!((one, two), (Some(1), Some(1)));
    end_all("stopped by a notice");
    for s in [&a, &b] {
        assert_eq!(s.counts(), (1, 1));
        assert_eq!(*s.said.lock().unwrap(), ["stopped by a notice"]);
        assert_eq!(s.program(REMOTE).await.0, Some(0));
        assert_eq!(s.counts(), (1, 1), "none of them starts again");
    }
    assert_eq!(idle.program(REMOTE).await.0, Some(0));
    assert_eq!(idle.counts(), (0, 0));
}

/// Gate R2, SHOULD 5: the connection ends while the question is on the screen, and then somebody says yes.
#[tokio::test(flavor = "multi_thread")]
async fn a_yes_after_the_end_of_the_connection_starts_nothing() {
    let fake = Arc::new(Fake {
        kind: Kind::Right,
        starts: AtomicUsize::new(0),
        ends: Arc::default(),
        gone: Mutex::new(None),
    });
    let own: Arc<Mutex<Option<Arc<Own>>>> = Arc::default();
    let at_the_question = own.clone();
    let pane = Pane {
        ask: Some(Box::new(move || {
            at_the_question.lock().unwrap().as_ref().unwrap().end();
            Box::pin(async { true })
        })),
        say: Box::new(|_| {}),
    };
    let new = Own::new(
        Mode::Limited,
        Mark::new("web01", true),
        Zeroizing::new([9; 16]),
        fake.clone(),
        pane,
    );
    *own.lock().unwrap() = Some(new.clone());
    let s = Set {
        own: new,
        fake,
        said: Arc::default(),
    };
    assert_eq!(s.program(REMOTE).await.0, Some(0));
    assert_eq!(s.counts(), (0, 0));
    own.lock().unwrap().take();
}
