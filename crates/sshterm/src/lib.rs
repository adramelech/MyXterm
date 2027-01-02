//! SSH terminal tabs on MyXterm's built-in engine (SSH-013, VAULT-101, ADR-0004). No UI here: the desktop app renders
//! the [`Request`]s this crate sends and answers them.
//!
//! ```text
//!  UI thread (GPUI)                 session reader thread             shared "myxterm-ssh" runtime (2 workers)
//!  ───────────────                  ─────────────────────             ─────────────────────────────────────────
//!  TerminalView ── Session::spawn_stream(spec) ──▶ spec.connect():
//!    AuthPane ◀── mpsc<Request> (16) ── UiBroker ◀── block_on(connect(cfg, broker)) ──▶ russh session tasks,
//!      card ──── oneshot<Reply> ──────▶ UiBroker            open_shell(pty)                  channel pumps, keepalive
//!                                                     then reads: block_on(reader.recv())
//!                                       writer thread: block_on(writer.write / resize)
//! ```
//!
//! - The connect step, reads and writes block only the session's own reader/writer threads; the network work runs on
//!   one process-wide tokio runtime ([`runtime`]). The UI thread never waits on any of it.
//! - The broker's request queue is bounded. A card's reply is a oneshot: dropping the card (tab closed) answers Cancel,
//!   and dropping the receiver aborts a connect still in progress ([`UiBroker::pane_closed`]).
//! - Stored passwords follow DES-005 / VAULT_SESSION_EDITOR_R1 / VAULT_R1 §5: each hop only its own credential (the
//!   target's never to a jump hop), at most one release per hop per connection, only at a client-generated password
//!   prompt or a keyboard-interactive round that is the attempt's first question with exactly one no-echo question,
//!   first attempt, known host key, inside the credential's scope; never an any-host credential to PROD. A rejected
//!   release is marked rejected and never re-sent. A login in a password manager is fetched at the moment of signing in,
//!   for a connection a person asked for only ([`manager`], VAULT-102). "Remember this password" stores a typed answer only after that hop signed in ([`broker`]).

#![forbid(unsafe_code)]

pub mod agent_use;
pub mod broker;
pub mod files;
pub mod files_only;
pub mod forwards;
pub mod inside;
pub mod manager;
pub mod own_x;
pub mod replaced;
pub mod root_step;
pub mod seen_keys;
pub mod shell;
#[cfg(unix)]
pub mod sole;
pub mod ssh_says;
#[cfg(unix)]
pub mod system;
pub mod target;
pub mod tunnel;

pub use broker::{
    Ask, Card, CodeOffer, Connected, CredentialPlan, Failure, HardStop, HopSummary, JumpCredential,
    LoginOffer, Note, NoteAction, NoteLevel, OfferedLogin, ProxyCredential, Refusal, RememberOffer,
    RememberSlot, Reply, Request, SignIn, Step, UiBroker, Vault,
};
pub use files::{EngineLink, NoRoot, SharedConnection};
pub use files_only::stream_spec_files;
pub use forwards::{
    ForwardCommand, ForwardControl, ForwardProbe, ForwardRule, ForwardState, ForwardStatus,
    Forwards, Listening, RuleKind,
};
pub use manager::{ManagerCard, Managers};
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub use shell::TEST_X11;
pub use shell::{MAX_SHARED_SHELLS, stream_spec, stream_spec_linked, stream_spec_shared};
pub use target::{Hop, Target};

use std::sync::OnceLock;
use tokio::runtime::Runtime;

/// Threads in the SSH runtime's blocking pool (tokio's default is 512). Not 8 as PERFORMANCE_BUDGET §7 first said:
/// this pool also carries waits with no bound of their own (DNS lookups of unreachable names, keychain reads that may
/// wait for a system dialog), and a few of those must not make a healthy tab wait at its known_hosts load or charge
/// the queue time to its connect timeout (FLOW_CONTROL_R2 M1). The KDF has its own limit of 4 (myxterm-ssh).
pub const BLOCKING_THREADS: usize = 32;

/// The process-wide runtime that carries every built-in-engine connection: two worker threads that park when idle, so
/// 100 idle tabs cost no CPU and no thread per tab. A panicking task costs only its own connection.
pub fn runtime() -> std::io::Result<&'static Runtime> {
    static RT: OnceLock<Result<Runtime, String>> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            // Bounded blocking pool: key-file reads, the key-passphrase KDF (F-PERF-4), known_hosts loads, DNS,
            // keychain reads. More work queues.
            .max_blocking_threads(BLOCKING_THREADS)
            .thread_name("myxterm-ssh")
            .enable_all()
            .build()
            .map_err(|e| e.to_string())
    })
    .as_ref()
    .map_err(|e| std::io::Error::other(format!("couldn't start the SSH runtime: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// FLOW_CONTROL_R2 M1: blocking jobs that wait a long time (unreachable DNS, a keychain dialog) in more tabs than
    /// the old cap of 8 don't hold up another tab's quick blocking work.
    #[test]
    fn parked_blocking_jobs_leave_room_for_a_healthy_tab() {
        let rt = runtime().unwrap();
        let (release, parked) = std::sync::mpsc::channel::<()>();
        let parked = std::sync::Arc::new(std::sync::Mutex::new(parked));
        for _ in 0..16 {
            let p = parked.clone();
            drop(rt.spawn_blocking(move || {
                let _ = p.lock().map(|r| r.recv_timeout(Duration::from_secs(10)));
            }));
        }
        let t = Instant::now();
        rt.block_on(rt.spawn_blocking(|| ())).unwrap();
        let waited = t.elapsed();
        drop(release);
        // Queued behind the parked jobs it would wait their 10 s. Starting a 17th pool thread on a busy CI runner can
        // take about a second (1.04 s seen on windows-latest), so the bound is well below 10 s, not a speed target.
        assert!(
            waited < Duration::from_secs(5),
            "a quick job waited {waited:?}"
        );
    }
}
