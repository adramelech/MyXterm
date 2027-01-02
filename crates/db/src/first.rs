//! The first word of a statement. Only for what this client itself can't or won't carry; it does not decide whether a
//! statement reads or writes, that is the server's part.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// `COPY`: another protocol, and files and programs on the server.
    Copy,
    /// `BEGIN`, `COMMIT` and the like: each statement has a transaction of its own.
    Transaction,
    /// `PREPARE`: `PREPARE TRANSACTION` would leave one on the server that holds its locks until somebody finds it, and a
    /// prepared statement outlives our `ROLLBACK`, behind a pooler for others too.
    Prepare,
    /// Nothing but spaces and comments.
    Nothing,
    /// `EXPLAIN` in front of a statement that already begins with it.
    Explain,
    /// More than [`MAX`], or a NUL in it.
    Unfit,
}

/// The longest statement.
pub const MAX: usize = 1024 * 1024;

/// The first word, in lower case, after spaces, comments, brackets and empty statements (`; COPY …` is one statement for
/// PostgreSQL).
pub fn first_word(sql: &str) -> Option<String> {
    let b = sql.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c | b';' | b'(' => i += 1,
            b'-' if b.get(i + 1) == Some(&b'-') => {
                while i < b.len() && b[i] != b'\n' && b[i] != b'\r' {
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                // They nest.
                let mut deep = 0usize;
                while i < b.len() {
                    match (b[i], b.get(i + 1)) {
                        (b'/', Some(b'*')) => {
                            deep += 1;
                            i += 2;
                        }
                        (b'*', Some(b'/')) => {
                            deep -= 1;
                            i += 2;
                            if deep == 0 {
                                break;
                            }
                        }
                        _ => i += 1,
                    }
                }
            }
            _ => break,
        }
    }
    let word: String = (sql.get(i..)?.chars())
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .take(64)
        .collect();
    (i < b.len()).then(|| word.to_ascii_lowercase())
}

/// Whether this client sends it.
pub fn check(sql: &str) -> Result<(), Refused> {
    if sql.len() > MAX || sql.contains('\0') {
        return Err(Refused::Unfit);
    }
    match first_word(sql).as_deref() {
        None => Err(Refused::Nothing),
        Some("copy") => Err(Refused::Copy),
        Some(
            "begin" | "start" | "commit" | "end" | "rollback" | "abort" | "savepoint" | "release",
        ) => Err(Refused::Transaction),
        Some("prepare") => Err(Refused::Prepare),
        Some(_) => Ok(()),
    }
}

/// The plan of `sql` without running it. The options are ours: the server takes only one list of them.
pub fn explain(sql: &str) -> Result<String, Refused> {
    check(sql)?;
    if first_word(sql).as_deref() == Some("explain") {
        return Err(Refused::Explain);
    }
    Ok(format!("EXPLAIN (ANALYZE false, FORMAT TEXT) {sql}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_word_is_found_behind_everything() {
        for s in [
            "copy t to stdout",
            "  \n\tCOPY t",
            "-- a\nCopy t",
            "-- a\rcopy t",
            "/* a /* b */ copy no */ COPY t",
            ";;COPY t",
            "/**/;--\n/*-- */(copy",
            "\u{b}\u{c}copy\"t\"",
        ] {
            assert_eq!(check(s), Err(Refused::Copy), "{s:?}");
        }
        for s in [
            "select 1",
            "copyx",
            "\"copy\"",
            "/* copy */ select",
            "(values (1))",
        ] {
            assert_eq!(check(s), Ok(()), "{s:?}");
        }
        for s in ["", "  ", "--copy", "/* never closed copy", ";", "/*/"] {
            assert_eq!(check(s), Err(Refused::Nothing), "{s:?}");
        }
        assert_eq!(check("Commit"), Err(Refused::Transaction));
        assert_eq!(check("END;"), Err(Refused::Transaction));
        for s in ["PREPARE TRANSACTION 'x'", "/**/;prepare p AS SELECT 1"] {
            assert_eq!(check(s), Err(Refused::Prepare), "{s:?}");
        }
        assert_eq!(explain("prepare p as select 1"), Err(Refused::Prepare));
        assert_eq!(check("select '\0'"), Err(Refused::Unfit));
        assert_eq!(check(&"x".repeat(MAX + 1)), Err(Refused::Unfit));
        assert_eq!(first_word("é").as_deref(), Some("é"));
    }

    #[test]
    fn explain_is_ours() {
        assert_eq!(
            explain("select 1").unwrap(),
            "EXPLAIN (ANALYZE false, FORMAT TEXT) select 1"
        );
        assert_eq!(
            explain("/**/ explain analyze delete from t"),
            Err(Refused::Explain)
        );
        assert_eq!(explain("copy t to stdout"), Err(Refused::Copy));
    }
}
