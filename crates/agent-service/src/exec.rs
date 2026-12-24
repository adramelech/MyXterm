//! Running one approved command on an agent connection (design 9, review R2-M5, R2-M6, R2-M9).
//!
//! Exec channel only: no PTY, stdin closed, exit status and separate streams. Every stored secret is released only
//! under the exact-scope rule and only on the first password prompt of its own hop; keyboard-interactive is never
//! answered from the store; host-key prompts are unreachable (pinned mode) and refused if one came. The known-secret
//! tripwire scans the raw bytes of both streams, the dropped middle included; a hit withholds the whole result.

use crate::connect::{Refused, Releaser, SecretUse, release};
use myxterm_agent_policy::audit::DecisionRecorded;
use myxterm_agent_policy::capture::{Capture, Captured, Drain, Stream};
use myxterm_mcp::wire::{ErrorCode, Status};
use myxterm_ssh::{
    Answer, AuthOutcome, Broker, ChannelEvent, ConnectConfig, Error as SshError, HopLabel, Notice,
    Prompt, PromptKind, PromptKindTag, connect,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::Instant;

/// After the exit status, how long the channel may stay open before it is closed (as Run on N hosts).
pub const EXIT_GRACE: Duration = Duration::from_secs(2);

/// One hop's stored credential, from the grant's pin.
#[derive(Debug, Clone)]
pub struct HopCredential {
    pub credential: Option<String>,
    pub host: String,
    pub port: u16,
    pub user: String,
    /// The saved password may go to this port: 22, or ticked by the human in the grant (step-3 review M5).
    pub port_ok: bool,
}

/// What the request asks for, after the grant's limits were applied.
#[derive(Debug, Clone)]
pub struct ExecRequest {
    pub command: String,
    pub timeout: Duration,
    pub max_output: usize,
}

/// How a run ended.
#[derive(Debug)]
pub struct ExecOutcome {
    pub status: Status,
    pub error: Option<ErrorCode>,
    pub exit_code: Option<i32>,
    pub exit_signal: Option<String>,
    /// `None` when withheld or nothing ran.
    pub output: Option<Captured>,
    /// The presented key differed from the pin: the grant must be suspended (only this cause suspends; a refusal from
    /// known_hosts does not, review R2-M4).
    pub pin_mismatch: bool,
    /// With `pin_mismatch`: (hop, pinned fingerprint, presented fingerprint), for the suspension record (design 12).
    pub mismatch: Option<(String, String, String)>,
    pub duration: Duration,
    /// The approval record this run was sent under.
    pub approval_seq: u64,
}

impl ExecOutcome {
    fn new(status: Status) -> ExecOutcome {
        ExecOutcome {
            status,
            error: None,
            exit_code: None,
            exit_signal: None,
            output: None,
            pin_mismatch: false,
            mismatch: None,
            duration: Duration::ZERO,
            approval_seq: 0,
        }
    }

    fn failed(status: Status, error: ErrorCode) -> ExecOutcome {
        ExecOutcome {
            error: Some(error),
            ..ExecOutcome::new(status)
        }
    }
}

struct AgentBroker {
    hops: Vec<HopCredential>,
    rel: Releaser,
    released: Vec<AtomicBool>,
    sign_in_needed: AtomicBool,
    /// A hop asked for the saved password while its replaced host key holds it back.
    key_replaced: AtomicBool,
}

impl AgentBroker {
    /// What a failed sign-in means, when a question was left unanswered.
    fn unanswered(&self) -> Option<ErrorCode> {
        if self.key_replaced.load(Ordering::SeqCst) {
            Some(ErrorCode::HostKeyReplaced)
        } else {
            self.sign_in_needed
                .load(Ordering::SeqCst)
                .then_some(ErrorCode::SignInNeeded)
        }
    }
}

impl Broker for AgentBroker {
    async fn prompt(&self, p: Prompt) -> Answer {
        match &p.kind {
            // Pinned mode never asks; refuse if it ever did.
            PromptKind::HostKey { .. } => Answer::Cancel,
            PromptKind::Password => {
                let Some(h) = self.hops.get(p.hop.index) else {
                    return Answer::Cancel;
                };
                let same = p.hop.host == h.host && p.hop.port == h.port && p.hop.user == h.user;
                let Some(cred) = h.credential.clone().filter(|_| same) else {
                    self.sign_in_needed.store(true, Ordering::SeqCst);
                    return Answer::Cancel;
                };
                // Port 22 only, or the port the human ticked in the grant (step-3 review M5).
                if !p.may_release_own_secret()
                    || !h.port_ok
                    || self.released[p.hop.index].swap(true, Ordering::SeqCst)
                {
                    self.sign_in_needed.store(true, Ordering::SeqCst);
                    return Answer::Cancel;
                }
                match release(
                    &self.rel,
                    &cred,
                    &h.host,
                    h.port,
                    &h.user,
                    SecretUse::SshHop(p.hop.index),
                )
                .await
                {
                    Ok(s) => Answer::Secret(s),
                    Err(Refused::HostKeyReplaced) => {
                        self.key_replaced.store(true, Ordering::SeqCst);
                        Answer::Cancel
                    }
                    Err(Refused::NotAvailable) => {
                        self.sign_in_needed.store(true, Ordering::SeqCst);
                        Answer::Cancel
                    }
                }
            }
            PromptKind::KeyPassphrase { .. } => Answer::SkipKey,
            // Server-chosen text: never answered from the store on agent connections in v1 (review R2-M5).
            PromptKind::KeyboardInteractive { .. } => {
                self.sign_in_needed.store(true, Ordering::SeqCst);
                Answer::Cancel
            }
        }
    }

    fn allow_retry(&self, _hop: &HopLabel, _kind: PromptKindTag, _failed: u32) -> bool {
        false
    }

    fn outcome(&self, _hop: &HopLabel, _kind: PromptKindTag, _outcome: AuthOutcome) {}

    fn notice(&self, _hop: &HopLabel, _notice: Notice) {}
}

async fn cancelled(mut rx: watch::Receiver<bool>) {
    let _ = rx.wait_for(|c| *c).await;
}

fn connect_failure(e: &SshError, unanswered: Option<ErrorCode>) -> ExecOutcome {
    let code = match e {
        SshError::HostKeyPinMismatch { hop, expected, got } => {
            let mut o = ExecOutcome::failed(Status::NotStarted, ErrorCode::HostKeyMismatch);
            o.pin_mismatch = true;
            o.mismatch = Some((hop.to_string(), expected.clone(), got.clone()));
            return o;
        }
        // From known_hosts (writable by the agent): fails, never suspends.
        SshError::HostKeyChanged { .. }
        | SshError::HostKeyRevoked { .. }
        | SshError::HostKeyUnsupported { .. }
        | SshError::HostKeyUnverifiable { .. }
        | SshError::HostKeyNotAccepted { .. }
        | SshError::KnownHosts { .. } => ErrorCode::HostKeyMismatch,
        SshError::AuthFailed { .. } => unanswered.unwrap_or(ErrorCode::SignInFailed),
        SshError::Cancelled { .. } => unanswered.unwrap_or(ErrorCode::Internal),
        SshError::WrongPassphrase { .. } => ErrorCode::SignInFailed,
        // Down, refused, timed out, a jump or proxy refused: not MyXterm's fault (review S6).
        SshError::Timeout { .. }
        | SshError::Network { .. }
        | SshError::JumpRefused { .. }
        | SshError::Proxy { .. } => ErrorCode::Unreachable,
        _ => ErrorCode::Internal,
    };
    ExecOutcome::failed(Status::NotStarted, code)
}

/// Connects with `cfg` (pinned mode), runs the command, drains both streams and closes the connection. Takes the
/// proof that the human's approval is on disk (review R2-M10). Stored secrets are released through `rel` only; the
/// output is scanned for every needle in `rel.needles` (secrets released earlier in this run included).
pub async fn run(
    cfg: ConnectConfig,
    hops: Vec<HopCredential>,
    rel: Releaser,
    req: ExecRequest,
    approval: DecisionRecorded,
    cancel: watch::Receiver<bool>,
    on_running: impl FnOnce() + Send,
) -> ExecOutcome {
    let started = Instant::now();
    let mut out = if *cancel.borrow() {
        ExecOutcome::new(Status::Cancelled)
    } else {
        run_inner(cfg, hops, rel, req, cancel, on_running).await
    };
    out.duration = started.elapsed();
    out.approval_seq = approval.seq();
    out
}

async fn run_inner(
    cfg: ConnectConfig,
    hops: Vec<HopCredential>,
    rel: Releaser,
    req: ExecRequest,
    cancel: watch::Receiver<bool>,
    on_running: impl FnOnce() + Send,
) -> ExecOutcome {
    if cfg.pinned_host_keys.is_none() {
        // Agent connections exist in pinned mode only.
        return ExecOutcome::failed(Status::NotStarted, ErrorCode::Internal);
    }
    let released = hops.iter().map(|_| AtomicBool::new(false)).collect();
    let broker = Arc::new(AgentBroker {
        hops,
        rel: rel.clone(),
        released,
        sign_in_needed: AtomicBool::new(false),
        key_replaced: AtomicBool::new(false),
    });
    let conn = tokio::select! {
        r = connect(cfg, broker.clone()) => r,
        () = cancelled(cancel.clone()) => return ExecOutcome::new(Status::Cancelled),
    };
    let conn = match conn {
        Ok(c) => c,
        Err(e) => return connect_failure(&e, broker.unanswered()),
    };
    // Signed in: no more secrets can be released on this connection. Scan for all the run's known secrets.
    let snapshot = rel.needles.lock().map(|n| n.clone()).ok();
    let needles = match snapshot {
        Some(n) => n,
        None => {
            conn.disconnect().await;
            return ExecOutcome::failed(Status::NotStarted, ErrorCode::Internal);
        }
    };
    let exec = tokio::select! {
        r = conn.exec_command(&req.command) => r,
        () = cancelled(cancel.clone()) => {
            conn.disconnect().await;
            // The request may already be on the wire.
            return ExecOutcome::new(Status::Cancelled);
        }
    };
    let mut exec = match exec {
        Ok(x) => x,
        Err(f) => {
            let status = if f.sent {
                Status::OutcomeUnknown
            } else {
                Status::NotStarted
            };
            conn.disconnect().await;
            return ExecOutcome::new(status);
        }
    };
    on_running();
    let mut capture = Capture::new(req.max_output);
    let mut scan_out = needles.scanner();
    let mut scan_err = needles.scanner();
    let mut exit = None;
    let mut signal = None;
    let deadline = tokio::time::sleep(req.timeout);
    tokio::pin!(deadline);
    let cancel_fut = cancelled(cancel);
    tokio::pin!(cancel_fut);
    let mut end: Option<Status> = None;
    // The output ceiling closed the channel under a running command.
    let mut ceiling = false;
    let shorten = |d: std::pin::Pin<&mut tokio::time::Sleep>| {
        let grace = Instant::now() + EXIT_GRACE;
        if grace < d.deadline() {
            d.reset(grace);
        }
    };
    loop {
        tokio::select! {
            ev = exec.recv() => match ev {
                Some(ChannelEvent::Data(d)) => {
                    scan_out.feed(&d);
                    if capture.push(Stream::Stdout, &d) == Drain::Close { ceiling = true; break; }
                }
                Some(ChannelEvent::Stderr(d)) => {
                    scan_err.feed(&d);
                    if capture.push(Stream::Stderr, &d) == Drain::Close { ceiling = true; break; }
                }
                Some(ChannelEvent::ExitStatus(c)) => {
                    exit = Some(c);
                    shorten(deadline.as_mut());
                }
                Some(ChannelEvent::ExitSignal { signal: s, .. }) => {
                    signal = Some(s);
                    shorten(deadline.as_mut());
                }
                Some(ChannelEvent::Eof) => {}
                None => break,
            },
            () = &mut deadline => { end = Some(Status::TimedOut); break; }
            () = &mut cancel_fut => { end = Some(Status::Cancelled); break; }
        }
    }
    let withheld = scan_out.hit() || scan_err.hit();
    let known = exit.is_some() || signal.is_some();
    if ceiling && !known {
        end = Some(Status::OutcomeUnknown);
    }
    if end.is_some() && known {
        // The command ended; only the channel stayed open.
        end = None;
    }
    if end.is_none() && !known {
        let _ = tokio::time::timeout(Duration::from_millis(500), conn.closed()).await;
    }
    let status = match end {
        Some(s) => s,
        None if known => Status::Completed,
        None if conn.is_closed() => Status::OutcomeUnknown,
        None => Status::Completed,
    };
    drop(exec);
    conn.disconnect().await;
    let mut o = ExecOutcome::new(if withheld { Status::Withheld } else { status });
    if ceiling && !known && !withheld {
        o.error = Some(ErrorCode::Limit);
    }
    // Same as Run on N hosts: a channel that closed without an exit status on a live connection is "completed" with
    // no exit code (review S6 compared both).
    if !withheld {
        o.exit_code = exit.map(|c| i32::try_from(c).unwrap_or(i32::MAX));
        o.exit_signal = signal;
        o.output = Some(capture.finish());
    }
    o
}
