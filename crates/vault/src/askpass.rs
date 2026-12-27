//! `SSH_ASKPASS` broker (Unix): hands one stored password to system OpenSSH without putting it in argv, in the
//! environment, or typing it into the PTY. This is the askpass *adapter* of the auth broker; it is not the broker.
//!
//! # How the app uses it (VAULT-101, system OpenSSH)
//!
//! The pane's `ssh` gets `SSH_ASKPASS=<the MyXterm executable>` and `SSH_ASKPASS_REQUIRE=force` (OpenSSH 8.4+), so
//! every question ssh would ask on the terminal goes to the helper first. The helper ([`run_helper`]) sends the
//! prompt to the pane's [`Listener`]; the app answers it with a secret (a stored credential, or what the user typed
//! in the pane's card) or replies "terminal". **Anything that is not answered with a secret is asked in ssh's own
//! terminal by the helper itself** ([`Tty`], `/dev/tty`, echo off except for yes/no questions), exactly as ssh
//! would ask it without a helper: host-key questions, key passphrases, keyboard-interactive and 2FA questions, jump
//! hops, a broker that is gone. So no prompt kind is lost by forcing the helper (the DES-005 B2 concern), and the
//! app sees each prompt (it learns, for example, that a host key was just accepted).
//!
//! Rules that stay:
//! - Only the exact `"{user}@{host}'s password: "` prompt of the `password` method, from a direct child of the
//!   pane's `ssh`, can receive a secret ([`Incoming::trusted`]): a jump hop's `ssh` is a grandchild.
//! - Only for the pane's interactive `ssh`: never set these variables for the Files slave (`BatchMode=yes`), tunnels
//!   or local shell tabs.
//! - `SSH_ASKPASS_PROMPT=none` (a notice such as "Confirm user presence") and `confirm` are handled at the terminal
//!   without the broker.
//!
//! [`Server`] is the original single-secret adapter (one stored secret, at most one release); the app's sign-in
//! drives a [`Listener`] directly.
//!
//! # Wiring
//!
//! 1. [`Listener::bind`] with the private socket directory (mode 0700, owned by us: the app's
//!    `connect::control_dir()`). This creates a uniquely named socket (mode 0600) and a random 256-bit [`Token`].
//! 2. Spawn `ssh` with [`Listener::child_env`]: `SSH_ASKPASS=<absolute helper path>`, `SSH_ASKPASS_REQUIRE=force`,
//!    `MYXTERM_ASKPASS_SOCK=<socket path>`, `MYXTERM_ASKPASS_TOKEN=<64 hex>`.
//! 3. On a worker thread, [`Listener::accept`] with the `ssh` child's pid until it is cancelled ([`Canceller`]).
//!    Each [`Incoming`] is answered with [`Incoming::answer`], [`Incoming::to_terminal`] or [`Incoming::decline`].
//!    The listener closes itself after [`MAX_CONNECTIONS`] connections (the helper then asks in the terminal).
//! 4. ssh runs the helper as `helper "<prompt>"` with stdout on a pipe. The app re-executes itself; the very first
//!    lines of `main` (before any window, GPU, config or logging work) are:
//!    ```ignore
//!    if let Some(code) = myxterm_vault::askpass::helper_main() { std::process::exit(code) }
//!    ```
//!    [`helper_main`] acts only when both `MYXTERM_ASKPASS_*` variables are set and there is exactly one argument.
//!    It prints the answer plus `\n` and returns 0, or returns 1 when nothing could be answered.
//!
//! # Peer checks, in order (any failure: nothing is sent)
//!
//! 1. Peer effective uid equals ours (`getpeereid` / `SO_PEERCRED`).
//! 2. Peer pid from the socket (`LOCAL_PEERPID` / `SO_PEERCRED`).
//! 3. The peer's parent pid equals `expected_parent_pid` (macOS: `/bin/ps -o ppid= -p <pid>` with a cleared
//!    environment, since `sysctl(KERN_PROC)` / `proc_pidinfo` need `unsafe` or a bindgen-built crate; Linux:
//!    `/proc/<pid>/stat`). The helper is blocked on the socket while this runs, so its pid can't be reused.
//! 4. Token matches (constant time), not yet spent by a release.
//! 5. Prompt is exactly the expected password prompt.
//!
//! TODO (DES-005 §2.3 step 3): verify the peer's executable path is the MyXterm helper. Not implemented.
//!
//! # Why the token in the child environment is acceptable
//!
//! The token is a nonce, not the secret. A same-uid process can read it (`ps eww`), which is why it is not the only
//! check: the parent-pid check ties the request to the `ssh` the pane spawned, the release happens at most once, the
//! server lives only for one connection attempt, and the socket sits in a 0700 directory. A same-uid attacker that
//! wins the race against ssh's own helper still gets nothing unless its process is a child of that `ssh`.
//!
//! Caveats: OpenSSH reads at most 1023 bytes from the helper, so longer secrets (and secrets with NUL, CR or LF) are
//! refused by [`Server::bind`]. `%C` ControlMaster sharing means a second tab to the same user@host:port reuses the
//! master and asks nothing. Never add `MYXTERM_*` to `SendEnv`.

use crate::Secret;
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, Zeroizing};

