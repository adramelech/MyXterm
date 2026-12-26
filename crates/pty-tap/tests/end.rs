//! BUG-262: a child that ignores the hang-up was waited for without end.
#![cfg(unix)]

use alacritty_terminal::event::WindowSize;
use alacritty_terminal::tty::{EventedReadWrite, Options, Shell, new};
use myxterm_pty_tap::{HANG_UP, Observer, TapPty, Verdict};
use std::io::Read;
use std::time::{Duration, Instant};

struct Pass;

impl Observer for Pass {
    fn observe(&mut self, bytes: &mut [u8]) -> Verdict {
        Verdict::Pass(bytes.len())
    }
}

/// How long dropping the terminal of `script` takes, once it has said "ready".
fn drop_takes(script: &str) -> Duration {
    let options = Options {
        shell: Some(Shell::new(
            "/bin/sh".into(),
            vec!["-c".into(), script.into()],
        )),
        ..Options::default()
    };
    let size = WindowSize {
        num_lines: 24,
        num_cols: 80,
        cell_width: 1,
        cell_height: 1,
    };
    let pty = new(&options, size, 0).expect("start sh");
    let mut pty = TapPty::new(pty, Pass).expect("wrap");
    let (mut seen, mut buf) = (Vec::new(), [0u8; 256]);
    let start = Instant::now();
    while !seen.windows(5).any(|w| w == b"ready") {
        assert!(start.elapsed() < Duration::from_secs(20), "{seen:?}");
        match pty.reader().read(&mut buf) {
            Ok(n) => seen.extend_from_slice(&buf[..n]),
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    let start = Instant::now();
    drop(pty);
    start.elapsed()
}

#[test]
fn a_child_that_ignores_the_hang_up_is_killed() {
    let took = drop_takes("trap '' HUP; echo ready; while :; do sleep 1; done");
    assert!(took >= HANG_UP, "it had its time: {took:?}");
    assert!(took < HANG_UP + Duration::from_secs(10), "{took:?}");
}

#[test]
fn a_child_that_ends_is_not_waited_for_longer() {
    let took = drop_takes("echo ready; while :; do sleep 1; done");
    assert!(took < HANG_UP, "{took:?}");
}
