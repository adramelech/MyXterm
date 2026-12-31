//! Acceptance tests for TERM-014 that need no UI: formats, timestamps, rotation, loud failures, file safety and the
//! no-input guarantee (REG-029).

use super::*;
use crate::writer::{LogFile, Opener};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(10);

fn events() -> (OnEvent, Receiver<Event>) {
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let f: OnEvent = Arc::new(move |e| {
        let _ = tx.lock().unwrap_or_else(|p| p.into_inner()).send(e);
    });
    (f, rx)
}

/// Waits for the first event matching `pred`, returning it and everything seen before it.
fn wait_for(rx: &Receiver<Event>, pred: impl Fn(&Event) -> bool) -> (Event, Vec<Event>) {
    let deadline = Instant::now() + WAIT;
    let mut seen = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(e) if pred(&e) => return (e, seen),
            Ok(e) => seen.push(e),
            Err(_) => panic!("timed out; events so far: {seen:?}"),
        }
    }
}

fn config(root: &Path, format: Format) -> Config {
    Config {
        root: root.to_path_buf(),
        template: "{folder}/{host}_{user}.log".into(),
        format,
        timestamps: Timestamps::Off,
        rotate_bytes: None,
        input_lock: None,
        if_exists: IfExists::New,
        header: false,
        resume: None,
    }
}

fn names() -> Names {
    Names {
        folder: "Lab/Core".into(),
        host: "sw1.example.test".into(),
        user: "ops".into(),
        session: "Core switch".into(),
        port: "22".into(),
    }
}

/// Runs a real logger over `chunks` and returns the files it wrote, in creation order, with their contents.
fn log_to_files(cfg: Config, chunks: &[&[u8]]) -> Vec<(PathBuf, Vec<u8>)> {
    log_to_files_cols(cfg, 0, chunks)
}

/// [`log_to_files`] for a pane `cols` columns wide.
fn log_to_files_cols(cfg: Config, cols: u16, chunks: &[&[u8]]) -> Vec<(PathBuf, Vec<u8>)> {
    let (on, rx) = events();
    let opener = file::RealOpener::new(&cfg.root, &cfg.template, names())
        .expect("template")
        .with(cfg.if_exists, cfg.resume.clone());
    let logger = start_with(Box::new(opener), &cfg, on, header_label(&names())).expect("start");
    logger.set_columns(cols);
    let mut tap = logger.tap();
    let (first, _) = wait_for(&rx, |e| matches!(e, Event::Opened { .. }));
    let mut paths = vec![match first {
        Event::Opened { path } => path,
        _ => unreachable!(),
    }];
    for c in chunks {
        tap.observe(c);
    }
    logger.stop();
    let (_, before) = wait_for(&rx, |e| matches!(e, Event::Stopped { .. }));
    for e in before {
        match e {
            Event::Rotated { path } => paths.push(path),
            Event::Failed(f) => panic!("unexpected failure: {f}"),
            _ => {}
        }
    }
    paths
        .into_iter()
        .map(|p| {
            let data = std::fs::read(&p).expect("read log");
            (p, data)
        })
        .collect()
}

/// Splits `data` into uneven chunks (1, 7, 64, 4096, … bytes) so sequences straddle chunk boundaries.
fn uneven(data: &[u8]) -> Vec<&[u8]> {
    let sizes = [1usize, 7, 64, 3, 4096, 13, 200_000];
    let mut out = Vec::new();
    let mut rest = data;
    let mut i = 0;
    while !rest.is_empty() {
        let n = sizes[i % sizes.len()].min(rest.len());
        out.push(&rest[..n]);
        rest = &rest[n..];
        i += 1;
    }
    out
}

/// A coloured, line-oriented session: prompt with title, `ls --color`, git-style colours, a progress bar, a typo
/// fixed with backspaces, 256-colour and truecolour, a hyperlink, erase-in-line, a DCS query, non-ASCII names.
const COLOURED: &[u8] = b"\x1b]0;ops@lab: ~\x07\x1b[01;32mops@lab\x1b[00m:\x1b[01;34m~\x1b[00m$ ls --color\r\n\
\x1b[0m\x1b[01;34mbin\x1b[0m  \x1b[01;32mrun.sh\x1b[0m  notes.txt  \xd0\x94\xd0\xbe\xd0\xba\xd1\x83\xd0\xbc\xd0\xb5\xd0\xbd\xd1\x82\xd1\x8b  \xe6\x97\xa5\xe6\x9c\xac\r\n\
\x1b[33mcommit 1a2b3c4\x1b[m\r\n\
Author: Test <test@example.invalid>\r\n\
\r\n\
    fix: \x1b[1mbold\x1b[22m and \x1b[4munderline\x1b[24m\r\n\
progress 10%\rprogress 55%\rprogress 100%\r\n\
typo\x08\x08po fixed\r\n\
\x1b[38;5;208morange\x1b[0m \x1b[48;2;0;0;0mbg\x1b[0m\r\n\
\x1b]8;;http://example.invalid/\x1b\\link\x1b]8;;\x1b\\ text\r\n\
erase me\x1b[2K\rnew line\r\n\
\x1bP+q544e\x1b\\after dcs\r\n\
\x1b[?2004h$ \x1b[K\r\n";

/// The screen text of `bytes` through the real VT engine: scrollback + screen, one entry per line, trailing blanks
/// trimmed, trailing empty lines dropped.
fn screen_text(bytes: &[u8]) -> Vec<String> {
    screen_text_cols(bytes, 120)
}

/// [`screen_text`] on a screen `cols` columns wide. Soft-wrapped rows come out joined, as in a copy of the screen.
fn screen_text_cols(bytes: &[u8], cols: usize) -> Vec<String> {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::grid::Dimensions;
    use alacritty_terminal::index::{Column, Line, Point};
    use alacritty_terminal::term::{Config as TermConfig, Term};
    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};
    struct Dims(usize);
    impl Dimensions for Dims {
        fn total_lines(&self) -> usize {
            40
        }
        fn screen_lines(&self) -> usize {
            40
        }
        fn columns(&self) -> usize {
            self.0
        }
    }
    let cfg = TermConfig {
        scrolling_history: 10_000,
        ..TermConfig::default()
    };
    let mut term = Term::new(cfg, &Dims(cols), VoidListener);
    let mut p: Processor<StdSyncHandler> = Processor::new();
    p.advance(&mut term, bytes);
    let history = i32::try_from(term.grid().history_size()).expect("history");
    let text = term.bounds_to_string(
        Point::new(Line(-history), Column(0)),
        Point::new(Line(39), Column(cols - 1)),
    );
    let mut lines: Vec<String> = text.lines().map(|l| l.trim_end().to_string()).collect();
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines
}

fn plain_lines(data: &[u8]) -> Vec<String> {
    let text = String::from_utf8(data.to_vec()).expect("plain logs are UTF-8");
    let mut lines: Vec<String> = text.lines().map(|l| l.trim_end().to_string()).collect();
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines
}

