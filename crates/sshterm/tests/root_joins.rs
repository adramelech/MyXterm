//! AUTO-107 meets two things that were made on other branches: the app lock (APP-110) and the recording (REC-001). Nothing
//! else would fail if they were put together without a thought, so this test does: it says nothing as long as they aren't in
//! the tree. That no observer of the output gets an echoed password, whatever its mailbox, is tested in the terminal crate
//! (`no_observer_ever_gets_an_echoed_secret`); here, that a recording is such an observer.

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

fn locked_missing(root: &str) -> Vec<&'static str> {
    if body(root, "secret_locked_out").contains("app_lock::locked()") {
        return Vec::new();
    }
    vec!["`secret_locked_out` has to ask `crate::app_lock::locked()`"]
}

fn recorder_missing(terminal: &str, tee: &str) -> Vec<&'static str> {
    let mut out = Vec::new();
    if !body(terminal, "set_recorder").contains(".set(tee::For::Record,") {
        out.push(
            "`Session::set_recorder` has to put the recorder into the tee, like the session log",
        );
    }
    if !body(tee, "observe").contains("self.tee.next(bytes)") {
        out.push("`TeeReader::observe` lost the guard that holds an echoed password back");
    }
    if tee.matches("s(bytes)").count() != 1 || !body(tee, "give").contains("s(bytes)") {
        out.push("only `TeeReader::give` calls an observer");
    }
    if !tee.contains("fn no_observer_ever_gets_an_echoed_secret(") {
        out.push("the test over all mailboxes is gone");
    }
    out
}

#[test]
fn no_saved_password_goes_out_while_the_app_is_locked() {
    if app_lock().is_some() {
        let root = source("apps/desktop/src/root_password.rs").expect("root_password.rs");
        let m = locked_missing(&root);
        assert!(m.is_empty(), "{m:#?}");
    }
}

#[test]
fn a_recording_gets_its_output_behind_the_guard() {
    let terminal = source("crates/terminal/src/lib.rs").expect("the terminal");
    let tee = source("crates/terminal/src/tee.rs").expect("the tee");
    if source("crates/recording/Cargo.toml").is_some() || terminal.contains("fn set_recorder(") {
        let m = recorder_missing(&terminal, &tee);
        assert!(m.is_empty(), "{m:#?}");
    }
}

#[test]
fn what_is_missing_is_found() {
    let gate = |ask: &str| {
        code(&format!(
            "impl V {{\n    fn secret_locked_out(&mut self) -> bool {{\n        {ask}\n        false\n    }}\n}}\n"
        ))
    };
    let ask = "if self.exited || crate::app_lock::locked() { return true; }";
    assert!(locked_missing(&gate(ask)).is_empty());
    assert_eq!(locked_missing(&gate("")).len(), 1);
    assert_eq!(locked_missing(&gate(&format!("// {ask}"))).len(), 1);

    // The guard as it is here, with a recorder in the tee; then a tee as it was before it, and a recorder beside the tee.
    let tee = source("crates/terminal/src/tee.rs").expect("the tee");
    let into = "impl S {\n    fn set_recorder(&self) {\n        t.set(tee::For::Record, sink);\n    }\n}\n";
    assert_eq!(recorder_missing(into, &tee), Vec::<&str>::new());
    let before = "impl R {\n    fn observe(&mut self) {\n        if let Some(s) = sink {\n            s(bytes);\n        }\n    }\n}\n";
    assert_eq!(recorder_missing(into, before).len(), 3);
    assert_eq!(recorder_missing("", &tee).len(), 1);
}
