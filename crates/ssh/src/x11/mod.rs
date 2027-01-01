//! X11 forwarding for the built-in engine (SSH-018) and local X server detection (PROTO-005). Review: X11_R1.
//!
//! ```text
//! open_shell_x11(pty, X11Forwarding)
//!   pty-req → prepare (untrusted: `xauth generate … untrusted`; trusted: the Xauthority cookie)
//!   → install the grant in the connection's inbound gate → x11-req("MIT-MAGIC-COOKIE-1", hex(fake), screen) → shell
//! server opens "x11" channel ──▶ ClientHandler::server_channel_open_x11 (sync: gate check, accept/reject, spawn)
//!   task: read 12 + 36 bytes (10 s, 64 KiB channel cap) → fake cookie? → connect the local X server (5 s, peer uid
//!   check on Unix sockets) → send the setup with the real cookie → copy both ways (consumer-driven SSH window: a stalled
//!   X server stalls the X client; 4 MiB memory backstop)
//! ```
//!
//! With MyXterm's own X server ([`X11Forwarding::own`]) the task hands the whole channel to it instead: it checks the
//! fake cookie itself, and there is no local display, no listener, no xauth and no real cookie on this side.
//!
//! - **Default deny**: every server-initiated channel is refused on every hop, except `x11` on the target while a
//!   grant is live (X11_R1 M2).
//! - **Lifetime**: the grant belongs to the shell that asked for it. It ends (its X connections are cut) when that
//!   shell's channel ends, when its reader is dropped, or with the Connection (M6). Untrusted grants also stop
//!   accepting new X connections after their lifetime (20 min, like OpenSSH's ForwardX11Timeout).
//! - **Never fatal**: the handler never returns an error and never waits (M3); a broken X connection closes only its
//!   channel. X11 setup problems never fail the shell: they come back as [`X11Outcome::Unavailable`].
//! - **Secrets**: the real cookie lives in `Zeroizing` memory and is never printed; the fake one is random per grant.

pub mod detect;
pub mod display;
pub mod probe;
pub mod setup;
pub mod xauth;

use crate::channel::ChannelStream;
pub use detect::{ServerKind, X11Status, X11Why};
pub use display::{Os, XDisplay, XTarget};
use russh::Channel;
use russh::client::Msg;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::runtime::Handle as Runtime;
use tokio::task::JoinSet;
use zeroize::Zeroizing;

/// How much a remote X client is trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum X11Mode {
    /// The X SECURITY extension restricts remote clients (no reading other windows, keystrokes, or the screen).
    /// Needs the local `xauth` program; without it, X11 is not forwarded.
    Untrusted,
    /// Remote clients get full access to the local display, like local programs.
    Trusted,
}

impl X11Mode {
    pub fn name(self) -> &'static str {
        match self {
            X11Mode::Untrusted => "untrusted",
            X11Mode::Trusted => "trusted",
        }
    }
}

/// Called (from the runtime) with a one-line note for the pane: expiry, channel cap reached.
pub type X11Notify = Arc<dyn Fn(String) + Send + Sync>;

/// MyXterm's own X server for one connection. It starts nothing before the first channel showed the right cookie.
pub trait OwnXServer: Send + Sync {
    /// Serves one x11 channel to its end. It checks that the remote program shows `cookie` (the fake one of this grant)
    /// within its own time limit, and calls `checked` once it did.
    fn serve(
        &self,
        channel: Box<dyn Duplex>,
        cookie: Zeroizing<[u8; 16]>,
        checked: Box<dyn Fn() + Send + Sync>,
    ) -> Pin<Box<dyn Future<Output = ()> + Send>>;
    /// The grant ended: the server ends now and never starts again.
    fn end(&self);
}