pub const ENV_SOCK: &str = "MYXTERM_ASKPASS_SOCK";
pub const ENV_TOKEN: &str = "MYXTERM_ASKPASS_TOKEN";
/// How long the helper waits for the broker's reply: a card in the pane may wait for the user.
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(600);
/// Reply codes on the wire.
const REPLY_DECLINED: u8 = 0;
const REPLY_SECRET: u8 = 1;
const REPLY_TERMINAL: u8 = 2;
/// Longest prompt accepted on the wire.
pub const MAX_PROMPT: usize = 4096;
/// Longest secret the broker serves: OpenSSH's askpass reader keeps at most 1023 bytes.
pub const MAX_SECRET: usize = 1023;
/// A listener closes itself after this many helper connections (password retries, jump hops and 2FA questions all
/// count; after that the helper asks in the terminal).
pub const MAX_CONNECTIONS: u32 = 32;
const MAX_FIELD: usize = 255;
/// Wire magic; the last byte is the protocol version.
const MAGIC: &[u8; 4] = b"MXA\x01";
const TOKEN_LEN: usize = 32;
/// Per-connection handshake limit (the client is a local helper; it has no reason to be slow).
const IO_TIMEOUT: Duration = Duration::from_secs(2);
/// macOS `sun_path` is 104 bytes including the NUL (Linux: 108).
const MAX_SOCKET_PATH: usize = 103;

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    /// The socket directory is not a 0700 directory owned by us (or is a symlink).
    InsecureDir(String),
    /// The socket path would exceed the platform's `sun_path` limit.
    PathTooLong(PathBuf),
    /// The secret can't be served through askpass (empty, too long, or contains NUL/CR/LF).
    InvalidSecret(&'static str),
    /// The expected user/host is empty, too long, or contains control characters.
    InvalidExpected(&'static str),
    /// No connection within the timeout.
    Timeout,
    /// The connecting process runs as another user (the connection was dropped, nothing sent).
    PeerUid {
        expected: u32,
        got: u32,
    },
    /// Malformed or oversized message.
    Protocol(&'static str),
    /// The server is closed (cancelled, exhausted, or its socket is gone).
    Closed,
    /// `MYXTERM_ASKPASS_SOCK` / `MYXTERM_ASKPASS_TOKEN` missing or malformed (helper side).
    Env(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(e) => write!(f, "askpass: {e}"),
            Error::InsecureDir(m) => write!(f, "askpass: insecure socket directory: {m}"),
            Error::PathTooLong(p) => write!(f, "askpass: socket path too long: {}", p.display()),
            Error::InvalidSecret(m) => write!(f, "askpass: {m}"),
            Error::InvalidExpected(m) => write!(f, "askpass: {m}"),
            Error::Timeout => f.write_str("askpass: no request before the timeout"),
            Error::PeerUid { expected, got } => {
                write!(f, "askpass: peer uid {got} is not ours ({expected})")
            }
            Error::Protocol(m) => write!(f, "askpass: protocol error: {m}"),
            Error::Closed => f.write_str("askpass: the broker for this connection is closed"),
            Error::Env(m) => write!(f, "askpass: {m}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// The single prompt the broker answers: `"{user}@{host}'s password: "`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expected {
    pub user: String,
    pub host: String,
}

impl Expected {
    pub fn new(user: &str, host: &str) -> Expected {
        Expected {
            user: user.to_string(),
            host: host.to_string(),
        }
    }

    /// The exact OpenSSH password prompt for this user and host.
    pub fn prompt(&self) -> String {
        format!("{}@{}'s password: ", self.user, self.host)
    }

    /// Exact match (user byte-exact, host ASCII case-insensitive); trailing whitespace is optional.
    pub fn matches(&self, prompt: &str) -> bool {
        let p = prompt.trim_end_matches(|c: char| c.is_ascii_whitespace());
        p.strip_suffix("'s password:")
            .and_then(|rest| rest.strip_prefix(self.user.as_str()))
            .and_then(|rest| rest.strip_prefix('@'))
            .is_some_and(|host| host.eq_ignore_ascii_case(&self.host))
    }

    fn validate(&self) -> Result<()> {
        let ok =
            |s: &str| !s.is_empty() && s.len() <= MAX_FIELD && !s.chars().any(char::is_control);
        if !ok(&self.user) {
            return Err(Error::InvalidExpected(
                "user must be 1-255 bytes without control characters",
            ));
        }
        if !ok(&self.host) || self.host.contains('@') {
            return Err(Error::InvalidExpected(
                "host must be 1-255 bytes without control characters or '@'",
            ));
        }
        Ok(())
    }
}

/// Whether `prompt` has the shape of an OpenSSH `password`-method prompt (`…@…'s password:`). The helper uses this
/// to leave host-key confirmations, passphrase, keyboard-interactive and 2FA prompts to the broker's cards.
pub fn looks_like_password_prompt(prompt: &str) -> bool {
    prompt
        .trim_end_matches(|c: char| c.is_ascii_whitespace())
        .strip_suffix("'s password:")
        .is_some_and(|rest| rest.contains('@'))
}

/// 256-bit token for one connection attempt. Zeroized on drop; `Debug` is redacted; spent by the first release.
pub struct Token([u8; TOKEN_LEN]);

impl Token {
    fn random() -> Result<Token> {
        let mut t = [0u8; TOKEN_LEN];
        getrandom::fill(&mut t)
            .map_err(|e| Error::Io(std::io::Error::other(format!("getrandom: {e}"))))?;
        Ok(Token(t))
    }

    /// Lowercase hex, 64 characters (the value of `MYXTERM_ASKPASS_TOKEN`).
    pub fn to_hex(&self) -> Zeroizing<String> {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut s = Zeroizing::new(String::with_capacity(TOKEN_LEN * 2));
        for b in self.0 {
            s.push(HEX[(b >> 4) as usize] as char);
            s.push(HEX[(b & 15) as usize] as char);
        }
        s
    }

    pub fn from_hex(s: &str) -> Option<Token> {
        let s = s.as_bytes();
        if s.len() != TOKEN_LEN * 2 {
            return None;
        }
        let nibble = |c: u8| match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        };
        let mut t = Token([0u8; TOKEN_LEN]);
        for (i, pair) in s.as_chunks::<2>().0.iter().enumerate() {
            t.0[i] = (nibble(pair[0])? << 4) | nibble(pair[1])?;
        }
        Some(t)
    }
}

impl Drop for Token {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Token(***)")
    }
}

/// The broker's reply to the helper.
#[derive(Debug)]
pub enum Answer {
    Secret(Secret),
    Declined,
    /// Ask in the terminal (the helper reads ssh's own terminal, as ssh would without a helper).
    Terminal,
}

/// Why a request got nothing (for the app's log; never shown to the remote side).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeclineReason {
    BadToken,
    /// The peer is not a direct child of the expected `ssh` (e.g. a jump hop), or its parent couldn't be read.
    WrongParent,
    /// Not the expected `user@host` password prompt.
    PromptMismatch,
}

/// What [`Server::serve_one`] did with one helper connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// The secret was sent (first and only time).
    Released,
    /// The expected password prompt came again after the release: the server rejected the stored secret. Nothing
    /// was resent; the app should `mark_rejected` the credential and show the card.
    Rejected,
    Declined(DeclineReason),
    Cancelled,
}

/// Stops a [`Listener`] (or [`Server`]) blocked waiting for a helper, from another thread.
#[derive(Debug, Clone)]
pub struct Canceller {
    path: PathBuf,
    flag: Arc<AtomicBool>,
}

impl Canceller {
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
        // Wake the poll; the listener sees the flag and closes. Ignore errors (already closed).
        let _ = UnixStream::connect(&self.path);
    }
}

/// The askpass socket of one `ssh` process: it accepts helper connections and hands each checked request to the
/// caller as an [`Incoming`], which answers it with a secret, sends it back to the terminal, or declines it. It holds
/// no secret itself. Dropping it removes the socket.
pub struct Listener {
    listener: UnixListener,
    path: PathBuf,
    token: Token,
    connections: u32,
    closed: bool,
    cancel: Arc<AtomicBool>,
}

impl std::fmt::Debug for Listener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Listener")
            .field("path", &self.path)
            .field("connections", &self.connections)
            .finish_non_exhaustive()
    }
}

/// What [`Listener::accept`] got.
#[derive(Debug)]
pub enum Accepted {
    Request(Incoming),
    /// [`Canceller::cancel`] was called; the listener is closed.
    Cancelled,
}

/// One helper request. The peer runs as our user (checked before the request was read); whether its token is right
/// and whether it is a direct child of the expected `ssh` are recorded for the caller. Dropping it without a reply
/// closes the connection, and the helper then asks in the terminal.
pub struct Incoming {
    stream: UnixStream,
    prompt: Vec<u8>,
    token_ok: bool,
    parent_ok: bool,
}

impl std::fmt::Debug for Incoming {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Incoming")
            .field("token_ok", &self.token_ok)
            .field("parent_ok", &self.parent_ok)
            .finish_non_exhaustive()
    }
}

