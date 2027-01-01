//! `ssh -W` for a remote-desktop tab (ADR-0014 point 13, reviews VNC-TUNNEL-R1 M3-M6 and VNC-TUNNEL-R2 S1-S5): the
//! app runs the system OpenSSH client with its stdio piped and relays the bytes to the protocol helper, which never
//! gets an address, a socket or `SSH_AUTH_SOCK`.
//!
//! - [`stdio_args`]: the argument vector, from the via session's user, host, port, jump chain and key file only.
//!   Keys or agent, never a prompt; host keys checked strictly and never written; nothing forwarded but the one
//!   `-W` stream; no control master, no local command, no escape character.
//! - [`stdio_program`]: the system client only (`/usr/bin/ssh`; on Windows the OpenSSH folders under the system
//!   root or Program Files), never a `PATH` lookup.
//! - [`spawn_stdio`] and [`TunnelGuard`]: ssh in its own process group (Unix) or a job object that kills everything
//!   in it when the guard goes (Windows), assigned before any byte; ending it signals the whole group (TERM, a grace
//!   time, KILL) and reaps the child.
//! - [`ssh_failure`] and [`StderrTail`]: ssh's last stderr lines (8 of at most 200 characters), read all the time,
//!   matched by whole fixed lines where ssh's wording is fixed.
//! - [`carry`]: the same stream for a client inside the app (Telnet, TUN-101): blocking reads with a time limit.
//! - `inside`: the same three pipes and guard with the bytes carried inside this process.
//! - [`relay`]: the tab's whole tunnel lifetime: relay threads, the first-byte timer and how the tunnel ended.

pub mod carry;
pub mod inside;
pub mod relay;

use crate::{SshVia, ValidationError, err, host_port, valid_host};
use myxterm_spawn_lock::SpawnAlone as _;
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Options of every tab tunnel, in order (review VNC-TUNNEL-R1 M3).
pub const STDIO_OPTIONS: &[&str] = &[
    "BatchMode=yes",
    "StrictHostKeyChecking=yes",
    "UpdateHostKeys=no",
    // The user's config can't switch host-key checking off for a loopback via or take keys from DNS (review
    // VNC-TUNNEL-GATE B5).
    "NoHostAuthenticationForLocalhost=no",
    "VerifyHostKeyDNS=no",
    "ClearAllForwardings=yes",
    "ForwardAgent=no",
    "ForwardX11=no",
    // A Kerberos ticket of the user's config stays here too (TEAM-001, review R2 N1).
    "GSSAPIDelegateCredentials=no",
    "PermitLocalCommand=no",
    "RemoteCommand=none",
    "RequestTTY=no",
    "Tunnel=no",
    "ControlMaster=no",
    "ControlPath=none",
    "ControlPersist=no",
    "EscapeChar=none",
    "ServerAliveInterval=15",
    "ServerAliveCountMax=3",
    "ConnectTimeout=15",
    "ConnectionAttempts=1",
    "LogLevel=ERROR",
];

/// The `-o UserKnownHostsFile=` value for MyXterm's own known_hosts (portable layout): quoted (a path with spaces is
/// one file, not a list) and with `%` doubled (ssh expands `%` tokens in it).
fn known_hosts_value(p: &Path) -> Result<String, ValidationError> {
    let s = p.to_string_lossy();
    if s.contains('"') || s.chars().any(char::is_control) {
        return Err(err(
            crate::Field::Via,
            "MyXterm's known_hosts path can't be passed to ssh",
        ));
    }
    Ok(format!("UserKnownHostsFile=\"{}\"", s.replace('%', "%%")))
}

/// The `-o UserKnownHostsFile=...` argument for MyXterm's own known_hosts file when this install keeps one (the
/// portable layout, APP-101), for every ssh that MyXterm runs; `None` elsewhere (ssh's own default applies).
pub fn known_hosts_option() -> Result<Option<String>, ValidationError> {
    myxterm_paths::known_hosts_override()
        .map(|p| known_hosts_value(&p))
        .transpose()
}