/// What [`crate::Connection::open_shell_x11`] forwards to.
#[derive(Clone)]
pub struct X11Forwarding {
    pub mode: X11Mode,
    /// The local display (usually from [`detect::detect`]).
    pub display: XDisplay,
    /// MyXterm's own X server instead of `display`, which is then never connected to.
    pub own: Option<Arc<dyn OwnXServer>>,
    /// Xauthority file for the trusted cookie; `None` = `$XAUTHORITY` or `~/.Xauthority`.
    pub xauthority: Option<PathBuf>,
    /// The `xauth` program for untrusted cookies; `None` = searched ([`xauth::find_xauth`]).
    pub xauth_program: Option<PathBuf>,
    /// How long an untrusted grant accepts new X connections (and the cookie's lifetime at the X server).
    pub untrusted_lifetime: Duration,
    /// Concurrent X connections per grant.
    pub max_channels: usize,
    /// This machine's host name for Xauthority matching; `None` = asked from the OS.
    pub hostname: Option<String>,
    pub notify: Option<X11Notify>,
    /// Test only: revoke the grant after an x11 channel is accepted and before it is served, the window of
    /// X11_R2 F4 (a revoke from another thread can land there at any time).
    #[cfg(feature = "test-fixture")]
    #[doc(hidden)]
    pub revoke_after_accept: bool,
    /// Test only: close an accepted x11 channel inside the handler, right after `accept()`, so the confirmation and
    /// the close are both queued before russh's loop runs again (X11_R3 G9: a deterministic pin of the ordering).
    #[cfg(feature = "test-fixture")]
    #[doc(hidden)]
    pub close_in_handler: bool,
}

impl std::fmt::Debug for X11Forwarding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("X11Forwarding")
            .field("mode", &self.mode)
            .field("display", &self.display.raw)
            .finish_non_exhaustive()
    }
}

/// OpenSSH's ForwardX11Timeout default.
pub const UNTRUSTED_LIFETIME: Duration = Duration::from_secs(20 * 60);
/// Concurrent X connections per shell. Desktops rarely use more than 10–20.
pub const MAX_CHANNELS: usize = 32;
/// Channel byte cap until the cookie is checked (a real client sends 48 bytes and waits) (X11_R1 M4). Passing it
/// closes the channel with [`crate::ChannelCloseReason::X11PreAuthLimit`] before the X server sees a byte.
pub const PRE_AUTH_CAP: usize = 64 * 1024;
/// Memory backstop once authenticated. A stalled local X server stalls the remote X client through the SSH window
/// (one [`crate::channel::WINDOW`], 2 MiB, per X connection), so this is never reached by a client that respects the
/// window: two windows. Real worst case per shell: `MAX_CHANNELS` x about 2 MiB = 64 MiB (FLOW_CONTROL_R1 S6).
pub const AUTHED_CAP: usize = 2 * crate::channel::WINDOW as usize;
const NOT_LIMITED: &str = "X11: the X server of this computer no longer limits remote programs, probably because it was started again, or it runs without access control. New X windows are refused; reconnect the tab to forward again.";
const CANNOT_LIMIT: &str = "X11: the X server of this computer can't limit remote programs (it has no SECURITY extension), so new X windows are refused. Only if you trust the server: choose Trusted in the session's X11 settings and reconnect.";
const NOT_ASKED: &str = "X11: the X server of this computer let a remote program in, but not the check whether it limits that program. It may have too many X programs open. The new X window was refused; close some X windows and try again.";
/// The first byte of an X server's answer to a program that it doesn't let in ("Failed"). It hangs up after that.
const TURNED_AWAY: u8 = 0;
const SETUP_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

impl X11Forwarding {
    pub fn new(mode: X11Mode, display: XDisplay) -> X11Forwarding {
        X11Forwarding {
            mode,
            display,
            own: None,
            xauthority: None,
            xauth_program: None,
            untrusted_lifetime: UNTRUSTED_LIFETIME,
            max_channels: MAX_CHANNELS,
            hostname: None,
            notify: None,
            #[cfg(feature = "test-fixture")]
            revoke_after_accept: false,
            #[cfg(feature = "test-fixture")]
            close_in_handler: false,
        }
    }

    /// To MyXterm's own X server.
    pub fn to_own(mode: X11Mode, server: Arc<dyn OwnXServer>) -> X11Forwarding {
        // Only `screen` (0) and the text are ever used of it.
        let display = XDisplay {
            raw: OWN_DISPLAY.into(),
            target: XTarget::Tcp {
                host: String::new(),
                port: 0,
            },
            number: 0,
            screen: 0,
        };
        X11Forwarding {
            own: Some(server),
            ..X11Forwarding::new(mode, display)
        }
    }
}

