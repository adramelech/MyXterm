//! Whose sign-in a control socket belongs to (BUG-340, issue #523).
//!
//! A typed password is stored only after OpenSSH said that this pane's `ssh` is signed in, and the way to ask is the
//! ControlMaster at the pane's control socket. With `ControlPersist` that master is a daemon: OpenSSH forks it twice, its
//! parent is process 1, and nothing in the process table leads back to the pane's `ssh`. Such a master is the pane's own
//! only if all of this holds, else nobody knows whose sign-in it is:
//! - only this pane was signing in at that name when the password was sent ([`Turn::Sole`]);
//! - it wasn't there yet right before that, and process and socket are younger than that ([`Process`], [`Socket`]);
//! - both belong to this user. The socket is in the app's own 0700 directory, and ssh itself names the process.
//!
//! A pane that comes while another one is signing in at the same name gets a name of its own ([`Turn::Busy`]); once a
//! master is up, further panes ride it as before ([`Turn::Shared`]). The turn is a file lock in the control directory, so
//! a second MyXterm of the same user is covered too, and a crash leaves nothing behind that has to be cleaned up.

use std::collections::HashMap;
use std::fs::{File, OpenOptions, TryLockError};
use std::hash::{Hash as _, Hasher as _};
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

/// Lock files at most. Two names that share one only make the second pane sign in at a name of its own.
const SLOTS: u64 = 64;
/// Names kept at most.
const MAX_UP: usize = 512;

/// Where the sockets of the names are that this process has used, as `ssh -G` said it. `None`: a master was up there, and
/// an older ssh didn't name the path. ssh makes the socket only when it is signed in, so one that exists is a master's.
fn up() -> std::sync::MutexGuard<'static, HashMap<String, Option<PathBuf>>> {
    static UP: OnceLock<Mutex<HashMap<String, Option<PathBuf>>>> = OnceLock::new();
    UP.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner())
}

fn exists(socket: &Path) -> bool {
    std::fs::symlink_metadata(socket).is_ok()
}

/// The control socket of a pane: everything that makes its name, not the path (`%C` is ssh's to fill in).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    dir: PathBuf,
    name: String,
}

/// The right to sign in at one [`Place`], until it is dropped.
#[derive(Debug)]
pub struct Sole {
    lock: File,
}

impl Drop for Sole {
    /// Closing the file isn't enough: a program that another thread starts right now has a copy of it until its `exec`,
    /// and the lock would stay as long as that.
    fn drop(&mut self) {
        let _ = self.lock.unlock();
    }
}

#[derive(Debug)]
pub enum Turn {
    /// Nobody else signs in here.
    Sole(Sole),
    /// A master is up: this pane rides it and is asked nothing.
    Shared,
    /// Another pane is signing in here right now.
    Busy,
    /// The lock file can't be used (a file system without locks): nobody can say whose a master is.
    Unknown,
}

impl Place {
    /// `dir`: the app's private (0700) control directory.
    pub fn new(dir: &Path, name: String) -> Place {
        Place {
            dir: dir.to_path_buf(),
            name,
        }
    }

    fn is_up(&self) -> bool {
        match up().get(&self.name) {
            Some(Some(socket)) => exists(socket),
            Some(None) => true,
            None => false,
        }
    }

    /// Whether a pane that starts now may sign in at this name. Nothing is waited for.
    pub fn turn(&self) -> Turn {
        if self.is_up() {
            return Turn::Shared;
        }
        match self.lock() {
            // It signed in between the two looks.
            Turn::Busy if self.is_up() => Turn::Shared,
            t => t,
        }
    }

    /// The lock alone, for a pane whose master went away before it could ride it.
    pub(crate) fn lock(&self) -> Turn {
        let mut h = std::hash::DefaultHasher::new();
        self.name.hash(&mut h);
        let path = self.dir.join(format!("turn-{:02}", h.finish() % SLOTS));
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(path);
        let Ok(file) = file else {
            return Turn::Unknown;
        };
        match file.try_lock() {
            Ok(()) => Turn::Sole(Sole { lock: file }),
            Err(TryLockError::WouldBlock) => Turn::Busy,
            Err(TryLockError::Error(_)) => Turn::Unknown,
        }
    }

