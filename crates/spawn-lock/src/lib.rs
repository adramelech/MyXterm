//! Whose turn it is to start a program, on Windows and macOS. On Linux there is nothing to wait for and this crate does
//! nothing at all.
//!
//! Windows gives a new program every inheritable handle of ours unless the start names the handles one by one, and the
//! standard library's starts don't. The caged X server (`myxterm-x-launch`) needs two inheritable handles for the moment
//! of its start: the pipe with its cookie and the pipe of its log. A program that another thread starts in that moment
//! would get them too (measured with the first prototype: 164 pipes in 887 programs; none with a lock).
//!
//! macOS can't make a pair of sockets that new programs don't get in one step: for a moment every program started then would
//! have them. The X server's pairs are made alone in the same way; its start itself is an ordinary one.
//!
//! So the X server starts alone ([`start_alone`]) and all others side by side ([`SpawnAlone::spawn_alone`]). They notice
//! each other only while an X server is being started; who never uses one never waits. Every wait has an end (`turns.rs`).
//!
//! Held only for the start itself, never while a program runs: `cmd.spawn_alone()` and then wait. So `output()` and
//! `status()` become a start with the pipes set, followed by `wait_with_output()` or `wait()`. Programs started without
//! handle inheritance (ConPTY shells) don't need it. `tests/every_start.rs` finds a start that forgets it.

#[cfg(any(windows, target_os = "macos", test))]
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
mod turns;

#[cfg(any(windows, target_os = "macos"))]
pub use turns::Busy;

#[cfg(any(windows, target_os = "macos"))]
static TURNS: turns::Turns = turns::Turns::new();

/// Runs `f`, which starts one program and returns at once. Not while an X server is being started.
pub fn start<T>(f: impl FnOnce() -> T) -> T {
    #[cfg(any(windows, target_os = "macos"))]
    return TURNS.beside(f);
    #[cfg(not(any(windows, target_os = "macos")))]
    f()
}

/// The X server's start: `f` runs while MyXterm starts no other program, after at most `wait`. `reach(true)` makes its
/// handles inheritable just before `f`; `reach(false)` takes that back, once: after `f` or, when `f` hangs and others
/// can't wait any longer, before they go on. The `bool` says that this happened.
#[cfg(any(windows, target_os = "macos"))]
pub fn start_alone<T>(
    wait: std::time::Duration,
    reach: impl Fn(bool) + Send + 'static,
    f: impl FnOnce() -> T,
) -> Result<(T, bool), Busy> {
    TURNS.alone(wait, reach, f)
}

/// `spawn()` in its turn, for both kinds of `Command`.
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
    use std::time::{Duration, Instant};

    /// Gate R2, M1: a start that hangs (a virus scanner, a dead network path) holds up no other one.
    #[test]
    fn a_hanging_start_holds_up_no_other() {
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let (inside, is_in) = std::sync::mpsc::channel();
        let hung = std::thread::spawn(move || {
            start(|| {
                inside.send(()).unwrap();
                // Not for ever, so that a lock fails this test instead of hanging it.
                let _ = wait.recv_timeout(Duration::from_secs(10));
            })
        });
        is_in.recv().unwrap();
        let come = Instant::now();
        std::thread::scope(|s| (0..8).for_each(|_| drop(s.spawn(|| start(|| ())))));
        assert!(
            come.elapsed() < Duration::from_secs(5),
            "{:?}",
            come.elapsed()
        );
        go.send(()).unwrap();
        hung.join().unwrap();
    }
}
