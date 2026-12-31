//! SESS-127: own icons go along in sync, and own icons can be removed from the list (issue #515); the two were made on two
//! branches. Sessions and folders keep the number of a removed picture, so sync would bring it back at the next pass, against
//! what the person just confirmed. This test says nothing as long as nothing can be removed.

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

const ICONS: &str = "apps/desktop/src/own_icons.rs";

fn missing(icons: &str) -> Vec<&'static str> {
    if !icons.contains("fn delete_copies(") {
        return Vec::new();
    }
    let has = |f, what: &str| body(icons, f).contains(what);
    let mut out = Vec::new();
    if !has("remove", "change_removed(") || !has("add_file", "change_removed(") {
        out.push("`remove` has to remember the number, and `add_file` to forget that");
    }
    if !icons.contains("fn unwanted(&self)") {
        out.push("`Shelf::unwanted` has to tell sync which pictures were removed here");
    }
    for f in ["keep_one", "tidy_on", "add_file"] {
        if !has(f, "AT_WORK") {
            out.push("`keep_one`, `tidy_on` and `add_file` have to hold `AT_WORK` while they write or delete a copy");
            break;
        }
    }
    out
}

#[test]
fn a_removed_icon_does_not_come_back_with_sync() {
    let m = missing(&source(ICONS).expect("own_icons.rs"));
    assert!(m.is_empty(), "{ICONS}: {m:#?}");
}

#[test]
fn what_is_missing_is_found() {
    let icons = source(ICONS).expect("own_icons.rs");
    let with = |more: &str| missing(&format!("{more}\nfn delete_copies() {{\n}}\n"));
    assert_eq!(with("").len(), 3);
    let joined = ["remove", "add_file", "keep_one", "tidy_on"]
        .map(|f| format!("fn {f}() {{\n    AT_WORK.lock();\n    change_removed(dir);\n}}\n"))
        .concat();
    assert_eq!(with(&joined).len(), 1);
    assert_eq!(
        with(&(joined + "    fn unwanted(&self) {}\n")),
        Vec::<&str>::new()
    );
    assert!(
        body(&icons, "keep_one").contains("write_copy("),
        "the names are still right"
    );
}