/// The `-W` target: a host name or address (an IPv6 literal may carry a `%zone`), never an option.
fn check_target(host: &str, port: u16) -> Result<(), ValidationError> {
    let h = host.trim();
    let h = h
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(h);
    if !valid_host(h) || (h.contains('%') && !h.contains(':')) {
        return Err(err(crate::Field::Target, format!("invalid host `{h}`")));
    }
    if port == 0 {
        return Err(err(crate::Field::Target, "port must be 1–65535"));
    }
    Ok(())
}

/// The full argument vector of `ssh -W target:port` through `via` (program: [`stdio_program`]). `known_hosts` is
/// the `-o UserKnownHostsFile=` value of [`known_hosts_option`].
pub fn stdio_args(
    via: &SshVia,
    target_host: &str,
    target_port: u16,
    known_hosts: Option<&str>,
) -> Result<Vec<String>, ValidationError> {
    via.validate()?;
    check_target(target_host, target_port)?;
    let (user, host, port) = via.parts()?;
    let mut args: Vec<String> = vec!["-T".into()];
    for o in STDIO_OPTIONS {
        args.extend(["-o".to_string(), (*o).to_string()]);
    }
    if let Some(k) = known_hosts {
        args.extend(["-o".to_string(), k.to_string()]);
    }
    if let Some(p) = port {
        args.extend(["-p".to_string(), p.to_string()]);
    }
    if let Some(j) = &via.jump {
        let chain = j.split(',').map(str::trim).collect::<Vec<_>>().join(",");
        args.extend(["-J".to_string(), chain]);
    }
    if let Some(i) = &via.identity_file {
        args.extend(["-i".to_string(), i.clone()]);
    }
    if let Some(c) = &via.certificate_file {
        args.extend(["-o".to_string(), crate::certificate_option(c)?]);
    }
    let target = target_host.trim();
    let target = target
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(target);
    args.extend(["-W".to_string(), host_port(target, target_port)]);
    args.push("--".into());
    args.push(match user {
        Some(u) => format!("{u}@{host}"),
        None => host,
    });
    Ok(args)
}

/// The system OpenSSH client, or `None` (the tab then says it is missing). Never looked up in `PATH`: a program
/// planted earlier in `PATH` would get the tunnel's keys and agent.
/// None in the Mac App Store edition, which starts no other programs (the built-in engine carries the stream there).
pub fn stdio_program() -> Option<PathBuf> {
    if myxterm_paths::MAC_APP_STORE {
        return None;
    }
    stdio_program_in(&candidates())
}

fn candidates() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let mut v = Vec::new();
        if let Some(root) = std::env::var_os("SystemRoot") {
            v.push(PathBuf::from(root).join("System32\\OpenSSH\\ssh.exe"));
        }
        if let Some(pf) = std::env::var_os("ProgramFiles") {
            v.push(PathBuf::from(pf).join("OpenSSH\\ssh.exe"));
        }
        v
    }
    #[cfg(not(windows))]
    {
        // The App Store edition starts none: its streams are made by the built-in engine.
        if myxterm_paths::MAC_APP_STORE {
            return Vec::new();
        }
        vec![PathBuf::from("/usr/bin/ssh")]
    }
}

/// The first of `candidates` that is a file.
pub fn stdio_program_in(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates.iter().find(|p| p.is_file()).cloned()
}

/// Grace between TERM and KILL.
pub const TERM_GRACE: Duration = Duration::from_secs(2);

/// A spawned `ssh -W`, or its stand-in inside this process ([`inside`]): its three pipes and the guard that ends it.
/// Reads and writes block; only threads of their own do them.
pub struct StdioChild {
    pub stdin: Box<dyn Write + Send>,
    pub stdout: Box<dyn Read + Send>,
    pub stderr: Box<dyn Read + Send>,
    pub guard: TunnelGuard,
}

