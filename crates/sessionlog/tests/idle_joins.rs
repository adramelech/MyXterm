//! SSH-115 (anti-idle) meets two things that were made on other branches: the app lock (APP-110) ends it, and a recording
//! (REC-001) has to say which keys no person pressed. A recording is a logger with a format of its own: the control string of
//! a raw log between its lines would make the file one that no player reads. Nothing else would fail, so this test does. It
//! says nothing as long as the two aren't in the tree.

use std::path::Path;

/// A file of the repository, without the lines that are only comments. `None`: it isn't there.
fn source(path: &str) -> Option<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    assert!(
        root.join("apps/desktop/src/workspace.rs").exists(),
        "this test reads the sources of the app"
    );
    match std::fs::read_to_string(root.join(path)) {
        Ok(s) => Some(code(&s)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => panic!("{path}: {e}"),
    }
}

fn code(s: &str) -> String {
    (s.lines().filter(|l| !l.trim_start().starts_with("//")))
        .flat_map(|l| [l, "\n"])
        .collect()
}

/// The function `name`, up to the closing brace in the column where it begins; empty if there is none.
fn body<'a>(src: &'a str, name: &str) -> &'a str {
    let Some(at) = src.find(&format!("fn {name}(")) else {
        return "";
    };
    let line = src[..at].rfind('\n').map_or(0, |n| n + 1);
    let first = &src[line..];
    let column = first.len() - first.trim_start().len();
    let end = format!("\n{}}}\n", &first[..column]);
    first.find(&end).map_or(first, |e| &first[..e])
}

const LOCK: &str = "apps/desktop/src/app_lock.rs";

/// The app lock, once it is in the tree.
fn app_lock() -> Option<String> {
    let lock = source(LOCK);
    assert!(
        lock.is_some() || source("crates/app-lock/Cargo.toml").is_none(),
        "the app lock isn't in {LOCK} any more: this test has to look where it is now"
    );
    lock
}

fn lock_missing(lock: &str, anti: &str) -> Vec<&'static str> {
    let mut out = Vec::new();
    if !body(lock, "ends_with_the_lock").contains("End::AppLocked") {
        out.push("`ends_with_the_lock` has to end anti-idle in every pane, with `End::AppLocked`");
    }
    // A session that connects again while it is locked begins anew.
    if !body(anti, "anti_idle_look").contains("app_lock::locked()") {
        out.push("`anti_idle_look` has to ask `crate::app_lock::locked()` before it presses a key");
    }
    out
}

/// What would let a key that nobody pressed count as somebody at the keyboard: the app lock notes what goes through a window,
/// so anti-idle writes to the session and never makes an event or takes the way of a typed key.
fn puts_off_the_lock(anti: &str) -> Vec<&'static str> {
    [
        "dispatch_",
        "last_input",
        "unused_for",
        ".typed(",
        ".send_input(",
        ".write(",
        ".paste",
    ]
    .into_iter()
    .filter(|way| anti.contains(way))
    .collect()
}

/// The test of it in the running app; it can be written only where the lock is.
const PUTS_OFF: &str = "fn its_keys_do_not_put_off_the_app_lock(";

fn recorder_missing(log: &str, writer: &str, cast: &str, anti: &str) -> Vec<&'static str> {
    let mut out = Vec::new();
    if !log.contains("notes.push(") {
        out.push("`Logger::note` is gone");
    }
    if !writer.contains(".note(") || !body(writer, "batch").contains("encoder") {
        out.push("`Writer::batch`: with an encoder a note goes through `Encoder::note`, never `note_line`");
    }
    if !body(cast, "note").contains("event('m'") {
        out.push("`CastWriter::note` has to write an event of its own, \"m\"");
    }
    if !body(anti, "anti_idle_on_record").contains("self.recording") {
        out.push("`anti_idle_on_record` has to tell the recording, too");
    }
    out
}

fn anti_idle() -> String {
    source("apps/desktop/src/anti_idle.rs").expect("anti_idle.rs")
}

#[test]
fn the_app_lock_ends_anti_idle() {
    if let Some(lock) = app_lock() {
        let m = lock_missing(&lock, &anti_idle());
        assert!(m.is_empty(), "{m:#?}");
        let tests = source("apps/desktop/src/anti_idle_tests.rs").expect("its tests");
        assert!(
            tests.contains(PUTS_OFF),
            "anti_idle_tests.rs needs `{PUTS_OFF}…)`: after a press `Workspace::unused_for` goes on counting"
        );
        assert!(
            !lock.contains(".alerts()"),
            "the app lock counts what a session wrote: that has anti-idle's keys in it"
        );
    }
}

#[test]
fn the_keys_of_anti_idle_are_no_input_of_a_person() {
    let anti = anti_idle();
    assert!(anti.contains(".press_idle("), "the door of its own");
    assert_eq!(puts_off_the_lock(&anti), Vec::<&str>::new());
    assert_eq!(
        puts_off_the_lock("window.dispatch_keystroke(k, cx); self.typed(b, cx)"),
        ["dispatch_", ".typed("]
    );
}

#[test]
fn a_recording_marks_the_keys_that_nobody_pressed() {
    let log = source("crates/sessionlog/src/lib.rs").expect("the session log");
    let cast = source("crates/recording/src/encode.rs");
    if cast.is_none() && !log.contains("trait Encoder") {
        return;
    }
    let writer = source("crates/sessionlog/src/writer.rs").expect("its writer");
    let m = recorder_missing(&log, &writer, &cast.unwrap_or_default(), &anti_idle());
    assert!(m.is_empty(), "{m:#?}");
}

#[test]
fn what_is_missing_is_found() {
    let f = |name: &str, does: &str| {
        code(&format!(
            "impl X {{\n    fn {name}(&mut self) {{\n        {does}\n    }}\n}}\n"
        ))
    };
    let ends = "p.anti_idle_over(End::AppLocked, cx);";
    let asks = "if crate::app_lock::locked() {}";
    let of = |a, b| lock_missing(&f("ends_with_the_lock", a), &f("anti_idle_look", b)).len();
    assert_eq!(
        (of(ends, asks), of("", asks), of(ends, ""), of("", "")),
        (0, 1, 1, 2)
    );

    let (log, writer) = (
        f("note", "q.notes.push(what);"),
        f(
            "batch",
            "if self.encoder.is_some() { self.encode(|e, out| e.note(what, now, out)) }",
        ),
    );
    let cast = f("note", "self.event('m', out, |o| escape(what, o));");
    let anti = f(
        "anti_idle_on_record",
        "if let Some(r) = &self.recording { r.logger.note(TEXT); }",
    );
    assert_eq!(
        recorder_missing(&log, &writer, &cast, &anti),
        Vec::<&str>::new()
    );
    // As it is on this branch alone.
    let alone = |p| source(p).expect("a source");
    let log = alone("crates/sessionlog/src/lib.rs");
    let plain = f("batch", "self.out.note_line(what, self.format)");
    assert_eq!(recorder_missing(&log, &plain, "", "").len(), 3);
}
