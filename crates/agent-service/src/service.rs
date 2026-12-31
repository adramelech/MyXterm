//! The request lifecycle (design 6–8, review R2-M6, R2-M8 to R2-M12, step-2 review M1–M7).
//!
//! Every tool call is checked here, whatever the bridge checked: per-run permission, pairing, pause, rate, grant,
//! class and pins, queue limits, the known-secret tripwire on the command text (against every secret released in this
//! run of the app). A request record is written to the audit log before the card is shown; an approval record before
//! anything is sent; each stored-secret release has its own record. Approvals come only from the human through
//! [`Service::decide`] on a card the UI reported presented ([`Service::card_presented`]), or from an exact-repeat
//! window the human opened. Each request belongs to the bridge connection that sent it and is withdrawn when that
//! connection goes away. Every phase change happens in one critical section of the state lock.

use crate::connect::{self, Release, ReleaseHook, Releaser, SecretUse, Secrets, SpecError};
use crate::exec::{self, ExecRequest, HopCredential, SignIn};
use crate::script_file::{ReadError, ScriptFile};
use myxterm_agent_policy::EnvClass;
use myxterm_agent_policy::approval::{
    Arming, ConnectionId, FileBinding, NotArmed, RejectionCounter, RepeatKey, RepeatWindows,
    TokenBucket, VelocityBrake,
};
use myxterm_agent_policy::audit::{
    AuditWriter, CheckRecorded, Decision, DecisionRecorded, RequestRecorded,
};
use myxterm_agent_policy::grants::{
    Grant, GrantError, Grants, HopPin, MAX_AGENT_NOTES, PinChange, PinCheck, ProfilePin, check_pin,
};
use myxterm_agent_policy::rules::{limits, rules};
use myxterm_agent_policy::script::{ScriptUse, classify};
use myxterm_agent_policy::text::{sanitise_line, sanitise_notes};

/// Bytes of notes for agents in one `list_profiles` page.
const NOTES_PAGE_BYTES: usize = 16 * 1024;
use myxterm_agent_policy::tripwire::Needles;
use myxterm_mcp::tools::ToolCall;
use myxterm_mcp::wire::{ErrorCode, HostInfo, ProfileInfo, Status, StreamOut, ToolResult};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;
use tokio::runtime::Handle;
use tokio::sync::{oneshot, watch};
use tokio::time::Instant;

/// A profile as the app's one resolver sees it now (review R2-M3).
#[derive(Debug, Clone)]
pub struct LiveProfile {
    /// Resolved and defaulted, host keys empty.
    pub pin: ProfilePin,
    pub class: EnvClass,
    pub folder: Vec<String>,
}

/// The app's profiles. The service resolves nothing itself.
pub trait Profiles: Send + Sync + 'static {
    /// Called on runtime worker threads: must not block (no file, keychain or resolver I/O; answer from the app's
    /// already resolved profile list).
    fn live(&self, profile_id: &str) -> Option<LiveProfile>;
}

/// A stored secret the approved command will send (review M6, R2-M5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardRelease {
    /// `user@host:port` of the hop.
    pub destination: String,
    /// The saved credential's id (the UI shows its label and the id).
    pub credential: String,
    pub used_for: SecretUse,
    /// The hop's port is not 22 and the human allowed it in the grant: drawn in the warning style (step-3 review M5).
    pub other_port: bool,
}

/// A pinned host key as the card shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardKey {
    /// `user@host:port` of the hop.
    pub hop: String,
    /// `SHA256:…`, as `ssh-keygen -l` prints it; the stored text if it does not parse.
    pub fingerprint: String,
}

/// What the UI shows on an approval card. Everything comes from the request's own pin snapshot. The command is the
/// exact text that will be sent.
#[derive(Debug, Clone)]
pub struct ApprovalCard {
    pub request_id: String,
    /// The render token: [`Service::card_presented`] and [`Service::decide`] name it (review R2-M12).
    pub render: u64,
    pub client: String,
    pub grant: String,
    pub profile_id: String,
    pub profile_name: String,
    pub class: EnvClass,
    /// `user@host:port`, and the jump hosts, always shown to the human.
    pub destination: String,
    pub via: Vec<String>,
    /// The proxy in front of the first hop (`socks5 host:port`).
    pub proxy: Option<String>,
    /// The ProxyCommand, one sanitised argument each.
    pub proxy_command: Vec<String>,
    /// Saved passwords MyXterm may send for this command (each only on its own prompt, under the exact-scope rule).
    pub releases: Vec<CardRelease>,
    /// Legacy algorithms switched on, as `user@host:port: sha1_kex` (review R2-S12).
    pub legacy: Vec<String>,
    /// The key each hop must present, in hop order: the connection is refused otherwise (step-3 review S1).
    pub host_keys: Vec<CardKey>,
    /// When the grant ends.
    pub grant_expires: Option<jiff::Timestamp>,
    /// How often the human approved this exact command for this grant and profile in this run.
    pub times_approved: u32,
    /// Approvals by the human in the last minutes (the velocity brake's count).
    pub recent_approvals: u32,
    pub command: String,
    /// The agent's stated reason, sanitised; unverified.
    pub reason: Option<String>,
    /// What the agent says a good result looks like, sanitised; unverified, and never next to MyXterm's own facts.
    pub expected: Option<String>,
    /// The file on the host the command runs, as far as its text says.
    pub file: CardFile,
    /// Never approved before for this grant and profile (the new-command marker).
    pub new_command: bool,
    /// The human may open an exact-repeat window (LAB and STG).
    pub repeat_allowed: bool,
    /// The approve control must not work sooner than this after the card is presented (review R2-M12).
    pub armed_after: Duration,
}

/// What the card says about the file the command runs (design MCP_SCRIPT_FILES 8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardFile {
    /// Nothing recognised. The card says nothing: it is not a statement that no file is run.
    NotDetected,
    /// It seems to run a file and MyXterm can't tell which: no check, no repeat window.
    Unclear,
    File {
        /// As written in the command, joined with its `cd`.
        path: String,
        state: FileCheck,
        /// When MyXterm last refused a run of this file because it had changed, until one goes ahead again.
        refused: Option<jiff::Timestamp>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileCheck {
    NotChecked,
    /// MyXterm is signing in and reading.
    Checking,
    Checked(Box<CheckedFile>),
    Failed(ReadError),
}

/// MyXterm's own facts about the file. The real path and the bytes are the host's: drawn as untrusted text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedFile {
    pub file: ScriptFile,
    pub at: jiff::Timestamp,
    pub compared: Compared,
}

/// Against the last time the human checked this file for this grant and profile since MyXterm started. What a run read
/// is never the baseline: the human didn't see it (code review R2 M1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Compared {
    First,
    Same {
        at: jiff::Timestamp,
    },
    Changed {
        at: jiff::Timestamp,
        old: FileBinding,
    },
}

/// Why the human should look.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PauseReason {
    /// A known secret appeared in a command or its output.
    KnownSecret,
    /// Too many rejections in a short time.
    Rejections,
    /// The agent withdrew too many cards the human was looking at (step-3 review M3).
    Withdrawals,
    ByUser,
}

impl PauseReason {
    /// Its name in the audit log.
    pub fn key(&self) -> &'static str {
        match self {
            PauseReason::KnownSecret => "known_secret",
            PauseReason::Rejections => "rejections",
            PauseReason::Withdrawals => "withdrawals",
            PauseReason::ByUser => "by_user",
        }
    }
}

/// Service → UI.
#[derive(Debug, Clone)]
pub enum Event {
    Approval(Box<ApprovalCard>),
    /// A waiting card has a new render: its file is being read, or was read.
    CardChanged(Box<ApprovalCard>),
    /// An approved command was not sent: its file is not the one that was checked, or the one its repeat window was
    /// opened for (`window`; that window ended).
    FileChanged {
        request_id: String,
        client: String,
        profile_id: String,
        /// A window's run never had a card, so the UI hears of its command here.
        command: String,
        path: String,
        window: bool,
    },
    /// "Approve and allow again" opened no window: MyXterm could not read the file.
    NoRepeatWindow {
        request_id: String,
        client: String,
        path: String,
        why: ReadError,
    },
    /// The card's request ended (approved, rejected, withdrawn, expired): remove the card.
    RequestEnded {
        request_id: String,
    },
    ClientPaused {
        client: String,
        reason: PauseReason,
    },
    GrantSuspended {
        grant: String,
        profile_id: String,
        changes: Vec<PinChange>,
        /// Caused by a host-key mismatch on the wire: never cleared by Confirm (review R2-M4).
        host_key: bool,
    },
    /// The audit log could not be written: the service stopped.
    AuditFailed,
    /// Notes for agents of (grant, profile) were withheld: they hold a known secret (Fable 3d-2 Q8, review 3e S5).
    NotesWithheld {
        grant: String,
        profile_id: String,
    },
}

/// The human's answer on a card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserDecision {
    Approve {
        /// Also allow the exact same command again for this long (LAB and STG; one of the fixed lengths).
        repeat: Option<Duration>,
    },
    Reject {
        note: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecideError {
    UnknownRequest,
    NotPending,
    /// Not presented now, or too soon after it was presented.
    NotArmed,
    /// The decision was made on an older render of the card.
    StaleRender,
    RepeatNotAllowed,
    /// Another command of the same agent connection is running; the card stays.
    Busy,
    /// The command names no file MyXterm could check.
    NoFile,
    /// Too many checks in a short time; the card stays.
    TooManyChecks,
    /// The client, grant or profile changed since the card was shown; the request was withdrawn with this reason.
    NoLongerAllowed(ErrorCode),
}

/// The service's state for the app's plate, read on every frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ServiceStatus {
    /// Allowed this run, not stopped.
    pub allowed: bool,
    /// The audit log failed: restart the app.
    pub stopped: bool,
    /// Stop all agents: a new review serves again.
    pub stopped_by_user: bool,
    pub suspended: usize,
    pub paused: usize,
    pub known_secret_pause: bool,
}

/// What the start-up review shows (step-3 review M6): the human allows exactly this, named by its digest.
#[derive(Debug, Clone)]
pub struct Review {
    /// Paired client ids, sorted.
    pub clients: Vec<String>,
    pub grants: Grants,
    /// (grant, profile, caused by a host key), sorted.
    pub suspended: Vec<(String, String, bool)>,
    pub digest: [u8; 32],
}

/// The clients, grants or suspensions changed after the review was shown: show it again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewChanged;

/// Fixed settings.
#[derive(Debug, Clone)]
pub struct Config {
    /// known_hosts files, consulted only to refuse.
    pub known_hosts: Vec<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// The request record is being written; no card yet.
    Recording,
    Pending,
    /// The human clicked "Check the file": MyXterm signs in and reads it. Still undecided; the agent sees a pending
    /// request. Leaves only to Pending with a new render, or to an end (design MCP_SCRIPT_FILES 4).
    Checking,
    /// A rejection is being recorded.
    Deciding,
    Connecting,
    Running,
    Done,
}

struct Request {
    id: String,
    client: String,
    conn: ConnectionId,
    grant: String,
    profile: ProfilePin,
    class: EnvClass,
    command: String,
    timeout: Duration,
    max_output: usize,
    show_address: bool,
    phase: Phase,
    result: Option<ToolResult>,
    token: Option<RequestRecorded>,
    arming: Arming,
    fetched_at: Option<Instant>,
    finished_at: Option<Instant>,
    cancel: watch::Sender<bool>,
    changed: watch::Sender<u64>,
    /// The calling bridge's progress notifications, kept until the request starts or ends.
    progress: Option<Progress>,
    /// The UI reports the card presented now.
    seen: bool,
    /// When an unanswered card expires (set when the card is shown; addendum 7.1, S1).
    expires_at: Option<Instant>,
    script: ScriptUse,
    /// The card as last shown, while the request waits.
    card: Option<Box<ApprovalCard>>,
    /// The file the human checked, or the one the window was opened for: the run is sent only while it is the same.
    expect: Option<FileBinding>,
    /// The window that allowed this run.
    window: Option<u64>,
    /// "Allow again" for this long: the window opens once the command was sent.
    repeat: Option<Duration>,
    /// What this run read right before the command.
    read: Option<FileBinding>,
}

/// (grant, profile, the file's path as the command writes it).
type FileKey = (String, String, String);