const OWN_DISPLAY: &str = "MyXterm's own X server (experimental)";

/// How X11 forwarding went for a shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum X11Outcome {
    Active {
        mode: X11Mode,
        display: String,
        /// A real cookie is presented to the local X server (false: none was found; a server with access control
        /// refuses the connections).
        cookie: bool,
        /// Untrusted: new X connections are accepted for this long.
        lifetime: Option<Duration>,
        /// The X server is on another machine: X traffic and cookie cross the network unencrypted.
        remote_display: bool,
        /// To MyXterm's own X server ([`X11Forwarding::own`]).
        own: bool,
    },
    Unavailable(String),
}

impl X11Outcome {
    /// One line for the pane.
    pub fn line(&self) -> String {
        match self {
            X11Outcome::Active {
                mode,
                display,
                cookie,
                lifetime,
                remote_display,
                own,
            } => {
                let mut s = match (own, mode) {
                    (false, _) => format!("X11 forwarding on ({}) to {display}", mode.name()),
                    (true, X11Mode::Untrusted) => {
                        format!("X11 forwarding on (Limited) to {display}")
                    }
                    (true, X11Mode::Trusted) => format!("X11 forwarding on (Full) to {display}"),
                };
                if let Some(l) = lifetime {
                    s.push_str(&format!(
                        "; new X windows can open for {} min (reconnect to renew)",
                        l.as_secs() / 60
                    ));
                }
                if !cookie {
                    s.push_str("; no Xauthority cookie found, so an X server with access control will refuse");
                }
                if *remote_display {
                    s.push_str(
                        "; that X server is on another machine and its traffic is unencrypted",
                    );
                }
                s.push('.');
                s
            }
            X11Outcome::Unavailable(why) => {
                format!("X11 forwarding unavailable: {why}. Connected without it.")
            }
        }
    }

