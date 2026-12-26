//! A command-line program of this computer, asked something: `kubectl` (CONT-001), `tailscale` (SESS-110).
//!
//! The program is found by its full path, at known places and for `kubectl` in the folders of `PATH` ([`find`]), never
//! relative to the current folder, and on Windows only as an `.exe` (a `.cmd` would go through `cmd.exe`, which reads
//! arguments anew). It gets its arguments one by one; there is no shell. [`ask`] ends after a time and reads at most a
//! number of bytes, whatever the program does, and what the program started (a sign-in plugin that waits for a browser)
//! ends with it; [`end_all`] does so when MyXterm quits. Blocking: for a thread of its own.

#![forbid(unsafe_code)]

use myxterm_spawn_lock::SpawnAlone as _;
use std::ffi::{OsStr, OsString};
use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

/// Most bytes kept of what the program says about a problem.
const MAX_ERRORS: usize = 16 * 1024;
/// After the program ended, what it wrote is waited for this long: a program it started may still hold the pipe.
const LAST_WORDS: Duration = Duration::from_millis(500);

/// A program, and the folders where it finds the helpers it starts itself (kubectl's sign-in plugins).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tool {
    pub program: PathBuf,
    /// `PATH` for the program: the places looked at after the ones of MyXterm's own `PATH`.
    pub path: OsString,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    pub ok: bool,
    /// The first bytes of its output.
    pub out: Vec<u8>,
    pub err: Vec<u8>,
    /// There was more output than was asked for; the program was ended.
    pub cut: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failed {
    /// It didn't end in time and was ended.
    TimedOut,
    /// It couldn't be started. The system's words.
    NotStarted(String),
}

/// The first `name` (without `.exe`) in `places` or, after them, in the absolute folders of `path`.
pub fn find(name: &str, places: &[PathBuf], path: Option<&OsStr>) -> Option<Tool> {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let mine: Vec<PathBuf> = path
        .map(std::env::split_paths)
        .into_iter()
        .flatten()
        .collect();
    let absolute =
        |v: &[PathBuf]| -> Vec<PathBuf> { v.iter().filter(|d| d.is_absolute()).cloned().collect() };
    let (places, mine) = (absolute(places), absolute(&mine));
    let program = (places.iter().chain(&mine))
        .map(|d| d.join(&file))
        .find(|p| runs(p))?;
    let mut all = mine;
    for p in places {
        if !all.contains(&p) {
            all.push(p);
        }
    }
    Some(Tool {
        program,
        // A folder with a separator in its name can't be in a PATH at all.
        path: std::env::join_paths(&all).unwrap_or_default(),
    })
}

