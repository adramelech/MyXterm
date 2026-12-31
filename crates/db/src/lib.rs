//! The database client's core (DB-001): PostgreSQL over any byte stream, for a tab that only reads. No interface types.
//!
//! The server is not trusted: lengths are checked before memory is taken, messages have their place in a state machine,
//! and its texts are shown through [`text::shown`]. The password leaves only as a SCRAM proof.

#![forbid(unsafe_code)]

pub mod fail;
pub mod first;
pub mod out;
pub mod pg;
pub mod place;
pub mod rows;
pub mod session;
pub mod text;
pub mod tls;
pub mod tree;
pub mod wire;

#[cfg(test)]
mod hostile;
#[cfg(any(test, feature = "made-up-server"))]
pub mod made_up;

#[cfg(test)]
mod tests {
    /// Errors and notices hold data ("Key (email)=(…) already exists") and quote the statement: neither the core nor the
    /// tab writes anything into a log, the terminal or a panic's message (review M8).
    #[test]
    fn nothing_of_the_server_is_logged() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let desk = dir.join("../../apps/desktop/src");
        let core = std::fs::read_dir(dir.join("src")).expect("src");
        let mut files: Vec<_> = core.map(|f| f.expect("file").path()).collect();
        files.retain(|f| !f.ends_with("made_up.rs") && !f.ends_with("hostile.rs"));
        files.extend(["db_view.rs", "db_page.rs", "db_query.rs"].map(|f| desk.join(f)));
        assert!(files.len() > 12);
        for f in files {
            let s = std::fs::read_to_string(&f).expect("readable");
            // Tests come last in a file.
            let s = s
                .split("#[cfg(test)]\nmod tests")
                .next()
                .unwrap_or_default();
            for w in [
                "log::",
                "tracing::",
                "println!",
                "eprint",
                "dbg!",
                "panic!(\"{",
            ] {
                // As a word of its own: `sessionlog::` is another crate.
                let used = s
                    .match_indices(w)
                    .any(|(i, _)| !s[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_'));
                assert!(!used, "{}: {w}", f.display());
            }
        }
    }
}
