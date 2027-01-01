//! The parts of diff that a comparison of configurations needs.

mod common;

use common::Place;

#[test]
fn what_counts_as_a_difference() {
    let place = Place::new();
    place.file("a", "one two\nthree\n");
    for (name, text, options) in [
        ("spaces", "one   two \nthree\n", "-b"),
        ("nospaces", "onetwo\nth ree\n", "-w"),
        ("case", "ONE two\nThree\n", "-i"),
        ("dos", "one two\r\nthree\r\n", "--strip-trailing-cr"),
        ("both", "ONE  two\nthree\n", "-ib"),
        ("both", "ONE  two\nthree\n", "-iub"),
    ] {
        place.file(name, text);
        let plain = place.sh(&format!("diff a {name}"));
        assert!(
            plain.status == 1 && !plain.out.is_empty(),
            "{name}: {plain:?}"
        );
        assert_eq!(place.out(&format!("diff {options} a {name}")), "", "{name}");
    }
    // A line that differs is still found, and the others are not shown as changed.
    place.file("other", "one  two\nfour\n");
    let done = place.sh("diff -bu a other | tail -n +4");
    assert_eq!(done.out, " one two\n-three\n+four\n");
}

#[test]
fn folders() {
    let place = Place::new();
    for (name, text) in [
        ("x/same", "s\n"),
        ("y/same", "s\n"),
        ("x/sub/f", "1\n"),
        ("y/sub/f", "2\n"),
        ("x/only", "o\n"),
    ] {
        place.file(name, text);
    }
    let done = place.sh("diff -r x y");
    assert_eq!(done.status, 1);
    assert!(done.out.contains("Only in x: only"), "{done:?}");
    assert!(
        done.out
            .contains("diff -r x/sub/f y/sub/f\n1c1\n< 1\n---\n> 2\n"),
        "{done:?}"
    );
    let done = place.sh("diff -ruN x y");
    assert!(
        done.out.contains("--- x/only") && done.out.contains("\n-o\n"),
        "{done:?}"
    );
    assert_eq!(place.sh("diff -rq x y").out.matches("differ").count(), 1);
    assert_eq!(place.sh("diff -r x x").status, 0);
    assert_eq!(place.sh("diff x/same nothing").status, 2);
}

#[test]
fn dev_null() {
    let place = Place::new();
    place.file("a", "one\n");
    let done = place.sh("diff -u /dev/null a");
    assert_eq!(done.status, 1, "{done:?}");
    assert!(
        done.out.starts_with("--- /dev/null\t") && done.out.ends_with("@@ -0,0 +1 @@\n+one\n"),
        "{done:?}"
    );
    // The other commands take it as a name as well.
    assert_eq!(place.out("grep one a /dev/null"), "a:one\n");
    assert_eq!(place.out("cat /dev/null a /dev/null"), "one\n");
    assert_eq!(place.out("cp /dev/null a && wc -c < a"), "0\n");
    place.file("a", "one\n");
    assert_eq!(place.out("cp a /dev/null; dd if=a of=/dev/null status=none; dd if=/dev/null of=b status=none; wc -c < b"), "0\n");
    assert_eq!(
        place.out("head -n1 /dev/null; cat /dev/null; echo x > /dev/null; tail -n1 < /dev/null"),
        ""
    );
}