#[cfg(unix)]
fn runs(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn runs(p: &Path) -> bool {
    p.is_file()
}

/// The user's home folder joined with `rest`; nothing without one.
fn at_home(rest: &[&str]) -> Vec<PathBuf> {
    let home = myxterm_paths::home_dir();
    (home.into_iter().filter(|h| h.is_absolute()))
        .flat_map(|h| rest.iter().map(move |r| h.join(r)))
        .collect()
}

#[cfg(windows)]
fn under(var: &str, rest: &[&str]) -> Vec<PathBuf> {
    let base = std::env::var_os(var).map(PathBuf::from);
    (base.into_iter().filter(|h| h.is_absolute()))
        .flat_map(|h| rest.iter().map(move |r| h.join(r)))
        .collect()
}

/// The folders of `path`, without relative and empty entries (a `:` at the end is common). `None` when everybody can
/// write to one of them; who owns it, its group and the folders above it aren't looked at.
#[cfg(unix)]
fn trusted(path: &OsStr) -> Option<Vec<PathBuf>> {
    use std::os::unix::fs::MetadataExt as _;
    (std::env::split_paths(path).filter(|d| d.is_absolute()))
        .map(|d| {
            let open = std::fs::metadata(&d).is_ok_and(|m| m.mode() & 0o002 != 0);
            (!open).then_some(d)
        })
        .collect()
}

/// The user's own order first, as in a terminal; the known places after it. With a `PATH` that somebody else could put
/// a program into, only the known places.
#[cfg(unix)]
fn as_in_a_terminal(name: &str, places: &[PathBuf], path: Option<&OsStr>) -> Option<Tool> {
    let mut all = path.and_then(trusted).unwrap_or_default();
    all.extend_from_slice(places);
    find(name, &all, None)
}

/// `kubectl` of this computer: the one of the user's `PATH`, else where its makers, the package managers and the desktop
/// products put it. On Windows, where nothing here can tell who may write into a folder, the known places come first.
pub fn kubectl() -> Option<Tool> {
    #[cfg(windows)]
    let places = {
        let mut v = under(
            "ProgramFiles",
            &["Docker\\Docker\\resources\\bin", "Kubernetes\\Minikube"],
        );
        v.extend(under("ProgramData", &["chocolatey\\bin"]));
        v.extend(under("LOCALAPPDATA", &["Microsoft\\WinGet\\Links"]));
        v.extend(at_home(&["scoop\\shims", ".rd\\bin", ".azure-kubectl"]));
        v
    };
    #[cfg(not(windows))]
    let places = {
        let mut v: Vec<PathBuf> = [
            "/usr/local/bin",
            "/opt/homebrew/bin",
            "/usr/bin",
            "/bin",
            "/opt/local/bin",
            "/snap/bin",
            "/home/linuxbrew/.linuxbrew/bin",
            "/Applications/Docker.app/Contents/Resources/bin",
        ]
        .map(PathBuf::from)
        .into();
        v.extend(at_home(&[
            ".local/bin",
            "bin",
            ".rd/bin",
            ".orbstack/bin",
            "google-cloud-sdk/bin",
            ".asdf/shims",
        ]));
        v
    };
    let path = std::env::var_os("PATH");
    #[cfg(windows)]
    return find("kubectl", &places, path.as_deref());
    #[cfg(not(windows))]
    as_in_a_terminal("kubectl", &places, path.as_deref())
}

/// `tailscale` of this computer. The one inside the macOS app answers as a command-line program when it gets
/// arguments. Only where its makers install it: `PATH` isn't asked.
pub fn tailscale() -> Option<Tool> {
    #[cfg(windows)]
    let places = under("ProgramFiles", &["Tailscale"]);
    #[cfg(target_os = "macos")]
    let places: Vec<PathBuf> = [
        "/Applications/Tailscale.app/Contents/MacOS",
        "/usr/local/bin",
        "/opt/homebrew/bin",
    ]
    .map(PathBuf::from)
    .into();
    #[cfg(not(any(windows, target_os = "macos")))]
    let places: Vec<PathBuf> = [
        "/usr/bin",
        "/usr/local/bin",
        "/usr/sbin",
        "/snap/bin",
        "/run/current-system/sw/bin",
    ]
    .map(PathBuf::from)
    .into();
    // The app's program is "Tailscale"; Linux and Windows have it in small letters.
    #[cfg(target_os = "macos")]
    if let Some(t) = find("Tailscale", &places[..1], None) {
        return Some(t);
    }
    find("tailscale", &places, None)
}

/// Runs the program with `args`, gives it `input`, and reads at most `most` bytes of what it prints, within `within`.
///
/// The arguments arrive as they are. A name that somebody else chose must not begin with `-`, or the program reads it as
/// an option: the caller checks it, and puts `--` before the first one wherever the program knows that.
pub fn ask(
    tool: &Tool,
    args: &[String],
    input: Option<&[u8]>,
    most: usize,
    within: Duration,
) -> Result<Ran, Failed> {
    let end = Instant::now() + within;
    let mut cmd = Command::new(&tool.program);
    cmd.args(args)
        .env("PATH", &tool.path)
        // Never inherit a Bitwarden session key from MyXterm's launch environment (VAULT-102 F10).
        .env_remove("BW_SESSION")
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if !cfg!(windows) {
        cmd.env("LC_ALL", "C");
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        // Not the folder MyXterm was started in: a program looks for its libraries there too.
        if let Some(own) = tool.program.parent() {
            cmd.current_dir(own);
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        cmd.process_group(0);
    }
    let mut child = Running::start(&mut cmd).map_err(|e| Failed::NotStarted(e.to_string()))?;
    if let (Some(mut to), Some(text)) = (child.pipes.stdin.take(), input) {
        // Beside the reading: a program that prints first and reads later doesn't hold up both sides. When it is ended,
        // so is this. A program that doesn't read says so itself.
        let text = text.to_vec();
        std::thread::spawn(move || {
            let _ = to.write_all(&text);
        });
    }
    let (tx, rx) = mpsc::channel();
    let read = |from: Option<Box<dyn Read + Send>>, most: usize, which: usize| {
        let tx = tx.clone();
        std::thread::spawn(move || {
            // One byte more than is kept says that there was more. The rest is read and thrown away: a program that
            // can't go on writing never ends.
            let mut left = most + 1;
            let mut from = from;
            let mut buf = [0; 16 * 1024];
            while let Some(n @ 1..) = (from.as_mut()).and_then(|f| f.read(&mut buf).ok()) {
                let n = n.min(left);
                left -= n;
                if n > 0 && tx.send((which, buf[..n].to_vec())).is_err() {
                    return;
                }
            }
            // An empty piece is the end.
            let _ = tx.send((which, Vec::new()));
        });
    };
    read(child.pipes.stdout.take().map(|p| Box::new(p) as _), most, 0);
    read(
        child.pipes.stderr.take().map(|p| Box::new(p) as _),
        MAX_ERRORS,
        1,
    );
    let mut got = [Vec::new(), Vec::new()];
    let mut open = [true, true];
    let mut status = None;
    let mut until = end;
    while got[0].len() <= most && (status.is_none() || open.contains(&true)) {
        let now = Instant::now();
        if now >= until {
            match status {
                // A program it left behind holds a pipe open.
                Some(_) => break,
                None => return Err(Failed::TimedOut),
            }
        }
        // `tx` lives on here, so this waits also when both pipes are done and only the program's end is missing.
        if let Ok((which, piece)) = rx.recv_timeout((until - now).min(Duration::from_millis(20))) {
            open[which] &= !piece.is_empty();
            got[which].extend_from_slice(&piece);
        }
        if status.is_none()
            && let Some(s) = child.ended()
        {
            status = Some(s);
            until = end.min(Instant::now() + LAST_WORDS);
        }
    }
    let [mut out, mut err] = got;
    let cut = out.len() > most;
    out.truncate(most);
    err.truncate(MAX_ERRORS);
    Ok(Ran {
        ok: cut || status.is_some_and(|s| s.success()),
        out,
        err,
        cut,
    })
}

/// The process groups of the programs that run now, for [`end_all`]. An id is in here only while its program isn't
/// reaped, so it can't belong to anybody else.
static GROUPS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

fn groups() -> MutexGuard<'static, Vec<u32>> {
    GROUPS.lock().unwrap_or_else(|p| p.into_inner())
}

/// Ends every program that is being asked, with what it started: MyXterm quits. On Windows the system does it, because
/// the job objects are closed with MyXterm.
pub fn end_all() {
    for id in groups().drain(..) {
        kill_group(id);
    }
}

#[cfg(unix)]
fn kill_group(id: u32) {
    if let Ok(id) = i32::try_from(id) {
        let id = nix::unistd::Pid::from_raw(id);
        let _ = nix::sys::signal::killpg(id, nix::sys::signal::Signal::SIGKILL);
    }
}

#[cfg(not(unix))]
fn kill_group(_: u32) {}

/// A program that is being asked. Neither it nor what it started outlives the question.
struct Running {
    pipes: Child,
    status: Option<ExitStatus>,
    #[cfg(windows)]
    _job: win32job::Job,
}

impl Running {
    fn start(cmd: &mut Command) -> std::io::Result<Running> {
        // Under the lock, so that a quit in this moment finds it.
        let mut groups = groups();
        let child = cmd.spawn_alone()?;
        groups.push(child.id());
        drop(groups);
        #[cfg(windows)]
        let child = {
            use std::os::windows::io::AsRawHandle as _;
            let mut child = child;
            let mut most = win32job::ExtendedLimitInfo::new();
            most.limit_kill_on_job_close();
            // Assigned right after the start, long before a program of this kind has started another one.
            let job = win32job::Job::create_with_limit_info(&most)
                .and_then(|j| j.assign_process(child.as_raw_handle() as isize).map(|()| j));
            match job {
                Ok(job) => (child, job),
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(std::io::Error::other(e.to_string()));
                }
            }
        };
        #[cfg(windows)]
        return Ok(Running {
            pipes: child.0,
            status: None,
            _job: child.1,
        });
        #[cfg(not(windows))]
        Ok(Running {
            pipes: child,
            status: None,
        })
    }

    /// How it ended, if it did. What it left behind in its group ends in the same moment: while one of them lives, the
    /// id stays the group's, and with none left the signal finds nobody.
    fn ended(&mut self) -> Option<ExitStatus> {
        if self.status.is_none() {
            let mut groups = groups();
            if let Ok(Some(s)) = self.pipes.try_wait() {
                self.status = Some(s);
                kill_group(self.pipes.id());
                groups.retain(|g| *g != self.pipes.id());
            }
        }
        self.status
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if self.ended().is_none() {
            kill_group(self.pipes.id());
            let _ = self.pipes.kill();
            let _ = self.pipes.wait();
            groups().retain(|g| *g != self.pipes.id());
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    fn program(dir: &Path, name: &str, body: &str) {
        let f = dir.join(name);
        std::fs::write(&f, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn tool(dir: &tempfile::TempDir, body: &str) -> Tool {
        program(dir.path(), "x", body);
        find(
            "x",
            &[dir.path().into(), "/usr/bin".into(), "/bin".into()],
            None,
        )
        .unwrap()
    }

    fn words(w: &[&str]) -> Vec<String> {
        w.iter().map(|s| s.to_string()).collect()
    }

    const LONG: Duration = Duration::from_secs(20);

    #[test]
    fn only_absolute_folders_and_programs_that_run_are_looked_at() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(b.join("dir")).unwrap();
        program(&b, "x", "true");
        std::fs::write(a.join("x"), "no program").unwrap();
        let path = std::env::join_paths([Path::new("."), Path::new("b"), &a, &b]).unwrap();
        let t = find("x", &[], Some(&path)).unwrap();
        assert_eq!(t.program, b.join("x"), "not the file that doesn't run");
        assert_eq!(
            t.path,
            std::env::join_paths([&a, &b]).unwrap(),
            "nothing relative is handed on"
        );
        assert_eq!(
            find("dir", std::slice::from_ref(&b), None),
            None,
            "a folder"
        );
        // Known places come first.
        program(&a, "y", "true");
        program(&b, "y", "true");
        let t = find("y", std::slice::from_ref(&b), Some(a.as_os_str())).unwrap();
        assert_eq!(t.program, b.join("y"));
    }

    fn alive(pid: &Path) -> bool {
        let id = std::fs::read_to_string(pid)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(id), None).is_ok()
    }

    fn gone(pid: &Path) -> bool {
        // Whoever is ended is reaped by the system a moment later.
        (0..200).any(|_| {
            std::thread::sleep(Duration::from_millis(10));
            !alive(pid)
        })
    }

    /// REG-262: what the program started (a sign-in plugin that waits for a browser) doesn't outlive the question:
    /// not when the time is over, not when the program ends first, not when MyXterm quits.
    #[test]
    fn what_the_program_started_ends_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let pid = dir.path().join("pid");
        let child = format!("sleep 60 & echo $! > '{}'", pid.display());
        let t = tool(&dir, &format!("[ \"$1\" = warm ] && exit; {child}; wait"));
        // macOS looks at a new program before its first start, which takes seconds on a busy computer.
        assert!(ask(&t, &words(&["warm"]), None, 10, LONG).unwrap().ok);
        let short = Duration::from_secs(3);
        assert_eq!(ask(&t, &[], None, 10, short), Err(Failed::TimedOut));
        assert!(gone(&pid), "after the time");

        let t = tool(&dir, &format!("{child}; echo done"));
        let start = Instant::now();
        assert_eq!(ask(&t, &[], None, 10, LONG).unwrap().out, b"done\n");
        assert!(gone(&pid) && start.elapsed() < LONG, "left behind");

        std::fs::remove_file(&pid).unwrap();
        let t = tool(&dir, &format!("{child}; wait"));
        let asked = std::thread::spawn(move || ask(&t, &[], None, 10, LONG));
        while !std::fs::read_to_string(&pid).is_ok_and(|p| p.ends_with('\n')) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(alive(&pid));
        end_all();
        assert!(gone(&pid), "at a quit");
        assert!(!asked.join().unwrap().unwrap().ok);
        assert!(groups().is_empty());
    }

    /// K5: the user's own order, but no folder that everybody can write to.
    #[test]
    fn the_users_path_comes_first_when_nobody_else_can_write_there() {
        let dir = tempfile::tempdir().unwrap();
        let [a, b, open] = ["a", "b", "open"].map(|n| dir.path().join(n));
        for d in [&a, &b, &open] {
            std::fs::create_dir(d).unwrap();
            program(d, "x", "true");
        }
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
        let of = |path: &[&Path]| {
            let path = std::env::join_paths(path).unwrap();
            as_in_a_terminal("x", std::slice::from_ref(&b), Some(&path)).unwrap()
        };
        assert_eq!(of(&[Path::new("/nowhere"), &a]).program, a.join("x"));
        let t = of(&[&a, &open]);
        assert_eq!(t.program, b.join("x"));
        assert_eq!(t.path, b.as_os_str(), "nor does the program get it");
        let t = of(&[Path::new("bin"), Path::new(""), &a, Path::new("")]);
        assert_eq!(t.program, a.join("x"), "only that entry is left out");
        assert_eq!(t.path, std::env::join_paths([&a, &b]).unwrap());
    }

    #[test]
    fn arguments_and_input_arrive_as_they_are() {
        let dir = tempfile::tempdir().unwrap();
        let t = tool(
            &dir,
            "for a; do echo \"[$a]\"; done; cat; echo why >&2; exit 3",
        );
        let r = ask(
            &t,
            &words(&["$(id)", "a b", "'\""]),
            Some(b"in"),
            1000,
            LONG,
        )
        .unwrap();
        assert_eq!(String::from_utf8_lossy(&r.out), "[$(id)]\n[a b]\n['\"]\nin");
        assert_eq!(
            (r.ok, r.cut, r.err.as_slice()),
            (false, false, &b"why\n"[..])
        );
        assert!(
            ask(&t, &[], None, 1000, LONG).unwrap().out.is_empty(),
            "no input is no terminal"
        );
    }

    #[test]
    fn it_ends_in_time_and_reads_only_so_much() {
        let dir = tempfile::tempdir().unwrap();
        let start = Instant::now();
        let t = tool(&dir, "sleep 30");
        assert_eq!(
            ask(&t, &[], None, 10, Duration::from_millis(300)),
            Err(Failed::TimedOut)
        );
        let t = tool(&dir, "while :; do echo 0123456789; done");
        let r = ask(&t, &[], None, 25, LONG).unwrap();
        assert!(r.ok && r.cut && r.out.len() == 25);
        // A helper that left its group and holds the pipe: the words are read all the same.
        let t = tool(
            &dir,
            "perl -e 'setpgrp; exec \"sleep\", 5' & perl -e 'select undef,undef,undef,.2'; echo done",
        );
        let r = ask(&t, &[], None, 100, LONG).unwrap();
        assert!(r.ok && start.elapsed() < LONG, "{r:?}");
        assert_eq!(r.out, b"done\n");
        // K2: more words about problems than are kept don't stop it.
        let t = tool(
            &dir,
            "i=0; while [ $i -lt 9000 ]; do echo 'W: this is deprecated' >&2; i=$((i+1)); done; echo done",
        );
        let r = ask(&t, &[], None, 100, LONG).unwrap();
        assert!(r.ok && r.err.len() == MAX_ERRORS);
        assert_eq!(r.out, b"done\n");
        // K3: a long input for a program that prints a lot before it reads, and for one that never reads.
        let long = vec![b'x'; 300_000];
        let t = tool(
            &dir,
            "i=0; while [ $i -lt 9000 ]; do echo 0123456789; i=$((i+1)); done; wc -c",
        );
        let r = ask(&t, &[], Some(&long), 1 << 20, LONG).unwrap();
        assert!(r.ok && r.out.ends_with(b"300000\n"));
        let t = tool(&dir, "sleep 30");
        let short = Duration::from_millis(300);
        assert_eq!(ask(&t, &[], Some(&long), 10, short), Err(Failed::TimedOut));
        let gone = Tool {
            program: "/nowhere/x".into(),
            ..t
        };
        assert!(matches!(
            ask(&gone, &[], None, 1, LONG),
            Err(Failed::NotStarted(_))
        ));
    }
}

/// The job object, on Windows itself: what PowerShell started here is gone with the question.
#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    fn system32() -> PathBuf {
        PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32")
    }

    fn runs_still(pid: &str) -> bool {
        let list = Command::new(system32().join("tasklist.exe"))
            .args(["/NH", "/FO", "CSV", "/FI", &format!("PID eq {pid}")])
            .output()
            .unwrap();
        String::from_utf8_lossy(&list.stdout).contains(&format!("\"{pid}\""))
    }

    /// REG-262 on Windows: a child that waits ends when the time is over, and when the program ends before it.
    #[test]
    fn what_the_program_started_ends_with_its_job() {
        let dir = tempfile::tempdir().unwrap();
        let folder = system32().join("WindowsPowerShell").join("v1.0");
        let tool = find("powershell", &[folder, system32()], None).unwrap();
        for (then, name) in [("Start-Sleep 120", "late"), ("Write-Output done", "early")] {
            let pid = dir.path().join(name);
            let script = format!(
                "$p = Start-Process ping.exe -ArgumentList '-n','120','127.0.0.1' -NoNewWindow -PassThru; \
                 [IO.File]::WriteAllText('{}', [string]$p.Id); {then}",
                pid.display()
            );
            let args = ["-NoProfile", "-NonInteractive", "-Command", &script].map(str::to_owned);
            let start = Instant::now();
            let r = ask(&tool, &args, None, 100_000, Duration::from_secs(20));
            match name {
                "late" => assert_eq!(r, Err(Failed::TimedOut)),
                _ => assert!(r.unwrap().ok && start.elapsed() < Duration::from_secs(19)),
            }
            let id = std::fs::read_to_string(&pid).expect("the child was started");
            let gone = (0..50).any(|_| {
                std::thread::sleep(Duration::from_millis(100));
                !runs_still(&id)
            });
            assert!(gone, "{name}: {id} still runs");
        }
    }
}
