//! A recording from the tap to the file and back.

use myxterm_recording::{Event, Reader, What, record_up_to};
use myxterm_sessionlog::{Event as Log, Names};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, SystemTime};

fn names() -> Names {
    Names {
        session: "Core \"sw\" 1".into(),
        host: "sw1.example.test".into(),
        user: "ops".into(),
        port: "22".into(),
        ..Names::default()
    }
}

fn wait(rx: &Receiver<Log>, ok: impl Fn(&Log) -> bool) -> Log {
    loop {
        let e = rx.recv_timeout(Duration::from_secs(20)).expect("an event");
        if ok(&e) {
            return e;
        }
    }
}

fn start(dir: &std::path::Path, max: u64) -> (myxterm_sessionlog::Logger, PathBuf, Receiver<Log>) {
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let l = record_up_to(dir.join("recordings"), names(), (80, 24), max, move |e| {
        let _ = tx.lock().expect("tx").send(e);
    })
    .expect("start");
    let Log::Opened { path } = wait(&rx, |e| matches!(e, Log::Opened { .. })) else {
        unreachable!()
    };
    (l, path, rx)
}

fn events(path: &std::path::Path) -> (Vec<Event>, u64) {
    let mut r = Reader::open(path).expect("a recording");
    let mut all = Vec::new();
    while let Some(e) = r.next_event().expect("event") {
        all.push(e);
    }
    (all, r.skipped())
}

fn shown(all: &[Event]) -> String {
    let text = all.iter().filter_map(|e| match &e.what {
        What::Output(s) => Some(s.as_str()),
        What::Resize(..) => None,
    });
    text.collect()
}

#[test]
fn what_was_received_comes_back_with_its_times_and_sizes() {
    let dir = tempfile::tempdir().expect("tmp");
    let (l, path, rx) = start(dir.path(), 1 << 30);
    assert_eq!(path.extension().and_then(|e| e.to_str()), Some("cast"));
    let mut tap = l.tap();
    let t0 = SystemTime::now() + Duration::from_secs(1);
    tap.observe_at("\x1b[31mr\u{e9}d\x1b[0m\r\n".as_bytes(), t0);
    l.set_size(100, 30);
    tap.observe_at(b"wide", t0 + Duration::from_secs(5));
    // A clock set back.
    tap.observe_at(b"!", t0 - Duration::from_secs(900));
    l.stop();
    wait(&rx, |e| matches!(e, Log::Stopped { .. }));
    let r = Reader::open(&path).expect("a recording");
    let h = r.header();
    assert_eq!((h.version, h.cols, h.rows), (2, 80, 24));
    let title = h.title.as_deref();
    assert_eq!(title, Some("Core \"sw\" 1 · ops@sw1.example.test:22"));
    let (all, skipped) = events(&path);
    assert_eq!(
        (shown(&all).as_str(), skipped),
        ("\x1b[31mr\u{e9}d\x1b[0m\r\nwide!", 0)
    );
    assert_eq!(all[1].what, What::Resize(100, 30));
    assert_eq!(all[2].at - all[0].at, Duration::from_secs(5));
    assert_eq!(all[3].at, all[2].at);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).expect("meta").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn a_full_recording_ends_whole_and_says_so() {
    let dir = tempfile::tempdir().expect("tmp");
    let (l, path, rx) = start(dir.path(), 20_000);
    let mut tap = l.tap();
    for _ in 0..200 {
        tap.observe(&[b'x'; 1000]);
    }
    let Log::Full { path: at, bytes } = wait(&rx, |e| matches!(e, Log::Full { .. })) else {
        unreachable!()
    };
    assert_eq!(at, path);
    wait(&rx, |e| matches!(e, Log::Stopped { .. }));
    let len = std::fs::metadata(&path).expect("meta").len();
    assert_eq!(len, bytes);
    assert!(len <= 20_000, "{len}");
    let (all, skipped) = events(&path);
    assert_eq!(skipped, 0);
    assert!(!all.is_empty());
    // Output that still comes changes nothing.
    tap.observe(b"more");
    drop(l);
    assert_eq!(std::fs::metadata(&path).expect("meta").len(), len);
}

#[test]
fn a_flood_is_written_in_lines_the_player_takes() {
    let dir = tempfile::tempdir().expect("tmp");
    let (l, path, rx) = start(dir.path(), 1 << 30);
    // Control characters are the most a byte can grow into.
    l.tap().observe(&vec![0x01; 2_000_000]);
    l.stop();
    wait(&rx, |e| matches!(e, Log::Stopped { .. }));
    let (all, skipped) = events(&path);
    assert_eq!((shown(&all).len(), skipped), (2_000_000, 0));
}