    pub fn is_active(&self) -> bool {
        matches!(self, X11Outcome::Active { .. })
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Preparing a grant.

/// The cookie pair of a grant.
pub(crate) struct Prepared {
    pub fake: Zeroizing<[u8; 16]>,
    pub real: Option<Zeroizing<Vec<u8>>>,
}

/// 16 fresh random bytes.
pub fn random_cookie() -> Result<Zeroizing<[u8; 16]>, String> {
    let mut c = Zeroizing::new([0u8; 16]);
    getrandom::fill(&mut c[..]).map_err(|e| format!("no randomness for the X11 cookie: {e}"))?;
    Ok(c)
}

pub(crate) fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn hostname() -> Option<String> {
    gethostname::gethostname()
        .into_string()
        .ok()
        .filter(|h| !h.is_empty())
}

/// Gets the real cookie for `fwd` (untrusted: generated by xauth; trusted: from the Xauthority file) and a fresh fake.
pub(crate) async fn prepare(fwd: &X11Forwarding) -> Result<Prepared, String> {
    let fake = random_cookie()?;
    if fwd.own.is_some() {
        return Ok(Prepared { fake, real: None });
    }
    let real = match fwd.mode {
        X11Mode::Untrusted => {
            let program = match &fwd.xauth_program {
                Some(p) => Some(p.clone()),
                None => tokio::task::spawn_blocking(xauth::find_xauth)
                    .await
                    .ok()
                    .flatten(),
            };
            let Some(program) = program else {
                return Err(
                    "untrusted forwarding needs the xauth program, which wasn't found (install xauth, or choose Trusted in the session)"
                        .into(),
                );
            };
            // A little longer than the grant, so the cookie never expires before the gate stops accepting.
            let lifetime = fwd.untrusted_lifetime + Duration::from_secs(60);
            Some(
                xauth::generate_untrusted(
                    &program,
                    &fwd.display,
                    lifetime,
                    xauth::generate_timeout(),
                )
                .await
                .map_err(|e| {
                    format!("{e} (choose Trusted in the session to forward without it)")
                })?,
            )
        }
        X11Mode::Trusted => {
            let file = fwd.xauthority.clone().or_else(xauth::default_file);
            let display = fwd.display.clone();
            let host = fwd.hostname.clone();
            tokio::task::spawn_blocking(move || {
                let entries = match file {
                    Some(f) => xauth::read_file(&f)?,
                    None => Vec::new(),
                };
                let host = host.or_else(hostname);
                Ok::<_, String>(xauth::find_cookie(&entries, &display, host.as_deref()))
            })
            .await
            .map_err(|e| e.to_string())??
        }
    };
    Ok(Prepared { fake, real })
}

// ---------------------------------------------------------------------------------------------------------------------
// The inbound gate.

/// Decides which server-initiated channels a connection accepts. Today only X11 has grants; remote forwards and agent
/// forwarding will add theirs here (X11_R1 S13).
#[derive(Default)]
pub(crate) struct InboundGate {
    x11: Mutex<Option<Arc<X11Grant>>>,
    next_id: AtomicU64,
    /// Remote forwards (`-R`, issue #335): `forwarded-tcpip` channels are admitted only for these ports.
    remote: Mutex<Vec<Arc<crate::forward::RemoteGrant>>>,
}

/// Where a grant's channels go. One or the other: there is no way from our own server to a display.
enum To {
    Display(XTarget),
    Own(Arc<dyn OwnXServer>),
}

pub(crate) struct X11Grant {
    id: u64,
    fake: Zeroizing<[u8; 16]>,
    real: Option<Zeroizing<Vec<u8>>>,
    to: To,
    deadline: Option<Instant>,
    max: usize,
    tasks: Mutex<JoinSet<()>>,
    revoked: AtomicBool,
    rt: Runtime,
    notify: Option<X11Notify>,
    expired_noted: AtomicBool,
    full_noted: AtomicBool,
    local_noted: AtomicBool,
    #[cfg(feature = "test-fixture")]
    revoke_after_accept: bool,
    #[cfg(feature = "test-fixture")]
    pub(crate) close_in_handler: bool,
}

/// Why an x11 channel was refused (for tests and notes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    NotRequested,
    Expired,
    Full,
}

impl InboundGate {
    /// Installs a grant. Refused if another shell on this connection already has one (its fake cookie stays valid).
    pub(crate) fn install(
        self: &Arc<Self>,
        p: Prepared,
        fwd: &X11Forwarding,
        rt: &Runtime,
    ) -> Result<GrantGuard, String> {
        let mut slot = self
            .x11
            .lock()
            .map_err(|_| "internal error (X11 gate)".to_string())?;
        if slot
            .as_ref()
            .is_some_and(|g| !g.revoked.load(Ordering::Acquire))
        {
            return Err("X11 forwarding is already on for another shell of this connection".into());
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let g = Arc::new(X11Grant {
            id,
            fake: p.fake,
            real: p.real,
            to: match &fwd.own {
                Some(s) => To::Own(s.clone()),
                None => To::Display(fwd.display.target.clone()),
            },
            deadline: (fwd.mode == X11Mode::Untrusted)
                .then(|| Instant::now() + fwd.untrusted_lifetime),
            max: fwd.max_channels.max(1),
            tasks: Mutex::new(JoinSet::new()),
            revoked: AtomicBool::new(false),
            rt: rt.clone(),
            notify: fwd.notify.clone(),
            expired_noted: AtomicBool::new(false),
            full_noted: AtomicBool::new(false),
            local_noted: AtomicBool::new(false),
            #[cfg(feature = "test-fixture")]
            revoke_after_accept: fwd.revoke_after_accept,
            #[cfg(feature = "test-fixture")]
            close_in_handler: fwd.close_in_handler,
        });
        *slot = Some(g);
        Ok(GrantGuard {
            gate: Arc::downgrade(self),
            id,
        })
    }

    /// Revokes grant `id` if it is still the installed one: no new channels, live ones cut.
    pub(crate) fn revoke(&self, id: u64) {
        let g = match self.x11.lock() {
            Ok(mut slot) if slot.as_ref().is_some_and(|g| g.id == id) => slot.take(),
            _ => None,
        };
        if let Some(g) = g {
            g.revoke();
        }
    }

    /// Revokes everything (Connection dropped).
    pub(crate) fn shutdown(&self) {
        let g = self.x11.lock().ok().and_then(|mut s| s.take());
        if let Some(g) = g {
            g.revoke();
        }
        let remote = self
            .remote
            .lock()
            .map(|mut r| std::mem::take(&mut *r))
            .unwrap_or_default();
        for g in remote {
            g.revoke();
        }
    }

    pub(crate) fn add_remote(&self, g: Arc<crate::forward::RemoteGrant>) {
        if let Ok(mut r) = self.remote.lock() {
            r.push(g);
        }
    }

    pub(crate) fn remove_remote(&self, g: &Arc<crate::forward::RemoteGrant>) {
        if let Ok(mut r) = self.remote.lock() {
            r.retain(|x| !Arc::ptr_eq(x, g));
        }
    }

    /// The handler's decision for an incoming `forwarded-tcpip` channel: only for a port this connection asked the
    /// server to listen on, and only below that forward's connection cap.
    pub(crate) fn admit_forwarded(&self, port: u32) -> Option<Arc<crate::forward::RemoteGrant>> {
        let g = self
            .remote
            .lock()
            .ok()?
            .iter()
            .find(|g| g.port == port)
            .cloned()?;
        (!g.full()).then_some(g)
    }

    /// The handler's synchronous decision for an incoming x11 channel. Never blocks beyond a short lock; a poisoned
    /// lock refuses.
    pub(crate) fn admit_x11(&self) -> Result<Arc<X11Grant>, Refusal> {
        let g = match self.x11.lock() {
            Ok(slot) => slot.clone(),
            Err(_) => None,
        };
        let Some(g) = g.filter(|g| !g.revoked.load(Ordering::Acquire)) else {
            return Err(Refusal::NotRequested);
        };
        if g.deadline.is_some_and(|d| Instant::now() >= d) {
            if !g.expired_noted.swap(true, Ordering::AcqRel) {
                g.note("X11 forwarding's untrusted time limit ended: new X windows are refused. Reconnect the tab to forward again.");
            }
            return Err(Refusal::Expired);
        }
        let live = g.reap();
        if live >= g.max {
            if !g.full_noted.swap(true, Ordering::AcqRel) {
                g.note(&format!(
                    "X11: {} X connections are open, the most one tab allows; further ones are refused.",
                    g.max
                ));
            }
            return Err(Refusal::Full);
        }
        Ok(g)
    }
}

/// Ends its grant when dropped (or when [`GrantGuard::end`] runs from the shell's channel-end hook).
pub(crate) struct GrantGuard {
    gate: std::sync::Weak<InboundGate>,
    id: u64,
}

impl GrantGuard {
    pub(crate) fn end(&self) {
        if let Some(g) = self.gate.upgrade() {
            g.revoke(self.id);
        }
    }