#[test]
fn plain_format_has_no_escape_bytes_and_equals_the_screen_text() {
    let dir = tempfile::tempdir().expect("tmp");
    let files = log_to_files(config(dir.path(), Format::Plain), &uneven(COLOURED));
    assert_eq!(files.len(), 1);
    let data = &files[0].1;
    assert!(!data.contains(&0x1b), "an ESC byte reached the plain log");
    assert!(
        data.iter().all(|&b| b == b'\n' || b == b'\t' || b >= 0x20),
        "control bytes in the plain log"
    );
    let screen = screen_text(COLOURED);
    assert_eq!(plain_lines(data), screen);
    // The comparison is not vacuous: the screen has the fixture's lines.
    assert_eq!(screen.len(), 13, "{screen:#?}");
    for want in [
        "ops@lab:~$ ls --color",
        "bin  run.sh  notes.txt  Документы  日本",
        "progress 100%",
        "typo fixed",
        "link text",
        "new line",
        "after dcs",
        "$",
    ] {
        assert!(
            screen.iter().any(|l| l == want),
            "{want:?} not in {screen:#?}"
        );
    }
}

#[test]
fn raw_format_is_byte_identical() {
    let dir = tempfile::tempdir().expect("tmp");
    let mut stream = COLOURED.to_vec();
    // Every byte value, invalid UTF-8 included, and chunks larger than the file buffer.
    stream.extend((0..=255u8).cycle().take(3 * BUF_CAP + 17));
    let files = log_to_files(config(dir.path(), Format::Raw), &uneven(&stream));
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].1, stream);
}

#[test]
fn timestamps_prefix_every_line_in_iso_8601() {
    for (mode, utc) in [(Timestamps::Utc, true), (Timestamps::Local, false)] {
        let dir = tempfile::tempdir().expect("tmp");
        let cfg = Config {
            timestamps: mode,
            ..config(dir.path(), Format::Plain)
        };
        let before = jiff::Timestamp::now();
        let files = log_to_files(cfg, &[b"first\r\n\r\nthird\r\n", b"fourth\r\n"]);
        let text = String::from_utf8(files[0].1.clone()).expect("utf8");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 4, "{text}");
        for (l, want) in lines.iter().zip(["first", "", "third", "fourth"]) {
            let (stamp, rest) = l.split_once(' ').expect("stamp then text");
            assert_eq!(rest, want);
            // 2026-11-28T13:03:07.123Z or 2026-11-28T14:03:07.123+01:00
            assert_eq!(&stamp[4..5], "-");
            assert_eq!(&stamp[10..11], "T");
            assert_eq!(&stamp[19..20], ".");
            if utc {
                assert_eq!(stamp.len(), 24, "{stamp}");
                assert!(stamp.ends_with('Z'), "{stamp}");
            } else {
                assert_eq!(stamp.len(), 29, "{stamp}");
                assert!(matches!(&stamp[23..24], "+" | "-"), "{stamp}");
                assert_eq!(&stamp[26..27], ":");
            }
            let parsed: jiff::Timestamp = stamp.parse().expect("ISO 8601 that parses back");
            assert!(
                parsed
                    >= before
                        .checked_sub(jiff::SignedDuration::from_secs(1))
                        .expect("t")
            );
        }
    }
}

/// Lines of varied length (some longer than the rotation size) with no line lost or split across files.
#[test]
fn size_rotation_loses_and_splits_no_line() {
    let mut stream = Vec::new();
    let mut sent = 0usize;
    for i in 0..3000 {
        let len = (i * 37) % 300 + if i % 500 == 0 { 5000 } else { 0 };
        stream.extend(std::iter::repeat_n(b'a' + (i % 26) as u8, len));
        stream.extend_from_slice(b"\r\n");
        sent += 1;
    }
    for format in [Format::Raw, Format::Plain] {
        let dir = tempfile::tempdir().expect("tmp");
        let cfg = Config {
            rotate_bytes: Some(4096),
            ..config(dir.path(), format)
        };
        let files = log_to_files(cfg, &uneven(&stream));
        assert!(
            files.len() > 20,
            "{format:?}: rotated into {} files",
            files.len()
        );
        let mut lines = 0usize;
        let mut joined = Vec::new();
        for (i, (path, data)) in files.iter().enumerate() {
            assert!(
                data.ends_with(b"\n"),
                "{format:?}: {} ends mid-line",
                path.display()
            );
            if i + 1 < files.len() {
                // A file ends at the first line end after the limit (a long line may push it further).
                let last_line = data[..data.len() - 1]
                    .iter()
                    .rposition(|&b| b == b'\n')
                    .map_or(0, |p| p + 1);
                assert!(
                    last_line < 4096 + 1,
                    "{format:?}: {} rotated late",
                    path.display()
                );
            }
            lines += data.iter().filter(|&&b| b == b'\n').count();
            joined.extend_from_slice(data);
        }
        assert_eq!(
            lines, sent,
            "{format:?}: lines across files == lines received"
        );
        if format == Format::Raw {
            assert_eq!(joined, stream, "raw parts concatenate to the stream");
        }
        let names: Vec<String> = files
            .iter()
            .map(|(p, _)| {
                p.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names[0], "sw1.example.test_ops.log");
        assert_eq!(names[1], "sw1.example.test_ops.001.log");
    }
}

/// REG-029: the logger has no input path; a login where the password is typed at a no-echo prompt logs the prompt
/// and what follows, never the password.
#[test]
fn no_echo_input_never_reaches_the_log() {
    const SECRET: &str = "hunter2-Sup3r-s3cret";
    // What the terminal *received*: the prompt, then (the user types SECRET; the remote doesn't echo it) the
    // newline the remote sends after reading it, then the shell.
    let received: &[&[u8]] = &[
        b"ops@lab's password: ",
        b"\r\n",
        b"Verification code: ",
        b"\r\n",
        b"Last login: Sat Nov 28 10:00:00 2026\r\n\x1b[32mops@lab\x1b[0m$ ",
    ];
    for format in [Format::Plain, Format::Raw] {
        let dir = tempfile::tempdir().expect("tmp");
        let files = log_to_files(config(dir.path(), format), received);
        let text = String::from_utf8_lossy(&files[0].1).into_owned();
        assert!(text.contains("password:"), "{text}");
        assert!(!text.contains(SECRET), "{format:?}: secret in the log");
        assert!(!text.contains("123456"));
    }
}

#[cfg(unix)]
#[test]
fn files_are_private_and_never_follow_a_planted_link() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("tmp");
    let outside = tempfile::tempdir().expect("tmp");
    let victim = outside.path().join("victim");
    std::fs::write(&victim, b"untouched").expect("victim");
    // A link planted where the log file will be.
    let log_dir = dir.path().join("Lab/Core");
    std::fs::create_dir_all(&log_dir).expect("dirs");
    std::os::unix::fs::symlink(&victim, log_dir.join("sw1.example.test_ops.log")).expect("link");
    let files = log_to_files(config(dir.path(), Format::Raw), &[b"hello\n"]);
    assert_eq!(std::fs::read(&victim).expect("victim"), b"untouched");
    assert_eq!(
        files[0].0.file_name().unwrap_or_default(),
        "sw1.example.test_ops-1.log"
    );
    let mode = std::fs::metadata(&files[0].0)
        .expect("meta")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600, "{mode:o}");

    // A linked folder below the root is refused, not followed.
    let dir2 = tempfile::tempdir().expect("tmp");
    std::fs::create_dir_all(dir2.path().join("Lab")).expect("Lab");
    std::os::unix::fs::symlink(outside.path(), dir2.path().join("Lab/Core")).expect("dir link");
    let (on, rx) = events();
    let cfg = config(dir2.path(), Format::Raw);
    let opener = file::RealOpener::new(&cfg.root, &cfg.template, names())
        .expect("template")
        .with(cfg.if_exists, cfg.resume.clone());
    let _logger = start_with(Box::new(opener), &cfg, on, header_label(&names())).expect("start");
    let (e, _) = wait_for(&rx, |e| {
        matches!(e, Event::Failed(_) | Event::Opened { .. })
    });
    match e {
        Event::Failed(f) => assert_eq!(f.kind, FailureKind::UnsafePath, "{f}"),
        other => panic!("opened through a link: {other:?}"),
    }
    assert_eq!(std::fs::read_dir(outside.path()).expect("ls").count(), 1);
}

