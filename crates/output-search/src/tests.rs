use super::*;
use std::fs;

fn all(dir: &Path, query: &str) -> (Vec<Hit>, Done) {
    let mut out = Vec::new();
    let (logs, casts) = (dir.join("logs"), dir.join("casts"));
    let stop = AtomicBool::new(false);
    let done = search(Some(&logs), Some(&casts), query, &stop, &mut |h| {
        out.push(h)
    });
    (out, done)
}

fn put(dir: &Path, name: &str, text: impl AsRef<[u8]>) -> PathBuf {
    let p = dir.join(name);
    fs::create_dir_all(p.parent().expect("folder")).expect("folder");
    fs::write(&p, text).expect("write");
    p
}

#[test]
fn a_line_is_found_in_logs_and_recordings() {
    let dir = tempfile::tempdir().expect("dir");
    let log = put(
        dir.path(),
        "logs/lab/sw1.log",
        "sw1# show int\r\nGi0/1 is Down, line protocol is down\r\nGi0/2 is up\r\n",
    );
    let cast = put(
        dir.path(),
        "casts/a.cast",
        concat!(
            "{\"version\":2,\"width\":80,\"height\":24}\n",
            "[0.5,\"o\",\"$ make\\r\\nlink d\"]\n",
            "[2.0,\"o\",\"\\u001b[31mown\\u001b[0m again\\r\\n\"]\n"
        ),
    );
    let (mut hits, done) = all(dir.path(), " DOWN ");
    assert_eq!((done.files, done.unread, done.more), (2, 0, false));
    hits.sort_by(|a, b| a.path.cmp(&b.path));
    assert_eq!(hits.len(), 2);
    // Written in two pieces with a colour between them; its time is the line's begin.
    assert_eq!(
        (&hits[0].path, hits[0].text.as_str()),
        (&cast, "link down again")
    );
    assert_eq!(hits[0].place, Place::At(Duration::from_millis(500)));
    assert_eq!(hits[1].path, log);
    assert_eq!(hits[1].place, Place::Line(2));
    assert_eq!(hits[1].text, "Gi0/1 is Down, line protocol is down");
    // A pattern is a text like any other.
    assert!(all(dir.path(), "d.wn").0.is_empty());
    assert!(all(dir.path(), "d").0.is_empty(), "too short");
    assert_eq!(all(&dir.path().join("none"), "down").1, Done::default());
}

#[test]
fn what_a_log_says_is_shown_as_text_only() {
    let dir = tempfile::tempdir().expect("dir");
    put(
        dir.path(),
        "logs/raw.log",
        b"\x1b]0;title error\x07\x1b[1;31mer\x1b[0mror\x1b[K \xe2\x80\xaetxt\x08\xff\n",
    );
    let (hits, _) = all(dir.path(), "error");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].text, "error \u{fffd}txt\u{fffd}\u{fffd}");
}

/// Long lines, binary files and many hits cost no more than the limits.
#[test]
fn everything_has_a_limit() {
    let dir = tempfile::tempdir().expect("dir");
    let mut long = "x".repeat(MAX_LINE - 10);
    long.push_str("needle");
    long.push_str(&"y".repeat(MAX_LINE * 2));
    long.push_str("needle\nneedle 2\n");
    put(dir.path(), "logs/long.log", &long);
    put(dir.path(), "logs/bin.log", b"\0needle\n");
    let (hits, done) = all(dir.path(), "needle");
    assert!(!done.more);
    let lines: Vec<_> = hits.iter().map(|h| h.place).collect();
    assert_eq!(lines, [Place::Line(1), Place::Line(2)]);
    assert!(hits[0].text.starts_with('\u{2026}') && hits[0].text.contains("needle"));
    assert!(hits[0].text.chars().count() <= SHOWN + 2);

    for i in 0..MAX_HITS / MAX_PER_FILE + 2 {
        put(dir.path(), &format!("logs/{i}.log"), "many\n".repeat(150));
    }
    let (hits, done) = all(dir.path(), "many");
    assert_eq!((hits.len(), done.more), (MAX_HITS, true));

    let stop = AtomicBool::new(true);
    let done = search(Some(dir.path()), None, "many", &stop, &mut |_| panic!());
    assert_eq!(done.files, 0);
}

/// A link could lead out of the folder, or in a circle.
#[cfg(unix)]
#[test]
fn links_are_not_followed() {
    let dir = tempfile::tempdir().expect("dir");
    let out = put(dir.path(), "elsewhere.log", "secret\n");
    put(dir.path(), "logs/own.log", "nothing\n");
    let logs = dir.path().join("logs");
    std::os::unix::fs::symlink(&out, logs.join("link.log")).expect("link");
    std::os::unix::fs::symlink(&logs, logs.join("round")).expect("link");
    let (hits, done) = all(dir.path(), "secret");
    assert!(hits.is_empty());
    assert_eq!(done.files, 1);
}

#[test]
fn the_lines_around_a_place() {
    let dir = tempfile::tempdir().expect("dir");
    let text: String = (1..=50).map(|i| format!("line {i}\r\n")).collect();
    let log = put(dir.path(), "a.log", text);
    let (first, lines) = around(&log, 10, 3, 2).expect("read");
    assert_eq!(first, 7);
    assert_eq!(
        lines,
        [
            "line 7", "line 8", "line 9", "line 10", "line 11", "line 12"
        ]
    );
    let (first, lines) = around(&log, 2, 30, 100).expect("read");
    assert_eq!((first, lines.len()), (1, 50));
    // It became shorter since.
    assert!(around(&log, 900, 3, 2).expect("read").1.is_empty());
    assert!(around(&dir.path().join("none"), 1, 1, 1).is_err());
}