/// The askpass server for one connection attempt with one stored secret (the P0 adapter; the app's system-OpenSSH
/// sign-in drives a [`Listener`] directly). Dropping it removes the socket.
pub struct Server {
    inner: Listener,
    expected: Expected,
    /// `None` once released (wiped).
    secret: Option<Secret>,
}

impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Server")
            .field("path", &self.inner.path)
            .field("expected", &self.expected)
            .field("released", &self.released())
            .finish_non_exhaustive()
    }
}

fn check_private_dir(dir: &Path) -> Result<()> {
    let m = std::fs::symlink_metadata(dir)?;
    let uid = nix::unistd::geteuid().as_raw();
    if !m.file_type().is_dir() {
        return Err(Error::InsecureDir(format!(
            "{} is not a directory",
            dir.display()
        )));
    }
    if m.uid() != uid {
        return Err(Error::InsecureDir(format!(
            "{} is owned by uid {}, not {uid}",
            dir.display(),
            m.uid()
        )));
    }
    if m.mode() & 0o077 != 0 {
        return Err(Error::InsecureDir(format!(
            "{} has mode {:o}; it must be 0700",
            dir.display(),
            m.mode() & 0o777
        )));
    }
    Ok(())
}

/// `(effective uid, pid)` of the process on the other end of `stream`.
fn peer_identity(stream: &UnixStream) -> Result<(u32, u32)> {
    #[cfg(target_os = "macos")]
    {
        use nix::sys::socket::{getsockopt, sockopt::LocalPeerPid};
        let (uid, _gid) = nix::unistd::getpeereid(stream).map_err(std::io::Error::from)?;
        let pid = getsockopt(stream, LocalPeerPid).map_err(std::io::Error::from)?;
        Ok((
            uid.as_raw(),
            u32::try_from(pid).map_err(|_| Error::Protocol("bad peer pid"))?,
        ))
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use nix::sys::socket::{getsockopt, sockopt::PeerCredentials};
        let cred = getsockopt(stream, PeerCredentials).map_err(std::io::Error::from)?;
        Ok((
            cred.uid(),
            u32::try_from(cred.pid()).map_err(|_| Error::Protocol("bad peer pid"))?,
        ))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "android")))]
    {
        let _ = stream;
        Err(Error::Protocol(
            "peer credential check unsupported on this OS",
        ))
    }
}

/// Parent pid of a live process, without `unsafe`. `None` if it can't be determined (fail closed).
pub fn parent_pid(pid: u32) -> Option<u32> {
    #[cfg(target_os = "macos")]
    {
        use myxterm_spawn_lock::RunElsewhere as _;
        // Structured args, absolute path to the SIP-protected system binary, empty environment.
        let out = std::process::Command::new("/bin/ps")
            .args(["-o", "ppid=", "-p", &pid.to_string()])
            .env_clear()
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output_elsewhere()
            .ok()?;
        if !out.status.success() || out.stdout.len() > 64 {
            return None;
        }
        std::str::from_utf8(&out.stdout).ok()?.trim().parse().ok()
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        // /proc/<pid>/stat: "pid (comm) state ppid ..."; comm may contain spaces and ')', so split at the last ')'.
        let mut stat = String::new();
        std::fs::File::open(format!("/proc/{pid}/stat"))
            .ok()?
            .take(4096)
            .read_to_string(&mut stat)
            .ok()?;
        let rest = &stat[stat.rfind(')')? + 1..];
        rest.split_whitespace().nth(1)?.parse().ok()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "android")))]
    {
        let _ = pid;
        None
    }
}

/// The secret is something OpenSSH's askpass reader can take: 1..=1023 bytes, no NUL, CR or LF.
pub fn servable(secret: &Secret) -> Result<()> {
    if secret.is_empty() {
        return Err(Error::InvalidSecret("the secret is empty"));
    }
    if secret.len() > MAX_SECRET {
        return Err(Error::InvalidSecret(
            "the secret is longer than OpenSSH's 1023-byte askpass limit",
        ));
    }
    if secret
        .expose()
        .iter()
        .any(|b| matches!(b, 0 | b'\r' | b'\n'))
    {
        return Err(Error::InvalidSecret(
            "the secret contains NUL, CR or LF, which OpenSSH's askpass reader can't pass",
        ));
    }
    Ok(())
}

/// Whether process `pid` is still running (it is ours: `ssh` children of the app).
pub fn process_alive(pid: u32) -> bool {
    i32::try_from(pid)
        .is_ok_and(|p| p > 0 && nix::sys::signal::kill(nix::unistd::Pid::from_raw(p), None).is_ok())
}