#[test]
fn two_sessions_with_the_same_name_get_two_files() {
    let dir = tempfile::tempdir().expect("tmp");
    let a = log_to_files(config(dir.path(), Format::Raw), &[b"a\n"]);
    let b = log_to_files(config(dir.path(), Format::Raw), &[b"b\n"]);
    assert_ne!(a[0].0, b[0].0);
    assert_eq!(std::fs::read(&a[0].0).expect("a"), b"a\n");
}

/// Windows (issue #340): while a log is open the system refuses to delete it, rename it, or remove or rename its
/// folder, and logging goes on. (Elsewhere such a removal is a loud failure, below.)
#[cfg(windows)]
#[test]
fn windows_refuses_to_remove_an_open_log_or_its_folder() {
    let dir = tempfile::tempdir().expect("tmp");
    let cfg = config(dir.path(), Format::Plain);
    let (on, rx) = events();
    let opener = file::RealOpener::new(&cfg.root, &cfg.template, names())
        .expect("template")
        .with(cfg.if_exists, cfg.resume.clone());
    let logger = start_with(Box::new(opener), &cfg, on, header_label(&names())).expect("start");
    let mut tap = logger.tap();
    let (e, _) = wait_for(&rx, |e| matches!(e, Event::Opened { .. }));
    let Event::Opened { path, .. } = e else {
        unreachable!()
    };
    tap.observe(b"before\r\n");
    std::thread::sleep(Duration::from_millis(100));
    let folder = dir.path().join("Lab");
    assert!(
        std::fs::remove_file(&path).is_err(),
        "the file can't be deleted"
    );
    assert!(
        std::fs::rename(&path, path.with_extension("moved")).is_err(),
        "the file can't be renamed"
    );
    assert!(
        std::fs::remove_dir_all(&folder).is_err(),
        "its folder can't be removed"
    );
    assert!(
        std::fs::rename(&folder, dir.path().join("Lab-moved")).is_err(),
        "its folder can't be renamed"
    );
    assert!(folder.is_dir() && path.is_file(), "nothing was removed");
    tap.observe(b"after\r\n");
    drop(tap);
    // Joins the writer, so everything is in the file before it is read (Fable M2).
    assert!(logger.close(WAIT), "the writer finished in time");
    let text = std::fs::read_to_string(&path).expect("still there");
    assert!(text.contains("before") && text.contains("after"), "{text}");
}

#[cfg(not(windows))]
#[test]
fn a_removed_folder_mid_session_is_a_loud_failure() {
    let dir = tempfile::tempdir().expect("tmp");
    let lock = Arc::new(AtomicBool::new(false));
    let cfg = Config {
        input_lock: Some(lock.clone()),
        ..config(dir.path(), Format::Plain)
    };
    let (on, rx) = events();
    let opener = file::RealOpener::new(&cfg.root, &cfg.template, names())
        .expect("template")
        .with(cfg.if_exists, cfg.resume.clone());
    let logger = start_with(Box::new(opener), &cfg, on, header_label(&names())).expect("start");
    let mut tap = logger.tap();
    wait_for(&rx, |e| matches!(e, Event::Opened { .. }));
    tap.observe(b"before\r\n");
    std::thread::sleep(Duration::from_millis(100));
    std::fs::remove_dir_all(dir.path().join("Lab")).expect("rm");
    tap.observe(b"after the folder went away\r\n");
    let (e, _) = wait_for(&rx, |e| matches!(e, Event::Failed(_)));
    let Event::Failed(f) = e else { unreachable!() };
    assert_eq!(f.kind, FailureKind::Removed, "{f}");
    assert!(f.message().contains("removed"), "{}", f.message());
    assert!(
        lock.load(Ordering::Acquire),
        "input locked in the same event"
    );
    assert!(logger.is_failed());
    // Retry opens a new file (and its folders) and unlocks input.
    logger.retry();
    let (e, _) = wait_for(&rx, |e| matches!(e, Event::Resumed { .. }));
    let Event::Resumed {
        path,
        unlogged_bytes,
    } = e
    else {
        unreachable!()
    };
    assert!(path.exists());
    assert!(unlogged_bytes > 0, "the lost line is counted");
    assert!(!lock.load(Ordering::Acquire));
}

#[cfg(unix)]
#[test]
fn a_folder_without_write_permission_is_reported() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("tmp");
    let root = dir.path().join("ro");
    std::fs::create_dir(&root).expect("ro");
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o500)).expect("chmod");
    if std::fs::write(root.join("probe"), b"x").is_ok() {
        // Running as root: permissions don't apply, nothing to test here.
        return;
    }
    let (on, rx) = events();
    let cfg = config(&root, Format::Plain);
    let opener = file::RealOpener::new(&cfg.root, &cfg.template, names())
        .expect("template")
        .with(cfg.if_exists, cfg.resume.clone());
    let _logger = start_with(Box::new(opener), &cfg, on, header_label(&names())).expect("start");
    let (e, _) = wait_for(&rx, |e| {
        matches!(e, Event::Failed(_) | Event::Opened { .. })
    });
    let Event::Failed(f) = e else {
        panic!("opened: {e:?}")
    };
    assert_eq!(f.kind, FailureKind::PermissionDenied, "{f}");
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).expect("chmod back");
}

/// A file that fails with "disk full" after `room` bytes, or blocks while `gate` is closed.
struct FakeFile {
    data: Arc<Mutex<Vec<u8>>>,
    room: usize,
    gate: Option<Arc<(Mutex<bool>, Condvar)>>,
    path: PathBuf,
}

impl Write for FakeFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Some(g) = &self.gate {
            let (m, cv) = &**g;
            let mut open = m.lock().unwrap_or_else(|p| p.into_inner());
            while !*open {
                open = cv.wait(open).unwrap_or_else(|p| p.into_inner());
            }
        }
        let mut d = self.data.lock().unwrap_or_else(|p| p.into_inner());
        if d.len() + buf.len() > self.room {
            return Err(io::Error::from(io::ErrorKind::StorageFull));
        }
        d.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl LogFile for FakeFile {
    fn check(&self) -> io::Result<()> {
        Ok(())
    }
    fn path(&self) -> &Path {
        &self.path
    }
}