    /// A hook for the shell channel's pump end, separate from the guard itself.
    pub(crate) fn end_hook(&self) -> crate::channel::OnEnd {
        let gate = self.gate.clone();
        let id = self.id;
        Box::new(move || {
            if let Some(g) = gate.upgrade() {
                g.revoke(id);
            }
        })
    }
}

impl Drop for GrantGuard {
    fn drop(&mut self) {
        self.end();
    }
}

impl X11Grant {
    fn note(&self, s: &str) {
        if let Some(n) = &self.notify {
            n(s.to_string());
        }
    }

    /// Drops finished tasks and returns how many are still running (X11_R1 M5).
    fn reap(&self) -> usize {
        match self.tasks.lock() {
            Ok(mut t) => {
                while t.try_join_next().is_some() {}
                t.len()
            }
            Err(_) => usize::MAX,
        }
    }

    /// The local X server couldn't be used for an authenticated X connection: one note per grant (X11_R2 F2).
    fn local_failed(&self, why: &str) {
        if !self.local_noted.swap(true, Ordering::AcqRel) {
            let why: String = why.chars().filter(|c| !c.is_control()).take(200).collect();
            self.note(&format!(
                "X11: a remote X program couldn't reach the local X server ({why})."
            ));
        }
    }

    /// The X server would give the program full rights: one note per grant.
    fn not_limited(&self, why: &str) {
        if !self.local_noted.swap(true, Ordering::AcqRel) {
            self.note(why);
        }
    }

