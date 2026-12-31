//! which, clear, stat, awk and less. The last two are programs beside this one, built by packaging/windows/unix-tools; the
//! tests with them need `MYXTERM_UNIX_HELPERS` to name their folder and fail in CI without it.
#![cfg(windows)]

mod common;

use common::{PROMPT, Place};

/// Puts awk and less beside the program. `false`: they aren't here, and that is allowed on a developer's computer only.
fn helpers() -> bool {
    let Some(from) = std::env::var_os("MYXTERM_UNIX_HELPERS") else {
        assert!(
            std::env::var_os("CI").is_none(),
            "MYXTERM_UNIX_HELPERS isn't set"
        );
        eprintln!("skipped: MYXTERM_UNIX_HELPERS isn't set");
        return false;
    };
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let beside = std::path::Path::new(common::PROGRAM)
            .parent()
            .expect("a folder");
        for name in ["myxterm-awk.exe", "myxterm-less.exe"] {
            std::fs::copy(std::path::Path::new(&from).join(name), beside.join(name)).expect(name);
        }
    });
    true
}

#[test]
fn which() {
    let place = Place::new();
    assert_eq!(place.out("which grep awk"), "grep\nawk\n");
    assert_eq!(
        place.out("which cmd").to_lowercase(),
        "c:/windows/system32/cmd.exe\n"
    );
    assert_eq!(place.sh("which nonsense-xyz").status, 1);
    assert_eq!(place.out("echo x | $(which grep) x"), "x\n");
    // Not what lies in this folder.
    place.file("nonsense-xyz.exe", "");
    assert_eq!(place.sh("which nonsense-xyz").status, 1);
}

#[test]
fn stat() {
    let place = Place::new();
    place.file("a.txt", "12345");
    assert_eq!(
        place.out("stat -c '%n %s %F %a %A %%' a.txt ."),
        "a.txt 5 regular file 644 -rw-r--r-- %\n. 0 directory 755 drwxr-xr-x %\n"
    );
    assert_eq!(
        place.out("[ $(stat -c %Y a.txt) -le $(date +%s) ] && echo old"),
        "old\n"
    );
    assert_eq!(
        place.out("stat --printf='%5s|%-3s|\\n' a.txt"),
        "    5|5  |\n"
    );
    let all = place.out("stat a.txt");
    assert!(
        all.contains("File: 'a.txt'") && all.contains("Modify: 20"),
        "{all}"
    );
    for line in ["stat nothing", "stat -c %q a.txt", "stat", "stat -c"] {
        assert_eq!(place.sh(line).status, 1, "{line}");
    }
}

#[test]
fn clear_and_the_screen() {
    let place = Place::new();
    let mut console = place.console();
    console.enter("echo first=$((1+1))");
    console.wait_for("first=2");
    console.enter("clear");
    console.wait_for(PROMPT);
    assert_eq!(console.status(), 0);
}

#[test]
fn awk() {
    if !helpers() {
        return;
    }
    let place = Place::new();
    place.file("a", "one 1\nдва 2\n");
    assert_eq!(
        place.out("awk '{ s += $2; print length($1) } END { print s }' a"),
        "3\n3\n3\n"
    );
    assert_eq!(
        place.out("cat a | awk -F' ' -v x=7 'NR==1 { print $1, x }'"),
        "one 7\n"
    );
    // Its own shell, though none is on the PATH: system(), a pipe out and a pipe in.
    assert_eq!(place.out("awk 'BEGIN { system(\"echo sys | tr a-z A-Z\"); print \"b\\na\" | \"sort\"; close(\"sort\"); \"echo in\" | getline x; print x }'"), "SYS\na\nb\nin\n");
    assert_eq!(
        place
            .sh("awk 'BEGIN { print \"e\" > \"/dev/stderr\"; exit 3 }'")
            .status,
        3
    );
    assert_eq!(place.out("awk '{ print }' /dev/null"), "");
    #[cfg(windows)]
    for name in ["f.", "f ", "d./f", "f..."] {
        place.file("f", "precious\n");
        for how in [">", ">>"] {
            let done = place.sh(&format!("awk 'BEGIN {{ print 1 {how} \"{name}\" }}'"));
            assert_ne!(done.status, 0, "{name}: {done:?}");
            assert_eq!(place.read("f"), "precious\n", "{name}");
        }
    }
    assert_eq!(
        place.out("find . -name a -exec awk 'NR==1 { print $2 }' {} ';'"),
        "1\n"
    );
    let mut console = place.console();
    console.enter("awk 'BEGIN { while (1) x++ }'; echo tick");
    std::thread::sleep(std::time::Duration::from_millis(1500));
    console.clear();
    console.press("\x03");
    console.wait_for(PROMPT);
    assert_eq!(console.status(), 130);
}

