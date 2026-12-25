//! Whole-process behaviour, each in a child process (this test binary re-runs itself with a mode variable): the
//! exit sequence after stdin ends, the panic hook, core dumps off, and on Linux dying with the parent.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use myxterm_helper::{Offer, contain, harden, install_panic_hook, spawn_commands};
use myxterm_remote_display::pipe::DecodeError;

const MODE: &str = "MYXTERM_HELPER_TEST_MODE";

fn child(test: &str, mode: &str) -> Command {
    let mut c = Command::new(std::env::current_exe().unwrap());
    c.args(["--exact", test, "--nocapture", "--test-threads=1"])
        .env(MODE, mode);
    c
}

fn mode() -> Option<String> {
    std::env::var(MODE).ok()
}

#[test]
fn the_process_exits_after_stdin_ends() {
    if mode().as_deref() == Some("commands") {
        let (tx, rx) = std::sync::mpsc::sync_channel::<u8>(4);
        spawn_commands(
            16,
            |tag, p: &[u8]| match (tag, p) {
                (1, [k]) => Ok(*k),
                _ => Err(DecodeError("unknown")),
            },
            |_| false,
            move |c| match tx.try_send(c) {
                Ok(()) => Offer::Sent,
                Err(std::sync::mpsc::TrySendError::Full(c)) => Offer::Full(c),
                Err(std::sync::mpsc::TrySendError::Disconnected(_)) => Offer::Closed,
            },
            || println!("gone"),
        );
        // The "session": prints commands until its queue is closed, then waits to be ended.
        while let Ok(k) = rx.recv() {
            println!("cmd {k}");
        }
        println!("closed");
        std::thread::sleep(Duration::from_secs(30));
        println!("survived");
        return;
    }
    let mut p = child("the_process_exits_after_stdin_ends", "commands")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = p.stdin.take().unwrap();
    stdin.write_all(&[2, 0, 0, 0, 1, 7]).unwrap();
    drop(stdin);
    let t = Instant::now();
    let status = p.wait().unwrap();
    let took = t.elapsed();
    let mut out = String::new();
    p.stdout.take().unwrap().read_to_string(&mut out).unwrap();
    assert!(status.success(), "{status:?} {out}");
    assert!(
        out.contains("cmd 7") && out.contains("closed") && out.contains("gone"),
        "{out}"
    );
    assert!(!out.contains("survived"), "{out}");
    // Goodbye 500 ms + backstop 2 s, generous upper bound for a loaded CI machine.
    assert!(
        took >= Duration::from_millis(2400) && took < Duration::from_secs(10),
        "{took:?}"
    );
}

#[test]
fn a_contained_panic_ends_nothing_but_the_next_one_does() {
    if mode().as_deref() == Some("contained") {
        harden();
        install_panic_hook("test-engine");
        std::thread::spawn(|| {
            assert_eq!(contain(|| 5), Some(5));
            assert_eq!(contain(|| -> u8 { panic!("SECRET-PAYLOAD") }), None);
            // Nested, and another thread meanwhile: each scope is its own.
            contain(|| assert_eq!(contain(|| -> u8 { panic!("SECRET-PAYLOAD") }), None)).unwrap();
            println!("contained");
            panic!("SECRET-PAYLOAD");
        });
        std::thread::sleep(Duration::from_secs(30));
        println!("survived");
        return;
    }
    let out = child(
        "a_contained_panic_ends_nothing_but_the_next_one_does",
        "contained",
    )
    .output()
    .unwrap();
    assert!(!out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stdout.contains("contained"), "{stdout}{stderr}");
    assert!(!stdout.contains("survived"), "{stdout}");
    assert_eq!(
        stderr.matches("test-engine: internal error at").count(),
        3,
        "{stderr}"
    );
    assert!(!stderr.contains("SECRET"), "{stderr}");
}

#[test]
fn a_panic_on_any_thread_ends_the_process_without_its_message() {
    if mode().as_deref() == Some("panic") {
        harden();
        install_panic_hook("test-engine");
        let _ = std::thread::spawn(|| panic!("SECRET-PAYLOAD from the server"));
        std::thread::sleep(Duration::from_secs(30));
        println!("survived");
        return;
    }
    let t = Instant::now();
    let out = child(
        "a_panic_on_any_thread_ends_the_process_without_its_message",
        "panic",
    )
    .output()
    .unwrap();
    assert!(t.elapsed() < Duration::from_secs(10));
    assert!(!out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stdout.contains("survived"), "{stdout}");
    assert!(
        stderr.contains("test-engine: internal error at"),
        "{stderr}"
    );
    assert!(stderr.contains("process.rs"), "{stderr}");
    assert!(!stderr.contains("SECRET-PAYLOAD"), "{stderr}");
}

#[cfg(unix)]
#[test]
fn core_dumps_are_off_after_harden() {
    if mode().as_deref() == Some("harden") {
        assert!(harden());
        let (soft, hard) =
            nix::sys::resource::getrlimit(nix::sys::resource::Resource::RLIMIT_CORE).unwrap();
        assert_eq!((soft, hard), (0, 0));
        #[cfg(target_os = "linux")]
        assert!(!nix::sys::prctl::get_dumpable().unwrap());
        println!("hardened");
        return;
    }
    let out = child("core_dumps_are_off_after_harden", "harden")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("hardened"));
}

/// Linux: the helper dies with the process that started it even while something else holds its stdin open.
#[cfg(target_os = "linux")]
#[test]
fn the_helper_dies_with_its_parent() {
    match mode().as_deref() {
        Some("helper") => {
            myxterm_helper::die_with_parent();
            std::thread::sleep(Duration::from_secs(30));
            println!("survived");
            return;
        }
        Some("middle") => {
            // Starts the helper with a stdin this process does not hold, prints its pid, then waits to be killed.
            let mut h = child("the_helper_dies_with_its_parent", "helper")
                .stdin(Stdio::inherit())
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            println!("pid {}", h.id());
            std::thread::sleep(Duration::from_secs(30));
            // Not reached when the test passes: the outer test kills this process first.
            let _ = h.wait();
            return;
        }
        _ => {}
    }
    let mut middle = child("the_helper_dies_with_its_parent", "middle")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // This process keeps the helper's stdin (inherited through the middle) open the whole time.
    let _held = middle.stdin.take();
    let mut out = middle.stdout.take().unwrap();
    let mut text = String::new();
    let mut buf = [0u8; 64];
    let pid = loop {
        let n = out.read(&mut buf).unwrap();
        assert!(n > 0, "middle ended early: {text}");
        text.push_str(&String::from_utf8_lossy(&buf[..n]));
        // The test harness may print "test <name> ... " on the same line before the middle's own output.
        if let Some(i) = text.find("pid ")
            && let Some(end) = text[i + 4..].find('\n')
        {
            break text[i + 4..i + 4 + end].trim().parse::<u32>().unwrap();
        }
    };
    std::thread::sleep(Duration::from_millis(300));
    middle.kill().unwrap();
    middle.wait().unwrap();
    let t = Instant::now();
    let alive = || {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .map(|s| !s.split(") ").nth(1).is_some_and(|r| r.starts_with('Z')))
            .unwrap_or(false)
    };
    while alive() {
        assert!(
            t.elapsed() < Duration::from_secs(5),
            "the helper outlived its parent"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}
