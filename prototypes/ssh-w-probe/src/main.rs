//! THROWAWAY probe: how the system OpenSSH client behaves as a `ssh -W` stdio tunnel driven by `std::process`.
//!
//! Runs only on GitHub Actions runners (.github/workflows/ssh-w-probe.yml): it starts ssh connections to a
//! throw-away sshd on 127.0.0.1 and writes `~/.ssh` for the ProxyJump part. Two subcommands:
//!   `ssh-w-probe setup <workdir> <unix|windows>`  generates keys, authorized_keys, banner and sshd_config;
//!   `ssh-w-probe run`                             runs every case and prints a markdown report.
//! Exit status of `run`: 0 when the report was produced, 2 on an infrastructure error (sshd not reachable,
//! the baseline tunnel not working). Expected ssh failures never fail the run.

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const PORT_MAIN: u16 = 2222;
const PORT_NOFWD: u16 = 2223;
const PORT_FINAL: u16 = 2224;
const BULK_BYTES: u64 = 64 * 1024 * 1024;
const BANNER_MARKER: &str = "PROBE-BANNER-7f3a";
/// The first bytes of every generated stream: the ones a text-mode pipe would mangle.
const PREFIX: &[u8] = b"\r\n\x1a\r\x1a\n\x00\xff\x1b\x03\x04\x1c\x7f\r\r\n\n\x1a\x1a\n\r";

const FIXED_OPTS: &[&str] = &[
    "BatchMode=yes",
    "StrictHostKeyChecking=yes",
    "UpdateHostKeys=no",
    "ClearAllForwardings=yes",
    "ForwardAgent=no",
    "ForwardX11=no",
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
];

fn main() {
    let args: Vec<String> = env::args().collect();
    if env::var("GITHUB_ACTIONS").ok().as_deref() != Some("true") {
        eprintln!("ssh-w-probe runs only on GitHub Actions runners (it opens ssh connections and writes ~/.ssh).");
        std::process::exit(64);
    }
    match args.get(1).map(String::as_str) {
        Some("setup") if args.len() == 4 => setup(Path::new(&args[2]), &args[3]),
        Some("run") => std::process::exit(run()),
        _ => {
            eprintln!("usage: ssh-w-probe setup <workdir> <unix|windows> | ssh-w-probe run");
            std::process::exit(64);
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// setup

fn default_keygen() -> String {
    if cfg!(windows) {
        format!("{}\\System32\\OpenSSH\\ssh-keygen.exe", env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into()))
    } else {
        "/usr/bin/ssh-keygen".into()
    }
}

fn setup(work: &Path, flavor: &str) {
    fs::create_dir_all(work).expect("create workdir");
    let keygen = env::var("PROBE_SSH_KEYGEN").unwrap_or_else(|_| default_keygen());
    let mut names = vec!["id_good", "id_bad", "wrong_host_key"];
    if flavor == "unix" {
        names.push("host_key");
    }
    for n in names {
        let p = work.join(n);
        let _ = fs::remove_file(&p);
        let _ = fs::remove_file(work.join(format!("{n}.pub")));
        let st = Command::new(&keygen)
            .args(["-q", "-t", "ed25519", "-N", "", "-C", &format!("probe-{n}"), "-f"])
            .arg(&p)
            .status()
            .expect("run ssh-keygen");
        assert!(st.success(), "ssh-keygen for {n} failed: {st}");
    }
    let pubkey = fs::read_to_string(work.join("id_good.pub")).expect("read id_good.pub");
    fs::write(work.join("authorized_keys"), pubkey).expect("write authorized_keys");
    fs::write(work.join("banner.txt"), format!("{BANNER_MARKER} this is the server banner\n")).expect("write banner");
    let w = work.display();
    let cfg = if flavor == "unix" {
        format!(
            "Port {PORT_MAIN}\nPort {PORT_NOFWD}\nPort {PORT_FINAL}\nListenAddress 127.0.0.1\n\
             HostKey {w}/host_key\nPidFile {w}/sshd.pid\nAuthorizedKeysFile {w}/authorized_keys\n\
             UsePAM no\nStrictModes no\nPubkeyAuthentication yes\nPasswordAuthentication no\n\
             KbdInteractiveAuthentication no\nAllowTcpForwarding yes\nBanner {w}/banner.txt\nLogLevel VERBOSE\n\
             Match LocalPort {PORT_NOFWD}\n\tAllowTcpForwarding no\n"
        )
    } else {
        format!(
            "Port {PORT_MAIN}\nPort {PORT_NOFWD}\nPort {PORT_FINAL}\nListenAddress 127.0.0.1\n\
             AuthorizedKeysFile __PROGRAMDATA__/ssh/administrators_authorized_keys\n\
             StrictModes no\nPubkeyAuthentication yes\nPasswordAuthentication no\nAllowTcpForwarding yes\n\
             Banner C:/ProgramData/ssh/probe_banner.txt\nSyslogFacility LOCAL0\nLogLevel VERBOSE\n\
             Subsystem sftp sftp-server.exe\n\
             Match LocalPort {PORT_NOFWD}\n\tAllowTcpForwarding no\n"
        )
    };
    fs::write(work.join("sshd_config"), cfg).expect("write sshd_config");
    println!("setup done in {}", work.display());
}

// ---------------------------------------------------------------------------------------------------------------
// pseudo-random streams (splitmix64 after a fixed prefix of "dangerous" bytes)

struct Stream {
    state: u64,
    pos: u64,
    buf: u64,
    left: u32,
}

impl Stream {
    fn new(seed: u64) -> Self {
        Stream { state: seed, pos: 0, buf: 0, left: 0 }
    }
    fn next_byte(&mut self) -> u8 {
        let p = self.pos;
        self.pos += 1;
        if (p as usize) < PREFIX.len() {
            return PREFIX[p as usize];
        }
        if self.left == 0 {
            self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            self.buf = z ^ (z >> 31);
            self.left = 8;
        }
        let b = self.buf as u8;
        self.buf >>= 8;
        self.left -= 1;
        b
    }
    fn fill(&mut self, out: &mut [u8]) {
        for b in out {
            *b = self.next_byte();
        }
    }
    fn bytes_at(seed: u64, offset: u64, n: usize) -> Vec<u8> {
        let mut s = Stream::new(seed);
        for _ in 0..offset {
            s.next_byte();
        }
        let mut v = vec![0; n];
        s.fill(&mut v);
        v
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(" ")
}

// ---------------------------------------------------------------------------------------------------------------
// target servers started by the probe

#[derive(Default)]
#[allow(dead_code)]
struct ServerState {
    conns: u32,
    received: u64,
    mismatch_at: Option<u64>,
    eof_seen: bool,
}

#[derive(Clone, Copy)]
enum Mode {
    Echo,
    VerifyEcho(u64),
    Bye,
}

fn start_server(mode: Mode) -> (u16, Arc<Mutex<ServerState>>) {
    let l = TcpListener::bind("127.0.0.1:0").expect("bind target server");
    let port = l.local_addr().unwrap().port();
    let state = Arc::new(Mutex::new(ServerState::default()));
    let st = state.clone();
    thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(s) = conn else { continue };
            st.lock().unwrap().conns += 1;
            let st2 = st.clone();
            thread::spawn(move || handle_conn(s, mode, st2));
        }
    });
    (port, state)
}