/// When the human last checked a file, and what it was.
struct SeenFile {
    binding: FileBinding,
    at: jiff::Timestamp,
}

type Progress = Arc<dyn Fn(Status) + Send + Sync>;

#[derive(Default)]
struct State {
    allowed_this_run: bool,
    /// The human stopped all agents; serving again needs a new review (step-3 review M10).
    stopped_by_user: bool,
    stopped: bool,
    stop_ran: bool,
    clients: HashSet<String>,
    paused: HashMap<String, PauseReason>,
    grants: Grants,
    /// (grant, profile) → caused by a host key.
    suspended: HashMap<(String, String), bool>,
    requests: HashMap<String, Request>,
    windows: RepeatWindows,
    velocity: VelocityBrake,
    rejections: HashMap<String, RejectionCounter>,
    buckets: HashMap<String, TokenBucket>,
    /// Hashes of (grant, profile, command) the human approved before, with how often.
    approved_before: HashMap<[u8; 32], u32>,
    /// Per client: when its agent withdrew a card the human was looking at.
    withdrawn_seen: HashMap<String, VecDeque<Instant>>,
    /// The human's last check of each path as written, for the card's comparison line.
    files_seen: HashMap<FileKey, SeenFile>,
    /// When a run was refused because its file had changed; gone once a run of it goes ahead.
    files_refused: HashMap<FileKey, jiff::Timestamp>,
    /// (grant, profile) where reading a file can't work: runs don't try again.
    no_sftp: HashSet<(String, String)>,
    /// Per client: the human's "Check the file" clicks.
    checks: HashMap<String, VecDeque<Instant>>,
    /// (grant, profile) whose notes for agents were withheld because they hold a known secret (Fable 3d-2 Q8); the
    /// Agents page flags the row. The agent sees no difference.
    notes_withheld: HashSet<(String, String)>,
    next_request: u64,
}

/// The agent service of one app instance (the holder of the owner lock).
pub struct Service {
    inner: Arc<Inner>,
}

struct Inner {
    config: Config,
    state: Mutex<State>,
    /// Every secret released in this run of the app (review M3): checked against each command's text and output.
    needles: Arc<Mutex<Needles>>,
    profiles: Arc<dyn Profiles>,
    secrets: Arc<dyn Secrets>,
    audit: AuditWriter,
    events: Box<dyn Fn(Event) + Send + Sync>,
    rt: Handle,
    /// See [`Service::refuse_while`].
    refuse: OnceLock<Arc<AtomicBool>>,
}

/// A panic while the approval state was held stops the service (review R2-S10): nothing more is approved or started.
fn lock(m: &Mutex<State>) -> MutexGuard<'_, State> {
    m.lock().unwrap_or_else(|p| {
        let mut g = p.into_inner();
        g.stopped = true;
        g.windows.end_all();
        g
    })
}

fn err(code: ErrorCode) -> ToolResult {
    ToolResult::error(code)
}

fn sha256_hex(s: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(s.as_bytes()))
}

fn approval_key(grant: &str, profile: &str, command: &str) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    for part in [grant, profile, command] {
        h.update((part.len() as u64).to_le_bytes());
        h.update(part.as_bytes());
    }
    h.finalize().into()
}

fn fields(pairs: &[(&str, Value)]) -> Map<String, Value> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), v.clone()))
        .collect()
}

/// A `grant_created` record: what the grant pins, with no secret (credential ids, not passwords; public host keys).
fn grant_record(g: &Grant) -> Map<String, Value> {
    let profiles: Vec<Value> = g
        .profiles
        .iter()
        .map(|p| {
            serde_json::json!({
                "id": p.profile_id,
                "name": sanitise_line(&p.name, 200),
                "class": p.class,
                "hops": p.hops().map(hop_text).collect::<Vec<_>>(),
                "host_keys": p.hops().map(|h| h.host_key.clone()).collect::<Vec<_>>(),
                "password_to_port": p.hops().filter(|h| h.password_to_port).map(hop_text).collect::<Vec<_>>(),
                "proxy": p.proxy.as_ref().map(|x| format!("{} {}:{}", x.kind, x.host, x.port)),
                "proxy_command": p.proxy_command,
            })
        })
        .collect();
    // The whole grant, every pin field included (credential ids, identity files, agent source, methods, legacy
    // switches), bound by one hash of its serialised form (step-3d-2 recheck R-S1).
    let whole = serde_json::to_string(g).unwrap_or_default();
    fields(&[
        ("grant", g.id.as_str().into()),
        ("grant_sha256", sha256_hex(&whole).into()),
        ("client", g.client.as_str().into()),
        ("expires", g.expires.as_str().into()),
        ("show_addresses", g.show_addresses.into()),
        ("profiles", Value::Array(profiles)),
    ])
}

fn hop_text(h: &HopPin) -> String {
    format!("{}@{}:{}", h.user, h.host, h.port)
}

fn destination(pin: &ProfilePin) -> (String, Vec<String>) {
    (
        hop_text(&pin.target),
        pin.jumps.iter().map(hop_text).collect(),
    )
}

fn legacy_names(h: &HopPin) -> Vec<&'static str> {
    let l = &h.legacy;
    [
        (l.sha1_kex, "sha1_kex"),
        (l.group1_kex, "group1_kex"),
        (l.ssh_rsa_host_key, "ssh_rsa_host_key"),
        (l.cbc_ciphers, "cbc_ciphers"),
        (l.hmac_sha1, "hmac_sha1"),
        (l.rsa_sha1_user_sig, "rsa_sha1_user_sig"),
    ]
    .into_iter()
    .filter_map(|(on, n)| on.then_some(n))
    .collect()
}

/// Unguessable where the OS gives randomness; unique within the run either way (`n` is the request number).
fn new_request_id(n: u64) -> String {
    let mut b = [0u8; 8];
    match getrandom::fill(&mut b) {
        Ok(()) => format!("r-{}", hex::encode(b)),
        Err(_) => format!("r-{n:x}"),
    }
}

/// Moves a request in one of `from` to Done with the result `make` builds. False if it was in another phase.
fn finish_locked(
    st: &mut State,
    request_id: &str,
    from: &[Phase],
    make: impl FnOnce(&Request) -> ToolResult,
) -> bool {
    let Some(r) = st.requests.get_mut(request_id) else {
        return false;
    };
    if !from.contains(&r.phase) {
        return false;
    }
    let mut t = make(r);
    if let Some(h) = &mut t.host {
        if !r.show_address {
            h.address = None;
        }
    } else {
        t.host = Some(HostInfo {
            profile_id: r.profile.profile_id.clone(),
            name: sanitise_line(&r.profile.name, 120),
            environment: r.class.as_str().into(),
            address: r.show_address.then(|| destination(&r.profile).0),
        });
    }
    r.result = Some(t);
    r.phase = Phase::Done;
    r.progress = None;
    r.token = None;
    r.card = None;
    r.repeat = None;
    r.finished_at = Some(Instant::now());
    r.changed.send_modify(|n| *n += 1);
    let client = r.client.clone();
    prune(st, &client);
    true
}

fn status_result(status: Status, error: Option<ErrorCode>) -> impl FnOnce(&Request) -> ToolResult {
    move |r| {
        let mut t = ToolResult::status(status);
        t.error = error;
        t.request_id = Some(r.id.clone());
        t
    }
}

/// Whether another request of `conn` is connecting or running (one at a time per connection, review R2-M8).
fn conn_busy(st: &State, conn: ConnectionId, except: &str) -> bool {
    st.requests.values().any(|r| {
        r.id != except
            && r.conn == conn
            && matches!(
                r.phase,
                Phase::Checking | Phase::Connecting | Phase::Running
            )
    })
}

/// Ends the windows of a profile, and the ones its approved runs were about to open.
fn end_profile_windows(st: &mut State, profile_id: &str) {
    st.windows.end_profile(profile_id);
    for r in st.requests.values_mut() {
        if r.profile.profile_id == profile_id {
            r.repeat = None;
        }
    }
}

/// Inserts into a map that keeps the newest [`limits::SCRIPTS_REMEMBERED`] entries.
fn remember<V>(
    map: &mut HashMap<FileKey, V>,
    key: FileKey,
    value: V,
    at: impl Fn(&V) -> jiff::Timestamp,
) {
    if !map.contains_key(&key)
        && map.len() >= limits::SCRIPTS_REMEMBERED
        && let Some(oldest) = map
            .iter()
            .min_by_key(|(_, v)| at(v))
            .map(|(k, _)| k.clone())
    {
        map.remove(&oldest);
    }
    map.insert(key, value);
}

/// Remembers what the human's check read and says how it compares with their check before. The same path that leads to
/// another file now is a change; else the file's real path counts, however the command writes it.
fn compare_check(
    st: &mut State,
    key: FileKey,
    binding: &FileBinding,
    at: jiff::Timestamp,
) -> Compared {
    let elsewhere = st
        .files_seen
        .get(&key)
        .filter(|s| s.binding.real_path != binding.real_path);
    let before = elsewhere.or_else(|| {
        st.files_seen
            .iter()
            .filter(|(k, s)| {
                (&k.0, &k.1) == (&key.0, &key.1) && s.binding.real_path == binding.real_path
            })
            .map(|(_, s)| s)
            .max_by_key(|s| s.at)
    });
    let compared = match before {
        None => Compared::First,
        Some(old) if old.binding.same_as(binding) => Compared::Same { at: old.at },
        Some(old) => Compared::Changed {
            at: old.at,
            old: old.binding.clone(),
        },
    };
    let new = SeenFile {
        binding: binding.clone(),
        at,
    };
    remember(&mut st.files_seen, key, new, |s| s.at);
    compared
}

/// A reading as audit fields. The path is the host's text: sanitised.
fn file_fields(read: &Result<ScriptFile, ReadError>, f: &mut Map<String, Value>) {
    match read {
        Ok(file) => {
            f.insert("result".into(), "read".into());
            f.insert(
                "real_path".into(),
                sanitise_line(&file.binding.real_path, PATH_SHOWN).into(),
            );
            f.insert("sha256".into(), hex::encode(file.binding.sha256).into());
            f.insert("size".into(), file.binding.size.into());
        }
        Err(e) => {
            f.insert("result".into(), e.key().into());
        }
    }
}

/// Characters of a host's path kept in the audit log.
const PATH_SHOWN: usize = 400;

/// Everything that allowed the request when it was submitted still holds (review S3).
fn still_allowed(st: &State, r: &Request) -> Result<(), ErrorCode> {
    if st.stopped {
        return Err(ErrorCode::AuditUnavailable);
    }
    if st.stopped_by_user {
        return Err(ErrorCode::AgentsOff);
    }
    if !st.clients.contains(&r.client) {
        return Err(ErrorCode::Revoked);
    }
    if st.paused.contains_key(&r.client) {
        return Err(ErrorCode::ClientPaused);
    }
    let Some(g) = st.grants.get(&r.grant) else {
        return Err(ErrorCode::NotGranted);
    };
    if g.client != r.client || !g.profiles.contains(&r.profile) {
        return Err(ErrorCode::NotGranted);
    }
    if g.is_expired(jiff::Timestamp::now()) {
        return Err(ErrorCode::GrantExpired);
    }
    if st
        .suspended
        .contains_key(&(r.grant.clone(), r.profile.profile_id.clone()))
    {
        return Err(ErrorCode::GrantSuspended);
    }
    Ok(())
}

/// Pending (or a window) → Connecting: takes the request token and the progress callback.
fn start_locked(st: &mut State, request_id: &str) -> Option<(RequestRecorded, Progress)> {
    let r = st.requests.get_mut(request_id)?;
    let token = r.token.take()?;
    r.phase = Phase::Connecting;
    r.card = None;
    let progress = r.progress.take().unwrap_or_else(|| Arc::new(|_| {}));
    Some((token, progress))
}

fn spec_error_code(e: &SpecError) -> ErrorCode {
    match e {
        SpecError::ProxySignInNeeded => ErrorCode::SignInNeeded,
        SpecError::BadHostKey { .. } | SpecError::BadProxy => ErrorCode::Internal,
    }
}