    fn revoke(&self) {
        self.revoked.store(true, Ordering::Release);
        if let Ok(mut t) = self.tasks.lock() {
            t.abort_all();
            while t.try_join_next().is_some() {}
        }
        if let To::Own(s) = &self.to {
            s.end();
        }
    }

    /// Starts serving an accepted channel. Called right after `accept()`; never waits.
    ///
    /// A revoke can land between `accept()` and this call (the shell ended on another thread: X11_R2 F4). Then the
    /// channel is closed here instead of served. That is safe only because the open confirmation is already queued
    /// when the close is: `accept()` puts it on russh's priority queue before this runs, the close goes out later from
    /// the stream's drop task on the normal queue, and russh's session loop drains the priority queue before it
    /// handles any normal message (`drain_priority_msgs`, russh 0.67). The close therefore always follows the
    /// confirmation, and russh never drops a close for a channel it doesn't know yet (which would leave the channel
    /// open with nobody reading it). `revoked_after_accept_closes_the_confirmed_channel` (tests/x11.rs) pins that
    /// ordering so a russh upgrade that changes it fails CI.
    pub(crate) fn spawn(self: &Arc<Self>, ch: Channel<Msg>) {
        #[cfg(feature = "test-fixture")]
        if self.revoke_after_accept {
            self.revoke();
        }
        let authed = Arc::new(AtomicBool::new(false));
        let stream = ChannelStream::x11(
            ch,
            authed.clone(),
            PRE_AUTH_CAP,
            AUTHED_CAP,
            crate::channel::WINDOW,
            &self.rt,
        );
        let g = self.clone();
        let Ok(mut t) = self.tasks.lock() else {
            return; // poisoned: dropping the stream closes the channel
        };
        // Checked under the tasks lock, which `revoke` takes after setting the flag: a task is either never spawned
        // or is in the set when `abort_all` runs.
        if self.revoked.load(Ordering::Acquire) {
            drop(t);
            drop(stream); // closes the (already confirmed) channel; see above
            return;
        }
        t.spawn_on(async move { g.serve(stream, authed).await }, &self.rt);
    }

