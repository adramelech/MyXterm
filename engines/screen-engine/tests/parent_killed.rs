//! The helper isn't in the job that ends with the app (code review S1): it must let go of a guest's keys when MyXterm is
//! killed. So it must end by itself, and for certain. Real processes: this file plays MyXterm, too.
#![cfg(any(windows, target_os = "linux"))]

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use myxterm_remote_display::supervisor::Update;
use myxterm_screen_share::link::{self, First, Helper};
use myxterm_screen_share::pipe::{Event, Ours, Password};
use myxterm_screen_share::plan::{PORT, Plan, USUAL, Way};

const ROLE: &str = "MYXTERM_TEST_ROLE";
const APP: &str = if cfg!(windows) {
    "myxterm.exe"
} else {
    "myxterm"
};

/// A folder with "MyXterm" (this test) and the helper beside it, as in a package: the helper serves nobody else.
fn installed(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("myxterm-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(std::env::current_exe().unwrap(), dir.join(APP)).unwrap();
    let helper = env!("CARGO_BIN_EXE_myxterm-screen-engine");
    std::fs::copy(helper, dir.join(link::FILE)).unwrap();
    dir
}

/// Starts this test's program in a role, and reads the first line it says.
fn role(dir: &Path, role: &str) -> (Child, String) {
    let mut child = Command::new(dir.join(APP))
        .args(["--exact", role, "--ignored", "--nocapture"])
        .env(ROLE, role)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let out = BufReader::new(child.stdout.take().unwrap());
    let line = (out.lines().map_while(Result::ok))
        .find_map(|l| l.split_once("SAYS ").map(|(_, rest)| rest.to_string()))
        .unwrap_or_default();
    (child, line)
}

#[cfg(target_os = "linux")]
fn lives(process: u32) -> bool {
    let stat = std::fs::read_to_string(format!("/proc/{process}/stat")).unwrap_or_default();
    // One that has ended can wait for somebody to ask how.
    (stat.rsplit_once(") ")).is_some_and(|(_, rest)| !rest.starts_with('Z'))
}

#[cfg(windows)]
fn lives(process: u32) -> bool {
    let out = Command::new("tasklist")
        .args(["/NH", "/FO", "CSV", "/FI", &format!("PID eq {process}")])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).contains(&format!("\"{process}\""))
}

/// How long it takes until it is gone.
fn gone_after(process: u32, at_most: Duration) -> Duration {
    let began = Instant::now();
    while lives(process) {
        assert!(began.elapsed() < at_most, "{process} still runs");
        std::thread::sleep(Duration::from_millis(100));
    }
    began.elapsed()
}

#[test]
#[cfg_attr(target_os = "linux", ignore = "needs an X server of its own (Xvfb)")]
fn a_killed_myxterm_leaves_no_helper() {
    let dir = installed("killed");
    let (mut app, line) = role(&dir, "plays_myxterm");
    let (helper, port) = line.split_once(' ').expect("the helper listens");
    let (helper, port): (u32, u16) = (helper.parse().unwrap(), port.parse().unwrap());
    assert!(lives(helper));
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());
    // `kill` is what the task manager does: no code of it runs any more.
    app.kill().unwrap();
    app.wait().unwrap();
    gone_after(helper, Duration::from_secs(8));
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err());
    let _ = std::fs::remove_dir_all(dir);
}

/// One that hangs, and hears nothing of the pipe's end.
#[test]
fn a_process_that_hangs_ends_after_its_parent() {
    let dir = installed("hangs");
    let (mut parent, line) = role(&dir, "plays_a_parent");
    let child: u32 = line.parse().expect("the child runs");
    std::thread::sleep(Duration::from_secs(2));
    assert!(lives(child), "it lives as long as its parent");
    parent.kill().unwrap();
    parent.wait().unwrap();
    gone_after(child, Duration::from_secs(8));
    let _ = std::fs::remove_dir_all(dir);
}

fn is_role(name: &str) -> bool {
    std::env::var(ROLE).is_ok_and(|r| r == name)
}

#[test]
#[ignore = "a role, started by a_killed_myxterm_leaves_no_helper"]
fn plays_myxterm() {
    if !is_role("plays_myxterm") {
        return;
    }
    let file = link::file(&std::env::current_exe().unwrap()).expect("the helper is beside it");
    let ours = Ours {
        processes: vec![std::process::id()],
        windows: Vec::new(),
    };
    for port in PORT + 1000.. {
        let plan = Plan {
            way: Way::ThisComputer,
            port,
            monitor: None,
            stop_after: USUAL,
        };
        let first = First::Share(ours.clone(), plan, Password::made().unwrap());
        let helper = Helper::spawn(&file, first, Box::new(|| {})).expect("it starts");
        for _ in 0..200 {
            let mut news = Vec::new();
            helper.poll(&mut news);
            for u in news {
                match u {
                    Update::Event(Event::Listening(port)) => {
                        println!("\nSAYS {} {port}", helper.pid());
                        std::thread::sleep(Duration::from_secs(60));
                        return;
                    }
                    Update::Exited(why) => println!("the helper ended: {why:?}"),
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(port < PORT + 1005, "no helper listens");
    }
}

#[test]
#[ignore = "a role, started by a_process_that_hangs_ends_after_its_parent"]
fn plays_a_parent() {
    if !is_role("plays_a_parent") {
        return;
    }
    let dir = std::env::current_exe().unwrap();
    let (child, line) = role(dir.parent().unwrap(), "hangs");
    assert_eq!(line, "ready");
    println!("\nSAYS {}", child.id());
    std::thread::sleep(Duration::from_secs(60));
}

#[test]
#[ignore = "a role, started by plays_a_parent"]
fn hangs() {
    if !is_role("hangs") {
        return;
    }
    #[cfg(target_os = "linux")]
    use myxterm_screen::linux as system;
    #[cfg(windows)]
    use myxterm_screen::win as system;
    assert!(system::end_after_parent(Duration::from_secs(1)));
    println!("\nSAYS ready");
    std::thread::sleep(Duration::from_secs(120));
}
