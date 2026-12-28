//! The server of one connection, with a stand-in for the process: when it starts, when it doesn't, when it ends.

use myxterm_x_server::*;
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
    sockets: Mutex<Sender<Socket>>,
    ends: Arc<AtomicUsize>,
    ended: AtomicBool,
}

impl Process for FakeProcess {
    fn duplicate(&self, socket: &Socket) -> std::io::Result<[u8; SOCKET_INFO]> {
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

fn serve_fake(kind: Kind, mut control: Socket, sockets: &Receiver<Socket>) {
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
    /// The lines with a button.
    offers: Arc<Mutex<Vec<NotStarted>>>,
    cards: Arc<AtomicUsize>,
    /// The next card's answer.
    yes: Arc<AtomicBool>,
}

/// With `ask` the person has typed something already.
fn set(kind: Kind, ask: Option<bool>) -> Set {
    let s = untouched(kind, ask);
    s.own.person_typed();
    s
}

fn untouched(kind: Kind, ask: Option<bool>) -> Set {
    let fake = Arc::new(Fake {
        kind,
        starts: AtomicUsize::new(0),
        ends: Arc::default(),
        gone: Mutex::new(None),
    });
    let said: Arc<Mutex<Vec<String>>> = Arc::default();
    let to = said.clone();
    let offers: Arc<Mutex<Vec<NotStarted>>> = Arc::default();
    let cards: Arc<AtomicUsize> = Arc::default();
    let yes = Arc::new(AtomicBool::new(ask == Some(true)));
    let (offered, shown, answer) = (offers.clone(), cards.clone(), yes.clone());
    let pane = Pane {
        ask: ask.map(|_| Ask {
            card: Box::new(move || {
                shown.fetch_add(1, Ordering::SeqCst);
                let yes = answer.load(Ordering::SeqCst);
                Box::pin(async move { yes })
            }),
            offer: Box::new(move |t| offered.lock().unwrap().push(t)),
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
    Set {
        own,
        fake,
        said,
        offers,
        cards,
        yes,
    }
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
    assert_eq!(s.cards.load(Ordering::SeqCst), 1, "no program asks twice");
    assert!(s.said.lock().unwrap().is_empty());
    let s = set(Kind::Right, Some(true));
    assert_eq!(s.program(REMOTE).await.0, Some(1));
}

/// Fable, round 3, B3: `dbus-launch` in a sign-in script brings up no card, and nothing is lost by it.
#[tokio::test(flavor = "multi_thread")]
async fn in_prod_a_program_before_the_first_key_is_refused_and_nothing_is_final() {
    let s = untouched(Kind::Right, Some(true));
    for _ in 0..3 {
        assert_eq!(s.program(REMOTE).await.0, Some(0));
    }
    assert_eq!((s.cards.load(Ordering::SeqCst), s.counts()), (0, (0, 0)));
    let lines = || (s.offers.lock().unwrap().len(), s.said.lock().unwrap().len());
    assert_eq!(lines(), (1, 0), "one line per connection");
    assert_eq!(*s.offers.lock().unwrap(), [NotStarted::Early]);
    s.own.person_typed();
    assert_eq!(s.program(REMOTE).await.0, Some(1));
    assert_eq!((s.cards.load(Ordering::SeqCst), s.counts()), (1, (1, 0)));
    assert_eq!(lines(), (1, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn without_prod_the_first_program_starts_it_before_any_key() {
    let s = untouched(Kind::Right, None);
    assert_eq!(s.program(REMOTE).await.0, Some(1));
    assert_eq!(s.counts(), (1, 0));
    assert!(s.offers.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_no_is_undone_by_the_line_and_never_by_itself() {
    let s = set(Kind::Right, Some(false));
    let cards = || s.cards.load(Ordering::SeqCst);
    for _ in 0..3 {
        assert_eq!(s.program(REMOTE).await.0, Some(0));
        s.own.person_typed();
    }
    assert_eq!((cards(), s.offers.lock().unwrap().len()), (1, 1));
    assert!(!s.own.start_by_hand().await, "the button only asks");
    assert_eq!(cards(), 2);
    assert_eq!(*s.offers.lock().unwrap(), [NotStarted::No; 2]);
    assert_eq!(s.program(REMOTE).await.0, Some(0));
    assert_eq!((cards(), s.counts()), (2, (0, 0)));
    s.yes.store(true, Ordering::SeqCst);
    assert!(s.own.start_by_hand().await);
    assert_eq!((cards(), s.counts()), (3, (1, 0)));
    assert_eq!(s.program(REMOTE).await.0, Some(1));
    assert!(s.own.start_by_hand().await, "it runs already");
    assert_eq!((cards(), s.counts()), (3, (1, 0)));
}

/// The button also works before the first key, and after the end of the connection it does nothing.
#[tokio::test(flavor = "multi_thread")]
async fn the_button_needs_no_key_and_does_nothing_after_the_end() {
    let s = untouched(Kind::Right, Some(true));
    assert!(s.own.start_by_hand().await);
    assert_eq!(s.program(REMOTE).await.0, Some(1));
    let s = untouched(Kind::Right, Some(true));
    s.own.end();
    assert!(!s.own.start_by_hand().await);
    assert_eq!(s.program(REMOTE).await.0, Some(0));
    assert_eq!((s.cards.load(Ordering::SeqCst), s.counts()), (0, (0, 0)));
    assert!(s.offers.lock().unwrap().is_empty(), "nothing to press");
}

#[tokio::test(flavor = "multi_thread")]
async fn it_says_whether_it_runs_and_how_many_programs_it_has() {
    let s = set(Kind::Right, None);
    let runs = s.own.running();
    assert_eq!((*runs.borrow(), s.own.programs()), (false, 0));
    let (first, far, task) = s.program(REMOTE).await;
    assert_eq!(first, Some(1));
    assert_eq!((*runs.borrow(), s.own.programs()), (true, 1));
    drop(far);
    let _ = task.await;
    assert_eq!((*runs.borrow(), s.own.programs()), (true, 0));
    s.own.end();
    assert!(!*runs.borrow());
    let s = set(Kind::Dies, None);
    assert_eq!(s.program(REMOTE).await.0, Some(0));
    assert!(!*s.own.running().borrow());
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
        ask: Some(Ask {
            card: Box::new(move || {
                at_the_question.lock().unwrap().as_ref().unwrap().end();
                Box::pin(async { true })
            }),
            offer: Box::new(|_| {}),
        }),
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
    new.person_typed();
    let s = Set {
        own: new,
        fake,
        ..untouched(Kind::Right, None)
    };
    assert_eq!(s.program(REMOTE).await.0, Some(0));
    assert_eq!(s.counts(), (0, 0));
    own.lock().unwrap().take();
}