fn review_of(st: &State) -> Review {
    use sha2::{Digest, Sha256};
    let mut clients: Vec<String> = st.clients.iter().cloned().collect();
    clients.sort();
    let mut suspended: Vec<(String, String, bool)> = st
        .suspended
        .iter()
        .map(|((g, p), k)| (g.clone(), p.clone(), *k))
        .collect();
    suspended.sort();
    let mut h = Sha256::new();
    let mut part = |b: &[u8]| {
        h.update((b.len() as u64).to_le_bytes());
        h.update(b);
    };
    for c in &clients {
        part(c.as_bytes());
    }
    part(b"grants");
    part(st.grants.to_toml().as_bytes());
    for (g, p, k) in &suspended {
        part(g.as_bytes());
        part(p.as_bytes());
        part(&[u8::from(*k)]);
    }
    Review {
        clients,
        grants: st.grants.clone(),
        suspended,
        digest: h.finalize().into(),
    }
}

impl Service {
    /// `events` is called from service threads; it must not block (post to the UI thread).
    pub fn new(
        config: Config,
        grants: Grants,
        profiles: Arc<dyn Profiles>,
        secrets: Arc<dyn Secrets>,
        audit: AuditWriter,
        events: impl Fn(Event) + Send + Sync + 'static,
        rt: Handle,
    ) -> Service {
        Service {
            inner: Arc::new(Inner {
                config,
                state: Mutex::new(State {
                    grants,
                    ..State::default()
                }),
                needles: Arc::default(),
                profiles,
                secrets,
                audit,
                events: Box::new(events),
                rt,
                refuse: OnceLock::new(),
            }),
        }
    }

    /// While this is `true` every call is refused, also the question how an earlier one went: a guest who controls this
    /// computer through the shared screen can type into the agent program, or read its token from its settings (code
    /// review of SRV-102, C3). Set by the app before that guest can press anything. Once for a service.
    pub fn refuse_while(&self, flag: Arc<AtomicBool>) {
        let _ = self.inner.refuse.set(flag);
    }

    /// What the start-up review shows now, with its digest.
    pub fn review(&self) -> Review {
        review_of(&lock(&self.inner.state))
    }

    /// The human allowed agents for this run of the app after seeing the review named by `digest` (review R2-M11,
    /// step-3 review M6). Until then every tool answers `review_needed`. Refused when the clients, grants or
    /// suspensions changed since. Also serves again after [`Service::stop_all`].
    pub fn allow_this_run(&self, digest: &[u8; 32]) -> Result<(), ReviewChanged> {
        {
            let mut st = lock(&self.inner.state);
            if review_of(&st).digest != *digest {
                return Err(ReviewChanged);
            }
            st.allowed_this_run = true;
            st.stopped_by_user = false;
        }
        self.inner.record_or_stop(
            "agents_allowed",
            fields(&[("review", hex::encode(digest).into())]),
        );
        Ok(())
    }

    /// Whether the human allowed agents for this run (and did not stop them since).
    pub fn is_allowed(&self) -> bool {
        let st = lock(&self.inner.state);
        st.allowed_this_run && !st.stopped_by_user && !st.stopped
    }

    /// "Stop all agents" (design 7.8, step-3 review M10): every waiting card is withdrawn, every running command
    /// cancelled, every repeat window ends, and every tool answers `agents_off` until the human allows a new review.
    /// Paused clients, counters and known secrets are kept.
    pub fn stop_all(&self) {
        let ids: Vec<String> = {
            let mut st = lock(&self.inner.state);
            st.stopped_by_user = true;
            st.allowed_this_run = false;
            st.windows.end_all();
            st.requests
                .values()
                .filter(|r| r.phase != Phase::Done)
                .map(|r| r.id.clone())
                .collect()
        };
        for id in ids {
            self.inner
                .withdraw(&id, Status::Cancelled, Some(ErrorCode::AgentsOff), true);
        }
        self.inner.record_or_stop("agents_stopped", Map::new());
    }

    /// What the app's plate shows, under one lock and without allocating: it is read on every frame (step-3d review
    /// M4).
    pub fn status(&self) -> ServiceStatus {
        let st = lock(&self.inner.state);
        ServiceStatus {
            allowed: st.allowed_this_run && !st.stopped_by_user && !st.stopped,
            stopped: st.stopped,
            stopped_by_user: st.stopped_by_user,
            suspended: st.suspended.len(),
            paused: st.paused.len(),
            known_secret_pause: st.paused.values().any(|r| *r == PauseReason::KnownSecret),
        }
    }

    /// Compares every granted profile with its live profile now and suspends what changed, so the start-up review
    /// lists suspensions before anything is allowed (step-3d review S10). Same rule as at run time.
    pub fn recheck_pins(&self) {
        let pins: Vec<(String, ProfilePin)> = {
            let st = lock(&self.inner.state);
            st.grants
                .list()
                .iter()
                .flat_map(|g| g.profiles.iter().map(|p| (g.id.clone(), p.clone())))
                .filter(|(g, p)| {
                    !st.suspended
                        .contains_key(&(g.clone(), p.profile_id.clone()))
                })
                .collect()
        };
        for (grant, pin) in pins {
            let Some(live) = self.inner.profiles.live(&pin.profile_id) else {
                continue;
            };
            if let PinCheck::Suspend(changes) = check_pin(&pin, &live.pin, live.class) {
                self.inner.suspend(&grant, &pin.profile_id, changes, false);
            }
        }
    }

    /// At quit: waits, at most `limit`, until every audit record submitted so far is on disk. False if it was not.
    pub fn flush_audit(&self, limit: std::time::Duration) -> bool {
        let (tx, rx) = std::sync::mpsc::channel();
        self.inner.audit.flush_head(move |r| {
            let _ = tx.send(r.is_ok());
        });
        rx.recv_timeout(limit).unwrap_or(false)
    }

    /// Stopped by the human ([`Service::stop_all`]).
    pub fn is_stopped_by_user(&self) -> bool {
        lock(&self.inner.state).stopped_by_user
    }

    /// The clients paused now, and why.
    pub fn paused_clients(&self) -> Vec<(String, PauseReason)> {
        let st = lock(&self.inner.state);
        let mut v: Vec<_> = st
            .paused
            .iter()
            .map(|(c, r)| (c.clone(), r.clone()))
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }

    /// Stopped (audit failure, or a panic while the approval state was held): restart the app.
    pub fn is_stopped(&self) -> bool {
        lock(&self.inner.state).stopped
    }

    pub fn pair_client(&self, client: &str) {
        lock(&self.inner.state).clients.insert(client.to_string());
    }

    /// Whether `text` holds a secret released in this run or a private-key marker (fails closed): the grant editor
    /// refuses notes for agents that do (Fable 3d-2 Q8).
    pub fn holds_known_secret(&self, text: &str) -> bool {
        self.inner.known_secret_in(text)
    }

    /// (grant, profile) whose notes for agents were withheld in this run (they hold a known secret).
    pub fn notes_withheld(&self) -> HashSet<(String, String)> {
        let mut st = lock(&self.inner.state);
        // Revoked or replaced grants drop out (review 3e S5).
        let live: HashSet<String> = st.grants.list().iter().map(|g| g.id.clone()).collect();
        st.notes_withheld.retain(|(g, _)| live.contains(g));
        st.notes_withheld.clone()
    }

    /// Requests of every client that have not ended, for the quit guard (review 3e S10): (waiting for a decision or
    /// being recorded, connecting or running).
    pub fn open_requests(&self) -> (usize, usize) {
        let st = lock(&self.inner.state);
        let mut out = (0, 0);
        for r in st.requests.values() {
            match r.phase {
                Phase::Done => {}
                Phase::Connecting | Phase::Running => out.1 += 1,
                _ => out.0 += 1,
            }
        }
        out
    }

    /// Whether `client` has a request that has not ended: waiting for the human, or approved and running.
    pub fn busy(&self, client: &str) -> bool {
        lock(&self.inner.state)
            .requests
            .values()
            .any(|r| r.client == client && r.phase != Phase::Done)
    }

    pub fn is_paired(&self, client: &str) -> bool {
        lock(&self.inner.state).clients.contains(client)
    }

    /// Pauses a client: its waiting cards are withdrawn and its repeat windows end; a running command finishes.
    pub fn pause_client(&self, client: &str) {
        self.inner.pause(client, PauseReason::ByUser);
    }

    pub fn resume_client(&self, client: &str) {
        if lock(&self.inner.state).paused.remove(client).is_some() {
            self.inner
                .record_or_stop("client_resumed", fields(&[("client", client.into())]));
        }
    }

    /// The human added a client on the Agents page: paired and audited (design 12). Loading the clients file at
    /// start uses [`Service::pair_client`], which records nothing.
    pub fn add_client(&self, client: &str) {
        self.pair_client(client);
        self.inner
            .record_or_stop("client_paired", fields(&[("client", client.into())]));
    }

    /// The human removed a client: [`Service::revoke_client`], audited with the grants that went with it.
    pub fn remove_client(&self, client: &str) {
        let grants: Vec<Value> = lock(&self.inner.state)
            .grants
            .list()
            .iter()
            .filter(|g| g.client == client)
            .map(|g| g.id.clone().into())
            .collect();
        self.revoke_client(client);
        self.inner.record_or_stop(
            "client_removed",
            fields(&[
                ("client", client.into()),
                ("grants_revoked", Value::Array(grants)),
            ]),
        );
    }

    /// The human created `grant` on the Agents page; `replaces` (the same client and profile) go in the same step.
    /// Audited with everything it pins (design 12).
    pub fn add_grant(&self, grant: Grant, replaces: &[String]) -> Result<(), GrantError> {
        let mut all = self.grants();
        for r in replaces {
            all.remove(r);
        }
        let record = grant_record(&grant);
        all.add(grant)?;
        self.set_grants(all);
        for r in replaces {
            self.inner.record_or_stop(
                "grant_revoked",
                fields(&[("grant", r.as_str().into()), ("why", "replaced".into())]),
            );
        }
        self.inner.record_or_stop("grant_created", record);
        Ok(())
    }

    /// The human revoked a grant on the Agents page. False if there was no such grant.
    pub fn revoke_grant(&self, id: &str) -> bool {
        let mut all = self.grants();
        let Some(g) = all.remove(id) else {
            return false;
        };
        self.set_grants(all);
        self.inner.record_or_stop(
            "grant_revoked",
            fields(&[
                ("grant", id.into()),
                ("client", g.client.into()),
                ("why", "by_user".into()),
            ]),
        );
        true
    }

    /// Revokes a client: its grants go, every request of it ends at once.
    pub fn revoke_client(&self, client: &str) {
        let ids: Vec<String> = {
            let mut st = lock(&self.inner.state);
            st.clients.remove(client);
            st.grants.remove_client(client);
            st.windows.end_client(client);
            st.requests
                .values()
                .filter(|r| r.client == client)
                .map(|r| r.id.clone())
                .collect()
        };
        for id in ids {
            self.inner
                .withdraw(&id, Status::Cancelled, Some(ErrorCode::Revoked), true);
        }
    }

    /// The saved session leads elsewhere from now on, because the user said so (TEAM-001): what waits for it or runs at the
    /// old place ends at once.
    pub fn end_profile(&self, profile_id: &str) {
        let ids: Vec<String> = {
            let mut st = lock(&self.inner.state);
            end_profile_windows(&mut st, profile_id);
            (st.requests.values())
                .filter(|r| r.profile.profile_id == profile_id)
                .map(|r| r.id.clone())
                .collect()
        };
        for id in ids {
            (self.inner).withdraw(&id, Status::Cancelled, Some(ErrorCode::NotGrantable), true);
        }
    }

    /// The grants as they are now (for saving and for the Agents page).
    pub fn grants(&self) -> Grants {
        lock(&self.inner.state).grants.clone()
    }

    /// Replaces the grants (after the human edited them). For every grant removed or changed, its repeat windows end
    /// and its waiting cards are withdrawn (review S3).
    pub fn set_grants(&self, grants: Grants) {
        let ids: Vec<String> = {
            let mut st = lock(&self.inner.state);
            let mut touched = HashSet::new();
            for g in st.grants.list().to_vec() {
                match grants.get(&g.id) {
                    Some(n) if *n == g => {}
                    Some(_) => {
                        touched.insert(g.id.clone());
                    }
                    None => {
                        touched.insert(g.id.clone());
                        st.suspended.retain(|(grant, _), _| *grant != g.id);
                    }
                }
            }
            for g in &touched {
                st.windows.end_grant(g);
            }
            st.grants = grants;
            st.requests
                .values()
                .filter(|r| touched.contains(&r.grant))
                .map(|r| r.id.clone())
                .collect()
        };
        // Approved runs of a removed or changed grant are cancelled too (re-check R4).
        for id in ids {
            self.inner
                .withdraw(&id, Status::Cancelled, Some(ErrorCode::NotGranted), true);
        }
    }