/// The bytes of one fake file, and the list of all files a fake opener made.
type FakeData = Arc<Mutex<Vec<u8>>>;
type FakeFiles = Arc<Mutex<Vec<FakeData>>>;

struct FakeOpener {
    files: FakeFiles,
    room: Vec<usize>,
    gate: Option<Arc<(Mutex<bool>, Condvar)>>,
}

impl Opener for FakeOpener {
    fn open(&mut self, _part: u32, _fresh: bool) -> io::Result<Box<dyn LogFile>> {
        let mut files = self.files.lock().unwrap_or_else(|p| p.into_inner());
        let n = files.len();
        let data = Arc::new(Mutex::new(Vec::new()));
        files.push(data.clone());
        Ok(Box::new(FakeFile {
            data,
            room: self.room.get(n).copied().unwrap_or(usize::MAX),
            gate: self.gate.clone(),
            path: PathBuf::from(format!("fake-{n}.log")),
        }))
    }
    fn target(&self) -> Option<PathBuf> {
        None
    }
}

#[test]
fn disk_full_is_reported_once_locks_input_and_retry_resumes() {
    let files = Arc::new(Mutex::new(Vec::new()));
    let opener = FakeOpener {
        files: files.clone(),
        room: vec![1000, usize::MAX],
        gate: None,
    };
    let lock = Arc::new(AtomicBool::new(false));
    let cfg = Config {
        input_lock: Some(lock.clone()),
        ..config(Path::new("unused"), Format::Raw)
    };
    let (on, rx) = events();
    let logger = start_with(Box::new(opener), &cfg, on, header_label(&names())).expect("start");
    let mut tap = logger.tap();
    wait_for(&rx, |e| matches!(e, Event::Opened { .. }));
    let line = [b'x'; 99];
    for _ in 0..40 {
        tap.observe(&line);
        tap.observe(b"\n");
    }
    let (e, _) = wait_for(&rx, |e| matches!(e, Event::Failed(_)));
    let Event::Failed(f) = e else { unreachable!() };
    assert_eq!(f.kind, FailureKind::DiskFull);
    assert!(
        f.message().starts_with("Logging failed: the disk is full"),
        "{}",
        f.message()
    );
    assert!(lock.load(Ordering::Acquire));
    // More output while failed: counted, not written, and no second Failed event.
    tap.observe(b"while failed\n");
    std::thread::sleep(Duration::from_millis(50));
    assert!(
        rx.try_iter().all(|e| !matches!(e, Event::Failed(_))),
        "reported once"
    );
    logger.retry();
    let (e, _) = wait_for(&rx, |e| matches!(e, Event::Resumed { .. }));
    let Event::Resumed { unlogged_bytes, .. } = e else {
        unreachable!()
    };
    assert!(unlogged_bytes >= 13, "{unlogged_bytes}");
    assert!(
        !lock.load(Ordering::Acquire),
        "a successful retry unlocks input"
    );
    tap.observe(b"after retry\n");
    logger.stop();
    wait_for(&rx, |e| matches!(e, Event::Stopped { .. }));
    let files = files.lock().unwrap_or_else(|p| p.into_inner());
    assert_eq!(files.len(), 2);
    assert_eq!(
        &*files[1].lock().unwrap_or_else(|p| p.into_inner()),
        b"after retry\n"
    );
}

#[test]
fn a_stalled_disk_never_blocks_the_producer_and_the_gap_is_loud() {
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let opener = FakeOpener {
        files: Arc::new(Mutex::new(Vec::new())),
        room: vec![usize::MAX],
        gate: Some(gate.clone()),
    };
    let lock = Arc::new(AtomicBool::new(false));
    let cfg = Config {
        input_lock: Some(lock.clone()),
        ..config(Path::new("unused"), Format::Raw)
    };
    let (on, rx) = events();
    let logger = start_with(Box::new(opener), &cfg, on, header_label(&names())).expect("start");
    let mut tap = logger.tap();
    wait_for(&rx, |e| matches!(e, Event::Opened { .. }));
    let chunk = vec![b'y'; BUF_CAP];
    let t0 = Instant::now();
    for _ in 0..(QUEUE_CAP / chunk.len() * 2 + 10) {
        tap.observe(&chunk);
    }
    assert!(
        t0.elapsed() < Duration::from_secs(2),
        "observe blocked for {:?}",
        t0.elapsed()
    );
    let (e, _) = wait_for(&rx, |e| matches!(e, Event::Failed(_)));
    let Event::Failed(f) = e else { unreachable!() };
    assert_eq!(f.kind, FailureKind::Overflow);
    assert!(lock.load(Ordering::Acquire));
    // Release the disk; stopping still ends cleanly and unlocks input.
    {
        let (m, cv) = &*gate;
        *m.lock().unwrap_or_else(|p| p.into_inner()) = true;
        cv.notify_all();
    }
    logger.stop();
    wait_for(&rx, |e| matches!(e, Event::Stopped { .. }));
    assert!(!lock.load(Ordering::Acquire));
}

#[test]
fn stopping_writes_what_was_already_received_and_reports_the_total() {
    let files = Arc::new(Mutex::new(Vec::new()));
    let opener = FakeOpener {
        files: files.clone(),
        room: vec![usize::MAX],
        gate: None,
    };
    let (on, rx) = events();
    let logger = start_with(
        Box::new(opener),
        &config(Path::new("u"), Format::Plain),
        on,
        String::new(),
    )
    .expect("start");
    let mut tap = logger.tap();
    for i in 0..500 {
        tap.observe(format!("line {i}\r\n").as_bytes());
    }
    tap.observe(b"unterminated prompt$ ");
    drop(logger);
    let (e, _) = wait_for(&rx, |e| matches!(e, Event::Stopped { .. }));
    let data = files.lock().unwrap_or_else(|p| p.into_inner())[0]
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone();
    assert_eq!(
        e,
        Event::Stopped {
            bytes: data.len() as u64
        }
    );
    let text = String::from_utf8(data).expect("utf8");
    assert_eq!(text.lines().count(), 501);
    assert!(text.ends_with("unterminated prompt$\n"));
    // After the stop the tap goes quiet.
    tap.observe(b"late\n");
}

#[test]
fn a_bad_template_is_refused_before_anything_starts() {
    let dir = tempfile::tempdir().expect("tmp");
    let cfg = Config {
        template: "{nope}.log".into(),
        ..config(dir.path(), Format::Plain)
    };
    let r = start(cfg, names(), |_| {});
    assert!(matches!(
        r,
        Err(StartError::Template(TemplateError::Unknown(_)))
    ));
}

// ---- Per-session logging (SESSION_LOGGING_R1): Append, header/footer, one writer per file, continuation ----

fn append_cfg(root: &Path, format: Format) -> Config {
    Config {
        if_exists: IfExists::Append,
        template: "{host}.log".into(),
        ..config(root, format)
    }
}

fn read_text(p: &Path) -> String {
    String::from_utf8(std::fs::read(p).expect("read")).expect("utf8")
}

