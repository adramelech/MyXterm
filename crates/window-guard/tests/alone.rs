//! One MyXterm while the screen is shared (code review C1), with real processes and a real window. This file plays the
//! other MyXterm, too: one of an older version, which knows nothing of all this.
#![cfg(windows)]

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use myxterm_window_guard::{Guard, Only, Told, others, shared_elsewhere};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DispatchMessageW, GetMessageW, MSG, WS_EX_NOACTIVATE, WS_POPUP, WS_VISIBLE,
};
use windows_sys::core::w;

const ROLE: &str = "MYXTERM_TEST_ROLE";

fn counts() -> (Arc<AtomicU32>, Told) {
    let n = Arc::new(AtomicU32::new(0));
    let of = Arc::clone(&n);
    (
        n,
        Box::new(move || {
            of.fetch_add(1, Ordering::SeqCst);
        }),
    )
}

fn until(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < end, "never: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// One test: the name is one for the whole session.
#[test]
fn one_myxterm_while_the_screen_is_shared() {
    assert!(!shared_elsewhere(Duration::ZERO));
    let (told, tell) = counts();
    let only = Only::take(tell).unwrap().expect("nobody shares");
    assert!(Only::take(counts().1).unwrap().is_none(), "two at once");
    // Another start: it may not open a window, and the one that shares hears of it.
    let began = Instant::now();
    assert!(shared_elsewhere(Duration::from_millis(500)));
    assert!(began.elapsed() >= Duration::from_millis(500));
    until("told", || told.load(Ordering::SeqCst) == 1);
    // At a restart the old one goes while the new one waits.
    let goes = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        drop(only);
    });
    assert!(!shared_elsewhere(Duration::from_secs(5)));
    goes.join().unwrap();
    assert!(Only::take(counts().1).unwrap().is_some());

    // One that doesn't ask.
    assert_eq!(others().unwrap(), []);
    let (seen, see) = counts();
    let guard = Guard::start(see, counts().1).unwrap();
    assert!(guard.look().alone);
    let dir = std::env::temp_dir().join(format!("myxterm-another-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // Whatever the case of its name.
    let file = dir.join("MyXterm.exe");
    std::fs::copy(std::env::current_exe().unwrap(), &file).unwrap();
    let start = |role: &str| {
        let mut child = Command::new(&file)
            .args(["--exact", "plays_another", "--ignored", "--nocapture"])
            .env(ROLE, role)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap()).lines();
        assert!(out.any(|l| l.unwrap_or_default().contains("SAYS ready")));
        child
    };
    // Without a window: the bridge for AI agents. A guest doesn't reach it from the screen.
    let mut bridge = start("bridge");
    assert_eq!(others().unwrap(), []);
    let mut app = start("window");
    until("its window is seen", || seen.load(Ordering::SeqCst) > 0);
    let all = others().unwrap();
    assert_eq!(all.len(), 1, "{all:?}");
    assert_eq!(all[0].process, app.id());
    assert!(all[0].file.as_ref().unwrap().ends_with("MyXterm.exe"));
    assert!(!guard.look().alone);
    for p in [&mut app, &mut bridge] {
        p.kill().unwrap();
        p.wait().unwrap();
    }
    until("alone again", || guard.look().alone);
    drop(guard);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
#[ignore = "a role, started by one_myxterm_while_the_screen_is_shared"]
fn plays_another() {
    let Ok(role) = std::env::var(ROLE) else {
        return;
    };
    if role == "bridge" {
        println!("\nSAYS ready");
        std::thread::sleep(Duration::from_secs(60));
        return;
    }
    // SAFETY: a window of a class of the system's, and its messages, on this thread.
    unsafe {
        let window = CreateWindowExW(
            WS_EX_NOACTIVATE,
            w!("STATIC"),
            w!("another"),
            WS_POPUP | WS_VISIBLE,
            10,
            10,
            60,
            40,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        );
        assert!(!window.is_null());
        println!("\nSAYS ready");
        // Ends by itself if nobody ends it.
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(60));
            std::process::exit(0);
        });
        let mut msg = MSG::default();
        while GetMessageW(&raw mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            DispatchMessageW(&raw const msg);
        }
    }
}