fn handle_conn(mut s: TcpStream, mode: Mode, st: Arc<Mutex<ServerState>>) {
    let _ = s.set_nodelay(true);
    match mode {
        Mode::Bye => {
            let _ = s.write_all(b"BYE\n");
            let _ = s.shutdown(Shutdown::Both);
        }
        Mode::Echo | Mode::VerifyEcho(_) => {
            let mut verify = match mode {
                Mode::VerifyEcho(seed) => Some(Stream::new(seed)),
                _ => None,
            };
            let mut buf = vec![0u8; 65536];
            let mut total: u64 = 0;
            loop {
                match s.read(&mut buf) {
                    Ok(0) => {
                        st.lock().unwrap().eof_seen = true;
                        break;
                    }
                    Ok(n) => {
                        if let Some(v) = verify.as_mut() {
                            let mut g = st.lock().unwrap();
                            for (i, b) in buf[..n].iter().enumerate() {
                                if v.next_byte() != *b && g.mismatch_at.is_none() {
                                    g.mismatch_at = Some(total + i as u64);
                                }
                            }
                            g.received = total + n as u64;
                        }
                        total += n as u64;
                        if s.write_all(&buf[..n]).is_err() {
                            break;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            let _ = s.shutdown(Shutdown::Write);
        }
    }
}

/// A port with nothing listening (bound once, then released).
fn free_port() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").expect("bind");
    l.local_addr().unwrap().port()
}

// ---------------------------------------------------------------------------------------------------------------
// process helpers

fn run_cmd(prog: &str, args: &[&str]) -> (Option<i32>, String) {
    match Command::new(prog).args(args).stdin(Stdio::null()).output() {
        Ok(o) => {
            let mut s = String::from_utf8_lossy(&o.stdout).into_owned();
            s.push_str(&String::from_utf8_lossy(&o.stderr));
            (o.status.code(), s)
        }
        Err(e) => (None, format!("could not run {prog}: {e}")),
    }
}

#[cfg(unix)]
fn platform_spawn_flags(c: &mut Command) {
    use std::os::unix::process::CommandExt;
    c.process_group(0);
}

#[cfg(windows)]
fn platform_spawn_flags(c: &mut Command) {
    use std::os::windows::process::CommandExt;
    // CREATE_NO_WINDOW, as a GUI app would spawn it.
    c.creation_flags(0x0800_0000);
}

fn fmt_status(st: &ExitStatus) -> String {
    if let Some(c) = st.code() {
        return format!("exit {c}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(s) = st.signal() {
            return format!("signal {s}");
        }
    }
    format!("{st}")
}

/// Kill the whole process group (Unix, `kill -TERM` to the group) or tree (Windows, `taskkill /T /F`).
#[cfg(unix)]
fn kill_tree(pid: u32) -> String {
    let g = format!("-{pid}");
    let (c, out) = run_cmd("kill", &["-TERM", "--", &g]);
    if c == Some(0) {
        return format!("`kill -TERM -- {g}` -> exit 0 {}", out.trim());
    }
    let (c2, out2) = run_cmd("kill", &["-TERM", &g]);
    format!("`kill -TERM -- {g}` -> {c:?} {}; retry `kill -TERM {g}` -> {c2:?} {}", out.trim(), out2.trim())
}

#[cfg(windows)]
fn kill_tree(pid: u32) -> String {
    let p = pid.to_string();
    let (c, out) = run_cmd("taskkill", &["/T", "/F", "/PID", &p]);
    format!("`taskkill /T /F /PID {p}` -> {c:?} {}", out.trim())
}

#[cfg(unix)]
fn kill_parent_only(pid: u32) -> String {
    let p = pid.to_string();
    let (c, out) = run_cmd("kill", &["-TERM", &p]);
    format!("`kill -TERM {p}` -> {c:?} {}", out.trim())
}

#[cfg(windows)]
fn kill_parent_only(pid: u32) -> String {
    let p = pid.to_string();
    let (c, out) = run_cmd("taskkill", &["/F", "/PID", &p]);
    format!("`taskkill /F /PID {p}` -> {c:?} {}", out.trim())
}

#[cfg(unix)]
fn kill_leftovers(pgid: u32) -> String {
    let g = format!("-{pgid}");
    let (c, out) = run_cmd("kill", &["-KILL", "--", &g]);
    let (c2, out2) = run_cmd("pkill", &["-KILL", "-x", "ssh"]);
    format!("`kill -KILL -- {g}` -> {c:?} {}; `pkill -KILL -x ssh` -> {c2:?} {}", out.trim(), out2.trim())
}

#[cfg(windows)]
fn kill_leftovers(_pgid: u32) -> String {
    let (c, out) = run_cmd("taskkill", &["/F", "/IM", "ssh.exe"]);
    format!("`taskkill /F /IM ssh.exe` -> {c:?} {}", out.trim())
}

/// (number of ssh client processes, listing with command lines)
#[cfg(unix)]
fn ssh_procs() -> (usize, String) {
    let (_, pg) = run_cmd("pgrep", &["-x", "ssh"]);
    let n = pg.lines().filter(|l| !l.trim().is_empty()).count();
    let (_, ps) = run_cmd("ps", &["-A", "-o", "pid=,ppid=,pgid=,args="]);
    let lines: Vec<&str> = ps
        .lines()
        .filter(|l| {
            let a = l.trim_start();
            (a.contains("/ssh ") || a.contains(" ssh ") || a.ends_with("/ssh") || a.contains("exec "))
                && !a.contains("sshd")
                && !a.contains("ssh-w-probe")
                && !a.contains("ps -A")
        })
        .collect();
    (n, format!("pgrep -x ssh: [{}]\n{}", pg.split_whitespace().collect::<Vec<_>>().join(" "), lines.join("\n")))
}

#[cfg(windows)]
fn ssh_procs() -> (usize, String) {
    let (_, cim) = run_cmd(
        "powershell",
        &[
            "-NoProfile",
            "-Command",
            "Get-CimInstance Win32_Process | Where-Object { $_.Name -eq 'ssh.exe' } | ForEach-Object { '' + $_.ProcessId + ' ppid=' + $_.ParentProcessId + ' ' + $_.CommandLine }",
        ],
    );
    let (_, tl) = run_cmd("tasklist", &["/FI", "IMAGENAME eq ssh.exe", "/NH"]);
    let n = tl.lines().filter(|l| l.to_ascii_lowercase().contains("ssh.exe")).count();
    (n, format!("tasklist: {}\n{}", tl.trim(), cim.trim()))
}

struct Session {
    child: Child,
    pid: u32,
    stdin: Option<ChildStdin>,
    out_rx: Receiver<Vec<u8>>,
    out: Vec<u8>,
    out_eof: bool,
    err: Arc<Mutex<Vec<u8>>>,
    err_done: Arc<Mutex<bool>>,
    started: Instant,
    status: Option<ExitStatus>,
    exited_at: Option<Instant>,
}

fn ssh_command(ssh: &str, args: &[String], env_never: bool) -> Command {
    let mut c = Command::new(ssh);
    c.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if env_never {
        c.env("SSH_ASKPASS_REQUIRE", "never");
    } else {
        c.env_remove("SSH_ASKPASS_REQUIRE");
    }
    platform_spawn_flags(&mut c);
    c
}

fn spawn_stderr_reader(mut r: impl Read + Send + 'static) -> (Arc<Mutex<Vec<u8>>>, Arc<Mutex<bool>>) {
    let err = Arc::new(Mutex::new(Vec::new()));
    let done = Arc::new(Mutex::new(false));
    let (e2, d2) = (err.clone(), done.clone());
    thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match r.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => e2.lock().unwrap().extend_from_slice(&buf[..n]),
            }
        }
        *d2.lock().unwrap() = true;
    });
    (err, done)
}