    /// The control directory's owner: this user (`connect::control_dir` made sure of it).
    pub(crate) fn owner(&self) -> Option<u32> {
        std::fs::symlink_metadata(&self.dir).ok().map(|m| m.uid())
    }

    /// Where the socket of this name is, or `None` once a master is up and nobody knows where.
    pub(crate) fn socket_is(&self, socket: Option<&Path>) {
        let mut up = up();
        if up.len() >= MAX_UP {
            up.retain(|_, s| s.as_deref().is_some_and(exists));
        }
        if up.len() < MAX_UP || up.contains_key(&self.name) {
            up.insert(self.name.clone(), socket.map(Path::to_path_buf));
        }
    }
}

/// A control socket on the disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Socket {
    pub owner: u32,
    pub made: SystemTime,
}

impl Socket {
    /// `None`: there is none, or it is something else (a link is not followed).
    pub fn at(path: &Path) -> Option<Socket> {
        let m = std::fs::symlink_metadata(path).ok()?;
        m.file_type().is_socket().then_some(())?;
        Some(Socket {
            owner: m.uid(),
            made: m.modified().ok()?,
        })
    }
}

/// A running process: whose, and for how long.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Process {
    pub owner: u32,
    /// In whole seconds on macOS, rounded down.
    pub age: Duration,
}

impl Process {
    /// `None`: it is gone, or this system doesn't say.
    pub fn of(pid: u32) -> Option<Process> {
        #[cfg(target_os = "macos")]
        {
            use myxterm_spawn_lock::RunElsewhere as _;
            // As `askpass::parent_pid`: structured, the system's own program, an empty environment.
            let out = std::process::Command::new("/bin/ps")
                .args(["-o", "uid=,etime=", "-p", &pid.to_string()])
                .env_clear()
                .stdin(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .output_elsewhere()
                .ok()?;
            if !out.status.success() || out.stdout.len() > 128 {
                return None;
            }
            from_ps(std::str::from_utf8(&out.stdout).ok()?)
        }
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            use std::io::Read as _;
            let owner = std::fs::metadata(format!("/proc/{pid}")).ok()?.uid();
            let read = |path: &str| {
                let mut text = String::new();
                let file = File::open(path).ok()?;
                file.take(4096).read_to_string(&mut text).ok()?;
                Some(text)
            };
            let age = age_from_proc(&read(&format!("/proc/{pid}/stat"))?, &read("/proc/uptime")?)?;
            Some(Process { owner, age })
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "android")))]
        {
            let _ = pid;
            None
        }
    }
}

/// `  501 01-02:03:04` (`ps -o uid=,etime=`: days, hours, minutes, seconds; days and hours only when there are any).
#[cfg(any(target_os = "macos", test))]
fn from_ps(text: &str) -> Option<Process> {
    let mut words = text.split_whitespace();
    let (owner, time) = (words.next()?.parse().ok()?, words.next()?);
    let (days, time) = time.split_once('-').unwrap_or(("0", time));
    let mut secs: u64 = days.parse::<u64>().ok()?;
    let parts: Vec<u64> = (time.split(':').map(|p| p.parse().ok())).collect::<Option<_>>()?;
    let (h, m, s) = match parts[..] {
        [m, s] => (0, m, s),
        [h, m, s] => (h, m, s),
        _ => return None,
    };
    secs = secs * 86_400 + h * 3_600 + m * 60 + s;
    words.next().is_none().then_some(Process {
        owner,
        age: Duration::from_secs(secs),
    })
}