/// Starts `program args` with all three stdio piped, in its own process group (Unix) or a kill-on-close job object
/// assigned at once (Windows). Never prompts: `SSH_ASKPASS_REQUIRE=never`; a Bitwarden session key is not passed on.
pub fn spawn_stdio(program: &Path, args: &[String]) -> std::io::Result<StdioChild> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("SSH_ASKPASS_REQUIRE", "never")
        .env_remove("BW_SESSION");
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn_alone()?;
    // Windows: into the job before any relay thread or byte (review VNC-TUNNEL-R2 S5); a ProxyJump child started
    // later is in it too, and closing the guard's handle ends them all.
    #[cfg(windows)]
    let job = {
        use std::os::windows::io::AsRawHandle;
        let mut info = win32job::ExtendedLimitInfo::new();
        info.limit_kill_on_job_close();
        match win32job::Job::create_with_limit_info(&info)
            .and_then(|j| j.assign_process(child.as_raw_handle() as isize).map(|()| j))
        {
            Ok(j) => j,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(std::io::Error::other(format!(
                    "couldn't contain ssh in a job object: {e}"
                )));
            }
        }
    };
    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(std::io::Error::other("ssh's pipes are missing"));
    };
    Ok(StdioChild {
        stdin: Box::new(stdin),
        stdout: Box::new(stdout),
        stderr: Box::new(stderr),
        guard: TunnelGuard {
            child: Mutex::new(Some(child)),
            status: Mutex::new(None),
            inside: None,
            #[cfg(windows)]
            job: Mutex::new(Some(job)),
        },
    })
}

/// Owns ssh: ending it (explicitly or on drop) stops its whole process group (Unix) or job (Windows) and reaps it.
/// Ending blocks up to the grace time: never on the UI thread.
pub struct TunnelGuard {
    child: Mutex<Option<Child>>,
    /// How ssh exited by itself (never the status after our own signal).
    status: Mutex<Option<ExitStatus>>,
    /// No process: the stream is carried inside this one.
    inside: Option<inside::Held>,
    #[cfg(windows)]
    job: Mutex<Option<win32job::Job>>,
}

impl TunnelGuard {
    pub fn id(&self) -> Option<u32> {
        lock(&self.child).as_ref().map(Child::id)
    }

