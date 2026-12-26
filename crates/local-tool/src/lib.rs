//! A command-line program of this computer, asked something: `kubectl` (CONT-001), `tailscale` (SESS-110).
//!
//! The program is found by its full path, at known places and in the absolute folders of `PATH` ([`find`]), never
//! relative to the current folder, and on Windows only as an `.exe` (a `.cmd` would go through `cmd.exe`, which reads
//! arguments anew). It gets its arguments one by one; there is no shell. [`ask`] ends after a time and reads at most a
//! number of bytes, whatever the program does. Blocking: for a thread of its own.

#![forbid(unsafe_code)]

use myxterm_spawn_lock::SpawnAlone as _;
use std::ffi::{OsStr, OsString};
use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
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

/// The first `name` (without `.exe`) in `places` or in the absolute folders of `path`.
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

/// `kubectl` of this computer: where its makers, the package managers and the desktop products put it.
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
    find("kubectl", &places, std::env::var_os("PATH").as_deref())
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
    }
    let mut child = Ended(
        cmd.spawn_alone()
            .map_err(|e| Failed::NotStarted(e.to_string()))?,
    );
    if let (Some(mut to), Some(text)) = (child.0.stdin.take(), input) {
        // At most a few hundred bytes: a pipe takes them at once. A program that doesn't read them says so itself.
        let _ = to.write_all(text);
    }
    let (tx, rx) = mpsc::channel();
    let read = |from: Option<Box<dyn Read + Send>>, most: usize, which: usize| {
        let tx = tx.clone();
        std::thread::spawn(move || {
            // One byte more than is kept says that there was more.
            let mut from = from.map(|f| f.take(most as u64 + 1));
            let mut buf = [0; 16 * 1024];
            while let Some(n) = (from.as_mut()).and_then(|f| f.read(&mut buf).ok()) {
                // An empty piece is the end.
                if tx.send((which, buf[..n].to_vec())).is_err() || n == 0 {
                    return;
                }
            }
            let _ = tx.send((which, Vec::new()));
        });
    };
    read(child.0.stdout.take().map(|p| Box::new(p) as _), most, 0);
    read(
        child.0.stderr.take().map(|p| Box::new(p) as _),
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
            && let Ok(Some(s)) = child.0.try_wait()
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

/// The program doesn't outlive the question.
struct Ended(Child);

impl Drop for Ended {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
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
        // A helper it left behind holds the pipe: its words are read all the same.
        let t = tool(&dir, "sleep 30 & echo done");
        let r = ask(&t, &[], None, 100, LONG).unwrap();
        assert!(r.ok && start.elapsed() < LONG, "{r:?}");
        assert_eq!(r.out, b"done\n");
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