/// From `/proc/<pid>/stat` (field 22: the start, in hundredths of a second since the computer started) and
/// `/proc/uptime`.
#[cfg(any(target_os = "linux", target_os = "android", test))]
fn age_from_proc(stat: &str, uptime: &str) -> Option<Duration> {
    // The program's name may hold spaces and brackets: count from the last one.
    let rest = &stat[stat.rfind(')')? + 1..];
    let start: f64 = rest.split_whitespace().nth(19)?.parse().ok()?;
    let up: f64 = uptime.split_whitespace().next()?.parse().ok()?;
    Duration::try_from_secs_f64((up - start / 100.0).max(0.0)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_pane_signs_in_at_a_name_and_the_next_ones_ride_its_master() {
        let dir = tempfile::tempdir().expect("dir");
        let socket = dir.path().join("cm");
        let place = Place::new(dir.path(), format!("one {}", dir.path().display()));
        let first = place.turn();
        assert!(matches!(first, Turn::Sole(_)), "{first:?}");
        assert!(matches!(place.turn(), Turn::Busy), "it is signing in");
        // Signed in: everybody rides, also while the first one still holds the lock.
        std::fs::write(&socket, b"").expect("socket");
        place.socket_is(Some(&socket));
        assert!(matches!(place.turn(), Turn::Shared));
        drop(first);
        assert!(matches!(place.turn(), Turn::Shared));
        // The master is gone: the next pane signs in itself.
        std::fs::remove_file(&socket).expect("gone");
        assert!(matches!(place.turn(), Turn::Sole(_)));
    }

    /// A child started meanwhile has the lock file open too: the lock goes with the pane all the same.
    #[test]
    fn the_turn_ends_though_a_child_has_a_copy_of_the_file() {
        let dir = tempfile::tempdir().expect("dir");
        let place = Place::new(dir.path(), format!("copy {}", dir.path().display()));
        let Turn::Sole(sole) = place.turn() else {
            panic!("free");
        };
        let copy = sole.lock.try_clone().expect("copy");
        assert!(matches!(place.turn(), Turn::Busy));
        drop(sole);
        assert!(matches!(place.turn(), Turn::Sole(_)));
        drop(copy);
    }

    #[test]
    fn a_process_and_a_socket_say_whose_and_how_old_they_are() {
        let ps = |t: &str| from_ps(t).map(|p| (p.owner, p.age.as_secs()));
        assert_eq!(ps("  501       00:07\n"), Some((501, 7)));
        assert_eq!(ps("0 02:03:04"), Some((0, 7_384)));
        assert_eq!(ps("501 01-02:03:04"), Some((501, 93_784)));
        for odd in ["", "501", "x 00:07", "501 7", "501 a:b", "501 00:07 more"] {
            assert_eq!(ps(odd), None, "{odd}");
        }
        let stat = "4242 (ssh: /a (b) [mux]) S 1 4242 4242 0 -1 4194624 1 0 0 0 0 0 0 0 20 0 1 0 100250 1 1";
        let age = |up: &str| age_from_proc(stat, up);
        assert_eq!(age("1003.50 9.9"), Some(Duration::from_secs(1)));
        assert_eq!(
            age("1000.00 9.9"),
            Some(Duration::ZERO),
            "never before it started"
        );
        assert_eq!(age(""), None);
        assert_eq!(age_from_proc("4242 (ssh) S 1", "9 9"), None);

        let dir = tempfile::tempdir().expect("dir");
        let mine = Place::new(dir.path(), "three".into())
            .owner()
            .expect("owner");
        let before = SystemTime::now() - Duration::from_secs(1);
        let mut child = std::process::Command::new("sleep")
            .arg("20")
            .spawn()
            .expect("sleep");
        let p = Process::of(child.id());
        let _ = child.kill();
        let _ = child.wait();
        let p = p.expect("a process of ours");
        assert!(p.owner == mine && p.age < Duration::from_secs(10), "{p:?}");
        let path = dir.path().join("s");
        let _listener = std::os::unix::net::UnixListener::bind(&path).expect("bind");
        let s = Socket::at(&path).expect("socket");
        assert!(s.owner == mine && s.made > before);
        // Not a socket, a link to one, nothing.
        std::fs::write(dir.path().join("f"), b"").expect("file");
        std::os::unix::fs::symlink(&path, dir.path().join("l")).expect("link");
        for no in ["f", "l", "none"] {
            assert_eq!(Socket::at(&dir.path().join(no)), None, "{no}");
        }
    }

    #[test]
    fn without_a_place_for_the_lock_nothing_is_claimed() {
        let place = Place::new(Path::new("/nonexistent/myxterm"), "two".into());
        assert!(matches!(place.turn(), Turn::Unknown));
    }
}