    async fn serve(self: Arc<Self>, mut chan: ChannelStream, authed: Arc<AtomicBool>) {
        let target = match &self.to {
            To::Display(t) => t,
            To::Own(s) => {
                let checked = Box::new(move || authed.store(true, Ordering::Release));
                return s.serve(Box::new(chan), self.fake.clone(), checked).await;
            }
        };
        let checked = tokio::time::timeout(SETUP_TIMEOUT, async {
            let mut h = [0u8; setup::HEADER];
            chan.read_exact(&mut h).await.map_err(|_| "closed")?;
            let hdr = setup::check_header(&h)?;
            let mut body = [0u8; setup::BODY];
            chan.read_exact(&mut body).await.map_err(|_| "closed")?;
            setup::check_body(&body, &self.fake)?;
            Ok::<_, &'static str>(hdr)
        })
        .await;
        let Ok(Ok(hdr)) = checked else {
            return; // wrong cookie, malformed, or too slow: the channel closes, the X server never saw it
        };
        authed.store(true, Ordering::Release);
        let mut local = match tokio::time::timeout(CONNECT_TIMEOUT, connect_local(target)).await {
            Ok(Ok(l)) => l,
            Ok(Err(e)) => return self.local_failed(&e.to_string()),
            Err(_) => return self.local_failed("no answer within 5 s"),
        };
        let packet = setup::rewrite(hdr, self.real.as_deref().map(|v| &v[..]));
        if let Err(e) = local.write_all(&packet).await {
            return self.local_failed(&e.to_string());
        }
        drop(packet);
        if let (Some(_), Some(real)) = (self.deadline, &self.real) {
            // First the server's answer to the program: from then on its rights are settled. A server only ever forgets a
            // cookie, so one that still limits afterwards has limited the program too.
            let mut head = [0u8; 8];
            match tokio::time::timeout(CONNECT_TIMEOUT, local.read_exact(&mut head)).await {
                Ok(Ok(_)) => {}
                Ok(Err(e)) => return self.local_failed(&e.to_string()),
                Err(_) => return self.local_failed("no answer within 5 s"),
            }
            // A program that the server turned away has no rights at all, and gets the server's own words.
            if head[0] != TURNED_AWAY {
                let asked = async { probe::rights(connect_local(target).await?, real).await };
                match tokio::time::timeout(CONNECT_TIMEOUT, asked).await {
                    Ok(Ok(probe::Rights::Limited)) => {}
                    Ok(Ok(probe::Rights::Full)) => return self.not_limited(NOT_LIMITED),
                    Ok(Ok(probe::Rights::CannotLimit)) => return self.not_limited(CANNOT_LIMIT),
                    // The program is in and the question isn't, as at a server with no room for one more: nobody knows
                    // what the program may do.
                    Ok(Ok(probe::Rights::None)) => return self.not_limited(NOT_ASKED),
                    Ok(Err(e)) => return self.local_failed(&e.to_string()),
                    Err(_) => return self.local_failed("no answer within 5 s"),
                }
            }
            if chan.write_all(&head).await.is_err() {
                return;
            }
        }
        let _ = tokio::io::copy_bidirectional(&mut chan, &mut local).await;
    }
}

/// Both directions of a channel or socket.
pub trait Duplex: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Duplex for T {}

/// Connects to the local X server. Unix sockets must belong to this user or root (X11_R1 S3): `/tmp/.X11-unix` and
/// the Linux abstract namespace can be taken by another local user when no X server runs.
async fn connect_local(t: &XTarget) -> std::io::Result<Box<dyn Duplex>> {
    match t {
        XTarget::Tcp { host, port } => {
            let s = tokio::net::TcpStream::connect((host.as_str(), *port)).await?;
            let _ = s.set_nodelay(true);
            Ok(Box::new(s))
        }
        #[cfg(unix)]
        XTarget::Unix { path, abstract_too } => {
            let s = match tokio::net::UnixStream::connect(path).await {
                Ok(s) => s,
                Err(e) if *abstract_too => connect_abstract(path).ok_or(e)?,
                Err(e) => return Err(e),
            };
            let uid = s.peer_cred()?.uid();
            let me = rustix::process::getuid().as_raw();
            if uid != me && uid != 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "the X socket belongs to another user",
                ));
            }
            // An X server can send open files along with an answer, for example to a program that asks for shared
            // memory. A plain read would keep them open on macOS; this one closes them.
            Ok(Box::new(myxterm_x_server::Near::from_std(s.into_std()?)?))
        }
        #[cfg(not(unix))]
        XTarget::Unix { .. } => Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "no Unix sockets for X here",
        )),
    }
}

#[cfg(target_os = "linux")]
fn connect_abstract(path: &std::path::Path) -> Option<tokio::net::UnixStream> {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::ffi::OsStrExt;
    let addr =
        std::os::unix::net::SocketAddr::from_abstract_name(path.as_os_str().as_bytes()).ok()?;
    let s = std::os::unix::net::UnixStream::connect_addr(&addr).ok()?;
    s.set_nonblocking(true).ok()?;
    tokio::net::UnixStream::from_std(s).ok()
}