#[test]
fn append_continues_an_existing_log_with_a_separating_header() {
    let dir = tempfile::tempdir().expect("tmp");
    let target = dir.path().join("sw1.example.test.log");
    // Yesterday's log, cut off mid-line.
    std::fs::write(&target, b"old line\npartial").expect("old");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).expect("chmod");
    }
    let files = log_to_files(append_cfg(dir.path(), Format::Plain), &[b"new\r\n"]);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].0, target, "appended to the same file");
    let text = read_text(&target);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "old line");
    assert_eq!(
        lines[1], "partial",
        "the old partial line keeps its own line"
    );
    assert!(
        lines[2].starts_with(
            "=== MyXterm log · session \"Core switch\" · ops@sw1.example.test:22 · started "
        ),
        "{text}"
    );
    assert_eq!(lines[3], "new");
    assert!(lines[4].starts_with("=== MyXterm log · ended "), "{text}");
    assert_eq!(lines.len(), 5, "{text}");
}

#[test]
fn append_creates_a_missing_file_and_raw_stays_byte_identical() {
    let dir = tempfile::tempdir().expect("tmp");
    let files = log_to_files(
        append_cfg(dir.path(), Format::Raw),
        &[b"\x1b[1mraw\x1b[0m\r\n"],
    );
    assert_eq!(files[0].0, dir.path().join("sw1.example.test.log"));
    assert_eq!(
        files[0].1, b"\x1b[1mraw\x1b[0m\r\n",
        "no header in raw logs"
    );
    // A second run appends.
    let again = log_to_files(append_cfg(dir.path(), Format::Raw), &[b"two\n"]);
    assert_eq!(again[0].0, files[0].0);
    assert_eq!(again[0].1, b"\x1b[1mraw\x1b[0m\r\ntwo\n");
}

#[test]
fn header_and_footer_lines_frame_a_plain_log_only_when_asked() {
    let dir = tempfile::tempdir().expect("tmp");
    let plain = log_to_files(config(dir.path(), Format::Plain), &[b"x\r\n"]);
    assert_eq!(plain[0].1, b"x\n", "off by default");
    let cfg = Config {
        header: true,
        timestamps: Timestamps::Utc,
        ..config(dir.path(), Format::Plain)
    };
    let with = log_to_files(cfg, &[b"x\r\n"]);
    let text = String::from_utf8(with[0].1.clone()).expect("utf8");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 3, "{text}");
    let started = lines[0]
        .strip_prefix(
            "=== MyXterm log · session \"Core switch\" · ops@sw1.example.test:22 · started ",
        )
        .and_then(|r| r.strip_suffix(" ==="))
        .expect("header");
    assert!(
        started.parse::<jiff::Timestamp>().is_ok() && started.ends_with('Z'),
        "{started}"
    );
    assert!(lines[1].ends_with(" x"), "line stamps still apply: {text}");
    assert!(lines[2].starts_with("=== MyXterm log · ended ") && lines[2].ends_with("Z ==="));
    let raw = log_to_files(
        Config {
            header: true,
            ..config(dir.path(), Format::Raw)
        },
        &[b"x\r\n"],
    );
    assert_eq!(raw[0].1, b"x\r\n", "raw ignores the header setting");
}

#[test]
fn header_labels_carry_no_control_or_bidi_characters() {
    let n = Names {
        session: "evil\n=== ended ===\u{202e}gnp.exe\u{2028}x\x1b[31m".into(),
        host: "h\u{2066}ost".into(),
        user: String::new(),
        port: String::new(),
        folder: String::new(),
    };
    let l = header_label(&n);
    assert!(!l.chars().any(is_unsafe_char), "{l:?}");
    assert!(!l.contains('\n') && !l.contains('\x1b'));
    assert!(
        header_label(&Names {
            session: "s".repeat(1000),
            ..n
        })
        .chars()
        .count()
            <= 160
    );
}

#[test]
fn two_appending_loggers_never_share_a_file() {
    let dir = tempfile::tempdir().expect("tmp");
    let cfg = append_cfg(dir.path(), Format::Raw);
    let (on_a, rx_a) = events();
    let a = start_with(
        Box::new(
            file::RealOpener::new(&cfg.root, &cfg.template, names())
                .expect("t")
                .with(cfg.if_exists, None),
        ),
        &cfg,
        on_a,
        String::new(),
    )
    .expect("a");
    let (Event::Opened { path: pa }, _) = wait_for(&rx_a, |e| matches!(e, Event::Opened { .. }))
    else {
        unreachable!()
    };
    let (on_b, rx_b) = events();
    let b = start_with(
        Box::new(
            file::RealOpener::new(&cfg.root, &cfg.template, names())
                .expect("t")
                .with(cfg.if_exists, None),
        ),
        &cfg,
        on_b,
        String::new(),
    )
    .expect("b");
    let (Event::Opened { path: pb }, _) = wait_for(&rx_b, |e| matches!(e, Event::Opened { .. }))
    else {
        unreachable!()
    };
    assert_ne!(pa, pb, "the second pane gets a numbered file");
    assert_eq!(pb.file_name().unwrap_or_default(), "sw1.example.test-1.log");
    a.tap().observe(b"from a\n");
    b.tap().observe(b"from b\n");
    drop(a);
    drop(b);
    wait_for(&rx_a, |e| matches!(e, Event::Stopped { .. }));
    wait_for(&rx_b, |e| matches!(e, Event::Stopped { .. }));
    assert_eq!(std::fs::read(&pa).expect("a"), b"from a\n");
    assert_eq!(std::fs::read(&pb).expect("b"), b"from b\n");
    // Once A has closed, the next pane appends to A's file again.
    let again = log_to_files(cfg, &[b"later\n"]);
    assert_eq!(again[0].0, pa);
}

#[test]
fn a_reconnect_continues_the_same_appended_file() {
    let dir = tempfile::tempdir().expect("tmp");
    let first = log_to_files(
        Config {
            template: "{host}_{time}.log".into(),
            ..append_cfg(dir.path(), Format::Plain)
        },
        &[b"before\r\n"],
    );
    // A second later the template would name another file; the pane passes the file it had.
    let cfg = Config {
        template: "{host}_{time}_other.log".into(),
        resume: Some(first[0].0.clone()),
        ..append_cfg(dir.path(), Format::Plain)
    };
    let second = log_to_files(cfg, &[b"after\r\n"]);
    assert_eq!(second[0].0, first[0].0);
    let text = read_text(&first[0].0);
    assert!(text.contains("before\n"), "{text}");
    assert!(text.contains(" · continued "), "{text}");
    assert!(
        text.ends_with(" ===\n") && text.contains("after\n"),
        "{text}"
    );
    // A resume path outside the root is ignored.
    let outside = tempfile::tempdir().expect("tmp");
    let evil = Config {
        resume: Some(outside.path().join("x.log")),
        ..append_cfg(dir.path(), Format::Plain)
    };
    let f = log_to_files(evil, &[b"y\r\n"]);
    assert!(f[0].0.starts_with(dir.path()));
    assert_eq!(std::fs::read_dir(outside.path()).expect("ls").count(), 0);
}