fn child_env_for(
    path: &Path,
    token: &Token,
    askpass_program: &Path,
) -> [(&'static str, OsString); 4] {
    [
        ("SSH_ASKPASS", askpass_program.as_os_str().to_owned()),
        ("SSH_ASKPASS_REQUIRE", OsString::from("force")),
        (ENV_SOCK, path.as_os_str().to_owned()),
        (ENV_TOKEN, OsString::from(token.to_hex().as_str())),
    ]
}

impl Listener {
    /// Creates the socket in `dir` (must be a 0700 directory owned by the current effective uid, not a symlink)
    /// and the token.
    pub fn bind(dir: &Path) -> Result<(Listener, Token)> {
        check_private_dir(dir)?;
        let mut name = [0u8; 8];
        getrandom::fill(&mut name)
            .map_err(|e| Error::Io(std::io::Error::other(format!("getrandom: {e}"))))?;
        let name: String = name.iter().map(|b| format!("{b:02x}")).collect();
        let path = dir.join(format!("ap-{name}.sock"));
        if path.as_os_str().len() > MAX_SOCKET_PATH {
            return Err(Error::PathTooLong(path));
        }
        // bind fails if the name exists (no clobbering); the 0700 directory keeps others out before the chmod.
        let listener = UnixListener::bind(&path)?;
        if let Err(e) = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)) {
            let _ = std::fs::remove_file(&path);
            return Err(e.into());
        }
        let token = Token::random()?;
        let returned = Token(token.0);
        Ok((
            Listener {
                listener,
                path,
                token,
                connections: 0,
                closed: false,
                cancel: Arc::new(AtomicBool::new(false)),
            },
            returned,
        ))
    }

    pub fn socket_path(&self) -> &Path {
        &self.path
    }

    pub fn canceller(&self) -> Canceller {
        Canceller {
            path: self.path.clone(),
            flag: self.cancel.clone(),
        }
    }

    /// The four environment variables for the pane's `ssh` child. `askpass_program` must be an absolute path. The
    /// token string is not zeroized once handed to the child's environment; it is a nonce, not a secret.
    pub fn child_env(&self, askpass_program: &Path) -> [(&'static str, OsString); 4] {
        child_env_for(&self.path, &self.token, askpass_program)
    }

    fn close(&mut self) {
        self.closed = true;
        let _ = std::fs::remove_file(&self.path);
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Waits for one helper connection (up to `timeout`, or until cancelled when `None`) and reads its request.
    /// `expected_parent_pid` is the pid of the `ssh` child the pane spawned. Errors concern that one connection
    /// (`Timeout`, `PeerUid`, `Protocol`, `Io`) except `Closed`.
    pub fn accept(
        &mut self,
        timeout: Option<Duration>,
        expected_parent_pid: u32,
    ) -> Result<Accepted> {
        if self.closed {
            return Err(Error::Closed);
        }
        let deadline = timeout.map(|t| Instant::now() + t);
        loop {
            if self.cancel.load(Ordering::SeqCst) {
                self.close();
                return Ok(Accepted::Cancelled);
            }
            let pt = match deadline {
                Some(d) => {
                    let remaining = d.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(Error::Timeout);
                    }
                    // Round up so a sub-millisecond remainder doesn't become a busy 0 ms poll; cap at one hour.
                    let ms = (remaining.as_millis() + 1).min(3_600_000) as u32;
                    PollTimeout::try_from(ms).unwrap_or(PollTimeout::MAX)
                }
                // No timeout: sleep in the kernel until a helper or the canceller connects (no idle wake-ups).
                None => PollTimeout::NONE,
            };
            let mut fds = [PollFd::new(self.listener.as_fd(), PollFlags::POLLIN)];
            match poll(&mut fds, pt) {
                Ok(0) => continue,
                Ok(_) => break,
                Err(nix::errno::Errno::EINTR) => continue,
                Err(e) => return Err(Error::Io(e.into())),
            }
        }
        let (mut stream, _) = self.listener.accept()?;
        if self.cancel.load(Ordering::SeqCst) {
            self.close();
            return Ok(Accepted::Cancelled);
        }
        self.connections += 1;
        if self.connections >= MAX_CONNECTIONS {
            // This is the last one; nobody can connect after it.
            self.close();
        }

        let uid = nix::unistd::geteuid().as_raw();
        let (peer_uid, peer_pid) = peer_identity(&stream)?;
        if peer_uid != uid {
            return Err(Error::PeerUid {
                expected: uid,
                got: peer_uid,
            });
        }
        stream.set_read_timeout(Some(IO_TIMEOUT))?;
        stream.set_write_timeout(Some(IO_TIMEOUT))?;

        let mut head = Zeroizing::new([0u8; 4 + TOKEN_LEN + 2]);
        stream.read_exact(&mut head[..])?;
        if &head[..4] != MAGIC {
            return Err(Error::Protocol("bad magic or version"));
        }
        let len = u16::from_be_bytes([head[4 + TOKEN_LEN], head[5 + TOKEN_LEN]]) as usize;
        if len > MAX_PROMPT {
            return Err(Error::Protocol("prompt too long"));
        }
        let mut prompt = vec![0u8; len];
        stream.read_exact(&mut prompt)?;

        // The helper is blocked waiting for our reply, so `peer_pid` can't be reused while we look it up.
        let parent_ok = parent_pid(peer_pid) == Some(expected_parent_pid);
        let token_ok: bool = head[4..4 + TOKEN_LEN].ct_eq(&self.token.0).into();
        Ok(Accepted::Request(Incoming {
            stream,
            prompt,
            token_ok,
            parent_ok,
        }))
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Incoming {
    /// The prompt ssh passed to the helper, if it is UTF-8.
    pub fn prompt(&self) -> Option<&str> {
        std::str::from_utf8(&self.prompt).ok()
    }

    /// The right token, from a direct child of the expected `ssh` (not a jump hop's `ssh`, not another process).
    /// Only such a request may ever receive a secret.
    pub fn trusted(&self) -> bool {
        self.token_ok && self.parent_ok
    }

    /// Sends `secret` (refused, with nothing written, if the request isn't trusted or the secret isn't servable).
    pub fn answer(self, secret: &Secret) -> Result<()> {
        if !self.trusted() {
            return Err(Error::Protocol("untrusted request"));
        }
        servable(secret)?;
        self.reply(REPLY_SECRET, secret.expose())
    }

    /// "Ask in the terminal": the helper reads the answer from ssh's own terminal, as ssh does without askpass.
    pub fn to_terminal(self) -> Result<()> {
        self.reply(REPLY_TERMINAL, &[])
    }

    pub fn decline(self) -> Result<()> {
        self.reply(REPLY_DECLINED, &[])
    }

    /// Whether the helper went away while its request waited (ssh gave up or was stopped). The helper sends
    /// nothing after its request, so a readable socket means end of file or a reset.
    pub fn peer_gone(&self) -> bool {
        let mut fds = [PollFd::new(self.stream.as_fd(), PollFlags::POLLIN)];
        !matches!(poll(&mut fds, PollTimeout::ZERO), Ok(0))
    }

    fn reply(mut self, code: u8, body: &[u8]) -> Result<()> {
        let mut reply = Zeroizing::new(Vec::with_capacity(7 + body.len()));
        reply.extend_from_slice(MAGIC);
        reply.push(code);
        reply.extend_from_slice(&(body.len() as u16).to_be_bytes());
        reply.extend_from_slice(body);
        self.stream.set_write_timeout(Some(IO_TIMEOUT))?;
        self.stream.write_all(&reply)?;
        self.stream.flush()?;
        Ok(())
    }
}

impl Server {
    /// Creates the socket in `dir` (must be a 0700 directory owned by the current effective uid, not a symlink)
    /// and the token. The secret is held (zeroized on drop) until it is released once or the server is dropped.
    pub fn bind(dir: &Path, expected: Expected, secret: Secret) -> Result<(Server, Token)> {
        expected.validate()?;
        servable(&secret)?;
        let (inner, token) = Listener::bind(dir)?;
        Ok((
            Server {
                inner,
                expected,
                secret: Some(secret),
            },
            token,
        ))
    }

    pub fn socket_path(&self) -> &Path {
        self.inner.socket_path()
    }

    /// Whether the secret has been released (it is then wiped and never sent again).
    pub fn released(&self) -> bool {
        self.secret.is_none()
    }

    pub fn canceller(&self) -> Canceller {
        self.inner.canceller()
    }

    /// The four environment variables for the pane's `ssh` child. `askpass_program` must be an absolute path.
    pub fn child_env(
        &self,
        token: &Token,
        askpass_program: &Path,
    ) -> [(&'static str, OsString); 4] {
        child_env_for(self.inner.socket_path(), token, askpass_program)
    }

    /// Waits up to `timeout` for one helper connection and answers it. `expected_parent_pid` is the pid of the
    /// `ssh` child the pane spawned; only its direct children can receive the secret.
    pub fn serve_one(&mut self, timeout: Duration, expected_parent_pid: u32) -> Result<Event> {
        let incoming = match self.inner.accept(Some(timeout), expected_parent_pid) {
            Ok(Accepted::Request(i)) => i,
            Ok(Accepted::Cancelled) => {
                self.secret = None;
                return Ok(Event::Cancelled);
            }
            Err(e) => return Err(e),
        };
        let prompt_ok = incoming.prompt().is_some_and(|p| self.expected.matches(p));
        let event = if !incoming.token_ok {
            Event::Declined(DeclineReason::BadToken)
        } else if !incoming.parent_ok {
            Event::Declined(DeclineReason::WrongParent)
        } else if !prompt_ok {
            Event::Declined(DeclineReason::PromptMismatch)
        } else if self.secret.is_none() {
            Event::Rejected
        } else {
            Event::Released
        };
        if event == Event::Released
            && let Some(secret) = self.secret.take()
        {
            // At most once: the secret is taken before writing, so a failed write can't lead to a retry.
            incoming.answer(&secret)?;
        } else {
            incoming.decline()?;
        }
        Ok(event)
    }
}

/// Sends `token` and `prompt` to the broker at `socket` and returns its answer. The broker may take up to
/// [`REPLY_TIMEOUT`] to answer (a card in the pane waits for the user).
pub fn client(socket: &Path, token: &Token, prompt: &str) -> Result<Answer> {
    if prompt.len() > MAX_PROMPT {
        return Err(Error::Protocol("prompt too long"));
    }
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(REPLY_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    let mut req = Zeroizing::new(Vec::with_capacity(4 + TOKEN_LEN + 2 + prompt.len()));
    req.extend_from_slice(MAGIC);
    req.extend_from_slice(&token.0);
    req.extend_from_slice(&(prompt.len() as u16).to_be_bytes());
    req.extend_from_slice(prompt.as_bytes());
    stream.write_all(&req)?;
    stream.flush()?;

    let mut head = [0u8; 7];
    stream.read_exact(&mut head)?;
    if &head[..4] != MAGIC {
        return Err(Error::Protocol("bad magic or version"));
    }
    let len = u16::from_be_bytes([head[5], head[6]]) as usize;
    match head[4] {
        REPLY_DECLINED if len == 0 => Ok(Answer::Declined),
        REPLY_TERMINAL if len == 0 => Ok(Answer::Terminal),
        REPLY_SECRET if (1..=MAX_SECRET).contains(&len) => {
            // Read straight into zeroizing memory.
            let mut secret = Secret::new(vec![0u8; len]);
            stream.read_exact(secret.expose_mut())?;
            Ok(Answer::Secret(secret))
        }
        _ => Err(Error::Protocol("bad reply")),
    }
}

/// Helper side: reads `MYXTERM_ASKPASS_SOCK` / `MYXTERM_ASKPASS_TOKEN` and asks the broker.
pub fn client_from_env(prompt: &str) -> Result<Answer> {
    let sock = std::env::var_os(ENV_SOCK).ok_or(Error::Env("MYXTERM_ASKPASS_SOCK is not set"))?;
    let token =
        std::env::var(ENV_TOKEN).map_err(|_| Error::Env("MYXTERM_ASKPASS_TOKEN is not set"))?;
    let token = Token::from_hex(&token).ok_or(Error::Env("MYXTERM_ASKPASS_TOKEN is malformed"))?;
    client(Path::new(&sock), &token, prompt)
}

/// Exit codes of [`run_helper`] / [`helper_main`].
pub const EXIT_ANSWERED: i32 = 0;
pub const EXIT_DECLINED: i32 = 1;

/// The terminal the helper falls back to: ssh's own controlling terminal (the pane's PTY).
pub trait Terminal {
    /// Shows `prompt` and reads one line (at most [`MAX_SECRET`] bytes are kept), with echo on or off.
    fn ask(&mut self, prompt: &str, echo: bool) -> std::io::Result<Zeroizing<Vec<u8>>>;
    /// Shows a notice (`SSH_ASKPASS_PROMPT=none`, e.g. "Confirm user presence for key …") and waits until ssh ends
    /// the helper.
    fn notify(&mut self, text: &str);
    /// Drops input typed but not yet read (as OpenSSH's own prompt does with TCSAFLUSH), so keys typed while ssh was
    /// connecting never reach the remote shell after sign-in (REMEMBER_PW_R2 B2).
    fn flush_input(&mut self) {}
}

/// Whether a prompt is a yes/no question (the host-key question): answered with echo on, as ssh does.
pub fn is_yes_no_question(prompt: &str) -> bool {
    prompt.contains("(yes/no")
}

/// The prompt as it may be written to a terminal: control characters other than newline and tab become `?` (part
/// of it can be server text), at most [`MAX_PROMPT`] bytes.
pub fn terminal_text(prompt: &str) -> String {
    let mut s: String = prompt
        .chars()
        .map(|c| {
            if c.is_control() && c != '\n' && c != '\t' {
                '?'
            } else {
                c
            }
        })
        .collect();
    if s.len() > MAX_PROMPT {
        let mut cut = MAX_PROMPT;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
    }
    s
}

/// `/dev/tty`: what OpenSSH's own `read_passphrase` uses when there is no askpass helper.
pub struct Tty;

/// Restores the terminal's settings when dropped (also on an error path).
struct Restore {
    tty: std::fs::File,
    saved: nix::sys::termios::Termios,
}

impl Drop for Restore {
    fn drop(&mut self) {
        let _ = nix::sys::termios::tcsetattr(
            &self.tty,
            nix::sys::termios::SetArg::TCSAFLUSH,
            &self.saved,
        );
    }
}

impl Terminal for Tty {
    fn ask(&mut self, prompt: &str, echo: bool) -> std::io::Result<Zeroizing<Vec<u8>>> {
        use nix::sys::termios::{LocalFlags, SetArg, tcgetattr, tcsetattr};
        let mut tty = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/tty")?;
        let saved = tcgetattr(&tty).map_err(std::io::Error::from)?;
        let mut t = saved.clone();
        t.local_flags.insert(LocalFlags::ICANON);
        if echo {
            t.local_flags.insert(LocalFlags::ECHO);
        } else {
            t.local_flags.remove(LocalFlags::ECHO | LocalFlags::ECHONL);
        }
        // TCSAFLUSH also drops anything typed before the prompt, as OpenSSH's readpassphrase does.
        tcsetattr(&tty, SetArg::TCSAFLUSH, &t).map_err(std::io::Error::from)?;
        let restore = Restore {
            tty: tty.try_clone()?,
            saved,
        };
        tty.write_all(terminal_text(prompt).as_bytes())?;
        tty.flush()?;
        let line = read_line(&mut tty);
        drop(restore);
        if !echo {
            let _ = tty.write_all(b"\n");
        }
        line
    }

    fn flush_input(&mut self) {
        if let Ok(tty) = std::fs::OpenOptions::new().read(true).open("/dev/tty") {
            let _ = nix::sys::termios::tcflush(&tty, nix::sys::termios::FlushArg::TCIFLUSH);
        }
    }

    fn notify(&mut self, text: &str) {
        if let Ok(mut tty) = std::fs::OpenOptions::new().write(true).open("/dev/tty") {
            let _ = tty.write_all(terminal_text(text).as_bytes());
            let _ = tty.write_all(b"\n");
        }
        // ssh ends a notification helper itself once the operation is done; never outlive it by more than this.
        std::thread::sleep(Duration::from_secs(600));
    }
}

/// One line from `r`: up to `\n` or `\r` (not included), at most [`MAX_SECRET`] bytes kept (the rest of a longer
/// line is read and dropped). End of input before any byte is an error.
fn read_line(r: &mut dyn Read) -> std::io::Result<Zeroizing<Vec<u8>>> {
    let mut line = Zeroizing::new(Vec::with_capacity(64));
    let mut b = [0u8; 1];
    let mut any = false;
    loop {
        match r.read(&mut b) {
            Ok(0) if !any => return Err(std::io::ErrorKind::UnexpectedEof.into()),
            Ok(0) => break,
            Ok(_) => {
                any = true;
                if matches!(b[0], b'\n' | b'\r') {
                    break;
                }
                if line.len() < MAX_SECRET {
                    line.push(b[0]);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    b.zeroize();
    Ok(line)
}

/// Answers one ssh prompt: asks the broker first; a secret from it is written to `out` with `\n` (exit 0).
/// Anything else (the broker said "terminal", declined, or isn't reachable) asks in `term`, exactly as ssh itself
/// would without a helper, so no prompt kind is ever lost. `hint` is `SSH_ASKPASS_PROMPT`. Errors go to stderr
/// without any secret.
pub fn run_helper_with(
    prompt: &str,
    hint: Option<&str>,
    out: &mut dyn Write,
    term: &mut dyn Terminal,
    broker: impl FnOnce(&str) -> Result<Answer>,
) -> i32 {
    match hint {
        Some("none") => {
            term.notify(prompt);
            return EXIT_ANSWERED;
        }
        Some("confirm") => {
            let yes = term
                .ask(&format!("{} (yes/no) ", prompt.trim_end()), true)
                .is_ok_and(|a| a.trim_ascii().eq_ignore_ascii_case(b"yes"));
            return if yes && out.write_all(b"yes\n").and_then(|()| out.flush()).is_ok() {
                EXIT_ANSWERED
            } else {
                EXIT_DECLINED
            };
        }
        _ => {}
    }
    term.flush_input();
    let secret = match broker(prompt) {
        Ok(Answer::Secret(secret)) => Some(secret),
        Ok(Answer::Terminal | Answer::Declined) => None,
        // No broker (closed after its last connection, pane gone): the terminal asks, as without a helper.
        Err(Error::Io(_) | Error::Closed) => None,
        Err(e) => {
            eprintln!("myxterm: {e}");
            None
        }
    };
    let line = match secret {
        Some(s) => {
            // Anything typed while the card was up or the store was read is dropped too.
            term.flush_input();
            Zeroizing::new(s.expose().to_vec())
        }
        None => match term.ask(prompt, is_yes_no_question(prompt)) {
            Ok(l) => l,
            Err(_) => return EXIT_DECLINED,
        },
    };
    let ok = out
        .write_all(&line)
        .and_then(|()| out.write_all(b"\n"))
        .and_then(|()| out.flush());
    if ok.is_ok() {
        EXIT_ANSWERED
    } else {
        EXIT_DECLINED
    }
}

/// [`run_helper_with`] on `/dev/tty`, `SSH_ASKPASS_PROMPT` and the broker named by the environment.
pub fn run_helper(prompt: &str, out: &mut dyn Write) -> i32 {
    let hint = std::env::var("SSH_ASKPASS_PROMPT").ok();
    run_helper_with(prompt, hint.as_deref(), out, &mut Tty, client_from_env)
}

/// Entry point for the helper's `main`: `Some(exit code)` when this process was started by ssh as the askpass
/// helper (both `MYXTERM_ASKPASS_*` variables set and exactly one argument), else `None`.
pub fn helper_main() -> Option<i32> {
    std::env::var_os(ENV_SOCK)?;
    std::env::var_os(ENV_TOKEN)?;
    let mut args = std::env::args_os().skip(1);
    let prompt = args.next()?;
    if args.next().is_some() {
        return None;
    }
    let prompt = prompt.to_string_lossy();
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    Some(run_helper(&prompt, &mut lock))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROMPT: &str = "admin@fw1.lab.example's password: ";

    fn private_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mxv{}{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("chmod");
        dir
    }

    fn server(dir: &Path) -> (Server, Token) {
        let (server, token) = Server::bind(
            dir,
            Expected::new("admin", "fw1.lab.example"),
            Secret::from_slice(b"pa55-w0rd"),
        )
        .expect("bind");
        let mode = std::fs::metadata(server.socket_path())
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        (server, token)
    }

    /// The test's client runs in this process, so the "ssh" whose child it must be is our own parent.
    fn our_parent() -> u32 {
        std::os::unix::process::parent_id()
    }

    /// Serves `n` connections on a thread; returns the socket path and the events.
    fn spawn(
        mut server: Server,
        n: usize,
        parent: u32,
    ) -> (PathBuf, std::thread::JoinHandle<Vec<Result<Event>>>) {
        let path = server.socket_path().to_path_buf();
        let h = std::thread::spawn(move || {
            (0..n)
                .map(|_| server.serve_one(Duration::from_secs(10), parent))
                .collect()
        });
        (path, h)
    }

    #[test]
    fn right_token_and_prompt_get_the_secret_exactly_once() {
        let dir = private_dir("ok");
        let (srv, token) = server(&dir);
        let (path, h) = spawn(srv, 2, our_parent());
        match client(&path, &token, PROMPT).expect("client") {
            Answer::Secret(s) => assert_eq!(s.expose(), b"pa55-w0rd"),
            other => panic!("{other:?}"),
        }
        // ssh asks again: the stored password was rejected. Never resent.
        assert!(matches!(
            client(&path, &token, PROMPT).expect("client"),
            Answer::Declined
        ));
        let events: Vec<_> = h
            .join()
            .expect("join")
            .into_iter()
            .map(|e| e.expect("serve"))
            .collect();
        assert_eq!(events, [Event::Released, Event::Rejected]);
        assert!(!path.exists(), "dropping the server removes the socket");
    }

    #[test]
    fn socket_is_removed_when_the_server_goes_away() {
        let dir = private_dir("drop");
        let (srv, token) = server(&dir);
        let path = srv.socket_path().to_path_buf();
        assert!(path.exists());
        drop(srv);
        assert!(!path.exists());
        assert!(matches!(client(&path, &token, PROMPT), Err(Error::Io(_))));
    }

    #[test]
    fn wrong_token_is_declined() {
        let dir = private_dir("tok");
        let (srv, _token) = server(&dir);
        let (path, h) = spawn(srv, 1, our_parent());
        let wrong = Token::from_hex(&"ab".repeat(32)).expect("hex");
        assert!(matches!(
            client(&path, &wrong, PROMPT).expect("client"),
            Answer::Declined
        ));
        assert_eq!(
            h.join().expect("join").remove(0).expect("serve"),
            Event::Declined(DeclineReason::BadToken)
        );
    }

    #[test]
    fn jump_host_prompt_is_declined_and_keeps_the_secret() {
        let dir = private_dir("jump");
        let (srv, token) = server(&dir);
        let (path, h) = spawn(srv, 2, our_parent());
        assert!(matches!(
            client(&path, &token, "jump@bastion.example's password: ").expect("client"),
            Answer::Declined
        ));
        // The real prompt afterwards still gets it (the decline spent nothing).
        assert!(matches!(
            client(&path, &token, PROMPT).expect("client"),
            Answer::Secret(_)
        ));
        let events: Vec<_> = h
            .join()
            .expect("join")
            .into_iter()
            .map(|e| e.expect("serve"))
            .collect();
        assert_eq!(
            events,
            [
                Event::Declined(DeclineReason::PromptMismatch),
                Event::Released
            ]
        );
    }

    #[test]
    fn a_peer_that_is_not_a_child_of_the_expected_ssh_gets_nothing() {
        let dir = private_dir("ppid");
        let (srv, token) = server(&dir);
        // Our parent is not pid u32::MAX - 1, so this models a jump hop (grandchild) asking with the right token.
        let (path, h) = spawn(srv, 1, u32::MAX - 1);
        assert!(matches!(
            client(&path, &token, PROMPT).expect("client"),
            Answer::Declined
        ));
        assert_eq!(
            h.join().expect("join").remove(0).expect("serve"),
            Event::Declined(DeclineReason::WrongParent)
        );
    }

    #[test]
    fn parent_pid_lookup_matches_std() {
        assert_eq!(parent_pid(std::process::id()), Some(our_parent()));
    }

    #[test]
    fn timeout_and_cancel() {
        let dir = private_dir("to");
        let (mut srv, _token) = server(&dir);
        let start = Instant::now();
        assert!(matches!(
            srv.serve_one(Duration::from_millis(100), our_parent()),
            Err(Error::Timeout)
        ));
        assert!(start.elapsed() < Duration::from_secs(5));

        let cancel = srv.canceller();
        let path = srv.socket_path().to_path_buf();
        let h = std::thread::spawn(move || {
            let r = srv.serve_one(Duration::from_secs(30), our_parent());
            (r, srv.serve_one(Duration::from_secs(1), our_parent()))
        });
        std::thread::sleep(Duration::from_millis(50));
        cancel.cancel();
        let (first, second) = h.join().expect("join");
        assert_eq!(first.expect("serve"), Event::Cancelled);
        assert!(matches!(second, Err(Error::Closed)));
        assert!(!path.exists());
    }

    #[test]
    fn the_server_closes_after_max_connections() {
        let dir = private_dir("max");
        let (srv, token) = server(&dir);
        let (path, h) = spawn(srv, MAX_CONNECTIONS as usize + 1, our_parent());
        for _ in 0..MAX_CONNECTIONS {
            let _ = client(&path, &token, "nope: ");
        }
        let events = h.join().expect("join");
        assert!(matches!(events.last(), Some(Err(Error::Closed))));
        assert!(!path.exists());
    }

    #[test]
    fn prompt_matching() {
        let e = Expected::new("admin", "fw1.lab.example");
        assert!(e.matches("admin@fw1.lab.example's password: "));
        assert!(e.matches("admin@fw1.lab.example's password:"));
        assert!(e.matches("admin@FW1.lab.example's password:  \n"));
        assert!(!e.matches("Admin@fw1.lab.example's password: "));
        assert!(!e.matches("admin@fw1.lab.example.evil's password: "));
        assert!(!e.matches("xadmin@fw1.lab.example's password: "));
        assert!(!e.matches("(admin@fw1.lab.example) Password: "));
        assert!(!e.matches("Password: "));
        assert!(!e.matches("Enter passphrase for key '/x': "));
        assert_eq!(e.prompt(), "admin@fw1.lab.example's password: ");
        let ad = Expected::new("ops@corp", "sw1");
        assert!(ad.matches("ops@corp@sw1's password: "));
    }

    #[test]
    fn insecure_or_missing_dir_is_refused() {
        let dir = private_dir("perm");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let r = Server::bind(&dir, Expected::new("a", "h"), Secret::from_slice(b"x"));
        assert!(matches!(r, Err(Error::InsecureDir(_))));
        let link = dir.with_extension("lnk");
        let _ = std::fs::remove_file(&link);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("chmod");
        std::os::unix::fs::symlink(&dir, &link).expect("symlink");
        let r = Server::bind(&link, Expected::new("a", "h"), Secret::from_slice(b"x"));
        assert!(matches!(r, Err(Error::InsecureDir(_))));
        let _ = std::fs::remove_file(&link);
        assert!(matches!(
            Server::bind(
                &dir.join("nope"),
                Expected::new("a", "h"),
                Secret::from_slice(b"x")
            ),
            Err(Error::Io(_))
        ));
    }

    #[test]
    fn unservable_secrets_and_expectations_are_refused() {
        let dir = private_dir("bad");
        let e = || Expected::new("a", "h");
        for s in [
            Vec::new(),
            vec![b'x'; MAX_SECRET + 1],
            b"a\nb".to_vec(),
            b"a\0b".to_vec(),
        ] {
            assert!(matches!(
                Server::bind(&dir, e(), Secret::new(s)),
                Err(Error::InvalidSecret(_))
            ));
        }
        for (u, h) in [("", "h"), ("a", ""), ("a\n", "h"), ("a", "h@x")] {
            assert!(matches!(
                Server::bind(&dir, Expected::new(u, h), Secret::from_slice(b"x")),
                Err(Error::InvalidExpected(_))
            ));
        }
    }

    #[test]
    fn token_hex_round_trip_and_redaction() {
        let t = Token::from_hex(&"0f".repeat(32)).expect("hex");
        assert_eq!(t.to_hex().as_str(), "0f".repeat(32));
        assert_eq!(format!("{t:?}"), "Token(***)");
        assert!(Token::from_hex("abc").is_none());
        assert!(Token::from_hex(&"zz".repeat(32)).is_none());
    }

    /// A terminal that answers from a script and records what it was asked.
    #[derive(Default)]
    struct FakeTerm {
        answers: Vec<&'static str>,
        asked: Vec<(String, bool)>,
        notified: Vec<String>,
        flushed: usize,
    }

    impl Terminal for FakeTerm {
        fn ask(&mut self, prompt: &str, echo: bool) -> std::io::Result<Zeroizing<Vec<u8>>> {
            self.asked.push((prompt.to_string(), echo));
            if self.answers.is_empty() {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            Ok(Zeroizing::new(self.answers.remove(0).as_bytes().to_vec()))
        }
        fn notify(&mut self, text: &str) {
            self.notified.push(text.to_string());
        }
        fn flush_input(&mut self) {
            self.flushed += 1;
        }
    }

    #[test]
    fn helper_uses_the_brokers_secret_and_otherwise_asks_in_the_terminal() {
        // The broker's secret: printed, the terminal untouched.
        let mut term = FakeTerm::default();
        let mut out = Vec::new();
        let code = run_helper_with(PROMPT, None, &mut out, &mut term, |_| {
            Ok(Answer::Secret(Secret::from_slice(b"pa55")))
        });
        assert_eq!((code, out.as_slice()), (EXIT_ANSWERED, &b"pa55\n"[..]));
        assert!(term.asked.is_empty());
        assert_eq!(
            term.flushed, 2,
            "typed-ahead input dropped before asking and before answering"
        );

        // "Terminal", "declined" or an unreachable broker: every prompt kind still gets asked, as ssh would ask it.
        for (prompt, echo) in [
            (PROMPT, false),
            ("Verification code: ", false),
            ("(admin@fw1) Password: ", false),
            (
                "Enter passphrase for key '/Users/x/.ssh/id_ed25519': ",
                false,
            ),
            (
                "The authenticity of host 'h' can't be established.\nAre you sure you want to continue connecting (yes/no/[fingerprint])? ",
                true,
            ),
        ] {
            for reply in 0..3 {
                let mut term = FakeTerm {
                    answers: vec!["typed"],
                    ..FakeTerm::default()
                };
                let mut out = Vec::new();
                let code = run_helper_with(prompt, None, &mut out, &mut term, |_| match reply {
                    0 => Ok(Answer::Terminal),
                    1 => Ok(Answer::Declined),
                    _ => Err(Error::Closed),
                });
                assert_eq!(code, EXIT_ANSWERED, "{prompt}");
                assert_eq!(out, b"typed\n");
                assert_eq!(term.asked, vec![(prompt.to_string(), echo)]);
            }
        }
        // End of input at the terminal: declined, nothing printed.
        let mut term = FakeTerm::default();
        let mut out = Vec::new();
        assert_eq!(
            run_helper_with(PROMPT, None, &mut out, &mut term, |_| Ok(Answer::Terminal)),
            EXIT_DECLINED
        );
        assert!(out.is_empty());
    }

    #[test]
    fn helper_handles_notifications_and_confirmations_without_the_broker() {
        let never = |_: &str| -> Result<Answer> { panic!("the broker is not asked") };
        let mut term = FakeTerm::default();
        let mut out = Vec::new();
        assert_eq!(
            run_helper_with(
                "Confirm user presence for key ED25519-SK",
                Some("none"),
                &mut out,
                &mut term,
                never
            ),
            EXIT_ANSWERED
        );
        assert_eq!(term.notified.len(), 1);
        for (typed, code) in [("yes", EXIT_ANSWERED), ("no", EXIT_DECLINED)] {
            let mut term = FakeTerm {
                answers: vec![typed],
                ..FakeTerm::default()
            };
            let mut out = Vec::new();
            assert_eq!(
                run_helper_with(
                    "Allow use of key?",
                    Some("confirm"),
                    &mut out,
                    &mut term,
                    never
                ),
                code
            );
            assert!(term.asked[0].1, "echo on");
        }
    }

    #[test]
    fn terminal_lines_and_text_are_bounded_and_clean() {
        let mut r: &[u8] = b"secret\nrest";
        assert_eq!(read_line(&mut r).unwrap().as_slice(), b"secret");
        let mut r: &[u8] = b"a\rb";
        assert_eq!(read_line(&mut r).unwrap().as_slice(), b"a");
        let long = vec![b'x'; MAX_SECRET + 10];
        let mut r: &[u8] = &long;
        assert_eq!(read_line(&mut r).unwrap().len(), MAX_SECRET);
        let mut r: &[u8] = b"";
        assert!(read_line(&mut r).is_err());
        assert_eq!(terminal_text("a\x1b[2Jb\nc\t"), "a?[2Jb\nc\t");
        assert!(terminal_text(&"x".repeat(MAX_PROMPT + 5)).len() <= MAX_PROMPT);
    }

    // It asks `ps` who is asking. The App Store edition starts no programs, so no program has a password to ask it for.
    #[cfg_attr(
        feature = "mac-app-store",
        ignore = "that edition starts no ssh that could ask"
    )]
    #[test]
    fn a_listener_hands_requests_to_the_caller_and_never_answers_an_untrusted_one() {
        let dir = private_dir("lst");
        let (mut l, token) = Listener::bind(&dir).expect("bind");
        let path = l.socket_path().to_path_buf();
        let h = std::thread::spawn(move || {
            let t = |s: &str| Token::from_hex(s).unwrap();
            let a = client(&path, &t(&token.to_hex()), PROMPT);
            let b = client(&path, &t(&"ab".repeat(32)), PROMPT);
            let c = client(&path, &t(&token.to_hex()), "Verification code: ");
            (a, b, c)
        });
        let next = |l: &mut Listener| match l.accept(Some(Duration::from_secs(10)), our_parent()) {
            Ok(Accepted::Request(i)) => i,
            other => panic!("{other:?}"),
        };
        let first = next(&mut l);
        assert!(first.trusted());
        assert_eq!(first.prompt(), Some(PROMPT));
        assert!(!first.peer_gone());
        first.answer(&Secret::from_slice(b"pw")).expect("answer");
        let second = next(&mut l);
        assert!(!second.trusted(), "wrong token");
        assert!(matches!(
            second.answer(&Secret::from_slice(b"pw")),
            Err(Error::Protocol(_))
        ));
        let third = next(&mut l);
        third.to_terminal().expect("terminal");
        let (a, b, c) = h.join().expect("join");
        assert!(matches!(a, Ok(Answer::Secret(s)) if s.expose() == b"pw"));
        assert!(b.is_err(), "connection closed without a reply");
        assert!(matches!(c, Ok(Answer::Terminal)));

        // No timeout: blocks until cancelled (no polling), then closes.
        let cancel = l.canceller();
        let h = std::thread::spawn(move || {
            let r = l.accept(None, our_parent());
            (r.map(|a| matches!(a, Accepted::Cancelled)), l.is_closed())
        });
        std::thread::sleep(Duration::from_millis(50));
        cancel.cancel();
        let (r, closed) = h.join().expect("join");
        assert!(r.expect("accept") && closed);
    }

    #[test]
    fn a_waiting_request_notices_when_the_helper_goes_away() {
        let dir = private_dir("gone");
        let (mut l, token) = Listener::bind(&dir).expect("bind");
        let path = l.socket_path().to_path_buf();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let h = std::thread::spawn(move || {
            let mut s = UnixStream::connect(&path).expect("connect");
            let mut req = Vec::new();
            req.extend_from_slice(MAGIC);
            req.extend_from_slice(&token.0);
            req.extend_from_slice(&(PROMPT.len() as u16).to_be_bytes());
            req.extend_from_slice(PROMPT.as_bytes());
            s.write_all(&req).expect("write");
            let _ = wait.recv();
            // ssh gave up: the helper is gone.
        });
        let Ok(Accepted::Request(i)) = l.accept(Some(Duration::from_secs(10)), our_parent()) else {
            panic!("no request")
        };
        assert!(!i.peer_gone());
        go.send(()).expect("send");
        h.join().expect("join");
        // Not at once: a program that another test starts right now holds a copy of the socket until it runs.
        let until = std::time::Instant::now() + Duration::from_secs(5);
        while !i.peer_gone() {
            assert!(std::time::Instant::now() < until, "never noticed");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn process_liveness() {
        assert!(process_alive(std::process::id()));
        assert!(!process_alive(0));
        assert!(!process_alive(u32::MAX));
    }

    #[test]
    fn child_env_names_the_four_variables() {
        let dir = private_dir("env");
        let (srv, token) = server(&dir);
        let env = srv.child_env(
            &token,
            Path::new("/Applications/MyXterm.app/Contents/MacOS/myxterm-askpass"),
        );
        let names: Vec<_> = env.iter().map(|(k, _)| *k).collect();
        assert_eq!(
            names,
            ["SSH_ASKPASS", "SSH_ASKPASS_REQUIRE", ENV_SOCK, ENV_TOKEN]
        );
        assert_eq!(env[1].1, "force");
        assert_eq!(env[3].1.len(), 64);
        assert_eq!(env[2].1, srv.socket_path().as_os_str());
    }
}