    /// The human confirmed a suspended grant's changes: `repinned` (taken from the live profile after defaulting, with
    /// the host keys of a fresh human-verified connection) replaces the profile's pin and the suspension ends. A
    /// host-key suspension is never cleared here (review R2-M4).
    pub fn confirm_suspension(&self, grant: &str, profile_id: &str, repinned: ProfilePin) -> bool {
        // Review 3e S2: the invariants live here, not only in the page. The confirmed pin is the profile as it
        // resolves now (asked before taking the lock), and a host:port already pinned keeps its pinned key.
        let Some(live) = self.inner.profiles.live(profile_id) else {
            return false;
        };
        if !matches!(
            check_pin(&repinned, &live.pin, live.class),
            PinCheck::Unchanged | PinCheck::Stricter(_)
        ) {
            return false;
        }
        let mut st = lock(&self.inner.state);
        let key = (grant.to_string(), profile_id.to_string());
        if st.suspended.get(&key) != Some(&false) || repinned.profile_id != profile_id {
            return false;
        }
        let Some(mut g) = st.grants.get(grant).cloned() else {
            return false;
        };
        let Some(slot) = g.profiles.iter_mut().find(|p| p.profile_id == profile_id) else {
            return false;
        };
        let same_key = repinned.hops().all(|h| {
            slot.hops()
                .find(|o| o.host.eq_ignore_ascii_case(&h.host) && o.port == h.port)
                .is_none_or(|o| o.host_key == h.host_key)
        });
        if !same_key || repinned.notes != slot.notes {
            return false;
        }
        *slot = repinned;
        let old = st.grants.remove(grant);
        if st.grants.add(g).is_err() {
            if let Some(o) = old {
                let _ = st.grants.add(o);
            }
            return false;
        }
        st.suspended.remove(&key);
        st.windows.end_grant(grant);
        let record = st.grants.get(grant).map(grant_record);
        drop(st);
        if let Some(mut f) = record {
            f.insert("profile".into(), profile_id.into());
            self.inner.record_or_stop("grant_confirmed", f);
        }
        true
    }

    /// A bridge connection went away: its requests are withdrawn (running ones cancelled), its repeat windows end.
    pub fn end_connection(&self, conn: ConnectionId) {
        let ids: Vec<String> = {
            let mut st = lock(&self.inner.state);
            st.windows.end_connection(conn);
            st.requests
                .values()
                .filter(|r| r.conn == conn && r.phase != Phase::Done)
                .map(|r| r.id.clone())
                .collect()
        };
        for id in ids {
            self.inner.withdraw_by_agent(&id);
        }
    }

    /// The UI shows the card `render` of `request_id` (tab selected, window active, nothing covering it). Restarts the
    /// arming delay (review R2-M12).
    pub fn card_presented(&self, request_id: &str, render: u64) {
        if let Some(r) = lock(&self.inner.state).requests.get_mut(request_id) {
            r.arming.presented(render, Instant::now().into_std());
            r.seen = r.arming.render() == render;
        }
    }

    /// The card stopped being presented (tab switched, overlay, window inactive).
    pub fn card_hidden(&self, request_id: &str) {
        if let Some(r) = lock(&self.inner.state).requests.get_mut(request_id) {
            r.arming.hidden();
            r.seen = false;
        }
    }

    /// The human's answer on render `render` of a card.
    pub fn decide(
        &self,
        request_id: &str,
        render: u64,
        decision: UserDecision,
    ) -> Result<(), DecideError> {
        Inner::decide(&self.inner, request_id, render, decision)
    }

    /// The human's "Check the file" on render `render` of a card: MyXterm signs in, reads the file and disconnects; the
    /// card comes back with what it read. Nothing is run and nothing is approved.
    pub fn check_file(&self, request_id: &str, render: u64) -> Result<(), DecideError> {
        Inner::check_file(&self.inner, request_id, render)
    }

    /// The human opened the content of the file that was checked: recorded, so the log tells an approval after looking
    /// from one after a hash appeared (code review R2 S10).
    pub fn file_shown(&self, request_id: &str) {
        let f = {
            let st = lock(&self.inner.state);
            let Some(r) = st.requests.get(request_id) else {
                return;
            };
            let Some(b) = r.expect.as_ref() else { return };
            fields(&[
                ("request_id", r.id.clone().into()),
                ("client", r.client.clone().into()),
                ("grant", r.grant.clone().into()),
                ("profile", r.profile.profile_id.clone().into()),
                ("sha256", hex::encode(b.sha256).into()),
            ])
        };
        let inner = self.inner.clone();
        self.inner.rt.spawn(async move {
            if !inner.record("file_shown", f).await {
                inner.stop();
            }
        });
    }

    /// `cancel_command` on behalf of the bridge connection: the agent cancelled the MCP call that created
    /// `request_id` before it learned the id (review M5).
    pub fn cancel_request(&self, client: &str, request_id: &str) {
        let _ = self.inner.cancel(client, request_id);
    }

    /// One tool call from bridge connection `conn` of `client`. `progress` gets the request's phase changes;
    /// `on_request` gets the id of the request a `run_command` created (or joined) as soon as it exists.
    pub async fn call(
        &self,
        conn: ConnectionId,
        client: &str,
        call: ToolCall,
        progress: impl Fn(Status) + Send + Sync + 'static,
        on_request: impl FnOnce(&str) + Send + 'static,
    ) -> ToolResult {
        let kind = match &call {
            ToolCall::ListProfiles { .. } => 0,
            ToolCall::RunCommand { .. } => 1,
            ToolCall::CommandStatus { .. } | ToolCall::CancelCommand { .. } => 2,
        };
        let mut r = self
            .call_inner(conn, client, call, progress, on_request)
            .await;
        // Review 3b-3 M1: `ran` is set here, where the kind of call is known, never derived for a result that is not
        // a command's state. A run_command answer is a request's state or a refusal before anything was sent; a
        // follow-up's call-level refusal (agents off, review needed, bad arguments) says nothing about the command.
        r.ran = match kind {
            0 => None,
            1 => Some(r.ran.unwrap_or_else(|| r.status.ran(r.error))),
            _ if r.status == Status::Error && r.error != Some(ErrorCode::UnknownRequest) => None,
            _ => Some(r.ran.unwrap_or_else(|| r.status.ran(r.error))),
        };
        r
    }

    async fn call_inner(
        &self,
        conn: ConnectionId,
        client: &str,
        call: ToolCall,
        progress: impl Fn(Status) + Send + Sync + 'static,
        on_request: impl FnOnce(&str) + Send + 'static,
    ) -> ToolResult {
        if (self.inner.refuse.get()).is_some_and(|f| f.load(Ordering::SeqCst)) {
            return err(ErrorCode::ScreenShared);
        }
        // Status and cancel always work for a permitted, paired client: a pause or a used-up budget must not keep it
        // from stopping its own command or reading a result (review S4).
        let follow_up = matches!(
            call,
            ToolCall::CommandStatus { .. } | ToolCall::CancelCommand { .. }
        );
        {
            let mut st = lock(&self.inner.state);
            if st.stopped_by_user {
                return err(ErrorCode::AgentsOff);
            }
            if !st.allowed_this_run {
                return err(ErrorCode::ReviewNeeded);
            }
            if !st.clients.contains(client) {
                return err(ErrorCode::UnknownClient);
            }
            if !follow_up {
                if st.stopped {
                    return err(ErrorCode::AuditUnavailable);
                }
                if st.paused.contains_key(client) {
                    return err(ErrorCode::ClientPaused);
                }
                let now = Instant::now();
                let bucket = st
                    .buckets
                    .entry(client.to_string())
                    .or_insert_with(|| TokenBucket::per_minute(limits::REQUESTS_PER_MINUTE));
                if !bucket.take(now.into_std()) {
                    return err(ErrorCode::Limit);
                }
            }
        }
        // After the gates (step-3d review): before Allow every call, well-formed or not, gets the same answer.
        if call.validate().is_err() {
            return err(ErrorCode::InvalidArguments);
        }
        match call {
            ToolCall::ListProfiles {
                filter,
                limit,
                cursor,
            } => self
                .inner
                .list(client, filter.as_deref(), limit, cursor.as_deref()),
            ToolCall::RunCommand {
                profile_id,
                command,
                timeout_s,
                max_output_bytes,
                wait_s,
                reason,
                expected,
            } => {
                let r = Inner::submit(
                    &self.inner,
                    Submission {
                        conn,
                        client,
                        profile_id: &profile_id,
                        command,
                        timeout_s,
                        max_output_bytes,
                        reason,
                        expected,
                    },
                    Arc::new(progress),
                    Box::new(on_request),
                )
                .await;
                match r {
                    Ok(id) => self.inner.wait(client, &id, wait_s).await,
                    Err(e) => *e,
                }
            }
            ToolCall::CommandStatus { request_id, wait_s } => {
                self.inner.wait(client, &request_id, wait_s).await
            }
            ToolCall::CancelCommand { request_id } => self.inner.cancel(client, &request_id),
        }
    }
}

struct Submission<'a> {
    conn: ConnectionId,
    client: &'a str,
    profile_id: &'a str,
    command: String,
    timeout_s: u32,
    max_output_bytes: u32,
    reason: Option<String>,
    expected: Option<String>,
}

impl Inner {
    fn emit(&self, e: Event) {
        (self.events)(e);
    }

    /// Pauses `client`: waiting cards are withdrawn, repeat windows end (review S3).
    fn pause(&self, client: &str, reason: PauseReason) {
        let ids: Vec<String> = {
            let mut st = lock(&self.state);
            st.paused.insert(client.to_string(), reason.clone());
            st.windows.end_client(client);
            st.requests
                .values()
                .filter(|r| r.client == client)
                .map(|r| r.id.clone())
                .collect()
        };
        for id in ids {
            self.withdraw(&id, Status::Cancelled, Some(ErrorCode::ClientPaused), false);
        }
        // Nothing waits on this record; a failure shows at the next write, which stops the service.
        self.audit.record(
            "client_paused",
            fields(&[("client", client.into()), ("reason", reason.key().into())]),
            |_| {},
        );
        self.emit(Event::ClientPaused {
            client: client.to_string(),
            reason,
        });
    }

    /// Suspends (grant, profile): its windows end, its waiting cards are withdrawn. A host-key suspension is never
    /// downgraded to a confirmable one (review S5).
    fn suspend(
        self: &Arc<Self>,
        grant: &str,
        profile_id: &str,
        changes: Vec<PinChange>,
        host_key: bool,
    ) {
        let ids: Vec<String> = {
            let mut st = lock(&self.state);
            let e = st
                .suspended
                .entry((grant.to_string(), profile_id.to_string()))
                .or_insert(host_key);
            *e |= host_key;
            end_profile_windows(&mut st, profile_id);
            st.requests
                .values()
                .filter(|r| r.grant == grant && r.profile.profile_id == profile_id)
                .map(|r| r.id.clone())
                .collect()
        };
        for id in ids {
            self.withdraw(
                &id,
                Status::Cancelled,
                Some(ErrorCode::GrantSuspended),
                host_key,
            );
        }
        // Design 7.3: every suspension is audited, with the changed pins; a record that cannot be written stops the
        // service (review 3e S4).
        let changed: Vec<Value> = changes
            .iter()
            .map(|c| serde_json::json!({ "field": c.field, "old": c.old, "new": c.new }))
            .collect();
        self.record_or_stop(
            "grant_suspended",
            fields(&[
                ("grant", grant.into()),
                ("profile", profile_id.into()),
                ("host_key", host_key.into()),
                ("changes", Value::Array(changed)),
            ]),
        );
        self.emit(Event::GrantSuspended {
            grant: grant.to_string(),
            profile_id: profile_id.to_string(),
            changes,
            host_key,
        });
    }

