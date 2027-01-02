//! SSH-017 and the app lock (APP-110) were made on two branches. The rules of a forwarded agent refuse while MyXterm is
//! locked, but only the lock can tell them. Nothing else would fail without that, so this test does: it says nothing as long
//! as there is no app lock, and fails as soon as there is one that doesn't tell.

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

fn missing(lock: &str) -> Vec<&'static str> {
    let has = |f, what: &str| body(lock, f).contains(what);
    let mut out = Vec::new();
    if !has("lock_with", "self.ends_with_the_lock(") {
        out.push("`lock_with` doesn't call `ends_with_the_lock`");
    }
    if !has("ends_with_the_lock", "agent_use::set_locked(true)") {
        out.push("`ends_with_the_lock` has to call `myxterm_sshterm::agent_use::set_locked(true)`");
    }
    if !has("lock_opened", "agent_use::set_locked(false)") {
        out.push("`lock_opened` has to call `myxterm_sshterm::agent_use::set_locked(false)`");
    }
    out
}

/// Without it a server could use the forwarded agent of a locked MyXterm.
#[test]
fn the_app_lock_tells_the_forwarded_agent() {
    if let Some(lock) = app_lock() {
        let m = missing(&lock);
        assert!(m.is_empty(), "{LOCK}: {m:#?}");
    }
}

#[test]
fn a_lock_that_says_nothing_is_found() {
    let lock = |on: &str, off: &str| {
        code(&format!(
            "impl Workspace {{\n    fn lock_with(&mut self) {{\n        self.ends_with_the_lock(cx);\n    }}\n\n    \
             fn ends_with_the_lock(&mut self) {{\n        self.menu = None;\n        {on}\n    }}\n\n    \
             fn lock_opened(&mut self) {{\n        {off}\n    }}\n}}\n"
        ))
    };
    let (on, off) = (
        "myxterm_sshterm::agent_use::set_locked(true);",
        "myxterm_sshterm::agent_use::set_locked(false);",
    );
    assert_eq!(missing(&lock(on, off)), Vec::<&str>::new());
    assert_eq!(missing(&lock("", "")).len(), 2);
    assert_eq!(missing(&lock(off, on)).len(), 2, "the wrong way round");
    assert_eq!(missing(&lock(&format!("// {on}"), off)).len(), 1);
    assert_eq!(missing("").len(), 3);
}