#[cfg(unix)]
#[test]
fn append_refuses_links_hard_links_shared_files_and_fifos() {
    use std::os::unix::fs::PermissionsExt;
    let refuse = |setup: &dyn Fn(&Path)| {
        let dir = tempfile::tempdir().expect("tmp");
        setup(&dir.path().join("sw1.example.test.log"));
        let cfg = append_cfg(dir.path(), Format::Raw);
        let (on, rx) = events();
        let opener = file::RealOpener::new(&cfg.root, &cfg.template, names())
            .expect("t")
            .with(cfg.if_exists, None);
        let _l = start_with(Box::new(opener), &cfg, on, String::new()).expect("start");
        let (e, _) = wait_for(&rx, |e| {
            matches!(e, Event::Failed(_) | Event::Opened { .. })
        });
        match e {
            Event::Failed(f) => assert_eq!(f.kind, FailureKind::UnsafePath, "{f}"),
            other => panic!("appended: {other:?}"),
        }
    };
    let outside = tempfile::tempdir().expect("tmp");
    let victim = outside.path().join("authorized_keys");
    std::fs::write(&victim, b"untouched").expect("victim");
    refuse(&|p| std::os::unix::fs::symlink(&victim, p).expect("link"));
    refuse(&|p| std::fs::hard_link(&victim, p).expect("hard link"));
    refuse(&|p| {
        std::fs::write(p, b"x\n").expect("w");
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o620)).expect("chmod");
    });
    refuse(&|p| {
        std::process::Command::new("mkfifo")
            .arg(p)
            .status()
            .expect("mkfifo");
    });
    assert_eq!(std::fs::read(&victim).expect("victim"), b"untouched");
}

#[cfg(unix)]
#[test]
fn appending_to_a_file_others_can_read_says_so_once_and_keeps_its_mode() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("tmp");
    let target = dir.path().join("sw1.example.test.log");
    std::fs::write(&target, b"").expect("w");
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).expect("chmod");
    let cfg = append_cfg(dir.path(), Format::Raw);
    let (on, rx) = events();
    let opener = file::RealOpener::new(&cfg.root, &cfg.template, names())
        .expect("t")
        .with(cfg.if_exists, None);
    let l = start_with(Box::new(opener), &cfg, on, String::new()).expect("start");
    let (e, _) = wait_for(&rx, |e| matches!(e, Event::Note(_)));
    let Event::Note(m) = e else { unreachable!() };
    assert!(m.contains("can be read by other users"), "{m}");
    drop(l);
    wait_for(&rx, |e| matches!(e, Event::Stopped { .. }));
    let mode = std::fs::metadata(&target).expect("m").permissions().mode();
    assert_eq!(mode & 0o777, 0o644, "never chmod");
}

/// F-SEC-3: `close` returns only after everything received is in the file (raw: byte for byte) and flushed.
#[test]
fn close_waits_until_a_flood_is_on_disk() {
    let dir = tempfile::tempdir().expect("tmp");
    let cfg = config(dir.path(), Format::Raw);
    let (on, rx) = events();
    let opener = file::RealOpener::new(&cfg.root, &cfg.template, names())
        .expect("template")
        .with(cfg.if_exists, cfg.resume.clone());
    let logger = start_with(Box::new(opener), &cfg, on, header_label(&names())).expect("start");
    let mut tap = logger.tap();
    let (first, _) = wait_for(&rx, |e| matches!(e, Event::Opened { .. }));
    let Event::Opened { path } = first else {
        unreachable!()
    };
    let mut sent = Vec::new();
    for i in 0..20_000u32 {
        let line = format!("line {i} {}\n", "x".repeat(100));
        tap.observe(line.as_bytes());
        sent.extend_from_slice(line.as_bytes());
    }
    assert!(logger.close(WAIT), "the writer finished in time");
    // No waiting for an event: the file is complete the moment `close` returns.
    assert_eq!(std::fs::read(&path).expect("read"), sent);
    let (stopped, _) = wait_for(&rx, |e| matches!(e, Event::Stopped { .. }));
    assert_eq!(
        stopped,
        Event::Stopped {
            bytes: sent.len() as u64
        }
    );
}

/// F-SEC-3: a plain log closed in the middle of a line still ends with that line and the footer.
#[test]
fn close_writes_the_partial_line_and_the_footer() {
    let dir = tempfile::tempdir().expect("tmp");
    let mut cfg = config(dir.path(), Format::Plain);
    cfg.header = true;
    let (on, rx) = events();
    let opener = file::RealOpener::new(&cfg.root, &cfg.template, names())
        .expect("template")
        .with(cfg.if_exists, cfg.resume.clone());
    let logger = start_with(Box::new(opener), &cfg, on, header_label(&names())).expect("start");
    let mut tap = logger.tap();
    let (first, _) = wait_for(&rx, |e| matches!(e, Event::Opened { .. }));
    let Event::Opened { path } = first else {
        unreachable!()
    };
    tap.observe(b"router# show version\r\nlast words without a newline");
    assert!(logger.close(WAIT));
    let text = String::from_utf8(std::fs::read(&path).expect("read")).expect("utf8");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[lines.len() - 2],
        "last words without a newline",
        "{text}"
    );
    assert!(
        lines[lines.len() - 1].starts_with("=== MyXterm log · ended "),
        "{text}"
    );
}

// ---- Soft-wrapped lines and shell line editing (BUG-049: wrapped command lines were stored garbled) ----------------
//
// The byte streams below were recorded from real shells on a 30-column PTY (`TERM=xterm-256color`, prompt
// `user@host:~$ `, keys typed one at a time): bash 3.2 (readline) and zsh with `-f`. Once a typed line reaches the
// right margin, readline writes the last-column character, then " \r": the space wraps to the next row and the
// carriage return goes back to that row's start. A converter without the screen width sees one long row instead, so
// the CR sends the rest of the command over the prompt (`cho one; echo two…@host:~$ e` in the QA report).

const PROMPT: &[u8] = b"user@host:~$ ";

fn cat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

/// The plain converter alone, for a terminal `cols` wide; trailing empty lines dropped.
fn plain_cols(cols: u16, bytes: &[u8]) -> Vec<String> {
    let mut p = PlainText::new();
    p.set_columns(cols);
    let mut lines = Vec::new();
    let t = SystemTime::UNIX_EPOCH;
    p.feed(bytes, t, &mut |l, _| lines.push(l.to_string()));
    p.finish(t, &mut |l, _| lines.push(l.to_string()));
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines
}

/// bash: typing `echo one; echo two; echo three` past the margin, then Enter.
fn bash_typed() -> Vec<u8> {
    cat(&[
        PROMPT,
        b"echo one; echo tw \ro; echo three\r\none\r\ntwo\r\nthree\r\n",
        PROMPT,
        b"exit\r\nexit\r\n",
    ])
}

/// bash: the same line, then backspaces back across the wrap (readline goes up a row with CUU, forward with CUF and
/// erases with EL; the erase at the last column un-wraps the row), then `three`, Enter.
fn bash_backspace() -> Vec<u8> {
    let cuf29 = b"\x1b[C".repeat(29);
    cat(&[
        PROMPT,
        b"echo one; echo tw \ro; xx\x08\x1b[K\x08\x1b[K\x08\x1b[K\x08\x1b[K\r\x1b[K\x1b[A",
        &cuf29,
        b"\x1b[K\r\n\r\x1b[K\x1b[A",
        &cuf29,
        &b"\x08\x1b[K".repeat(7),
        b"three\r\none\r\nbash: three: command not found\r\n",
        PROMPT,
        b"exit\r\nexit\r\n",
    ])
}