    /// The audit log failed: nothing more happens until the app restarts (design 12). Runs once.
    fn stop(&self) {
        let ids: Vec<String> = {
            let mut st = lock(&self.state);
            if st.stop_ran {
                return;
            }
            st.stop_ran = true;
            st.stopped = true;
            st.windows.end_all();
            st.requests
                .values()
                .filter(|r| r.phase != Phase::Done)
                .map(|r| r.id.clone())
                .collect()
        };
        for id in ids {
            self.withdraw(
                &id,
                Status::Cancelled,
                Some(ErrorCode::AuditUnavailable),
                true,
            );
        }
        self.emit(Event::AuditFailed);
    }

    async fn record(&self, event: &str, f: Map<String, Value>) -> bool {
        let (tx, rx) = oneshot::channel();
        self.audit.record(event, f, move |r| {
            let _ = tx.send(r.is_ok());
        });
        rx.await.unwrap_or(false)
    }

    /// Whether `text` holds a secret released in this run, or a private-key marker. Fails closed.
    fn known_secret_in(&self, text: &str) -> bool {
        self.needles
            .lock()
            .map_or(true, |n| n.hit_in(text.as_bytes()))
    }

    fn list(
        self: &Arc<Self>,
        client: &str,
        filter: Option<&str>,
        limit: u32,
        cursor: Option<&str>,
    ) -> ToolResult {
        let now = jiff::Timestamp::now();
        // Copy out and release the lock before asking the app's resolver.
        let (grants, suspended) = {
            let st = lock(&self.state);
            let grants: Vec<_> = st
                .grants
                .list()
                .iter()
                .filter(|g| g.client == client && !g.is_expired(now))
                .cloned()
                .collect();
            (grants, st.suspended.clone())
        };
        let filter = filter.map(str::to_lowercase);
        let mut out = Vec::new();
        // (grant, notes) per listed profile: only the grant's copy is ever served (Fable 3d-2 Q8).
        let mut notes_of: HashMap<String, (String, String)> = HashMap::new();
        let mut seen = HashSet::new();
        for g in &grants {
            for p in &g.profiles {
                if suspended.contains_key(&(g.id.clone(), p.profile_id.clone()))
                    || !seen.insert(p.profile_id.clone())
                {
                    continue;
                }
                let Some(live) = self.profiles.live(&p.profile_id) else {
                    continue;
                };
                // Addendum 7.1 (review M8): only profiles an agent could use now; the tool promises LAB or STG.
                let class = match check_pin(p, &live.pin, live.class) {
                    PinCheck::Unchanged => live.class,
                    PinCheck::Stricter(c) => c,
                    PinCheck::NotGrantable | PinCheck::Suspend(_) => continue,
                };
                if !rules(class).grantable {
                    continue;
                }
                let folder = live.folder.join("/");
                if let Some(f) = &filter
                    && !p.name.to_lowercase().contains(f.as_str())
                    && !folder.to_lowercase().contains(f.as_str())
                {
                    continue;
                }
                let (dest, via) = destination(p);
                if !p.notes.is_empty() {
                    notes_of.insert(p.profile_id.clone(), (g.id.clone(), p.notes.clone()));
                }
                out.push(ProfileInfo {
                    profile_id: p.profile_id.clone(),
                    name: sanitise_line(&p.name, 120),
                    folder: sanitise_line(&folder, 200),
                    environment: class.as_str().to_string(),
                    address: g.show_addresses.then_some(dest),
                    via: if g.show_addresses { via } else { Vec::new() },
                    capabilities: vec!["exec".into()],
                    approval: "each".into(),
                    expires_at: g.expires.clone(),
                });
            }
        }
        let start: usize = cursor.and_then(|c| c.parse().ok()).unwrap_or(0);
        let total = out.len();
        let page: Vec<ProfileInfo> = out.into_iter().skip(start).take(limit as usize).collect();
        let mut r = ToolResult::status(Status::Ok);
        // Notes for agents in a block of their own (the wire puts them there), bounded per page: the page ends before
        // the first profile whose notes don't fit, so no profile is listed without its notes (review 3e S6). Notes
        // that hold a known secret are left out with no sign to the agent; the row is flagged for the human, an
        // event tells the page, and the record is written or the service stops (S4, S5).
        let mut budget = NOTES_PAGE_BYTES;
        let mut kept = 0;
        for info in &page {
            if let Some((grant, text)) = notes_of.get(&info.profile_id) {
                let text = sanitise_notes(text, MAX_AGENT_NOTES);
                if self.known_secret_in(&text) {
                    let key = (grant.clone(), info.profile_id.clone());
                    if lock(&self.state).notes_withheld.insert(key) {
                        self.record_or_stop(
                            "agent_notes_withheld",
                            fields(&[
                                ("grant", grant.as_str().into()),
                                ("profile", info.profile_id.as_str().into()),
                            ]),
                        );
                        self.emit(Event::NotesWithheld {
                            grant: grant.clone(),
                            profile_id: info.profile_id.clone(),
                        });
                    }
                } else if text.len() > budget && kept > 0 {
                    break;
                } else {
                    budget = budget.saturating_sub(text.len());
                    r.agent_notes.insert(info.profile_id.clone(), text);
                }
            }
            kept += 1;
        }
        let mut page = page;
        page.truncate(kept);
        let end = start + page.len();
        r.next_cursor = (end < total).then(|| end.to_string());
        // Review S11: an empty first page says why, so an agent can tell the user what to do.
        if start == 0 && page.is_empty() {
            r.hint = Some(if filter.is_some() {
                "No granted profile matches this filter.".into()
            } else {
                "Paired, but no profiles are granted to this client yet; the user grants them on the Agents page in MyXterm.".into()
            });
        }
        r.profiles = Some(page);
        r
    }

    fn card(
        r: &Request,
        (reason, expected): (Option<String>, Option<String>),
        times_approved: u32,
        recent_approvals: u32,
        grant_expires: Option<jiff::Timestamp>,
        delay: Duration,
    ) -> ApprovalCard {
        let pin = &r.profile;
        let host_keys = pin
            .hops()
            .map(|h| CardKey {
                hop: hop_text(h),
                fingerprint: myxterm_ssh::HostKey::from_openssh(&h.host_key)
                    .map(|k| k.fingerprint())
                    .unwrap_or_else(|_| sanitise_line(&h.host_key, 120)),
            })
            .collect();
        let (dest, via) = destination(pin);
        let releases: Vec<CardRelease> = pin
            .hops()
            .enumerate()
            .filter_map(|(i, h)| {
                let c = h
                    .credential
                    .as_ref()
                    .filter(|_| h.methods.password && h.password_port_ok())?;
                Some(CardRelease {
                    destination: hop_text(h),
                    credential: c.clone(),
                    used_for: SecretUse::SshHop(i),
                    other_port: h.port != 22,
                })
            })
            .collect();
        let legacy = pin
            .hops()
            .flat_map(|h| {
                let at = hop_text(h);
                legacy_names(h)
                    .into_iter()
                    .map(move |n| format!("{at}: {n}"))
            })
            .collect();
        ApprovalCard {
            request_id: r.id.clone(),
            render: r.arming.render(),
            client: r.client.clone(),
            grant: r.grant.clone(),
            profile_id: pin.profile_id.clone(),
            profile_name: sanitise_line(&pin.name, 120),
            class: r.class,
            destination: dest,
            via,
            proxy: pin
                .proxy
                .as_ref()
                .map(|p| format!("{} {}:{}", p.kind, p.host, p.port)),
            proxy_command: pin
                .proxy_command
                .iter()
                .map(|a| sanitise_line(a, 400))
                .collect(),
            releases,
            legacy,
            host_keys,
            grant_expires,
            times_approved,
            recent_approvals,
            command: r.command.clone(),
            reason,
            expected,
            file: match (&r.script, r.script.target()) {
                (_, Some(path)) => CardFile::File {
                    path,
                    state: FileCheck::NotChecked,
                    refused: None,
                },
                (ScriptUse::Unclear, _) => CardFile::Unclear,
                _ => CardFile::NotDetected,
            },
            new_command: times_approved == 0,
            repeat_allowed: rules(r.class).repeat_window && r.script != ScriptUse::Unclear,
            armed_after: delay,
        }
    }