#[test]
fn less() {
    if !helpers() {
        return;
    }
    let place = Place::new();
    place.file(
        "a",
        (1..=200)
            .map(|n| format!("строка {n}\n"))
            .collect::<String>(),
    );
    // Into a pipe they are like cat.
    assert_eq!(place.out("less a | tail -n1"), "строка 200\n");
    assert_eq!(place.out("more a | tail -n1"), "строка 200\n");
    let mut console = place.console();
    console.enter("cat a | less");
    console.wait_for("строка 20");
    console.press("G");
    console.wait_for("строка 200");
    console.press("/строка 77$\r");
    console.press("?строка 77$\r");
    console.wait_for("строка 77");
    // Neither ends it: Ctrl+C is a key of less, and `!` would start a program.
    console.press("\x03");
    console.clear();
    console.press("!echo wrong=$((1+1))\r");
    std::thread::sleep(std::time::Duration::from_millis(700));
    assert!(!console.text().contains("wrong=2"), "{}", console.text());
    console.press("\r1G");
    console.wait_for("строка 3");
    assert!(!console.text().contains(PROMPT), "{}", console.text());
    console.press("q");
    console.wait_for(PROMPT);
    assert!(console.is_alive());
}

#[test]
fn the_other_names_in_dev() {
    let place = Place::new();
    let run =
        place.sh("echo to-err > /dev/stderr; echo to-out > /dev/stdout; echo x >> /dev/stderr");
    assert_eq!(
        (run.out.as_str(), run.err.as_str()),
        ("to-out\n", "to-err\nx\n")
    );
    assert_eq!(place.out("echo in | cat /dev/stdin"), "in\n");
    assert_eq!(place.out("echo b | grep -c b /dev/stdin"), "1\n");
    assert_eq!(
        place.out("while read -r line; do echo \"<$line>\"; done < /dev/stdin <<< hi"),
        "<hi>\n"
    );
    assert_eq!(place.out("echo b | sort - /dev/null"), "b\n");
}

#[test]
fn dev_null_as_a_file_name() {
    let place = Place::new();
    for (line, want) in [
        ("touch /dev/null; echo $?", "0\n"),
        ("truncate -s 0 /dev/null; echo $?", "0\n"),
        ("tail -n 1 /dev/null; echo $?", "0\n"),
        ("head -n 1 /dev/null; echo $?", "0\n"),
        ("ls /dev/null", "/dev/null\n"),
        ("find /dev/null", "/dev/null\n"),
        (
            "echo x > f; cat /dev/null f; tail -n 1 f /dev/null",
            "x\nx\n",
        ),
        ("find . -name f -exec grep x {} /dev/null ';'", "./f:x\n"),
        ("find . -name f -exec cp /dev/null {} ';'; wc -c < f", "0\n"),
    ] {
        assert_eq!(place.out(line), want, "{line}");
    }
    assert!(!place.has("NUL"));
    // It has no end, so it waits.
    assert_eq!(place.sh("timeout 1 tail -f /dev/null").status, 124);
}