/// bash: Left arrow back to the start of the second row, then `X` (inserted with ICH), Enter.
fn bash_left_insert() -> Vec<u8> {
    cat(&[
        PROMPT,
        b"echo one; echo tw \ro; echo three",
        &b"\x08".repeat(12),
        b"\r\x1b[1@X\r\none\r\ntwXo\r\nthree\r\n",
        PROMPT,
        b"exit\r\nexit\r\n",
    ])
}

/// bash: Ctrl+A on the wrapped line, then `: ` typed at its start (readline redraws across the wrap with CUU, CUF,
/// autowrap and ICH), Enter.
fn bash_ctrl_a() -> Vec<u8> {
    cat(&[
        PROMPT,
        b"echo one; echo tw \ro; echo three\x1b[A:echo one; echo tw\x1b[1@o\x1b[A",
        &b"\x1b[C".repeat(12),
        b" echo one; echo t\x1b[1@w\x1b[A",
        &b"\x1b[C".repeat(13),
        b"\r\n\r\r\ntwo\r\nthree\r\n",
        PROMPT,
        b"exit\r\nexit\r\n",
    ])
}

/// bash: Up arrow recalls the long line (readline writes it in one go and fixes the wrap with CR), Enter.
fn bash_history() -> Vec<u8> {
    cat(&[
        PROMPT,
        b"echo one; echo tw \ro; echo three\r\none\r\ntwo\r\nthree\r\n",
        PROMPT,
        b"echo one; echo two\ro; echo three\r\none\r\ntwo\r\nthree\r\n",
        PROMPT,
        b"exit\r\nexit\r\n",
    ])
}

/// zsh -f: typing the line (" \r" then EL), PROMPT_SP's `%` + blanks + "\r \r", ED, then Up arrow + Enter.
fn zsh_session() -> Vec<u8> {
    cat(&[
        PROMPT,
        b"e\x08echo one; echo tw \r\x1b[Ko\ro; echo three\x1b[?2004l\r\r\none\r\ntwo\r\nthree\r\n",
        b"\x1b[1m\x1b[7m%\x1b[27m\x1b[1m\x1b[0m",
        &b" ".repeat(29),
        b"\r \r\r\x1b[0m\x1b[27m\x1b[24m\x1b[J",
        PROMPT,
        b"\x1b[K\x1b[?2004hecho one; echo two; echo three\x1b[K\x1b[?2004l\r\r\none\r\ntwo\r\nthree\r\n",
    ])
}

#[test]
fn a_wrapped_command_line_is_logged_as_typed() {
    let line = "user@host:~$ echo one; echo two; echo three";
    assert_eq!(
        plain_cols(30, &bash_typed()),
        [line, "one", "two", "three", "user@host:~$ exit", "exit"]
    );
    assert_eq!(
        plain_cols(30, &bash_history()),
        [
            line,
            "one",
            "two",
            "three",
            line,
            "one",
            "two",
            "three",
            "user@host:~$ exit",
            "exit"
        ]
    );
    assert_eq!(
        plain_cols(30, &zsh_session()),
        [line, "one", "two", "three", line, "one", "two", "three"]
    );
}

#[test]
fn readline_editing_across_the_wrap_is_logged_as_the_screen_shows_it() {
    assert_eq!(
        plain_cols(30, &bash_backspace()),
        [
            "user@host:~$ echo one;three",
            "one",
            "bash: three: command not found",
            "user@host:~$ exit",
            "exit"
        ]
    );
    assert_eq!(
        plain_cols(30, &bash_left_insert()),
        [
            "user@host:~$ echo one; echo twXo; echo three",
            "one",
            "twXo",
            "three",
            "user@host:~$ exit",
            "exit"
        ]
    );
    assert_eq!(
        plain_cols(30, &bash_ctrl_a()),
        [
            "user@host:~$ : echo one; echo two; echo three",
            "two",
            "three",
            "user@host:~$ exit",
            "exit"
        ]
    );
}

/// The QA case (S9.01): a 67-column pane whose prompt ends one column before the margin, so the `e` of `echo` is the
/// last character of the row and readline's " \r" follows it.
#[test]
fn the_qa_wrap_at_67_columns_keeps_the_prompt_and_the_command() {
    let prompt = format!(
        "{}@lab-host:~$ ",
        "tester-with-a-long-user-name-for-the-wrap-check-01234"
    );
    assert_eq!(prompt.len(), 66);
    let bytes = cat(&[
        prompt.as_bytes(),
        b"e \rcho one; echo two\r\none\r\ntwo\r\n",
        prompt.as_bytes(),
        b"exit\r\n",
    ]);
    let want = [
        format!("{prompt}echo one; echo two"),
        "one".into(),
        "two".into(),
        format!("{prompt}exit"),
    ];
    assert_eq!(screen_text_cols(&bytes, 67), want, "the screen shows this");
    assert_eq!(plain_cols(67, &bytes), want);
}

/// Every recorded shell stream gives the same lines as a copy of the real VT engine's screen and scrollback
/// (soft-wrapped rows joined), at the recorded width.
#[test]
fn recorded_shell_streams_equal_the_screen_text() {
    for (name, bytes) in [
        ("bash typed", bash_typed()),
        ("bash backspace", bash_backspace()),
        ("bash left+insert", bash_left_insert()),
        ("bash ctrl-a", bash_ctrl_a()),
        ("bash history", bash_history()),
        ("zsh", zsh_session()),
    ] {
        assert_eq!(
            plain_cols(30, &bytes),
            screen_text_cols(&bytes, 30),
            "{name}"
        );
    }
}

#[test]
fn long_output_lines_wide_and_combining_characters_wrap_like_the_screen() {
    for (cols, bytes) in [
        // Output longer than the row: one line, however many rows it took.
        (30, cat(&[&b"x".repeat(75), b"\r\nnext\r\n"])),
        // Exactly one row: the CR clears the pending wrap, the line ends there.
        (30, cat(&[&b"y".repeat(30), b"\r\nnext\r\n"])),
        // Double-width characters: a row holds five; one that doesn't fit leaves a blank and wraps.
        (10, "日本語日本語\r\n".as_bytes().to_vec()),
        (10, "abcdefghi日\r\n".as_bytes().to_vec()),
        // A CR after the wrap overwrites the second row only.
        (10, "日本語日本語\r!!\r\n".as_bytes().to_vec()),
        // Combining marks stay on their character, across the wrap too.
        (5, "abcde\u{301}fghi\u{308}j\r\n".as_bytes().to_vec()),
        // A tab near the margin, then text that wraps.
        (10, b"a\tbcdefgh\r\n".to_vec()),
        // A progress line redrawn with CR on a wrapped row.
        (
            10,
            b"downloading: 10%\rdownloading: 99%\r\x1b[Kdone\r\n".to_vec(),
        ),
    ] {
        assert_eq!(
            plain_cols(cols, &bytes),
            screen_text_cols(&bytes, usize::from(cols)),
            "{cols} columns: {:?}",
            String::from_utf8_lossy(&bytes)
        );
    }
}