    async fn submit(
        this: &Arc<Inner>,
        sub: Submission<'_>,
        progress: Progress,
        on_request: Box<dyn FnOnce(&str) + Send>,
    ) -> Result<String, Box<ToolResult>> {
        let Submission {
            conn,
            client,
            profile_id,
            command,
            timeout_s,
            max_output_bytes,
            reason,
            expected,
        } = sub;
        let now = jiff::Timestamp::now();
        // Grant, class and pins.
        let (grant, pinned, show_address, grant_timeout, grant_output) = {
            let st = lock(&this.state);
            let Some((g, p)) = st.grants.covering(client, profile_id, now).next() else {
                let expired = st.grants.list().iter().any(|g| {
                    g.client == client && g.profiles.iter().any(|p| p.profile_id == profile_id)
                });
                return Err(Box::new(err(if expired {
                    ErrorCode::GrantExpired
                } else {
                    ErrorCode::NotGranted
                })));
            };
            if st
                .suspended
                .contains_key(&(g.id.clone(), profile_id.to_string()))
            {
                return Err(Box::new(err(ErrorCode::GrantSuspended)));
            }
            (
                g.id.clone(),
                p.clone(),
                g.show_addresses,
                g.timeout_s,
                g.max_output_bytes,
            )
        };
        // From here on the client holds a grant naming this profile: a profile that can't be used any more says so
        // (addendum 7.1). An ungranted id never got this far, so nothing here is an oracle for it.
        let Some(live) = this.profiles.live(profile_id) else {
            return Err(Box::new(err(ErrorCode::NotGrantable)));
        };
        let class = match check_pin(&pinned, &live.pin, live.class) {
            PinCheck::Unchanged => live.class,
            PinCheck::Stricter(c) => {
                end_profile_windows(&mut lock(&this.state), profile_id);
                c
            }
            PinCheck::NotGrantable => return Err(Box::new(err(ErrorCode::NotGrantable))),
            PinCheck::Suspend(changes) => {
                this.suspend(&grant, profile_id, changes, false);
                return Err(Box::new(err(ErrorCode::GrantSuspended)));
            }
        };
        let class_rules = rules(class);
        if !class_rules.grantable {
            return Err(Box::new(err(ErrorCode::NotGrantable)));
        }
        // A pin that can't make a connection gets no card (a proxy that needs a password, a damaged key).
        if let Err(e) = connect::preflight(&pinned) {
            return Err(Box::new(err(spec_error_code(&e))));
        }
        // The known-secret tripwire on the command text (review R2-M6, M3): refused like a hit in output; the audit
        // record has the shape of every refused-before-card record (hash only).
        // What the agent says about the command is logged and shown too (MCP_SCRIPT_FILES R1 M6).
        if this.known_secret_in(&command)
            || [&reason, &expected]
                .into_iter()
                .flatten()
                .any(|t| this.known_secret_in(t))
        {
            let ok = this
                .record(
                    "command_refused",
                    fields(&[
                        ("client", client.into()),
                        ("profile", profile_id.into()),
                        ("command_sha256", sha256_hex(&command).into()),
                    ]),
                )
                .await;
            if !ok {
                this.stop();
                return Err(Box::new(err(ErrorCode::AuditUnavailable)));
            }
            this.pause(client, PauseReason::KnownSecret);
            // Review 3b-3 M1: nothing ran and no output existed, so not `withheld` (which reads as "ran"): the
            // request ended before anything was sent, and the client is paused now.
            let mut r = ToolResult::status(Status::Withdrawn);
            r.error = Some(ErrorCode::ClientPaused);
            return Err(Box::new(r));
        }
        let timeout = Duration::from_secs(u64::from(
            grant_timeout.map_or(timeout_s, |g| timeout_s.min(g)),
        ));
        let max_output =
            grant_output.map_or(max_output_bytes, |g| max_output_bytes.min(g)) as usize;
        // Limits and duplicates, then the slot is reserved before anything is awaited (review S2).
        let (id, number) = {
            let mut st = lock(&this.state);
            let open = st
                .requests
                .values()
                .filter(|r| r.client == client && r.phase != Phase::Done)
                .count();
            if let Some(dup) = st.requests.values().find(|r| {
                matches!(r.phase, Phase::Recording | Phase::Pending | Phase::Checking)
                    && r.conn == conn
                    && r.client == client
                    && r.profile.profile_id == profile_id
                    && r.command == command
            }) {
                let id = dup.id.clone();
                drop(st);
                on_request(&id);
                return Ok(id);
            }
            if open >= limits::QUEUE_PER_CLIENT || conn_busy(&st, conn, "") {
                return Err(Box::new(err(ErrorCode::Busy)));
            }
            st.next_request += 1;
            let n = st.next_request;
            let id = new_request_id(n);
            st.requests.insert(
                id.clone(),
                Request {
                    id: id.clone(),
                    client: client.to_string(),
                    conn,
                    grant: grant.clone(),
                    profile: pinned.clone(),
                    class,
                    command: command.clone(),
                    timeout,
                    max_output,
                    show_address,
                    phase: Phase::Recording,
                    result: None,
                    token: None,
                    arming: Arming::new(limits::ARMING),
                    fetched_at: None,
                    finished_at: None,
                    cancel: watch::channel(false).0,
                    changed: watch::channel(0u64).0,
                    progress: None,
                    seen: false,
                    expires_at: None,
                    script: classify(&command),
                    card: None,
                    expect: None,
                    window: None,
                    repeat: None,
                    read: None,
                },
            );
            (id, n)
        };
        on_request(&id);
        let reason = reason.map(|r| sanitise_line(&r, limits::REASON_MAX));
        let expected = expected.map(|e| sanitise_line(&e, limits::EXPECTED_MAX));
        let (dest, _) = destination(&pinned);
        let (tx, rx) = oneshot::channel();
        this.audit.record_request(
            number,
            "command_requested",
            fields(&[
                ("request_id", id.clone().into()),
                ("client", client.into()),
                ("grant", grant.clone().into()),
                ("profile", profile_id.into()),
                ("class", class.as_str().into()),
                ("destination", dest.into()),
                ("command", command.clone().into()),
                ("reason", reason.clone().map_or(Value::Null, Value::from)),
                (
                    "expected",
                    expected.clone().map_or(Value::Null, Value::from),
                ),
            ]),
            move |r| {
                let _ = tx.send(r.ok());
            },
        );
        let Some(token) = rx.await.ok().flatten() else {
            finish_locked(
                &mut lock(&this.state),
                &id,
                &[Phase::Recording],
                status_result(Status::Withdrawn, Some(ErrorCode::AuditUnavailable)),
            );
            this.stop();
            return Err(Box::new(err(ErrorCode::AuditUnavailable)));
        };
        let key = RepeatKey {
            client: client.to_string(),
            grant: grant.clone(),
            profile: profile_id.to_string(),
            connection: conn,
        };
        enum Next {
            Gone,
            Window(RequestRecorded, Progress, Decision),
            Card(Box<ApprovalCard>),
        }
        // Recording → (a window the human opened) Connecting, or Pending with a card; one critical section.
        let next = {
            let mut st = lock(&this.state);
            let st = &mut *st;
            match st.requests.get(&id) {
                Some(r) if r.phase == Phase::Recording => {}
                // Withdrawn while its record was written; its result is stored.
                _ => return Ok(id),
            }
            let now = Instant::now().into_std();
            let window = if class_rules.repeat_window
                && !conn_busy(st, conn, &id)
                && st
                    .requests
                    .get(&id)
                    .is_some_and(|r| still_allowed(st, r).is_ok())
            {
                st.windows.take(&key, &command, now)
            } else {
                None
            };
            let mut delay = st.velocity.arming_delay(now);
            let refused = st.requests.get(&id).and_then(|r| {
                let key = (grant.clone(), profile_id.to_string(), r.script.target()?);
                st.files_refused.get(&key).copied()
            });
            if refused.is_some() {
                delay = delay.max(limits::ARMING_BRAKED);
            }
            let recent = u32::try_from(st.velocity.recent(now)).unwrap_or(u32::MAX);
            let times = st
                .approved_before
                .get(&approval_key(&grant, profile_id, &command))
                .copied()
                .unwrap_or(0);
            let expires = st.grants.get(&grant).and_then(|g| g.expires_at());
            let r = st.requests.get_mut(&id).expect("checked above");
            r.token = Some(token);
            match window {
                Some(run) => {
                    r.progress = Some(progress.clone());
                    r.expect = run.file;
                    r.window = Some(run.window);
                    match start_locked(st, &id) {
                        Some((token, p)) => Next::Window(
                            token,
                            p,
                            Decision::ApprovedByWindow {
                                window: run.window,
                                run: run.run,
                            },
                        ),
                        None => Next::Gone,
                    }
                }
                None => {
                    r.phase = Phase::Pending;
                    r.expires_at = Some(Instant::now() + limits::APPROVAL_WAIT);
                    r.arming = Arming::new(delay);
                    r.progress = Some(progress.clone());
                    let mut card = Box::new(Inner::card(
                        r,
                        (reason, expected),
                        times,
                        recent,
                        expires,
                        delay,
                    ));
                    if let CardFile::File { refused: at, .. } = &mut card.file {
                        *at = refused;
                    }
                    r.card = Some(card.clone());
                    Next::Card(card)
                }
            }
        };
        match next {
            Next::Gone => {}
            Next::Window(token, p, decision) => Inner::run_approved(this, &id, token, decision, p),
            Next::Card(card) => {
                progress(Status::PendingApproval);
                this.emit(Event::Approval(card));
                // Unanswered cards expire.
                let weak = Arc::downgrade(this);
                let rid = id.clone();
                this.rt.spawn(async move {
                    tokio::time::sleep(limits::APPROVAL_WAIT).await;
                    if let Some(inner) = weak.upgrade() {
                        inner.withdraw(&rid, Status::Expired, None, false);
                    }
                });
            }
        }
        Ok(id)
    }

    fn decide(
        this: &Arc<Inner>,
        request_id: &str,
        render: u64,
        decision: UserDecision,
    ) -> Result<(), DecideError> {
        let now = Instant::now().into_std();
        match decision {
            UserDecision::Approve { repeat } => {
                let started = {
                    let mut st = lock(&this.state);
                    let st = &mut *st;
                    let r = st
                        .requests
                        .get(request_id)
                        .ok_or(DecideError::UnknownRequest)?;
                    if r.phase != Phase::Pending {
                        return Err(DecideError::NotPending);
                    }
                    // The service enforces the arming too (review R2-M12).
                    r.arming.check(render, now).map_err(|e| match e {
                        NotArmed::StaleRender => DecideError::StaleRender,
                        NotArmed::NotPresented | NotArmed::TooSoon => DecideError::NotArmed,
                    })?;
                    // The card carries the class rule and what is known about the file: a command MyXterm can't tell
                    // the file of, or a file it could not read, gets no window (MCP_SCRIPT_FILES 7).
                    if let Some(len) = repeat
                        && (!rules(r.class).repeat_window
                            || !r.card.as_ref().is_some_and(|c| c.repeat_allowed)
                            || !limits::REPEAT_WINDOWS.contains(&len))
                    {
                        return Err(DecideError::RepeatNotAllowed);
                    }
                    if conn_busy(st, r.conn, request_id) {
                        return Err(DecideError::Busy);
                    }
                    match still_allowed(st, r) {
                        Err(code) => Err(code),
                        Ok(()) => {
                            let key = approval_key(&r.grant, &r.profile.profile_id, &r.command);
                            let started = start_locked(st, request_id);
                            if started.is_some() {
                                // The window opens once the command was sent (MCP_SCRIPT_FILES 7).
                                if let Some(r) = st.requests.get_mut(request_id) {
                                    r.repeat = repeat;
                                }
                                st.velocity.record_approval(now);
                                *st.approved_before.entry(key).or_insert(0) += 1;
                            }
                            Ok(started)
                        }
                    }
                };
                match started {
                    Err(code) => {
                        this.withdraw(request_id, Status::Cancelled, Some(code), false);
                        Err(DecideError::NoLongerAllowed(code))
                    }
                    Ok(None) => Err(DecideError::NotPending),
                    Ok(Some((token, progress))) => {
                        this.emit(Event::RequestEnded {
                            request_id: request_id.to_string(),
                        });
                        Inner::run_approved(
                            this,
                            request_id,
                            token,
                            Decision::ApprovedByUser,
                            progress,
                        );
                        Ok(())
                    }
                }
            }
            UserDecision::Reject { note } => {
                // Pending → Deciding in one step: an approval for the same card can no longer be accepted.
                let client = {
                    let mut st = lock(&this.state);
                    let r = st
                        .requests
                        .get_mut(request_id)
                        .ok_or(DecideError::UnknownRequest)?;
                    if !matches!(r.phase, Phase::Pending | Phase::Checking) {
                        return Err(DecideError::NotPending);
                    }
                    // Ends a check that is signing in; there is nothing else to cancel.
                    r.cancel.send_replace(true);
                    r.card = None;
                    r.phase = Phase::Deciding;
                    r.token = None;
                    r.client.clone()
                };
                this.emit(Event::RequestEnded {
                    request_id: request_id.to_string(),
                });
                let note = note.map(|n| sanitise_line(&n, limits::REASON_MAX));
                let this2 = this.clone();
                let rid = request_id.to_string();
                this.rt.spawn(async move {
                    let ok = this2
                        .record(
                            "rejected",
                            fields(&[
                                ("request_id", rid.clone().into()),
                                ("note", note.clone().map_or(Value::Null, Value::from)),
                            ]),
                        )
                        .await;
                    if !ok {
                        finish_locked(
                            &mut lock(&this2.state),
                            &rid,
                            &[Phase::Deciding],
                            status_result(Status::Withdrawn, Some(ErrorCode::AuditUnavailable)),
                        );
                        this2.stop();
                        return;
                    }
                    let pause = {
                        let mut st = lock(&this2.state);
                        finish_locked(&mut st, &rid, &[Phase::Deciding], |r| {
                            let mut t = ToolResult::status(Status::Rejected);
                            t.note = note;
                            t.request_id = Some(r.id.clone());
                            t
                        });
                        st.rejections
                            .entry(client.clone())
                            .or_default()
                            .record(Instant::now().into_std())
                    };
                    if pause {
                        this2.pause(&client, PauseReason::Rejections);
                    }
                });
                Ok(())
            }
        }
    }

    /// The request is Connecting: writes the approval record, then connects and runs. Nothing is sent before the
    /// record is on disk; a failed record ends the request as not started.
    fn run_approved(
        this: &Arc<Inner>,
        request_id: &str,
        token: RequestRecorded,
        decision: Decision,
        progress: Progress,
    ) {
        let this2 = this.clone();
        let rid = request_id.to_string();
        this.rt.spawn(async move {
            let (tx, rx) = oneshot::channel();
            this2
                .audit
                .record_approval(token, decision, Map::new(), move |r| {
                    let _ = tx.send(r.ok());
                });
            let Some(approval) = rx.await.ok().flatten() else {
                finish_locked(
                    &mut lock(&this2.state),
                    &rid,
                    &[Phase::Connecting],
                    status_result(Status::NotStarted, Some(ErrorCode::AuditUnavailable)),
                );
                this2.stop();
                return;
            };
            progress(Status::Connecting);
            // A panic in the run costs this request, not the connection (re-check R1): it ends as outcome unknown.
            let (this3, rid2) = (this2.clone(), rid.clone());
            let run = tokio::spawn(async move {
                Inner::execute(&this3, &rid2, approval, progress).await;
            });
            if run.await.is_err() {
                finish_locked(
                    &mut lock(&this2.state),
                    &rid,
                    &[Phase::Connecting, Phase::Running],
                    status_result(Status::OutcomeUnknown, Some(ErrorCode::Internal)),
                );
            }
        });
    }

