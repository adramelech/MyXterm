use super::*;
use myxterm_local_endpoint::Lock;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

fn ask(names: &[&str]) -> Request {
    Request {
        open: names.iter().map(|n| Item::Session(n.to_string())).collect(),
        drop_terminal: false,
        links: Vec::new(),
    }
}

fn up(dir: &Path) -> (Listening, Arc<Gate>, Receiver<Request>) {
    let gate = Arc::new(Gate::default());
    let (tx, rx) = channel();
    let lock = Lock::try_acquire(dir, LOCK_FILE).unwrap();
    let l = listen(dir, lock, gate.clone(), move |r| tx.send(r).unwrap()).unwrap();
    (l, gate, rx)
}

/// The answer, from an instance that is there.
fn send(dir: &Path, r: &Request) -> Outcome {
    super::send(dir, r).expect("an instance holds the lock")
}

const SOON: Duration = Duration::from_secs(10);

#[test]
fn a_request_reaches_the_running_one_until_it_quits() {
    let d = tempfile::tempdir().unwrap();
    let (l, gate, rx) = up(d.path());
    // It may still be starting: the client tries again until it listens.
    let r = Request {
        open: vec![
            Item::Session("Lab/web \u{44f} 01".into()),
            Item::Workspace("Night shift".into()),
        ],
        drop_terminal: false,
        links: Vec::new(),
    };
    assert_eq!(send(d.path(), &r), Outcome::Sent);
    assert_eq!(rx.recv_timeout(SOON).unwrap(), r);
    // Nothing the app hasn't dealt with piles up.
    for _ in 1..MAX_WAITING {
        assert_eq!(send(d.path(), &ask(&["a"])), Outcome::Sent);
    }
    assert_eq!(
        send(d.path(), &ask(&["a"])),
        Outcome::Refused(Refusal::Busy)
    );
    gate.done();
    assert_eq!(send(d.path(), &ask(&["a"])), Outcome::Sent);
    assert_eq!(rx.try_iter().count(), MAX_WAITING);
    gate.quit();
    assert_eq!(
        send(d.path(), &ask(&["a"])),
        Outcome::Refused(Refusal::Quitting)
    );
    assert_eq!(rx.try_iter().count(), 0);
    // Review R2 M1: closing takes a while (logs, an update); nobody starts beside it.
    l.refuse();
    assert!(Lock::try_acquire(d.path(), LOCK_FILE).unwrap().is_none());
    assert_eq!(
        send(d.path(), &ask(&["a"])),
        Outcome::Refused(Refusal::Quitting)
    );
    drop(l);
    #[cfg(unix)]
    assert!(!socket_path(d.path()).unwrap().exists());
    assert!(Lock::try_acquire(d.path(), LOCK_FILE).unwrap().is_some());
}

#[test]
fn with_nobody_there_the_asking_one_is_the_instance() {
    let d = tempfile::tempdir().unwrap();
    let lock = super::send(d.path(), &ask(&["a"])).expect_err("nobody");
    assert!(Lock::try_acquire(d.path(), LOCK_FILE).unwrap().is_none());
    // It ends while another one asks: that one is next.
    let p = d.path().to_owned();
    let t = std::thread::spawn(move || super::send(&p, &ask(&["b"])).is_err());
    std::thread::sleep(Duration::from_millis(200));
    drop(lock);
    assert!(t.join().unwrap());
}

#[test]
fn the_next_instance_takes_over() {
    for _ in 0..20 {
        let d = tempfile::tempdir().unwrap();
        let (first, _g, rx1) = up(d.path());
        let (_second, _g, rx2) = up(d.path());
        assert_eq!(send(d.path(), &ask(&["a"])), Outcome::Sent);
        assert_eq!(rx1.recv_timeout(SOON).unwrap(), ask(&["a"]));
        drop(first);
        // The asking one can win the lock first; it lets go here.
        while super::send(d.path(), &ask(&["b"])).is_err() {}
        assert_eq!(rx2.recv_timeout(SOON).unwrap(), ask(&["b"]));
    }
}

#[test]
fn limits_hold_on_both_sides() {
    let bad = [
        ask(&[]),
        ask(&[" "]),
        ask(&["a\nb"]),
        ask(&["a\0"]),
        ask(&[&"x".repeat(MAX_NAME + 1)]),
        ask(&["a"; MAX_NAMES + 1]),
    ];
    let d = tempfile::tempdir().unwrap();
    let (_l, _g, rx) = up(d.path());
    for r in &bad {
        assert!(!r.is_valid());
        assert_eq!(send(d.path(), r), Outcome::Refused(Refusal::Bad));
    }
    // The longest valid request fits its frame, escapes included.
    let most = ask(&vec!["\"".repeat(MAX_NAME).as_str(); MAX_NAMES]);
    assert!(serde_json::to_vec(&most).unwrap().len() <= MAX_BODY);
    assert_eq!(send(d.path(), &most), Outcome::Sent);
    assert_eq!(rx.recv_timeout(SOON).unwrap(), most);
}