#[cfg(all(unix, not(target_os = "linux")))]
fn connect_abstract(_: &std::path::Path) -> Option<tokio::net::UnixStream> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fwd(mode: X11Mode) -> X11Forwarding {
        X11Forwarding::new(mode, XDisplay::parse("localhost:0", Os::Linux).unwrap())
    }

    fn prepared() -> Prepared {
        Prepared {
            fake: random_cookie().unwrap(),
            real: None,
        }
    }

    /// A remote program can make the X server send open files. None of them may stay open here.
    #[cfg(unix)]
    #[tokio::test]
    async fn open_files_from_the_x_server_are_closed() {
        use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
        use std::io::{IoSlice, Read as _};
        use std::os::fd::AsFd as _;
        use std::os::unix::net::{UnixListener, UnixStream};
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("x");
        let server = UnixListener::bind(&path).unwrap();
        let to = XTarget::Unix {
            path,
            abstract_too: false,
        };
        let mut local = connect_local(&to).await.unwrap();
        let (theirs, _) = server.accept().unwrap();
        let (mut far, near) = UnixStream::pair().unwrap();
        far.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        for _ in 0..50 {
            let what = [near.as_fd()];
            let rights = SendAncillaryMessage::ScmRights(&what);
            let mut space = vec![std::mem::MaybeUninit::uninit(); rights.size()];
            let mut with = SendAncillaryBuffer::new(&mut space);
            assert!(with.push(rights));
            sendmsg(
                &theirs,
                &[IoSlice::new(b"x")],
                &mut with,
                SendFlags::empty(),
            )
            .unwrap();
            assert_eq!(local.read_u8().await.unwrap(), b'x');
        }
        drop(near);
        // The far end hears the end only when every copy is closed.
        assert_eq!(far.read(&mut [0]).unwrap(), 0, "a copy is still open");
        // Both directions still work.
        local.write_all(b"yes").await.unwrap();
        let mut b = [0; 3];
        (&theirs).read_exact(&mut b).unwrap();
        assert_eq!(&b, b"yes");
    }

    #[tokio::test]
    async fn gate_admits_only_a_live_grant() {
        let rt = Runtime::current();
        let gate = Arc::new(InboundGate::default());
        assert_eq!(gate.admit_x11().err(), Some(Refusal::NotRequested));
        let guard = gate
            .install(prepared(), &fwd(X11Mode::Trusted), &rt)
            .unwrap();
        assert!(gate.admit_x11().is_ok());
        // A second shell can't replace the first one's cookie.
        assert!(
            gate.install(prepared(), &fwd(X11Mode::Trusted), &rt)
                .is_err()
        );
        drop(guard);
        assert_eq!(gate.admit_x11().err(), Some(Refusal::NotRequested));
        // After the first ended, a new grant is fine; a stale guard can't revoke it.
        let g2 = gate
            .install(prepared(), &fwd(X11Mode::Trusted), &rt)
            .unwrap();
        GrantGuard {
            gate: Arc::downgrade(&gate),
            id: 0,
        }
        .end();
        assert!(gate.admit_x11().is_ok());
        let hook = g2.end_hook();
        hook();
        assert_eq!(gate.admit_x11().err(), Some(Refusal::NotRequested));
    }

    #[tokio::test]
    async fn untrusted_grant_expires_with_one_note() {
        let rt = Runtime::current();
        let gate = Arc::new(InboundGate::default());
        let notes = Arc::new(Mutex::new(Vec::<String>::new()));
        let mut f = fwd(X11Mode::Untrusted);
        f.untrusted_lifetime = Duration::ZERO;
        let n2 = notes.clone();
        f.notify = Some(Arc::new(move |s| n2.lock().unwrap().push(s)));
        let _g = gate.install(prepared(), &f, &rt).unwrap();
        assert_eq!(gate.admit_x11().err(), Some(Refusal::Expired));
        assert_eq!(gate.admit_x11().err(), Some(Refusal::Expired));
        let notes = notes.lock().unwrap();
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("time limit"));
    }

    #[test]
    fn outcome_lines() {
        let a = X11Outcome::Active {
            mode: X11Mode::Untrusted,
            display: ":0".into(),
            cookie: true,
            lifetime: Some(UNTRUSTED_LIFETIME),
            remote_display: false,
            own: false,
        };
        assert_eq!(
            a.line(),
            "X11 forwarding on (untrusted) to :0; new X windows can open for 20 min (reconnect to renew)."
        );
        let u = X11Outcome::Unavailable("no X server".into());
        assert!(
            u.line()
                .starts_with("X11 forwarding unavailable: no X server.")
        );
        assert_eq!(hex(&[0, 0xab, 0x10]), "00ab10");
        let c1 = random_cookie().unwrap();
        let c2 = random_cookie().unwrap();
        assert_ne!(&c1[..], &c2[..]);
    }
}