    fn release_hook(this: &Arc<Inner>, request_id: &str, pin: &ProfilePin) -> ReleaseHook {
        let weak = Arc::downgrade(this);
        let rid = request_id.to_string();
        let pin = Arc::new(pin.clone());
        Arc::new(move |rel: Release| {
            let (weak, rid, pin) = (weak.clone(), rid.clone(), pin.clone());
            Box::pin(async move {
                let Some(inner) = weak.upgrade() else {
                    return false;
                };
                // The session may have been edited, and its login given a new password, since the connection started: a
                // secret read just now goes only where the session still leads (GHSA-46cm-f6wh-mw2h).
                let same = !rel.released
                    || (inner.profiles.live(&pin.profile_id)).is_some_and(|live| {
                        matches!(
                            check_pin(&pin, &live.pin, live.class),
                            PinCheck::Unchanged | PinCheck::Stricter(_)
                        )
                    });
                let used = match rel.used_for {
                    SecretUse::SshHop(i) => format!("hop {i}"),
                    SecretUse::Proxy => "proxy".to_string(),
                };
                inner
                    .record(
                        if rel.released && same {
                            "secret_released"
                        } else {
                            "secret_refused"
                        },
                        fields(&[
                            ("request_id", rid.into()),
                            ("credential", rel.credential.into()),
                            ("used_for", used.into()),
                        ]),
                    )
                    .await
                    && same
            })
        })
    }

    /// What a sign-in for `request_id` uses: the pinned configuration, the hops' saved passwords and the releaser.
    fn connection_parts(
        this: &Arc<Inner>,
        request_id: &str,
        pin: &ProfilePin,
    ) -> Result<SignIn, ErrorCode> {
        let cfg = connect::config(pin, this.config.known_hosts.clone())
            .map_err(|e| spec_error_code(&e))?;
        let hops = pin
            .hops()
            .map(|h| HopCredential {
                credential: h.credential.clone(),
                host: h.host.clone(),
                port: h.port,
                user: h.user.clone(),
                port_ok: h.password_port_ok(),
            })
            .collect();
        let rel = Releaser {
            secrets: this.secrets.clone(),
            hook: Inner::release_hook(this, request_id, pin),
            needles: this.needles.clone(),
        };
        Ok(SignIn { cfg, hops, rel })
    }

    /// The presented key differed from the pin: the grant is suspended (review 3e S4: the record names the hop and the
    /// key that was presented).
    fn suspend_for_key(self: &Arc<Self>, grant: &str, profile_id: &str, o: &exec::ExecOutcome) {
        let changes = o
            .mismatch
            .iter()
            .map(|(hop, old, new)| PinChange {
                field: format!("host key of {hop}"),
                old: old.clone(),
                new: new.clone(),
            })
            .collect();
        self.suspend(grant, profile_id, changes, true);
    }

    fn check_file(this: &Arc<Inner>, request_id: &str, render: u64) -> Result<(), DecideError> {
        let now = Instant::now();
        let started = {
            let mut st = lock(&this.state);
            let st = &mut *st;
            let r = st
                .requests
                .get(request_id)
                .ok_or(DecideError::UnknownRequest)?;
            if r.phase != Phase::Pending {
                return Err(DecideError::NotPending);
            }
            // The click sends a saved password: armed like Approve (review R1 S6).
            r.arming
                .check(render, now.into_std())
                .map_err(|e| match e {
                    NotArmed::StaleRender => DecideError::StaleRender,
                    NotArmed::NotPresented | NotArmed::TooSoon => DecideError::NotArmed,
                })?;
            let target = r.script.target().ok_or(DecideError::NoFile)?;
            if conn_busy(st, r.conn, request_id) {
                return Err(DecideError::Busy);
            }
            match still_allowed(st, r) {
                Err(code) => Err(code),
                Ok(()) => {
                    let q = st.checks.entry(r.client.clone()).or_default();
                    while q
                        .front()
                        .is_some_and(|t| now.duration_since(*t) > limits::CHECK_WINDOW)
                    {
                        q.pop_front();
                    }
                    if q.len() >= limits::CHECKS_MAX {
                        return Err(DecideError::TooManyChecks);
                    }
                    q.push_back(now);
                    let delay = st.velocity.arming_delay(now.into_std());
                    let r = st.requests.get_mut(request_id).expect("checked above");
                    r.phase = Phase::Checking;
                    let card = Inner::redraw(r, delay, FileCheck::Checking);
                    let f = fields(&[
                        ("request_id", r.id.clone().into()),
                        ("client", r.client.clone().into()),
                        ("grant", r.grant.clone().into()),
                        ("profile", r.profile.profile_id.clone().into()),
                        ("path", target.clone().into()),
                    ]);
                    Ok((target, card, f))
                }
            }
        };
        let (target, card, f) = match started {
            Ok(x) => x,
            Err(code) => {
                this.withdraw(request_id, Status::Cancelled, Some(code), false);
                return Err(DecideError::NoLongerAllowed(code));
            }
        };
        if let Some(card) = card {
            this.emit(Event::CardChanged(card));
        }
        let this2 = this.clone();
        let rid = request_id.to_string();
        this.rt.spawn(async move {
            let (tx, rx) = oneshot::channel();
            this2.audit.record_check(f, move |r| {
                let _ = tx.send(r.ok());
            });
            let Some(click) = rx.await.ok().flatten() else {
                // Ends this request too.
                this2.stop();
                return;
            };
            let (this3, rid2) = (this2.clone(), rid.clone());
            let read = tokio::spawn(async move {
                Inner::read_for_card(&this3, &rid2, &target, click).await;
            });
            if read.await.is_err() {
                this2.card_after_check(&rid, Err(ReadError::Other), None);
            }
        });
        Ok(())
    }

    /// The request's card with a new render and `state` in its file block.
    fn redraw(r: &mut Request, delay: Duration, state: FileCheck) -> Option<Box<ApprovalCard>> {
        let render = r.arming.changed(delay);
        r.seen = false;
        let repeat = rules(r.class).repeat_window && !matches!(state, FileCheck::Failed(_));
        let c = r.card.as_mut()?;
        c.render = render;
        c.armed_after = delay;
        c.repeat_allowed = repeat;
        if let CardFile::File { state: s, .. } = &mut c.file {
            *s = state;
        }
        Some(c.clone())
    }

    /// Checking: signs in, reads, disconnects, records, and gives the card back.
    async fn read_for_card(
        this: &Arc<Inner>,
        request_id: &str,
        target: &str,
        click: CheckRecorded,
    ) {
        let Some((pin, grant, cancel)) = lock(&this.state)
            .requests
            .get(request_id)
            .filter(|r| r.phase == Phase::Checking)
            .map(|r| (r.profile.clone(), r.grant.clone(), r.cancel.subscribe()))
        else {
            return;
        };
        let read = match Inner::connection_parts(this, request_id, &pin) {
            Err(code) => Err(ReadError::SignIn(code)),
            Ok(with) => {
                match exec::check(with, target, click, cancel).await {
                    Ok(read) => read,
                    Err(o) if o.pin_mismatch => {
                        // Withdraws this request like every other one of the grant.
                        this.suspend_for_key(&grant, &pin.profile_id, &o);
                        return;
                    }
                    // Withdrawn meanwhile: its result is stored.
                    Err(o) if o.status == Status::Cancelled => return,
                    Err(o) => Err(ReadError::SignIn(o.error.unwrap_or(ErrorCode::Internal))),
                }
            }
        };
        let mut f = fields(&[
            ("request_id", request_id.into()),
            ("path", target.into()),
            ("for", "card".into()),
        ]);
        file_fields(&read, &mut f);
        if !this.record("file_checked", f).await {
            this.stop();
            return;
        }
        let key = (grant, pin.profile_id.clone(), target.to_string());
        this.card_after_check(request_id, read, Some(key));
    }

    /// Checking → Pending with what was read, on a new render.
    fn card_after_check(
        &self,
        request_id: &str,
        read: Result<ScriptFile, ReadError>,
        key: Option<FileKey>,
    ) {
        let card = {
            let mut st = lock(&self.state);
            let st = &mut *st;
            if !st
                .requests
                .get(request_id)
                .is_some_and(|r| r.phase == Phase::Checking)
            {
                return;
            }
            let at = jiff::Timestamp::now();
            let state = match (read, key) {
                (Ok(file), Some(key)) => {
                    st.no_sftp.remove(&(key.0.clone(), key.1.clone()));
                    let compared = compare_check(st, key, &file.binding, at);
                    FileCheck::Checked(Box::new(CheckedFile { file, at, compared }))
                }
                (Ok(_), None) => FileCheck::Failed(ReadError::Other),
                (Err(e), key) => {
                    if let Some(key) = key.filter(|_| e.no_use_trying_again()) {
                        st.no_sftp.insert((key.0, key.1));
                    }
                    FileCheck::Failed(e)
                }
            };
            let mut delay = st.velocity.arming_delay(Instant::now().into_std());
            // A line to look at gets the time to be looked at (code review R2 S11).
            if let FileCheck::Checked(c) = &state
                && matches!(c.compared, Compared::Changed { .. })
            {
                delay = delay.max(limits::ARMING_BRAKED);
            }
            let r = st.requests.get_mut(request_id).expect("checked above");
            r.phase = Phase::Pending;
            r.expect = match &state {
                FileCheck::Checked(c) => Some(c.file.binding.clone()),
                _ => None,
            };
            Inner::redraw(r, delay, state)
        };
        if let Some(card) = card {
            self.emit(Event::CardChanged(card));
        }
    }

    /// The file step of a run: what was read right before the command would be sent. Writes the record, then says
    /// whether the command may go (design MCP_SCRIPT_FILES 6).
    async fn judge_file(
        self: &Arc<Self>,
        request_id: &str,
        target: &str,
        read: Result<ScriptFile, ReadError>,
    ) -> Option<ErrorCode> {
        let Some((client, command, grant, profile, expect, window, repeat)) =
            lock(&self.state).requests.get(request_id).map(|r| {
                (
                    r.client.clone(),
                    r.command.clone(),
                    r.grant.clone(),
                    r.profile.profile_id.clone(),
                    r.expect.clone(),
                    r.window,
                    r.repeat.is_some(),
                )
            })
        else {
            return Some(ErrorCode::Internal);
        };
        let changed = expect.as_ref().is_some_and(|e| match &read {
            Ok(f) => !e.same_as(&f.binding),
            Err(_) => true,
        });
        let mut f = fields(&[
            ("request_id", request_id.into()),
            ("path", target.into()),
            ("for", "run".into()),
        ]);
        file_fields(&read, &mut f);
        if let Some(w) = window {
            f.insert("window".into(), w.into());
        }
        if let Some(old) = expect.as_ref().filter(|_| changed) {
            f.insert(
                "old_real_path".into(),
                sanitise_line(&old.real_path, PATH_SHOWN).into(),
            );
            f.insert("old_sha256".into(), hex::encode(old.sha256).into());
            f.insert("old_size".into(), old.size.into());
        }
        {
            let mut st = lock(&self.state);
            let st = &mut *st;
            if let Some(w) = window.filter(|_| changed) {
                st.windows.end_window(w);
            }
            let key = (grant.clone(), profile.clone(), target.to_string());
            if changed {
                let now = jiff::Timestamp::now();
                remember(&mut st.files_refused, key, now, |t| *t);
            } else {
                st.files_refused.remove(&key);
            }
            match &read {
                Ok(file) => {
                    st.no_sftp.remove(&(grant, profile.clone()));
                    if let Some(r) = st.requests.get_mut(request_id) {
                        r.read = Some(file.binding.clone());
                    }
                }
                Err(e) if e.no_use_trying_again() => {
                    st.no_sftp.insert((grant, profile.clone()));
                }
                Err(_) => {}
            }
        }
        let event = if changed {
            "file_changed"
        } else {
            "file_checked"
        };
        if !self.record(event, f).await {
            self.stop();
            return Some(ErrorCode::AuditUnavailable);
        }
        if changed {
            self.emit(Event::FileChanged {
                request_id: request_id.to_string(),
                client,
                profile_id: profile,
                command,
                path: target.to_string(),
                window: window.is_some(),
            });
            return Some(ErrorCode::FileChanged);
        }
        if let Err(why) = read
            && repeat
        {
            self.emit(Event::NoRepeatWindow {
                request_id: request_id.to_string(),
                client,
                path: target.to_string(),
                why,
            });
        }
        None
    }

    /// The command goes out now: Connecting → Running. Before the server's word for it, or a question in between would
    /// be answered with "didn't run" (BUG-260).
    fn sending(&self, request_id: &str) {
        let mut st = lock(&self.state);
        if let Some(r) = (st.requests.get_mut(request_id)).filter(|r| r.phase == Phase::Connecting)
        {
            r.phase = Phase::Running;
        }
    }