/// Random line-editing streams (text, wide and combining characters, CR, CRLF, BS, TAB, EL, ECH, DCH, ICH, CUF,
/// CUB, CHA, ED) at random widths give the same text as the real VT engine. Deterministic seed.
#[test]
fn random_line_editing_equals_the_screen_text() {
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = move |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    // Start on the bottom row, as an interactive shell usually is: no rows below the cursor.
    let start = b"\r\n".repeat(39);
    let mut engine_panics = 0;
    for case in 0..600 {
        let cols = 2 + next(40) as usize;
        let mut bytes = start.clone();
        for _ in 0..(20 + next(200)) {
            match next(20) {
                0..=7 => {
                    for _ in 0..(1 + next(12)) {
                        bytes.push(b'a' + next(26) as u8);
                    }
                }
                8 => bytes.extend_from_slice("日".as_bytes()),
                9 => bytes.extend_from_slice("e\u{301}".as_bytes()),
                10 => bytes.push(b'\r'),
                11 => bytes.extend_from_slice(b"\r\n"),
                12 => bytes.push(0x08),
                13 => bytes.push(b'\t'),
                14 => bytes.extend_from_slice(format!("\x1b[{}K", next(3)).as_bytes()),
                15 => bytes.extend_from_slice(format!("\x1b[{}X", next(4)).as_bytes()),
                16 => bytes.extend_from_slice(format!("\x1b[{}P", next(4)).as_bytes()),
                17 => bytes.extend_from_slice(format!("\x1b[{}@", next(4)).as_bytes()),
                18 => {
                    let f = ['C', 'D', 'G'][next(3) as usize];
                    let n = next(cols as u64 + 3);
                    bytes.extend_from_slice(format!("\x1b[{n}{f}").as_bytes());
                }
                _ => bytes.extend_from_slice(b"\x1b[J"),
            }
        }
        bytes.extend_from_slice(b"\r\n");
        let mut got = plain_cols(u16::try_from(cols).expect("cols"), &bytes);
        let Ok(mut want) = std::panic::catch_unwind(|| screen_text_cols(&bytes, cols)) else {
            eprintln!(
                "case {case}: the engine panicked: {:?}",
                String::from_utf8_lossy(&bytes[start.len()..])
            );
            engine_panics += 1;
            continue;
        };
        // The leading blank lines are on both sides (and some scrolled out of the engine's history).
        while got.first().is_some_and(|l| l.is_empty()) {
            got.remove(0);
        }
        while want.first().is_some_and(|l| l.is_empty()) {
            want.remove(0);
        }
        assert_eq!(
            got,
            want,
            "case {case}, {cols} columns: {:?}",
            String::from_utf8_lossy(&bytes[start.len()..])
        );
    }
    // A case is skipped only when the engine itself panics (an arithmetic overflow check of its debug build).
    assert!(engine_panics < 30, "{engine_panics} cases skipped");
}

#[test]
fn a_resize_reflows_the_line_being_written() {
    let mut p = PlainText::new();
    let mut lines = Vec::new();
    let t = SystemTime::UNIX_EPOCH;
    // 30 columns: the command wraps; the pane is widened to 80 before Enter: still one line.
    p.set_columns(30);
    p.feed(
        &cat(&[PROMPT, b"echo one; echo tw \ro; echo three"]),
        t,
        &mut |l, _| lines.push(l.to_string()),
    );
    p.set_columns(80);
    p.feed(b"\r\none\r\n", t, &mut |l, _| lines.push(l.to_string()));
    // Narrowed to 20: a long output line wraps at the new width; the CR goes to the start of its last row.
    p.set_columns(20);
    p.feed(
        &cat(&[&b"z".repeat(50), b"\r\x1b[Kshort\r\n"]),
        t,
        &mut |l, _| lines.push(l.to_string()),
    );
    assert_eq!(
        lines,
        [
            "user@host:~$ echo one; echo two; echo three".to_string(),
            "one".to_string(),
            "z".repeat(40) + "short",
        ]
    );
}

#[test]
fn a_wrapped_line_is_bounded_at_any_width() {
    for cols in [2u16, 7, 80, 500] {
        let long = vec![b'x'; MAX_LINE * 2 + 5];
        let out = plain_cols(cols, &long);
        assert!(out.iter().all(|l| l.chars().count() <= MAX_LINE), "{cols}");
        assert_eq!(
            out.iter().map(String::len).sum::<usize>(),
            MAX_LINE * 2 + 5,
            "{cols} columns: nothing lost"
        );
    }
}

/// End to end through the logger: the pane's width reaches the writer with the chunks, and a wrapped command line
/// is one line in the file, in New-file and Append mode alike.
#[test]
fn a_logger_told_the_pane_width_writes_wrapped_lines_whole() {
    let dir = tempfile::tempdir().expect("tmp");
    let bytes = bash_typed();
    for cfg in [
        config(dir.path(), Format::Plain),
        append_cfg(dir.path(), Format::Plain),
    ] {
        let files = log_to_files_cols(cfg, 30, &uneven(&bytes));
        let text = read_text(&files[0].0);
        assert!(
            text.lines()
                .any(|l| l == "user@host:~$ echo one; echo two; echo three"),
            "{text}"
        );
        assert!(!text.lines().any(|l| l.starts_with("cho ")), "{text}");
    }
}

/// SSH-115: what MyXterm typed by itself stands in the log as such, with headers off too, and never inside a line of the
/// session. A raw log keeps the session's own bytes in their order; the mark in it is one that terminals don't show.
#[test]
fn a_note_is_a_line_of_its_own() {
    for format in [Format::Plain, Format::Raw] {
        let dir = tempfile::tempdir().expect("tempdir");
        let (on, rx) = events();
        let cfg = config(dir.path(), format);
        let opener = file::RealOpener::new(&cfg.root, &cfg.template, names()).expect("template");
        let logger = start_with(Box::new(opener), &cfg, on, header_label(&names())).expect("start");
        let (first, _) = wait_for(&rx, |e| matches!(e, Event::Opened { .. }));
        let Event::Opened { path } = first else {
            unreachable!()
        };
        let mut tap = logger.tap();
        tap.observe(b"up\r\nfw01# ");
        logger.note("anti-idle: one\ntwo");
        // The writer takes it before more output comes.
        std::thread::sleep(Duration::from_millis(200));
        tap.observe(b"exit\r\n");
        assert!(logger.close(Duration::from_secs(5)));
        let text = std::fs::read_to_string(&path).expect("log");
        assert_eq!(text.matches("anti-idle: one").count(), 1, "{text:?}");
        match format {
            Format::Plain => {
                let lines: Vec<&str> = text.lines().collect();
                assert!(lines.contains(&"fw01# exit"), "{lines:?}");
                assert!(lines.iter().any(
                    |l| l.starts_with("=== MyXterm log · anti-idle: one") && l.ends_with("===")
                ));
            }
            Format::Raw => {
                let (before, rest) = text.split_once("\x1b_MyXterm: ").expect("the mark");
                let (_, after) = rest.split_once("\x1b\\").expect("its end");
                assert_eq!((before, after), ("up\r\nfw01# ", "exit\r\n"));
            }
        }
    }
}
