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

/// The Mac App Store edition starts nothing but the helpers inside its own app and the system's `ping`. The sandbox alone
/// doesn't see to that: it lets an app start `/bin/ps` or `/usr/bin/open`, which then run in the same sandbox. Every feature
/// that needs a program is off there; this is the last line behind them, and every start in MyXterm goes through it
/// (`tests/every_start.rs`).
#[cfg_attr(not(feature = "mac-app-store"), allow(dead_code))]
mod own_only {
    use std::ffi::OsStr;
    use std::io;
    use std::path::Path;

    /// Whether `program` may start, for an app whose executable is `me`.
    pub fn allowed(program: &OsStr, me: Option<&Path>) -> bool {
        let p = Path::new(program);
        if ["/sbin/ping", "/sbin/ping6"].iter().any(|t| p == *t) {
            return true;
        }
        let Some(dir) = me.and_then(Path::parent) else {
            return false;
        };
        // No `..`: the path must lie in the app as it is written.
        p.is_absolute()
            && p.starts_with(dir)
            && !p.components().any(|c| c == std::path::Component::ParentDir)
    }

    #[cfg(feature = "mac-app-store")]
    pub fn check(program: &OsStr) -> io::Result<()> {
        if allowed(program, std::env::current_exe().ok().as_deref()) {
            return Ok(());
        }
        Err(refused(program))
    }

    pub fn refused(program: &OsStr) -> io::Error {
        let name = Path::new(program)
            .file_name()
            .unwrap_or(program)
            .to_string_lossy()
            .into_owned();
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("the App Store edition doesn't start other programs ({name})"),
        )
    }
}

/// `spawn()` in its turn, for both kinds of `Command`.
pub trait SpawnAlone {
    type Child;
    fn spawn_alone(&mut self) -> std::io::Result<Self::Child>;
}

/// For a process that replaces itself with `cmd` (`exec`): whether this edition may.
pub fn may_become(cmd: &std::process::Command) -> std::io::Result<()> {
    #[cfg(feature = "mac-app-store")]
    own_only::check(cmd.get_program())?;
    let _ = cmd;
    Ok(())
}

/// `output()` and `status()` where no X server can be starting: programs of macOS and Linux, and processes that aren't the
/// app itself. They don't wait for a turn, but the edition's rule holds for them, too.
pub trait RunElsewhere {
    fn output_elsewhere(&mut self) -> std::io::Result<std::process::Output>;
    fn status_elsewhere(&mut self) -> std::io::Result<std::process::ExitStatus>;
}

impl RunElsewhere for std::process::Command {
    fn output_elsewhere(&mut self) -> std::io::Result<std::process::Output> {
        #[cfg(feature = "mac-app-store")]
        own_only::check(self.get_program())?;
        self.output()
    }

    fn status_elsewhere(&mut self) -> std::io::Result<std::process::ExitStatus> {
        #[cfg(feature = "mac-app-store")]
        own_only::check(self.get_program())?;
        self.status()
    }
}

impl SpawnAlone for std::process::Command {
    type Child = std::process::Child;
    fn spawn_alone(&mut self) -> std::io::Result<Self::Child> {
        #[cfg(feature = "mac-app-store")]
        own_only::check(self.get_program())?;
        start(|| self.spawn())
    }
}

#[cfg(feature = "tokio")]
impl SpawnAlone for tokio::process::Command {
    type Child = tokio::process::Child;
    fn spawn_alone(&mut self) -> std::io::Result<Self::Child> {
        #[cfg(feature = "mac-app-store")]
        own_only::check(self.as_std().get_program())?;
        start(|| self.spawn())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// MAS-001: only what lies in the app itself, and ping. Not on Windows: a path of a Mac isn't absolute there.
    #[cfg(unix)]
    #[test]
    fn the_app_store_edition_starts_only_its_own_programs() {
        use std::ffi::OsStr;
        use std::path::Path;
        let me = Path::new("/Applications/MyXterm.app/Contents/MacOS/myxterm");
        let ok = |p: &str| own_only::allowed(OsStr::new(p), Some(me));
        assert!(ok(
            "/Applications/MyXterm.app/Contents/MacOS/myxterm-rdp-engine"
        ));
        assert!(ok("/sbin/ping") && ok("/sbin/ping6"));
        for p in [
            "/bin/zsh",
            "/usr/bin/ssh",
            "ssh",
            "/sbin/ping/../../bin/sh",
            "/Applications/MyXterm.app/Contents/MacOS/../../../../bin/sh",
            "/Applications/MyXterm.app/Contents/MacOS-x/tool",
            "",
        ] {
            assert!(!ok(p), "{p}");
        }
        assert!(!own_only::allowed(OsStr::new("/bin/sh"), None));
        let said = own_only::refused(OsStr::new("/usr/bin/ssh")).to_string();
        assert!(said.contains("(ssh)") && !said.contains("/usr"), "{said}");
    }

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