/// TERM-101: the drop-down terminal needs no name, and a request without it is written as before, so an older MyXterm
/// goes on reading it.
#[test]
fn the_drop_down_terminal_is_a_request_of_its_own() {
    let d = tempfile::tempdir().unwrap();
    let (_l, _g, rx) = up(d.path());
    let r = Request {
        open: Vec::new(),
        drop_terminal: true,
        links: Vec::new(),
    };
    assert_eq!(send(d.path(), &r), Outcome::Sent);
    assert_eq!(rx.recv_timeout(SOON).unwrap(), r);
    // SESS-004: a link, or the news that one couldn't be read.
    let link = |l: &str| Request {
        open: Vec::new(),
        drop_terminal: false,
        links: vec![l.into()],
    };
    for l in ["ssh://ops@web.example:22", ""] {
        assert_eq!(send(d.path(), &link(l)), Outcome::Sent);
        assert_eq!(rx.recv_timeout(SOON).unwrap(), link(l));
    }
    assert!(!link("ssh://a\nb").is_valid());
    let old = serde_json::to_string(&ask(&["a"])).unwrap();
    assert_eq!(old, r#"{"open":[{"session":"a"}]}"#);
    assert_eq!(serde_json::from_str::<Request>(&old).unwrap(), ask(&["a"]));
}

#[cfg(unix)]
mod raw {
    use super::*;
    use std::os::unix::net::UnixStream;

    fn say(dir: &Path, bytes: &[u8]) -> Vec<u8> {
        let p = socket_path(dir).unwrap();
        let mut s = loop {
            match UnixStream::connect(&p) {
                Ok(s) => break s,
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        };
        s.write_all(bytes).unwrap();
        s.shutdown(std::net::Shutdown::Write).unwrap();
        let mut out = Vec::new();
        let _ = s.read_to_end(&mut out);
        out
    }

    fn frame(version: u8, body: &[u8]) -> Vec<u8> {
        let mut f = MAGIC.to_vec();
        f.push(version);
        f.extend((body.len() as u32).to_le_bytes());
        f.extend(body);
        f
    }

    #[test]
    fn a_newer_client_is_understood_and_rubbish_is_not_answered() {
        let d = tempfile::tempdir().unwrap();
        let (_l, _g, rx) = up(d.path());
        let ok = [&MAGIC[..], &[TAKEN]].concat();
        let no = |r: Refusal| [&MAGIC[..], &[code(r)]].concat();
        // A field this version doesn't know.
        let newer = br#"{"open":[{"session":"a"}],"later":1}"#;
        assert_eq!(say(d.path(), &frame(1, newer)), ok);
        assert_eq!(rx.recv_timeout(SOON).unwrap(), ask(&["a"]));
        assert_eq!(say(d.path(), &frame(2, newer)), no(Refusal::Version));
        for body in [
            &b"{"[..],
            br#"{"open":[]}"#,
            br#"{"open":[{"session":" "}]}"#,
        ] {
            assert_eq!(say(d.path(), &frame(1, body)), no(Refusal::Bad));
        }
        // Something to open that this version doesn't know.
        for body in [&br#"{"open":[{"host":"a"}]}"#[..], br#"{"open":["a"]}"#] {
            assert_eq!(say(d.path(), &frame(1, body)), no(Refusal::Version));
        }
        let mut huge = frame(1, b"");
        huge[5..9].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(say(d.path(), &huge), no(Refusal::Bad));
        assert_eq!(say(d.path(), b"GET / HTTP/1.1\r\n\r\n"), b"");
        assert_eq!(say(d.path(), &frame(1, newer)[..20]), b"");
        assert_eq!(rx.try_iter().count(), 0);
    }

    /// Review R2 S4: the running one was started with another runtime folder than the asking one.
    #[test]
    fn it_is_found_where_it_says_it_listens() {
        let d = tempfile::tempdir().unwrap();
        let own = socket_path(d.path()).unwrap();
        let there = d.path().join("elsewhere").join(own.file_name().unwrap());
        let lock = Lock::try_acquire(d.path(), LOCK_FILE).unwrap().unwrap();
        let note = |p: &Path| {
            lock.note(&myxterm_local_endpoint::path_bytes(p)).unwrap();
            places(d.path())
        };
        assert_eq!(note(&there), [there.clone(), own.clone()]);
        // Another name, a relative path or rubbish: the usual place only.
        for no in ["/tmp/x.sock", "x.sock", ""] {
            assert_eq!(note(Path::new(no)), std::slice::from_ref(&own), "{no}");
        }
        note(&there);
        let (_name, listener) = myxterm_local_endpoint::OwnedSocket::bind(&there).unwrap();
        let t = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut head = [0; HEADER];
            s.read_exact(&mut head).unwrap();
            s.write_all(&[&MAGIC[..], &[TAKEN]].concat()).unwrap();
        });
        assert_eq!(send(d.path(), &ask(&["a"])), Outcome::Sent);
        t.join().unwrap();
    }

    /// Review M2: connected, then silence. The client must not take it for "not running".
    #[test]
    fn a_silent_instance_is_no_answer() {
        let d = tempfile::tempdir().unwrap();
        let (_name, listener) =
            myxterm_local_endpoint::OwnedSocket::bind(&socket_path(d.path()).unwrap()).unwrap();
        let t = std::thread::spawn(move || listener.accept().unwrap());
        assert_eq!(send(d.path(), &ask(&["a"])), Outcome::NoAnswer);
        drop(t.join());
    }
}
