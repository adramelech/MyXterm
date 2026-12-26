//! One lock around every start of a program.
//!
//! Windows gives a new program every inheritable handle of ours unless the start names the handles one by one, and the
//! standard library's starts don't. The caged X server (`myxterm-x-launch`) needs two inheritable handles for the moment
//! of its start: the pipe with its cookie and the pipe of its log. Without a common lock a program that another thread
//! starts in that moment gets them too (measured with the first prototype: 164 pipes in 887 programs; none with it).
//!
//! Held only for the start itself, never while a program runs: `cmd.spawn_alone()` and then wait. So `output()` and
//! `status()` become a start with the pipes set, followed by `wait_with_output()` or `wait()`. Programs started without
//! handle inheritance (ConPTY shells) don't need it. `tests/every_start.rs` finds a start that forgets it.

use std::sync::{Mutex, PoisonError};

static STARTING: Mutex<()> = Mutex::new(());

/// Runs `f`, which starts one program and returns at once, while no other program is being started by MyXterm.
pub fn start<T>(f: impl FnOnce() -> T) -> T {
    let _one = STARTING.lock().unwrap_or_else(PoisonError::into_inner);
    f()
}

/// `spawn()` under the lock, for both kinds of `Command`.
pub trait SpawnAlone {
    type Child;
    fn spawn_alone(&mut self) -> std::io::Result<Self::Child>;
}

impl SpawnAlone for std::process::Command {
    type Child = std::process::Child;
    fn spawn_alone(&mut self) -> std::io::Result<Self::Child> {
        start(|| self.spawn())
    }
}

#[cfg(feature = "tokio")]
impl SpawnAlone for tokio::process::Command {
    type Child = tokio::process::Child;
    fn spawn_alone(&mut self) -> std::io::Result<Self::Child> {
        start(|| self.spawn())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[test]
    fn one_start_at_a_time_and_a_panic_does_not_stop_the_next() {
        static IN: AtomicU32 = AtomicU32::new(0);
        let _ = std::thread::spawn(|| start(|| panic!("a start that fails"))).join();
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    start(|| {
                        assert_eq!(IN.fetch_add(1, Ordering::SeqCst), 0);
                        std::thread::sleep(std::time::Duration::from_millis(2));
                        IN.fetch_sub(1, Ordering::SeqCst);
                    });
                });
            }
        });
    }
}