impl Session {
    fn spawn(ssh: &str, args: &[String], env_never: bool) -> Session {
        let started = Instant::now();
        let mut child = ssh_command(ssh, args, env_never).spawn().expect("spawn ssh");
        let pid = child.id();
        let stdin = child.stdin.take();
        let mut stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut buf = vec![0u8; 65536];
            loop {
                match stdout.read(&mut buf) {
                    Ok(0) | Err(_) => {
                        let _ = tx.send(Vec::new());
                        break;
                    }
                    Ok(n) => {
                        if tx.send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        let (err, err_done) = spawn_stderr_reader(stderr);
        Session {
            child,
            pid,
            stdin,
            out_rx: rx,
            out: Vec::new(),
            out_eof: false,
            err,
            err_done,
            started,
            status: None,
            exited_at: None,
        }
    }

    fn pump(&mut self, wait: Duration) {
        if self.out_eof {
            thread::sleep(wait);
            return;
        }
        match self.out_rx.recv_timeout(wait) {
            Ok(c) if c.is_empty() => self.out_eof = true,
            Ok(c) => self.out.extend_from_slice(&c),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => self.out_eof = true,
        }
    }

    fn write(&mut self, b: &[u8]) -> bool {
        match self.stdin.as_mut() {
            Some(s) => s.write_all(b).and_then(|_| s.flush()).is_ok(),
            None => false,
        }
    }

    fn close_stdin(&mut self) {
        self.stdin.take();
    }

    fn read_until(&mut self, want: &[u8], timeout: Duration) -> bool {
        let end = Instant::now() + timeout;
        loop {
            if self.out.windows(want.len()).any(|w| w == want) {
                return true;
            }
            let now = Instant::now();
            if self.out_eof || now >= end {
                return false;
            }
            self.pump((end - now).min(Duration::from_millis(50)));
        }
    }

    fn wait_out_eof(&mut self, timeout: Duration) -> bool {
        let end = Instant::now() + timeout;
        while !self.out_eof && Instant::now() < end {
            self.pump(Duration::from_millis(50));
        }
        self.out_eof
    }

    fn poll_exit(&mut self) -> bool {
        if self.status.is_some() {
            return true;
        }
        if let Ok(Some(st)) = self.child.try_wait() {
            self.status = Some(st);
            self.exited_at = Some(Instant::now());
            return true;
        }
        false
    }

    fn wait_exit(&mut self, timeout: Duration) -> bool {
        let end = Instant::now() + timeout;
        loop {
            if self.poll_exit() {
                return true;
            }
            if Instant::now() >= end {
                return false;
            }
            self.pump(Duration::from_millis(20));
        }
    }

    fn stderr_text(&self, grace: Duration) -> String {
        let end = Instant::now() + grace;
        while !*self.err_done.lock().unwrap() && Instant::now() < end {
            thread::sleep(Duration::from_millis(20));
        }
        String::from_utf8_lossy(&self.err.lock().unwrap()).into_owned()
    }

    fn status_text(&self) -> String {
        match &self.status {
            Some(s) => fmt_status(s),
            None => "still running".into(),
        }
    }

    fn code(&self) -> Option<i32> {
        self.status.as_ref().and_then(|s| s.code())
    }

    /// Wait for the exit; on timeout kill the tree. Returns (exited by itself, note).
    fn finish(&mut self, timeout: Duration) -> (bool, String) {
        if self.wait_exit(timeout) {
            return (true, String::new());
        }
        let note = kill_tree(self.pid);
        self.wait_exit(Duration::from_secs(5));
        (false, format!("watchdog after {timeout:?}: {note}"))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if !self.poll_exit() {
            kill_tree(self.pid);
            let _ = self.child.wait();
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// the run

struct Cfg {
    ssh: String,
    sshd: String,
    user: String,
    work: PathBuf,
    os_label: String,
    host_pub: String,
    wrong_pub: String,
    home: PathBuf,
}

#[derive(Clone)]
struct Opts {
    kh: PathBuf,
    port: u16,
    jump: Option<String>,
    identity: PathBuf,
    target: String,
    log_level: String,
    front: Vec<String>,
    extra: Vec<String>,
    native_paths: bool,
}

struct Outcome {
    status: String,
    code: Option<i32>,
    exited: bool,
    elapsed: Duration,
    stderr: String,
    stdout: Vec<u8>,
    notes: Vec<String>,
}

struct Ctx {
    cfg: Cfg,
    rep: String,
    checks: Vec<(String, bool, String)>,
    infra: Vec<String>,
    echo_port: u16,
    bye_port: u16,
    closed_port: u16,
    dead_port: u16,
    kh_good: PathBuf,
    kh_empty: PathBuf,
    kh_wrong: PathBuf,
}

fn key_of(pub_line: &str) -> String {
    pub_line.split_whitespace().take(2).collect::<Vec<_>>().join(" ")
}

fn lines_dbg(s: &str) -> String {
    if s.is_empty() {
        return "(no stderr output)".into();
    }
    s.split_inclusive('\n').map(|l| format!("{l:?}")).collect::<Vec<_>>().join("\n")
}

fn banner_seen(s: &str) -> bool {
    s.contains(BANNER_MARKER)
}

impl Ctx {
    fn path_arg(&self, p: &Path, native: bool) -> String {
        let s = p.display().to_string();
        if cfg!(windows) && !native { s.replace('\\', "/") } else { s }
    }

    fn opts(&self) -> Opts {
        Opts {
            kh: self.kh_good.clone(),
            port: PORT_MAIN,
            jump: None,
            identity: self.cfg.work.join("id_good"),
            target: format!("127.0.0.1:{}", self.echo_port),
            log_level: "ERROR".into(),
            front: vec![],
            extra: vec![],
            native_paths: false,
        }
    }

    fn jump_spec(&self) -> String {
        format!("{}@127.0.0.1:{PORT_MAIN}", self.cfg.user)
    }

    fn argv(&self, o: &Opts) -> Vec<String> {
        let mut v: Vec<String> = o.front.clone();
        v.push("-T".into());
        for f in FIXED_OPTS {
            v.push("-o".into());
            v.push((*f).into());
        }
        v.push("-o".into());
        v.push(format!("LogLevel={}", o.log_level));
        v.push("-o".into());
        v.push(format!("UserKnownHostsFile={}", self.path_arg(&o.kh, o.native_paths)));
        for e in &o.extra {
            v.push("-o".into());
            v.push(e.clone());
        }
        v.push("-p".into());
        v.push(o.port.to_string());
        if let Some(j) = &o.jump {
            v.push("-J".into());
            v.push(j.clone());
        }
        v.push("-i".into());
        v.push(self.path_arg(&o.identity, o.native_paths));
        v.push("-W".into());
        v.push(o.target.clone());
        v.push("--".into());
        v.push(format!("{}@127.0.0.1", self.cfg.user));
        v
    }

    fn h(&mut self, level: usize, t: &str) {
        let _ = write!(self.rep, "\n{} {t}\n\n", "#".repeat(level));
    }
    fn p(&mut self, t: &str) {
        let _ = writeln!(self.rep, "{t}\n");
    }
    fn code(&mut self, t: &str) {
        let _ = write!(self.rep, "```text\n{}\n```\n\n", t.trim_end());
    }
    fn details(&mut self, summary: &str, t: &str) {
        let _ = write!(self.rep, "<details><summary>{summary}</summary>\n\n```text\n{}\n```\n\n</details>\n\n", t.trim_end());
    }
    fn check(&mut self, name: &str, ok: bool, detail: &str) {
        self.checks.push((format!("[{}] {name}", self.cfg.os_label), ok, detail.to_string()));
    }
    fn argv_line(&self, a: &[String]) -> String {
        let mut s = self.cfg.ssh.clone();
        for x in a {
            s.push(' ');
            if x.contains(' ') || x.is_empty() { s.push_str(&format!("'{x}'")) } else { s.push_str(x) }
        }
        s
    }

    /// Keeps stdin open (as the app does) until ssh exits or the watchdog fires.
    fn run_simple(&self, a: &[String], env_never: bool, timeout: Duration) -> Outcome {
        let mut s = Session::spawn(&self.cfg.ssh, a, env_never);
        let (exited, note) = s.finish(timeout);
        let elapsed = s.exited_at.unwrap_or_else(Instant::now) - s.started;
        let stderr = s.stderr_text(Duration::from_secs(2));
        s.wait_out_eof(Duration::from_millis(500));
        let mut notes = vec![];
        if !note.is_empty() {
            notes.push(note);
        }
        Outcome { status: s.status_text(), code: s.code(), exited, elapsed, stderr, stdout: s.out.clone(), notes }
    }

    fn render(&mut self, label: &str, o: &Outcome) {
        let _ = writeln!(
            self.rep,
            "- **{label}**: {} after {:.2} s{}; stdout {} bytes; banner on stderr: {}",
            o.status,
            o.elapsed.as_secs_f64(),
            if o.exited { "" } else { " (did NOT exit by itself)" },
            o.stdout.len(),
            if banner_seen(&o.stderr) { "YES" } else { "no" }
        );
        for n in &o.notes {
            let _ = writeln!(self.rep, "  - {n}");
        }
        let _ = writeln!(self.rep);
        let t = lines_dbg(&o.stderr);
        self.code(&t);
    }

    /// Runs a failure-type case in both environments and renders it.
    fn failure_case(&mut self, title: &str, o: &Opts, timeout: Duration, expect_255: bool) -> Vec<Outcome> {
        self.h(3, title);
        let a = self.argv(o);
        let line = self.argv_line(&a);
        self.code(&line);
        let mut outs = vec![];
        for env_never in [false, true] {
            let out = self.run_simple(&a, env_never, timeout);
            let label = if env_never { "SSH_ASKPASS_REQUIRE=never" } else { "plain environment" };
            if env_never && outs.first().is_some_and(|p: &Outcome| p.status == out.status && p.stderr == out.stderr) {
                let _ = writeln!(
                    self.rep,
                    "- **{label}**: identical status and stderr ({} after {:.2} s)\n",
                    out.status,
                    out.elapsed.as_secs_f64()
                );
            } else {
                self.render(label, &out);
            }
            if expect_255 {
                self.check(&format!("{title} ({label}): exit 255"), out.code == Some(255), &out.status);
                self.check(
                    &format!("{title} ({label}): failure line(s) on stderr at LogLevel=ERROR"),
                    !out.stderr.trim().is_empty(),
                    &format!("{} stderr lines", out.stderr.lines().count()),
                );
            }
            self.check(&format!("{title} ({label}): no banner on stderr"), !banner_seen(&out.stderr), "");
            outs.push(out);
        }
        outs
    }
}

fn run() -> i32 {
    let windows = cfg!(windows);
    let ssh = env::var("PROBE_SSH").unwrap_or_else(|_| {
        if windows {
            format!("{}\\System32\\OpenSSH\\ssh.exe", env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into()))
        } else {
            "/usr/bin/ssh".into()
        }
    });
    let sshd = env::var("PROBE_SSHD").unwrap_or_default();
    let work = PathBuf::from(env::var("PROBE_WORK").expect("PROBE_WORK"));
    let user = env::var("PROBE_USER")
        .or_else(|_| env::var(if windows { "USERNAME" } else { "USER" }))
        .expect("user name");
    let home = PathBuf::from(env::var(if windows { "USERPROFILE" } else { "HOME" }).expect("home"));
    let host_pub_file = env::var("PROBE_HOSTKEY_PUB_FILE").unwrap_or_else(|_| work.join("host_key.pub").display().to_string());
    let host_pub = key_of(&fs::read_to_string(&host_pub_file).expect("read host key pub"));
    let wrong_pub = key_of(&fs::read_to_string(work.join("wrong_host_key.pub")).expect("read wrong host key pub"));
    let os_label = env::var("PROBE_OS_LABEL").unwrap_or_else(|_| env::consts::OS.into());
    let report_path = env::var("PROBE_REPORT").unwrap_or_else(|_| work.join("report.md").display().to_string());

    let kh_good = work.join("known_hosts_good");
    let kh_empty = work.join("known_hosts_empty");
    let kh_wrong = work.join("known_hosts_wrong");
    let lines = |k: &str| [PORT_MAIN, PORT_NOFWD, PORT_FINAL].iter().map(|p| format!("[127.0.0.1]:{p} {k}\n")).collect::<String>();
    fs::write(&kh_good, lines(&host_pub)).unwrap();
    fs::write(&kh_empty, "").unwrap();
    fs::write(&kh_wrong, lines(&wrong_pub)).unwrap();

    let (echo_port, _) = start_server(Mode::Echo);
    let (bye_port, _) = start_server(Mode::Bye);
    let mut ctx = Ctx {
        cfg: Cfg { ssh, sshd, user, work, os_label, host_pub, wrong_pub, home },
        rep: String::new(),
        checks: vec![],
        infra: vec![],
        echo_port,
        bye_port,
        closed_port: free_port(),
        dead_port: free_port(),
        kh_good,
        kh_empty,
        kh_wrong,
    };

    let _ = writeln!(ctx.rep, "# ssh -W probe: {}\n", ctx.cfg.os_label);
    // Wait for sshd.
    let mut up = false;
    for _ in 0..120 {
        if TcpStream::connect(("127.0.0.1", PORT_MAIN)).is_ok() {
            up = true;
            break;
        }
        thread::sleep(Duration::from_millis(500));
    }
    if !up {
        ctx.infra.push(format!("sshd not reachable on 127.0.0.1:{PORT_MAIN} after 60 s"));
    } else {
        all_sections(&mut ctx);
    }

    // Summary at the top.
    let mut head = String::new();
    let _ = writeln!(head, "# ssh -W probe: {}\n", ctx.cfg.os_label);
    if !ctx.infra.is_empty() {
        let _ = writeln!(head, "**INFRASTRUCTURE ERRORS:**\n");
        for i in &ctx.infra {
            let _ = writeln!(head, "- {i}");
        }
        let _ = writeln!(head);
    }
    let bad: Vec<_> = ctx.checks.iter().filter(|c| !c.1).collect();
    let _ = writeln!(head, "## Assumption checks: {} of {} hold\n", ctx.checks.len() - bad.len(), ctx.checks.len());
    for c in &ctx.checks {
        let _ = writeln!(head, "- {} {}{}", if c.1 { "OK  " } else { "**CONTRADICTED**" }, c.0, if c.2.is_empty() { String::new() } else { format!(" ({})", c.2) });
    }
    let body = ctx.rep.replacen(&format!("# ssh -W probe: {}\n\n", ctx.cfg.os_label), "", 1);
    let full = format!("{head}\n{body}");
    let _ = fs::write(&report_path, &full);
    println!("{full}");
    if ctx.infra.is_empty() { 0 } else { 2 }
}

fn all_sections(ctx: &mut Ctx) {
    section_env(ctx);
    section_options(ctx);
    section_bulk(ctx);
    section_failures(ctx);
    section_jump(ctx);
    ctx.h(2, "End state");
    let (n, l) = ssh_procs();
    ctx.p(&format!("ssh client processes left at the end: {n}"));
    ctx.code(&l);
}

fn section_env(ctx: &mut Ctx) {
    ctx.h(2, "Environment");
    let (_, v) = run_cmd(&ctx.cfg.ssh, &["-V"]);
    let mut t = format!("ssh: {}\nssh -V: {}\n", ctx.cfg.ssh, v.trim());
    if !ctx.cfg.sshd.is_empty() {
        let (_, sv) = run_cmd(&ctx.cfg.sshd, &["-V"]);
        let _ = writeln!(t, "sshd: {}\nsshd -V: {}", ctx.cfg.sshd, sv.trim());
    }
    let _ = writeln!(
        t,
        "user: {}\nhome: {}\nsshd ports: {PORT_MAIN} (forwarding allowed), {PORT_NOFWD} (AllowTcpForwarding no), {PORT_FINAL} (ProxyJump final hop)\necho target port: {}\nfar-end-closes target port: {}\nclosed target port: {}\nnothing-listening ssh port: {}\nhost key: {}\nwrong host key: {}",
        ctx.cfg.user, ctx.cfg.home.display(), ctx.echo_port, ctx.bye_port, ctx.closed_port, ctx.dead_port, ctx.cfg.host_pub, ctx.cfg.wrong_pub
    );
    if cfg!(windows) {
        t.push_str("\nssh is spawned with CREATE_NO_WINDOW and piped stdio.\n");
        t.push_str("Windows 10 ships OpenSSH 8.1 (OpenSSH_for_Windows_8.1p1); GitHub has no Windows 10 runner, so 8.1 is not covered here.\n");
    } else {
        t.push_str("\nssh is spawned with process_group(0) and piped stdio.\n");
    }
    let ssh_dir = ctx.cfg.home.join(".ssh");
    let listing = fs::read_dir(&ssh_dir)
        .map(|d| d.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect::<Vec<_>>().join(", "))
        .unwrap_or_else(|e| format!("({e})"));
    let _ = writeln!(t, "~/.ssh before the run: {listing}");
    ctx.code(&t);
    let (_, v2) = run_cmd(&ctx.cfg.ssh, &["-V"]);
    ctx.check("ssh -V runs", v2.contains("OpenSSH"), v2.trim());
}

fn section_options(ctx: &mut Ctx) {
    ctx.h(2, "Item 5: every option accepted (`ssh -G`)");
    let keys = [
        "user", "hostname", "port", "batchmode", "stricthostkeychecking", "updatehostkeys", "clearallforwardings",
        "forwardagent", "forwardx11", "permitlocalcommand", "remotecommand", "requesttty", "tunnel", "controlmaster",
        "controlpath", "controlpersist", "escapechar", "serveraliveinterval", "serveralivecountmax", "connecttimeout",
        "connectionattempts", "loglevel", "userknownhostsfile", "identityfile", "proxyjump", "stdioforward",
    ];
    let mut variants = vec![];
    let mut o = ctx.opts();
    o.front = vec!["-G".into()];
    variants.push(("full app argv (with -W)", ctx.argv(&o)));
    o.port = PORT_FINAL;
    o.jump = Some(ctx.jump_spec());
    variants.push(("full app argv with -J", ctx.argv(&o)));
    for (name, a) in variants {
        ctx.h(3, name);
        let line = ctx.argv_line(&a);
        ctx.code(&line);
        for env_never in [false, true] {
            let out = ctx.run_simple(&a, env_never, Duration::from_secs(20));
            let label = if env_never { "SSH_ASKPASS_REQUIRE=never" } else { "plain environment" };
            let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
            let mut shown = String::new();
            for k in keys {
                let found: Vec<&str> = stdout.lines().filter(|l| l.split_whitespace().next() == Some(k)).collect();
                if found.is_empty() {
                    let _ = writeln!(shown, "{k}: (not printed)");
                } else {
                    for f in found {
                        let _ = writeln!(shown, "{}", f.trim_end());
                    }
                }
            }
            let _ = writeln!(ctx.rep, "- **{label}**: {}; stderr: {}\n", out.status, if out.stderr.is_empty() { "(empty)".into() } else { format!("{:?}", out.stderr) });
            if !env_never {
                ctx.code(&shown);
                ctx.details("full `ssh -G` output", &stdout);
            }
            ctx.check(&format!("ssh -G {name} ({label}) exits 0"), out.code == Some(0), &out.status);
        }
    }
}

fn section_bulk(ctx: &mut Ctx) {
    ctx.h(2, "Item 1: binary-clean pipes, 64 MiB each way");
    ctx.p("The probe writes 64 MiB of a pseudo-random stream (starting with CR, LF, Ctrl+Z, NUL, 0xFF... bytes) into ssh's stdin while reading ssh's stdout; the echo server compares what it receives with the regenerated stream and echoes it; the probe compares what comes back. Both directions run concurrently.");
    for env_never in [false, true] {
        let label = if env_never { "SSH_ASKPASS_REQUIRE=never" } else { "plain environment" };
        let seed = 0x5EED_1234_0000 + env_never as u64;
        let (port, state) = start_server(Mode::VerifyEcho(seed));
        let mut o = ctx.opts();
        o.target = format!("127.0.0.1:{port}");
        let a = ctx.argv(&o);
        if !env_never {
            let line = ctx.argv_line(&a);
            ctx.code(&line);
        }
        let start = Instant::now();
        let mut child = ssh_command(&ctx.cfg.ssh, &a, env_never).spawn().expect("spawn ssh");
        let pid = child.id();
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let (err, err_done) = spawn_stderr_reader(child.stderr.take().unwrap());
        let writer = thread::spawn(move || {
            let mut s = Stream::new(seed);
            let mut buf = vec![0u8; 65536];
            let mut sent: u64 = 0;
            let mut error = None;
            while sent < BULK_BYTES {
                let n = ((BULK_BYTES - sent) as usize).min(buf.len());
                s.fill(&mut buf[..n]);
                if let Err(e) = stdin.write_all(&buf[..n]) {
                    error = Some(e.to_string());
                    break;
                }
                sent += n as u64;
            }
            let _ = stdin.flush();
            drop(stdin);
            (sent, start.elapsed(), error)
        });
        let reader = thread::spawn(move || {
            let mut s = Stream::new(seed);
            let mut buf = vec![0u8; 65536];
            let mut got: u64 = 0;
            let mut mismatch: Option<(u64, Vec<u8>)> = None;
            loop {
                match stdout.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        for (i, b) in buf[..n].iter().enumerate() {
                            if s.next_byte() != *b && mismatch.is_none() {
                                mismatch = Some((got + i as u64, buf[i..n.min(i + 16)].to_vec()));
                            }
                        }
                        got += n as u64;
                    }
                }
            }
            (got, mismatch, start.elapsed())
        });
        let deadline = Instant::now() + Duration::from_secs(600);
        let mut status = None;
        let mut killed = String::new();
        loop {
            if status.is_none() {
                if let Ok(Some(st)) = child.try_wait() {
                    status = Some((st, start.elapsed()));
                }
            }
            if status.is_some() && reader.is_finished() && writer.is_finished() {
                break;
            }
            if Instant::now() >= deadline {
                killed = kill_tree(pid);
                let st = child.wait().ok();
                if status.is_none() {
                    status = st.map(|s| (s, start.elapsed()));
                }
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let (sent, w_t, w_err) = if writer.is_finished() { writer.join().unwrap() } else { (0, Duration::ZERO, Some("writer still blocked".into())) };
        let (got, mismatch, r_t) = if reader.is_finished() { reader.join().unwrap() } else { (0, None, Duration::ZERO) };
        let end = Instant::now() + Duration::from_secs(2);
        while !*err_done.lock().unwrap() && Instant::now() < end {
            thread::sleep(Duration::from_millis(20));
        }
        let stderr = String::from_utf8_lossy(&err.lock().unwrap()).into_owned();
        let srv = state.lock().unwrap();
        let equal = sent == BULK_BYTES && got == BULK_BYTES && mismatch.is_none() && srv.mismatch_at.is_none() && srv.received == BULK_BYTES;
        let mib = BULK_BYTES as f64 / (1024.0 * 1024.0);
        let mut t = String::new();
        let _ = writeln!(t, "sent into ssh stdin: {sent} bytes in {:.2} s{}", w_t.as_secs_f64(), w_err.map(|e| format!(" (write error: {e})")).unwrap_or_default());
        let _ = writeln!(t, "received by the echo server: {} bytes, first mismatch: {:?}, EOF seen: {}", srv.received, srv.mismatch_at, srv.eof_seen);
        let _ = writeln!(t, "read from ssh stdout: {got} bytes, stdout EOF after {:.2} s", r_t.as_secs_f64());
        if let Some((off, g)) = &mismatch {
            let _ = writeln!(t, "first mismatch at offset {off}: got {} expected {}", hex(g), hex(&Stream::bytes_at(seed, *off, g.len())));
        }
        if let Some(off) = srv.mismatch_at {
            let _ = writeln!(t, "server-side first mismatch at offset {off}: expected {}", hex(&Stream::bytes_at(seed, off, 16)));
        }
        let _ = writeln!(t, "ssh status: {}", status.as_ref().map(|(s, d)| format!("{} after {:.2} s", fmt_status(s), d.as_secs_f64())).unwrap_or_else(|| "unknown".into()));
        if !killed.is_empty() {
            let _ = writeln!(t, "watchdog: {killed}");
        }
        let thr = if r_t.as_secs_f64() > 0.0 { mib / r_t.as_secs_f64() } else { 0.0 };
        let _ = writeln!(t, "byte-equal both ways: {equal}");
        let _ = writeln!(t, "throughput: {thr:.1} MiB/s each way ({mib:.0} MiB up and {mib:.0} MiB down concurrently, {:.2} s)", r_t.as_secs_f64());
        let _ = writeln!(t, "stderr: {}", if stderr.is_empty() { "(empty)".into() } else { format!("{stderr:?}") });
        ctx.h(3, label);
        ctx.code(&t);
        ctx.check(&format!("64 MiB each way byte-equal ({label})"), equal, &format!("{thr:.1} MiB/s"));
        let code = status.as_ref().and_then(|(s, _)| s.code());
        ctx.check(&format!("bulk transfer ends with exit 0 after stdin close ({label})"), code == Some(0), &status.as_ref().map(|(s, _)| fmt_status(s)).unwrap_or_default());
        if !env_never && !equal {
            ctx.infra.push("baseline bulk transfer did not complete byte-equal (see item 1)".into());
        }
    }
}

fn section_failures(ctx: &mut Ctx) {
    ctx.h(2, "Items 2 and 3: exit status, stderr, banner");
    ctx.p("Every failure case keeps ssh's stdin open (as the app does) until ssh exits or a watchdog kills the tree. stderr lines are shown exactly (Rust debug strings, so CR and LF are visible). The server Banner contains the marker `PROBE-BANNER-7f3a`.");

    // (a) normal close by the client side.
    ctx.h(3, "(a) far end closes normally after the client closes stdin (item 4: time it)");
    let a = ctx.argv(&ctx.opts());
    let line = ctx.argv_line(&a);
    ctx.code(&line);
    for env_never in [false, true] {
        let label = if env_never { "SSH_ASKPASS_REQUIRE=never" } else { "plain environment" };
        let mut s = Session::spawn(&ctx.cfg.ssh, &a, env_never);
        let wrote = s.write(b"hello-probe\n");
        let echoed = s.read_until(b"hello-probe\n", Duration::from_secs(30));
        let t_ready = s.started.elapsed();
        let t_close = Instant::now();
        s.close_stdin();
        let (exited, note) = s.finish(Duration::from_secs(20));
        let dt = s.exited_at.map(|e| e - t_close);
        let eof = s.wait_out_eof(Duration::from_secs(1));
        let stderr = s.stderr_text(Duration::from_secs(2));
        let mut notes = vec![
            format!("echo round trip ok: {} (wrote: {wrote}), tunnel ready after {:.2} s", echoed, t_ready.as_secs_f64()),
            format!("stdin closed -> ssh exit in {}", dt.map(|d| format!("{:.3} s", d.as_secs_f64())).unwrap_or_else(|| "n/a".into())),
            format!("stdout EOF seen: {eof}"),
        ];
        if !note.is_empty() {
            notes.push(note);
        }
        let out = Outcome { status: s.status_text(), code: s.code(), exited, elapsed: s.exited_at.unwrap_or_else(Instant::now) - s.started, stderr, stdout: s.out.clone(), notes };
        ctx.render(label, &out);
        ctx.check(&format!("(a) normal close: exit 0 ({label})"), out.code == Some(0), &out.status);
        ctx.check(&format!("(a) echo works ({label})"), echoed, "");
        ctx.check(&format!("(a) no banner on stderr at LogLevel=ERROR ({label})"), !banner_seen(&out.stderr), "");
        if !env_never && !echoed {
            ctx.infra.push("baseline tunnel (case a) did not echo".into());
        }
    }

    // (a2) the far end closes first while stdin stays open.
    ctx.h(3, "(a2) the far end closes first (target writes BYE and closes) while ssh's stdin stays open");
    let mut o = ctx.opts();
    o.target = format!("127.0.0.1:{}", ctx.bye_port);
    let a = ctx.argv(&o);
    let line = ctx.argv_line(&a);
    ctx.code(&line);
    for env_never in [false, true] {
        let label = if env_never { "SSH_ASKPASS_REQUIRE=never" } else { "plain environment" };
        let mut s = Session::spawn(&ctx.cfg.ssh, &a, env_never);
        let got = s.read_until(b"BYE\n", Duration::from_secs(30));
        let t_bye = Instant::now();
        let eof = s.wait_out_eof(Duration::from_secs(10));
        let t_eof = t_bye.elapsed();
        let exited_alone = s.wait_exit(Duration::from_secs(10));
        let mut notes = vec![
            format!("BYE received: {got}; stdout EOF: {eof} ({:.3} s after BYE)", t_eof.as_secs_f64()),
            format!("ssh exited by itself with stdin still open (10 s): {exited_alone}{}", s.exited_at.map(|e| format!(", {:.3} s after BYE", (e - t_bye).as_secs_f64())).unwrap_or_default()),
        ];
        if !exited_alone {
            let t_close = Instant::now();
            s.close_stdin();
            let ok = s.wait_exit(Duration::from_secs(20));
            notes.push(format!("then stdin closed -> exit: {ok}{}", s.exited_at.map(|e| format!(" in {:.3} s", (e - t_close).as_secs_f64())).unwrap_or_default()));
        }
        let (exited, note) = s.finish(Duration::from_secs(1));
        if !note.is_empty() {
            notes.push(note);
        }
        let stderr = s.stderr_text(Duration::from_secs(2));
        let out = Outcome { status: s.status_text(), code: s.code(), exited, elapsed: s.exited_at.unwrap_or_else(Instant::now) - s.started, stderr, stdout: s.out.clone(), notes };
        ctx.render(label, &out);
        ctx.check(&format!("(a2) far end closes first: exit 0 ({label})"), out.code == Some(0), &out.status);
    }

    // Windows: native backslash paths in the -o value and -i.
    if cfg!(windows) {
        ctx.h(3, "(a3) Windows: backslash paths in UserKnownHostsFile= and -i");
        let mut o = ctx.opts();
        o.native_paths = true;
        let a = ctx.argv(&o);
        let line = ctx.argv_line(&a);
        ctx.code(&line);
        let mut s = Session::spawn(&ctx.cfg.ssh, &a, true);
        s.write(b"hello-probe\n");
        let echoed = s.read_until(b"hello-probe\n", Duration::from_secs(30));
        s.close_stdin();
        let (exited, note) = s.finish(Duration::from_secs(20));
        let stderr = s.stderr_text(Duration::from_secs(2));
        let out = Outcome { status: s.status_text(), code: s.code(), exited, elapsed: s.exited_at.unwrap_or_else(Instant::now) - s.started, stderr, stdout: s.out.clone(), notes: vec![format!("echo ok: {echoed}"), note] };
        ctx.render("SSH_ASKPASS_REQUIRE=never", &out);
    }

    // Item 3 control: the banner shows at the default log level.
    ctx.h(3, "Item 3 control: the same tunnel with LogLevel=INFO (default) shows the banner");
    let mut o = ctx.opts();
    o.log_level = "INFO".into();
    let a = ctx.argv(&o);
    let mut s = Session::spawn(&ctx.cfg.ssh, &a, true);
    s.write(b"x\n");
    s.read_until(b"x\n", Duration::from_secs(30));
    s.close_stdin();
    let (exited, note) = s.finish(Duration::from_secs(20));
    let stderr = s.stderr_text(Duration::from_secs(2));
    let out = Outcome { status: s.status_text(), code: s.code(), exited, elapsed: s.exited_at.unwrap_or_else(Instant::now) - s.started, stderr, stdout: s.out.clone(), notes: if note.is_empty() { vec![] } else { vec![note] } };
    ctx.render("LogLevel=INFO, SSH_ASKPASS_REQUIRE=never", &out);
    ctx.check("banner control: banner visible at LogLevel=INFO (the marker test is meaningful)", banner_seen(&out.stderr), "");

    let t = Duration::from_secs(40);
    let mut o = ctx.opts();
    o.kh = ctx.kh_empty.clone();
    ctx.failure_case("(b) unknown host key (empty known_hosts)", &o, t, true);

    let mut o = ctx.opts();
    o.kh = ctx.kh_wrong.clone();
    ctx.failure_case("(c) changed host key (wrong key in known_hosts)", &o, t, true);

    let mut o = ctx.opts();
    o.identity = ctx.cfg.work.join("id_bad");
    ctx.failure_case("(d) no key accepted (wrong identity)", &o, t, true);

    let mut o = ctx.opts();
    o.port = PORT_NOFWD;
    ctx.failure_case("(e) forwarding prohibited (sshd port with AllowTcpForwarding no)", &o, t, true);

    let mut o = ctx.opts();
    o.target = format!("127.0.0.1:{}", ctx.closed_port);
    ctx.failure_case("(f) target refused (closed port)", &o, t, true);

    let mut o = ctx.opts();
    o.port = ctx.dead_port;
    ctx.failure_case("(g) ssh host unreachable (nothing listening on the ssh port)", &o, t, true);

    let mut o = ctx.opts();
    o.target = "192.0.2.1:5900".into();
    ctx.p("Case (h) targets 192.0.2.1 (TEST-NET-1, normally black-holed) so sshd's connect to the target never completes; the watchdog is 30 s.");
    ctx.failure_case("(h) valid ssh connection, the target is never reached (black-holed address)", &o, Duration::from_secs(30), false);
}

fn section_jump(ctx: &mut Ctx) {
    ctx.h(2, "Item 4: stdin close and kill with ProxyJump (-J)");
    let jump = ctx.jump_spec();
    let mut jo = ctx.opts();
    jo.port = PORT_FINAL;
    jo.jump = Some(jump.clone());
    let ja = ctx.argv(&jo);
    ctx.p(&format!("The chain is `-J {jump}` (the same sshd, port {PORT_MAIN}) to the final hop 127.0.0.1:{PORT_FINAL}. Our known_hosts file has all three ports."));

    // J0: before anything is in ~/.ssh.
    ctx.failure_case("J0: -J before ~/.ssh is prepared", &jo, Duration::from_secs(40), false);
    let mut jv = jo.clone();
    jv.front = vec!["-v".into()];
    let jva = ctx.argv(&jv);
    let out = ctx.run_simple(&jva, true, Duration::from_secs(40));
    ctx.h(3, "J0 with -v (SSH_ASKPASS_REQUIRE=never)");
    let line = ctx.argv_line(&jva);
    ctx.code(&line);
    render_verbose(ctx, &out);

    // Prepare ~/.ssh for the jump hop.
    let ssh_dir = ctx.cfg.home.join(".ssh");
    let _ = fs::create_dir_all(&ssh_dir);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&ssh_dir, fs::Permissions::from_mode(0o700));
    }
    let khp = ssh_dir.join("known_hosts");
    let mut kh = fs::read_to_string(&khp).unwrap_or_default();
    kh.push_str(&format!("[127.0.0.1]:{PORT_MAIN} {}\n", ctx.cfg.host_pub));
    let _ = fs::write(&khp, kh);
    let had_id = ssh_dir.join("id_ed25519").exists();
    let _ = fs::copy(ctx.cfg.work.join("id_good"), ssh_dir.join("id_ed25519"));
    let _ = fs::copy(ctx.cfg.work.join("id_good.pub"), ssh_dir.join("id_ed25519.pub"));
    ctx.p(&format!(
        "Now ~/.ssh/known_hosts gets the jump host's key for [127.0.0.1]:{PORT_MAIN} only, and ~/.ssh/id_ed25519 becomes the good key (an id_ed25519 existed before: {had_id}). The final hop is still checked only against our UserKnownHostsFile."
    ));

    // J-v with the working chain.
    ctx.h(3, "J1 with -v: what the ProxyJump child receives");
    let line = ctx.argv_line(&jva);
    ctx.code(&line);
    let mut s = Session::spawn(&ctx.cfg.ssh, &jva, true);
    s.write(b"ping-jv\n");
    let ok = s.read_until(b"ping-jv\n", Duration::from_secs(30));
    let (_, procs) = ssh_procs();
    s.close_stdin();
    let (exited, note) = s.finish(Duration::from_secs(20));
    let stderr = s.stderr_text(Duration::from_secs(2));
    let out = Outcome { status: s.status_text(), code: s.code(), exited, elapsed: s.exited_at.unwrap_or_else(Instant::now) - s.started, stderr, stdout: s.out.clone(), notes: vec![format!("echo through the chain: {ok}"), note] };
    drop(s);
    render_verbose(ctx, &out);
    ctx.p("Processes while the chain was up (pid, ppid, pgid, command line):");
    ctx.code(&procs);

    for env_never in [false, true] {
        let label = if env_never { "SSH_ASKPASS_REQUIRE=never" } else { "plain environment" };
        ctx.h(3, &format!("J ({label})"));
        let line = ctx.argv_line(&ja);
        ctx.code(&line);

        // J1: stdin close.
        let mut s = Session::spawn(&ctx.cfg.ssh, &ja, env_never);
        s.write(b"ping-j1\n");
        let ok = s.read_until(b"ping-j1\n", Duration::from_secs(30));
        let (n_during, procs) = ssh_procs();
        let t_close = Instant::now();
        s.close_stdin();
        let exited = s.wait_exit(Duration::from_secs(20));
        let dt = s.exited_at.map(|e| e - t_close);
        thread::sleep(Duration::from_secs(1));
        let (n_after, after) = ssh_procs();
        let (_, note) = s.finish(Duration::from_secs(1));
        let stderr = s.stderr_text(Duration::from_secs(2));
        let pid1 = s.pid;
        let out = Outcome {
            status: s.status_text(),
            code: s.code(),
            exited,
            elapsed: s.exited_at.unwrap_or_else(Instant::now) - s.started,
            stderr,
            stdout: s.out.clone(),
            notes: vec![
                format!("echo through the chain: {ok}"),
                format!("ssh processes while up: {n_during}; stdin closed -> exit in {}", dt.map(|d| format!("{:.3} s", d.as_secs_f64())).unwrap_or_else(|| "n/a".into())),
                format!("ssh processes 1 s after exit: {n_after}"),
                note,
            ],
        };
        drop(s);
        ctx.render("J1 stdin close", &out);
        ctx.details("processes while up", &procs);
        if n_after > 0 {
            ctx.code(&after);
        }
        ctx.check(&format!("J1 -J chain echoes ({label})"), ok, "");
        ctx.check(&format!("J1 stdin close: exit 0 and no ssh left ({label})"), out.code == Some(0) && n_after == 0, &format!("{}, {n_after} left", out.status));
        if n_after > 0 {
            kill_leftovers(pid1);
        }
        if banner_seen(&out.stderr) {
            ctx.p("Note: the banner marker appears on stderr through -J: the ProxyJump child runs at its default LogLevel (INFO), so the jump host's banner is printed.");
        }

        // J2: kill the group / tree.
        let mut s = Session::spawn(&ctx.cfg.ssh, &ja, env_never);
        s.write(b"ping-j2\n");
        let ok = s.read_until(b"ping-j2\n", Duration::from_secs(30));
        let (n_during, _) = ssh_procs();
        let t_kill = Instant::now();
        let k = kill_tree(s.pid);
        let exited = s.wait_exit(Duration::from_secs(10));
        let dt = s.exited_at.map(|e| e - t_kill);
        thread::sleep(Duration::from_secs(1));
        let (n_after, after) = ssh_procs();
        let stderr = s.stderr_text(Duration::from_secs(2));
        let out = Outcome {
            status: s.status_text(),
            code: s.code(),
            exited,
            elapsed: s.exited_at.unwrap_or_else(Instant::now) - s.started,
            stderr,
            stdout: s.out.clone(),
            notes: vec![
                format!("echo through the chain: {ok}; ssh processes while up: {n_during}"),
                format!("{k}; parent gone in {}", dt.map(|d| format!("{:.3} s", d.as_secs_f64())).unwrap_or_else(|| "n/a".into())),
                format!("ssh processes 1 s later: {n_after}"),
            ],
        };
        let pid = s.pid;
        drop(s);
        let tree = if cfg!(windows) { "J2 taskkill /T /F of the tree" } else { "J2 kill -TERM of the process group" };
        ctx.render(tree, &out);
        if n_after > 0 {
            ctx.code(&after);
            kill_leftovers(pid);
        }
        ctx.check(&format!("{tree}: no ssh left ({label})"), n_after == 0, &format!("{n_after} left"));

        // J3: kill the parent only.
        let mut s = Session::spawn(&ctx.cfg.ssh, &ja, env_never);
        s.write(b"ping-j3\n");
        let ok = s.read_until(b"ping-j3\n", Duration::from_secs(30));
        let (n_during, _) = ssh_procs();
        let k = kill_parent_only(s.pid);
        let exited = s.wait_exit(Duration::from_secs(10));
        thread::sleep(Duration::from_secs(2));
        let (n_after, after) = ssh_procs();
        let stderr = s.stderr_text(Duration::from_secs(2));
        let out = Outcome {
            status: s.status_text(),
            code: s.code(),
            exited,
            elapsed: s.exited_at.unwrap_or_else(Instant::now) - s.started,
            stderr,
            stdout: s.out.clone(),
            notes: vec![format!("echo through the chain: {ok}; ssh processes while up: {n_during}"), k, format!("ssh processes 2 s later: {n_after}")],
        };
        let pid = s.pid;
        drop(s);
        ctx.render("J3 (control) kill of the parent ssh only", &out);
        if n_after > 0 {
            ctx.code(&after);
            let c = kill_leftovers(pid);
            ctx.p(&format!("cleanup: {c}"));
        }
    }

    // Identity selection now that ~/.ssh/id_ed25519 exists.
    let mut o = ctx.opts();
    o.identity = ctx.cfg.work.join("id_bad");
    ctx.failure_case("(d2) wrong -i while ~/.ssh/id_ed25519 is an authorized key", &o, Duration::from_secs(40), false);
    let mut o2 = o.clone();
    o2.extra = vec!["IdentitiesOnly=yes".into()];
    ctx.failure_case("(d3) as d2 plus -o IdentitiesOnly=yes", &o2, Duration::from_secs(40), true);
}

fn render_verbose(ctx: &mut Ctx, out: &Outcome) {
    let _ = writeln!(ctx.rep, "- status: {} after {:.2} s{}", out.status, out.elapsed.as_secs_f64(), if out.exited { "" } else { " (watchdog)" });
    for n in out.notes.iter().filter(|n| !n.is_empty()) {
        let _ = writeln!(ctx.rep, "- {n}");
    }
    let _ = writeln!(ctx.rep);
    let pats = [
        "proxy", "Executing", "identity file", "Authenticating to", "known_hosts", "host key", "Host key", "Connecting to",
        "Authenticated", "Authentication succeeded", "Permission denied", "verification failed", "Reading configuration",
        "LogLevel", "BatchMode", "StrictHostKeyChecking", "UserKnownHostsFile", "stdio", "channel", "Will attempt",
        "Offering", "Server accepts", "Exit status", "Transferred", "debug1: Remote", "Bad", "error", "ERROR",
    ];
    let key: Vec<String> = out
        .stderr
        .lines()
        .filter(|l| pats.iter().any(|p| l.contains(p)))
        .map(|l| format!("{l:?}"))
        .collect();
    ctx.code(&key.join("\n"));
    let all = lines_dbg(&out.stderr);
    ctx.details("full stderr", &all);
}