    /// Waits up to `limit` for ssh to exit by itself; its status if it did.
    pub fn wait_exit(&self, limit: Duration) -> Option<ExitStatus> {
        if let Some(i) = &self.inside {
            return i.wait(limit);
        }
        let deadline = Instant::now() + limit;
        loop {
            {
                if let Some(s) = *lock(&self.status) {
                    return Some(s);
                }
                let mut g = lock(&self.child);
                let c = g.as_mut()?;
                if let Ok(Some(s)) = c.try_wait() {
                    // Right at the reap, under the same lock: a ProxyJump child left in the group goes now. While
                    // it lives the id stays its group's and can't be reused; with none left the signal finds no
                    // group. `terminate` sends nothing to this id later.
                    signal_group(c, true);
                    *lock(&self.status) = Some(s);
                    return Some(s);
                }
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// TERM to the group, up to `grace` for it to go, then KILL, and the child reaped. The status is not read.
    pub fn terminate(&self, grace: Duration) {
        if let Some(i) = &self.inside {
            return i.terminate(grace);
        }
        let Some(mut child) = lock(&self.child).take() else {
            return;
        };
        if lock(&self.status).is_some() {
            // Reaped by `wait_exit`, which signalled the group then: the id may be reused now.
        } else if matches!(child.try_wait(), Ok(Some(_))) {
            // ssh is gone; its group may still hold a ProxyJump child.
            signal_group(&mut child, true);
        } else {
            signal_group(&mut child, false);
            let deadline = Instant::now() + grace;
            while Instant::now() < deadline {
                if let Ok(Some(_)) = child.try_wait() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            signal_group(&mut child, true);
        }
        let _ = child.wait();
        #[cfg(windows)]
        drop(lock(&self.job).take());
    }
}

impl Drop for TunnelGuard {
    fn drop(&mut self) {
        self.terminate(TERM_GRACE);
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Signals ssh's process group (ssh and a ProxyJump child). Called before the leader is reaped or right after the
/// reap (never later), so the group id can't have been reused.
#[cfg(unix)]
fn signal_group(child: &mut Child, kill: bool) {
    use nix::sys::signal::{Signal, killpg};
    use nix::unistd::Pid;
    let Ok(pid) = i32::try_from(child.id()) else {
        return;
    };
    let sig = if kill {
        Signal::SIGKILL
    } else {
        Signal::SIGTERM
    };
    if killpg(Pid::from_raw(pid), sig).is_err() && kill {
        let _ = child.kill();
    }
}

/// Windows: TerminateProcess on ssh.exe; the job (closed by [`TunnelGuard::terminate`]) ends the rest.
#[cfg(windows)]
fn signal_group(child: &mut Child, _kill: bool) {
    let _ = child.kill();
}

/// Lines of ssh's stderr kept for the card's details.
pub const TAIL_LINES: usize = 8;
/// Characters kept of each line.
pub const TAIL_CHARS: usize = 200;

/// The last [`TAIL_LINES`] lines of ssh's stderr, each cut to [`TAIL_CHARS`] characters, `\r` dropped.
#[derive(Debug, Default, Clone)]
pub struct StderrTail {
    lines: VecDeque<String>,
    partial: Vec<u8>,
}

impl StderrTail {
    /// Takes more stderr bytes.
    pub fn push(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if b == b'\n' {
                self.end_line();
            } else if self.partial.len() < TAIL_CHARS * 4 {
                self.partial.push(b);
            }
        }
    }

    fn end_line(&mut self) {
        let raw = std::mem::take(&mut self.partial);
        let s = String::from_utf8_lossy(&raw);
        let s = s.trim_end_matches('\r');
        let line: String = s.chars().take(TAIL_CHARS).collect();
        if self.lines.len() == TAIL_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(line);
    }

    /// The lines so far (a last line without its newline included).
    pub fn lines(&self) -> Vec<String> {
        let mut v: Vec<String> = self.lines.iter().cloned().collect();
        if !self.partial.is_empty() {
            let mut t = self.clone();
            t.end_line();
            v = t.lines.into_iter().collect();
        }
        v
    }
}

/// Reads `r` (ssh's stderr) to its end into `tail`, all the time, so ssh never blocks on a full pipe.
pub fn read_tail(mut r: impl Read, tail: &Mutex<StderrTail>) {
    let mut b = [0u8; 1024];
    loop {
        match r.read(&mut b) {
            Ok(0) | Err(_) => return,
            Ok(n) => lock(tail).push(&b[..n]),
        }
    }
}

/// Why the SSH server could not be reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unreachable {
    NotFound,
    Refused,
    TimedOut,
    NoRoute,
    /// Status 255 and nothing on stderr (Windows: a refused SSH port).
    NoReason,
}

/// How a tunnel that had relayed server bytes was lost.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lost {
    StoppedAnswering,
    ClosedByServer,
    Lost,
}

/// What ssh's end means, for a failed end before any server byte (review VNC-TUNNEL-R2 S3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SshFailure {
    HostKeyUnknown,
    HostKeyChanged,
    AuthFailed,
    /// `stdio forwarding failed`: the SSH server could not open the stream to the target, or may not.
    ForwardClosed,
    Unreachable(Unreachable),
    /// ssh did not accept MyXterm's options (too old).
    RefusedOptions,
    /// Anything else; the card shows the status and the last lines.
    Other,
}

const HOST_KEY_FAILED: &str = "Host key verification failed.";
const CHANGED_BANNER: &str = "@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @";

fn changed_line(l: &str) -> bool {
    l == CHANGED_BANNER
        || (l.starts_with("Host key for ")
            && l.ends_with(" has changed and you have requested strict checking."))
}

/// ssh's `connect to host H port P: <reason>` (and `Could not resolve hostname H: <reason>`).
fn unreachable_line(l: &str) -> Option<Unreachable> {
    let l = l.strip_prefix("ssh: ").unwrap_or(l);
    if l.starts_with("Could not resolve hostname ") {
        return Some(Unreachable::NotFound);
    }
    let reason = l.strip_prefix("connect to host ")?.rsplit_once(": ")?.1;
    let r = reason.to_ascii_lowercase();
    Some(if r == "connection refused" {
        Unreachable::Refused
    } else if r.contains("timed out") {
        Unreachable::TimedOut
    } else if r == "no route to host" || r == "network is unreachable" {
        Unreachable::NoRoute
    } else {
        return None;
    })
}

fn auth_line(l: &str) -> bool {
    // "<user>@<host>: Permission denied (publickey)." / "(publickey,keyboard-interactive)."
    let denied = l
        .split_once(": Permission denied (")
        .is_some_and(|(_, rest)| rest.ends_with(")."));
    denied
        || l.starts_with("Received disconnect from ")
            && l.ends_with("Too many authentication failures")
        || l.starts_with("Too many authentication failures")
}

fn options_line(l: &str) -> bool {
    !crate::config_check::no_kerberos(l)
        && (l.starts_with("command-line line ")
            || l.contains(": Bad configuration option: ")
            || l.contains(": Unsupported option "))
}

/// Classifies a failed ssh end before any server byte from its stderr tail and exit status (`None`: killed or no
/// code). Whole fixed lines where ssh's wording is fixed; never a substring of a line that carries server text.
pub fn ssh_failure(lines: &[String], status: Option<i32>) -> SshFailure {
    let lines: Vec<&str> = lines.iter().map(|l| l.trim_end_matches('\r')).collect();
    if lines.contains(&HOST_KEY_FAILED) {
        return if lines.iter().any(|l| changed_line(l)) {
            SshFailure::HostKeyChanged
        } else {
            SshFailure::HostKeyUnknown
        };
    }
    if lines.iter().any(|l| options_line(l)) {
        return SshFailure::RefusedOptions;
    }
    if lines.contains(&"stdio forwarding failed") {
        return SshFailure::ForwardClosed;
    }
    if lines.iter().any(|l| auth_line(l)) {
        return SshFailure::AuthFailed;
    }
    if let Some(u) = lines.iter().find_map(|l| unreachable_line(l)) {
        return SshFailure::Unreachable(u);
    }
    if lines.iter().all(|l| l.trim().is_empty()) && status == Some(255) {
        return SshFailure::Unreachable(Unreachable::NoReason);
    }
    SshFailure::Other
}

/// How a tunnel that had relayed bytes was lost, from ssh's last lines.
pub fn lost_how(lines: &[String]) -> Lost {
    let lines: Vec<&str> = lines.iter().map(|l| l.trim_end_matches('\r')).collect();
    if lines
        .iter()
        .any(|l| l.starts_with("Timeout, server ") && l.ends_with(" not responding."))
    {
        return Lost::StoppedAnswering;
    }
    if lines.iter().any(|l| {
        l.starts_with("Connection to ") && l.ends_with(" closed by remote host.")
            || l.starts_with("Connection closed by ")
    }) {
        return Lost::ClosedByServer;
    }
    Lost::Lost
}

#[cfg(test)]
mod tests {
    use super::*;

    fn via(dest: &str) -> SshVia {
        SshVia {
            destination: dest.into(),
            ..SshVia::default()
        }
    }

    fn lines(s: &[&str]) -> Vec<String> {
        s.iter().map(|l| (*l).to_string()).collect()
    }

    /// Review VNC-TUNNEL-R1 M3: the exact argument vector (golden).
    #[test]
    fn the_stdio_argv_is_exactly_this() {
        let v = SshVia {
            destination: "admin@gw.example.test:2222".into(),
            jump: Some("hop1.example.test, hop2.example.test".into()),
            identity_file: Some("/home/u/.ssh/id_ed25519".into()),
            certificate_file: None,
            team: false,
        };
        let a = stdio_args(&v, "192.0.2.20", 5901, None).unwrap();
        let mut want: Vec<String> = vec!["-T".into()];
        for o in STDIO_OPTIONS {
            want.extend(["-o".into(), (*o).into()]);
        }
        want.extend(
            [
                "-p",
                "2222",
                "-J",
                "hop1.example.test,hop2.example.test",
                "-i",
                "/home/u/.ssh/id_ed25519",
                "-W",
                "192.0.2.20:5901",
                "--",
                "admin@gw.example.test",
            ]
            .map(String::from),
        );
        assert_eq!(a, want);
        for never in ["-N", "-f", "-n", "-L", "-F", "-R", "-D"] {
            assert!(!a.iter().any(|x| x == never), "{never}");
        }
        assert!(!a.iter().any(|x| x.contains("ExitOnForwardFailure")));
        // The 19 options the review lists, and the two host-key ones of review VNC-TUNNEL-GATE B5 right after
        // UpdateHostKeys; the delegation of review TEAM_FOLDERS_R2 N1.
        assert_eq!(STDIO_OPTIONS.len(), 22);
        assert!(STDIO_OPTIONS.contains(&"GSSAPIDelegateCredentials=no"));
        assert_eq!(
            STDIO_OPTIONS[2..5],
            [
                "UpdateHostKeys=no",
                "NoHostAuthenticationForLocalhost=no",
                "VerifyHostKeyDNS=no"
            ]
        );
    }

    #[test]
    fn ipv6_targets_are_bracketed_and_zones_only_inside_them() {
        let a = stdio_args(&via("gw.example.test"), "2001:db8::5", 5900, None).unwrap();
        assert!(a.windows(2).any(|w| w == ["-W", "[2001:db8::5]:5900"]));
        let a = stdio_args(&via("gw.example.test"), "[fe80::1%eth0]", 5900, None).unwrap();
        assert!(a.windows(2).any(|w| w == ["-W", "[fe80::1%eth0]:5900"]));
        assert!(stdio_args(&via("gw.example.test"), "host%x", 5900, None).is_err());
        assert!(stdio_args(&via("gw.example.test"), "-oProxyCommand=x", 5900, None).is_err());
        assert!(stdio_args(&via("gw.example.test"), "192.0.2.1", 0, None).is_err());
        assert!(stdio_args(&via("-oProxyCommand=x"), "192.0.2.1", 5900, None).is_err());
        let a = stdio_args(&via("[2001:db8::1]:22"), "127.0.0.1", 5900, None).unwrap();
        assert_eq!(a.last().unwrap(), "2001:db8::1");
    }

    /// Review VNC-TUNNEL-R1 M5: the portable layout's own known_hosts, as one quoted path with `%` doubled.
    #[test]
    fn the_portable_known_hosts_is_one_quoted_path() {
        let k =
            known_hosts_value(Path::new("/media/usb drive/My%Xterm/data/ssh/known_hosts")).unwrap();
        assert_eq!(
            k,
            "UserKnownHostsFile=\"/media/usb drive/My%%Xterm/data/ssh/known_hosts\""
        );
        assert!(known_hosts_value(Path::new("/a\"b")).is_err());
        let a = stdio_args(&via("gw.example.test"), "127.0.0.1", 5900, Some(&k)).unwrap();
        let at = a.iter().position(|x| *x == k).unwrap();
        assert_eq!(a[at - 1], "-o");
        assert!(at < a.iter().position(|x| x == "-W").unwrap());
    }

    #[test]
    fn the_program_is_never_looked_up_in_path() {
        assert_eq!(stdio_program_in(&[PathBuf::from("/nonexistent/ssh")]), None);
        let me = std::env::current_exe().unwrap();
        assert_eq!(
            stdio_program_in(&[PathBuf::from("/nonexistent/ssh"), me.clone()]),
            Some(me)
        );
        for c in candidates() {
            assert!(c.is_absolute(), "{c:?}");
        }
    }

    /// The exact lines from the 2026-12-12 probe (`\r\n` endings as ssh writes them).
    #[test]
    fn ssh_lines_are_classified_by_whole_lines() {
        let unknown = lines(&[
            "No ED25519 host key is known for [127.0.0.1]:2222 and you have requested strict checking.\r",
            "Host key verification failed.\r",
        ]);
        assert_eq!(ssh_failure(&unknown, Some(255)), SshFailure::HostKeyUnknown);
        let changed = lines(&[
            "@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\r",
            "@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @\r",
            "@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\r",
            "The fingerprint for the ED25519 key sent by the remote host is",
            "SHA256:AAAA.\r",
            "Host key for [127.0.0.1]:2222 has changed and you have requested strict checking.\r",
            "Host key verification failed.\r",
        ]);
        assert_eq!(ssh_failure(&changed, Some(255)), SshFailure::HostKeyChanged);
        // An ssh without Kerberos goes on after that line: the failure is what the next one says.
        let kerberos = "command-line line 0: Unsupported option \"gssapidelegatecredentials\"\r";
        let refused = "ssh: connect to host h port 22: Connection refused\r";
        assert_eq!(
            ssh_failure(&lines(&[kerberos, refused]), Some(255)),
            SshFailure::Unreachable(Unreachable::Refused)
        );
        for denied in [
            "runner@127.0.0.1: Permission denied (publickey).\r",
            "runner@127.0.0.1: Permission denied (publickey,keyboard-interactive).\r",
            "Received disconnect from 192.0.2.1 port 22:2: Too many authentication failures",
        ] {
            assert_eq!(
                ssh_failure(&lines(&[denied]), Some(255)),
                SshFailure::AuthFailed,
                "{denied}"
            );
        }
        assert_eq!(
            ssh_failure(&lines(&["stdio forwarding failed\r"]), Some(255)),
            SshFailure::ForwardClosed
        );
        let cases = [
            (
                "ssh: connect to host 127.0.0.1 port 2222: Connection refused\r",
                Unreachable::Refused,
            ),
            (
                "ssh: Could not resolve hostname gw.example.test: nodename nor servname provided, or not known",
                Unreachable::NotFound,
            ),
            (
                "ssh: connect to host 192.0.2.1 port 22: Operation timed out",
                Unreachable::TimedOut,
            ),
            (
                "ssh: connect to host 192.0.2.1 port 22: Connection timed out",
                Unreachable::TimedOut,
            ),
            (
                "ssh: connect to host 192.0.2.1 port 22: No route to host",
                Unreachable::NoRoute,
            ),
            (
                "ssh: connect to host 192.0.2.1 port 22: Network is unreachable",
                Unreachable::NoRoute,
            ),
        ];
        for (l, want) in cases {
            assert_eq!(
                ssh_failure(&lines(&[l]), Some(255)),
                SshFailure::Unreachable(want),
                "{l}"
            );
        }
        // Windows: a refused SSH port is 255 with nothing on stderr.
        assert_eq!(
            ssh_failure(&[], Some(255)),
            SshFailure::Unreachable(Unreachable::NoReason)
        );
        assert_eq!(ssh_failure(&[], Some(1)), SshFailure::Other);
        assert_eq!(
            ssh_failure(
                &lines(&["command-line line 0: Bad configuration option: permitlocalcommand"]),
                Some(255)
            ),
            SshFailure::RefusedOptions
        );
        // Server text that merely contains a fixed line is not that line.
        assert_eq!(
            ssh_failure(
                &lines(&["banner: Host key verification failed. stdio forwarding failed"]),
                Some(255)
            ),
            SshFailure::Other
        );
    }

    #[test]
    fn a_lost_tunnel_says_how() {
        assert_eq!(
            lost_how(&lines(&["Timeout, server 192.0.2.1 not responding.\r"])),
            Lost::StoppedAnswering
        );
        assert_eq!(
            lost_how(&lines(&[
                "Connection to 192.0.2.1 closed by remote host.\r"
            ])),
            Lost::ClosedByServer
        );
        assert_eq!(
            lost_how(&lines(&["client_loop: send disconnect: Broken pipe"])),
            Lost::Lost
        );
    }

    #[test]
    fn the_stderr_tail_keeps_8_lines_of_200_characters() {
        let mut t = StderrTail::default();
        for i in 0..20 {
            t.push(format!("line {i}\r\n").as_bytes());
        }
        t.push(&[b'x'; 5000]);
        let l = t.lines();
        assert_eq!(l.len(), 8);
        assert_eq!(l[0], "line 13");
        assert_eq!(l[6], "line 19");
        assert_eq!(l[7].chars().count(), 200);
        t.push(b"\n");
        assert_eq!(t.lines().len(), 8);
    }
}

/// Review VNC-TUNNEL-R2 S5: no process of the tunnel survives its guard (ssh and a ProxyJump-like grandchild).
#[cfg(test)]
mod kill_tests {
    use super::*;

    /// Unix: a fake ssh (shell script) starts a grandchild in its process group and waits; after the guard is
    /// dropped, neither is alive within 3 s.
    #[cfg(unix)]
    #[test]
    fn dropping_the_guard_leaves_no_grandchild() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("myxterm-fake-ssh-grand-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let pidfile = d.join("pid");
        let prog = d.join("ssh");
        std::fs::write(
            &prog,
            format!(
                "#!/bin/sh\nsleep 60 &\necho $! > '{}'\nwait\n",
                pidfile.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&prog, std::fs::Permissions::from_mode(0o755)).unwrap();
        let c = spawn_stdio(&prog, &[]).unwrap();
        let ssh = c.guard.id().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let grand: i32 = loop {
            if let Some(p) = std::fs::read_to_string(&pidfile)
                .ok()
                .and_then(|s| s.trim().parse().ok())
            {
                break p;
            }
            assert!(Instant::now() < deadline, "no grandchild");
            std::thread::sleep(Duration::from_millis(20));
        };
        drop(c);
        let alive = |p: i32| nix::sys::signal::kill(nix::unistd::Pid::from_raw(p), None).is_ok();
        let deadline = Instant::now() + Duration::from_secs(3);
        while alive(grand) || alive(ssh as i32) {
            assert!(Instant::now() < deadline, "a tunnel process survived");
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Windows: the job object ends a grandchild with ssh. The fake is `cmd.exe` starting a long `ping` in the
    /// background (the job holds it) and waiting on another.
    #[cfg(windows)]
    #[test]
    fn dropping_the_guard_leaves_no_grandchild() {
        let count = || {
            let out = Command::new("tasklist")
                .args(["/FI", "IMAGENAME eq PING.EXE", "/NH"])
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter(|l| l.to_ascii_uppercase().starts_with("PING.EXE"))
                .count()
        };
        let before = count();
        let cmd = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32\\cmd.exe");
        let c = spawn_stdio(
            &cmd,
            &[
                "/c".into(),
                "start /b ping -n 60 127.0.0.1 & ping -n 60 127.0.0.1".into(),
            ],
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while count() < before + 2 {
            assert!(Instant::now() < deadline, "no grandchild");
            std::thread::sleep(Duration::from_millis(100));
        }
        drop(c);
        let deadline = Instant::now() + Duration::from_secs(3);
        while count() > before {
            assert!(Instant::now() < deadline, "a tunnel process survived");
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}