    /// The server took the command: the window the human asked for opens, bound to the file read in this run.
    fn running(&self, request_id: &str) {
        let mut st = lock(&self.state);
        let st = &mut *st;
        let allowed = st
            .requests
            .get(request_id)
            .is_some_and(|r| !*r.cancel.borrow() && still_allowed(st, r).is_ok());
        let Some(r) = st
            .requests
            .get_mut(request_id)
            .filter(|r| r.phase == Phase::Running)
        else {
            return;
        };
        let Some(len) = r.repeat.take().filter(|_| allowed) else {
            return;
        };
        if r.script.target().is_some() && r.read.is_none() {
            return;
        }
        let key = RepeatKey {
            client: r.client.clone(),
            grant: r.grant.clone(),
            profile: r.profile.profile_id.clone(),
            connection: r.conn,
        };
        let now = Instant::now().into_std();
        st.windows.open(key, &r.command, r.read.clone(), len, now);
    }

    async fn execute(
        this: &Arc<Inner>,
        request_id: &str,
        approval: DecisionRecorded,
        progress: Progress,
    ) {
        let (pin, req, cancel, file, no_window) = {
            let st = lock(&this.state);
            let Some(r) = st.requests.get(request_id) else {
                return;
            };
            if r.phase != Phase::Connecting {
                return;
            }
            let target = r.script.target();
            // A profile without SFTP is asked once, unless there is something to compare with.
            let skip = r.expect.is_none()
                && st
                    .no_sftp
                    .contains(&(r.grant.clone(), r.profile.profile_id.clone()));
            let no_window = target
                .clone()
                .filter(|_| skip && r.repeat.is_some())
                .map(|path| Event::NoRepeatWindow {
                    request_id: r.id.clone(),
                    client: r.client.clone(),
                    path,
                    why: ReadError::NoSftp,
                });
            (
                r.profile.clone(),
                ExecRequest {
                    command: r.command.clone(),
                    timeout: r.timeout,
                    max_output: r.max_output,
                },
                r.cancel.subscribe(),
                target.filter(|_| !skip),
                no_window,
            )
        };
        if let Some(e) = no_window {
            this.emit(e);
        }
        let seq = approval.seq();
        let with = match Inner::connection_parts(this, request_id, &pin) {
            Ok(p) => p,
            Err(code) => {
                this.finish_with(request_id, ToolResult::error(code), Status::NotStarted, seq)
                    .await;
                return;
            }
        };
        let file = file.map(|target| {
            let (this, rid, path) = (this.clone(), request_id.to_string(), target.clone());
            exec::FileStep {
                target,
                gate: Box::new(move |read| {
                    Box::pin(async move { this.judge_file(&rid, &path, read).await })
                }),
            }
        });
        let this2 = this.clone();
        let rid = request_id.to_string();
        let p2 = progress.clone();
        let sending = move || {
            this2.sending(&rid);
            p2(Status::Running);
        };
        let (this2, rid) = (this.clone(), request_id.to_string());
        let running = move || this2.running(&rid);
        let outcome = exec::run(with, req, file, approval, cancel, sending, running).await;
        let owner = lock(&this.state)
            .requests
            .get(request_id)
            .map(|r| (r.client.clone(), r.grant.clone()));
        if outcome.pin_mismatch
            && let Some((_, grant)) = &owner
        {
            this.suspend_for_key(grant, &pin.profile_id, &outcome);
        }
        if outcome.status == Status::Withheld
            && let Some((client, _)) = &owner
        {
            this.pause(client, PauseReason::KnownSecret);
        }
        let mut r = ToolResult::status(outcome.status);
        r.error = outcome.error;
        r.exit_code = outcome.exit_code;
        r.exit_signal = outcome.exit_signal;
        r.duration_ms = Some(u64::try_from(outcome.duration.as_millis()).unwrap_or(u64::MAX));
        if let Some(c) = outcome.output {
            let conv = |s: myxterm_agent_policy::capture::StreamText| StreamOut {
                head: s.head,
                tail: s.tail,
                omitted_bytes: s.omitted_bytes,
                total_bytes: s.total_bytes,
            };
            r.stdout = Some(conv(c.stdout));
            r.stderr = Some(conv(c.stderr));
        }
        this.finish_with(request_id, r, outcome.status, outcome.approval_seq)
            .await;
    }

    /// Records the end of a request that ran (or tried to) and stores its result.
    async fn finish_with(
        &self,
        request_id: &str,
        result: ToolResult,
        status: Status,
        approval_seq: u64,
    ) {
        let stdout = result.stdout.as_ref().map_or(0, |s| s.total_bytes);
        let stderr = result.stderr.as_ref().map_or(0, |s| s.total_bytes);
        let ok = self
            .record(
                "command_finished",
                fields(&[
                    ("request_id", request_id.into()),
                    ("approval_seq", approval_seq.into()),
                    (
                        "status",
                        serde_json::to_value(status).unwrap_or(Value::Null),
                    ),
                    (
                        "exit_code",
                        result.exit_code.map_or(Value::Null, Value::from),
                    ),
                    ("stdout_bytes", stdout.into()),
                    ("stderr_bytes", stderr.into()),
                ]),
            )
            .await;
        finish_locked(
            &mut lock(&self.state),
            request_id,
            &[Phase::Connecting, Phase::Running],
            move |r| {
                let mut t = result;
                t.request_id = Some(r.id.clone());
                t.audit_degraded = !ok;
                t
            },
        );
        if !ok {
            self.stop();
        }
    }

    /// Ends a request that is not running anything (recording or pending) in one step; with `cancel_running`, also
    /// cancels one that is connecting or running (the cancel is stored, so a run that has not started yet sees it).
    fn withdraw(
        &self,
        request_id: &str,
        status: Status,
        error: Option<ErrorCode>,
        cancel_running: bool,
    ) {
        let withdrawn = {
            let mut st = lock(&self.state);
            let Some(r) = st.requests.get(request_id) else {
                return;
            };
            // Addendum 7.1: nothing was sent yet, so "cancelled" (may have run) would be wrong; expiry keeps its name.
            let status = if status == Status::Cancelled {
                Status::Withdrawn
            } else {
                status
            };
            match r.phase {
                Phase::Recording | Phase::Pending | Phase::Checking => {
                    // A check that is signing in closes its connection.
                    r.cancel.send_replace(true);
                    finish_locked(
                        &mut st,
                        request_id,
                        &[Phase::Recording, Phase::Pending, Phase::Checking],
                        status_result(status, error),
                    )
                }
                Phase::Connecting | Phase::Running => {
                    if cancel_running {
                        r.cancel.send_replace(true);
                    }
                    false
                }
                Phase::Deciding | Phase::Done => false,
            }
        };
        if withdrawn {
            self.emit(Event::RequestEnded {
                request_id: request_id.to_string(),
            });
            // Nothing follows this record; a failure shows at the next write (review N4).
            self.audit.record(
                "withdrawn",
                fields(&[
                    ("request_id", request_id.into()),
                    (
                        "status",
                        serde_json::to_value(status).unwrap_or(Value::Null),
                    ),
                ]),
                |_| {},
            );
        }
    }

    /// The agent withdrew `request_id` (cancel, or its connection went away). A card the human was looking at counts
    /// toward the withdrawal pause (step-3 review M3).
    fn withdraw_by_agent(&self, request_id: &str) {
        let seen_by = {
            let st = lock(&self.state);
            st.requests
                .get(request_id)
                .filter(|r| r.phase == Phase::Checking || (r.phase == Phase::Pending && r.seen))
                .map(|r| r.client.clone())
        };
        self.withdraw(request_id, Status::Cancelled, None, true);
        let Some(client) = seen_by else {
            return;
        };
        let too_many = {
            let mut st = lock(&self.state);
            let now = Instant::now();
            let q = st.withdrawn_seen.entry(client.clone()).or_default();
            q.push_back(now);
            while q
                .front()
                .is_some_and(|t| now.duration_since(*t) > limits::WITHDRAWAL_WINDOW)
            {
                q.pop_front();
            }
            let over = q.len() > limits::WITHDRAWALS_SEEN_MAX;
            if over {
                q.clear();
            }
            over && !st.paused.contains_key(&client)
        };
        if too_many {
            self.pause(&client, PauseReason::Withdrawals);
        }
    }

    /// Writes a record that nothing waits for; a failure stops the service.
    fn record_or_stop(self: &Arc<Self>, event: &str, f: Map<String, Value>) {
        let weak = Arc::downgrade(self);
        let rt = self.rt.clone();
        self.audit.record(event, f, move |r| {
            if r.is_err() {
                rt.spawn(async move {
                    if let Some(inner) = weak.upgrade() {
                        inner.stop();
                    }
                });
            }
        });
    }

    fn cancel(&self, client: &str, request_id: &str) -> ToolResult {
        let known = lock(&self.state)
            .requests
            .get(request_id)
            .is_some_and(|r| r.client == client);
        if !known {
            return err(ErrorCode::UnknownRequest);
        }
        self.withdraw_by_agent(request_id);
        // Review 3b-3 M1: the answer is the request's state after the cancel (as command_status with wait_s 0), so
        // a command that was already running reads as "may have run", never as a bare "done".
        let st = lock(&self.state);
        match st.requests.get(request_id) {
            Some(r) if r.phase == Phase::Done => {
                r.result.clone().unwrap_or_else(|| err(ErrorCode::Internal))
            }
            Some(r) => {
                let mut t = ToolResult::status(match r.phase {
                    Phase::Recording | Phase::Pending | Phase::Checking | Phase::Deciding => {
                        Status::PendingApproval
                    }
                    Phase::Connecting => Status::Connecting,
                    _ => Status::Running,
                });
                t.request_id = Some(r.id.clone());
                t
            }
            // Gone already: it may have been a finished command that was pruned (review 3b-3 recheck R3).
            None => err(ErrorCode::UnknownRequest),
        }
    }

    /// Waits up to `wait_s` for the request to end, then answers with its state.
    async fn wait(&self, client: &str, request_id: &str, wait_s: u32) -> ToolResult {
        let mut rx = {
            let st = lock(&self.state);
            match st.requests.get(request_id) {
                Some(r) if r.client == client => r.changed.subscribe(),
                _ => return err(ErrorCode::UnknownRequest),
            }
        };
        let deadline = Instant::now() + Duration::from_secs(u64::from(wait_s));
        loop {
            {
                let mut st = lock(&self.state);
                let Some(r) = st.requests.get_mut(request_id) else {
                    return err(ErrorCode::UnknownRequest);
                };
                if r.phase == Phase::Done {
                    r.fetched_at.get_or_insert_with(Instant::now);
                    return r.result.clone().unwrap_or_else(|| err(ErrorCode::Internal));
                }
                if Instant::now() >= deadline {
                    let mut t = ToolResult::status(match r.phase {
                        Phase::Recording | Phase::Pending | Phase::Checking | Phase::Deciding => {
                            Status::PendingApproval
                        }
                        Phase::Connecting => Status::Connecting,
                        _ => Status::Running,
                    });
                    t.request_id = Some(r.id.clone());
                    if t.status == Status::PendingApproval {
                        t.approval_expires_in_s = r
                            .expires_at
                            .map(|e| e.saturating_duration_since(Instant::now()).as_secs());
                    }
                    return t;
                }
            }
            if tokio::time::timeout_at(deadline, rx.changed())
                .await
                .is_err()
            {
                continue;
            }
        }
    }
}

/// Drops finished results of `client` beyond the kept number, and fetched ones older than the keep time.
fn prune(st: &mut State, client: &str) {
    let now = Instant::now();
    st.requests.retain(|_, r| {
        !(r.phase == Phase::Done
            && r.fetched_at
                .is_some_and(|f| now.duration_since(f) > limits::RESULT_KEEP_AFTER_FETCH))
    });
    let mut done: Vec<(Instant, String)> = st
        .requests
        .values()
        .filter(|r| r.client == client && r.phase == Phase::Done)
        .map(|r| (r.finished_at.unwrap_or(now), r.id.clone()))
        .collect();
    if done.len() > limits::RESULTS_KEPT {
        done.sort();
        for (_, id) in done.iter().take(done.len() - limits::RESULTS_KEPT) {
            st.requests.remove(id);
        }
    }
}
