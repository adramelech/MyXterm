//! The agent service against the in-process russh server of crates/ssh (loopback only, no Docker): approval before
//! anything is sent, audit order, pins, exact-scope secrets, the tripwire, limits and connection-bound requests.

#[path = "../../ssh/tests/support/mod.rs"]
mod support;

#[path = "common/script_file.rs"]
mod script_file;

use myxterm_agent_policy::EnvClass;
use myxterm_agent_policy::audit::{AuditLog, AuditWriter, Retention, TestHooks, Verdict, verify};
use myxterm_agent_policy::grants::{
    AgentPin, Capability, Grant, Grants, HopPin, LabelPin, LegacyPin, MethodsPin, ProfilePin,
    ProxyPin, Scope,
};
use myxterm_agent_service::connect::{SecretUse, Secrets};
use myxterm_agent_service::{
    Config, DecideError, Event, LiveProfile, PauseReason, Profiles, ReviewChanged, Service,
    UserDecision,
};
use myxterm_mcp::tools::ToolCall;
use myxterm_mcp::wire::{ErrorCode, Ran, Status, ToolResult};
use myxterm_ssh::Secret;
use russh::MethodKind;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::*;

const CLIENT: &str = "opencode-7f3a";
const USER: &str = "tester";

fn server() -> TestServer {
    TestServer::start(
        3,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some("pw-lab-1".into()),
            ..Default::default()
        },
    )
}

fn pin(server: &TestServer, class: EnvClass, host_key: String) -> ProfilePin {
    ProfilePin {
        profile_id: "p1".into(),
        name: "lab-web".into(),
        class: class.as_str().into(),
        label: LabelPin {
            tag: Some("lab".into()),
            production_like: false,
            lab_class: class == EnvClass::Lab,
        },
        engine: "builtin".into(),
        target: HopPin {
            host: "127.0.0.1".into(),
            port: server.port(),
            user: USER.into(),
            credential: Some("cred-1".into()),
            identity_files: vec![],
            certificate_files: vec![],
            default_identities: false,
            identity_fingerprints: vec![],
            methods: MethodsPin {
                password: true,
                ..MethodsPin::default()
            },
            legacy: LegacyPin::default(),
            host_key,
            // The test server listens on a high port: the human ticked it in the grant.
            password_to_port: true,
        },
        jumps: vec![],
        proxy: None,
        proxy_command: vec![],
        agent: AgentPin::Disabled,
        notes: String::new(),
    }
}

fn grant(p: ProfilePin) -> Grant {
    let now = jiff::Timestamp::now();
    Grant {
        id: "g1".into(),
        client: CLIENT.into(),
        created: now.to_string(),
        expires: (now + jiff::SignedDuration::from_hours(1)).to_string(),
        scope: Scope::Profile,
        capabilities: vec![Capability::Exec],
        show_addresses: false,
        max_output_bytes: None,
        timeout_s: None,
        profiles: vec![p],
    }
}

/// The app's resolver, with a count of lookups (an ungranted id must never reach it, addendum 7.1).
struct Live(Mutex<LiveProfile>, std::sync::atomic::AtomicUsize);

impl Profiles for Live {
    fn live(&self, id: &str) -> Option<LiveProfile> {
        self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let l = self.0.lock().unwrap().clone();
        (l.pin.profile_id == id).then_some(l)
    }
}

/// The vault: releases `cred-1` only for exactly 127.0.0.1:<port> as `tester`.
#[derive(Default)]
struct Vault {
    port: u16,
    exact: bool,
    /// The host's key was replaced in the app and nobody signed in to it since.
    replaced: std::sync::atomic::AtomicBool,
    reads: std::sync::atomic::AtomicUsize,
    /// The session is edited to another port while its login is read.
    edits: Mutex<Option<Arc<Live>>>,
}

impl Secrets for Vault {
    fn exact_scope_password(
        &self,
        c: &str,
        host: &str,
        port: u16,
        user: &str,
        used_for: SecretUse,
    ) -> Option<Secret> {
        assert_eq!(used_for, SecretUse::SshHop(0));
        self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(live) = self.edits.lock().unwrap().take() {
            live.0.lock().unwrap().pin.target.port ^= 1;
        }
        (self.exact && c == "cred-1" && host == "127.0.0.1" && port == self.port && user == USER)
            .then(|| Secret::new("pw-lab-1"))
    }

    fn host_key_replaced(&self, host: &str, port: u16) -> bool {
        host == "127.0.0.1"
            && port == self.port
            && self.replaced.load(std::sync::atomic::Ordering::SeqCst)
    }
}

struct Rig {
    server: TestServer,
    service: Service,
    events: Arc<Mutex<Vec<Event>>>,
    live: Arc<Live>,
    vault: Arc<Vault>,
    audit_dir: PathBuf,
    /// Holds or fails the audit writer, to force interleavings (step-2 recheck R5).
    hooks: Arc<TestHooks>,
    _dir: tempfile::TempDir,
}

fn rig_with(class: EnvClass, pinned_key: Option<String>, exact: bool) -> Rig {
    rig_on(server(), class, pinned_key, exact)
}

fn rig_on(server: TestServer, class: EnvClass, pinned_key: Option<String>, exact: bool) -> Rig {
    rig_pinned(server, class, pinned_key, exact, |_| {})
}

fn rig_pinned(
    server: TestServer,
    class: EnvClass,
    pinned_key: Option<String>,
    exact: bool,
    change: impl FnOnce(&mut ProfilePin),
) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let audit_dir = dir.path().join("agents");
    let key = pinned_key.unwrap_or_else(|| server.host_key.to_openssh());
    let mut p = pin(&server, class, key);
    change(&mut p);
    let mut live_pin = p.clone();
    live_pin.target.host_key.clear();
    let live = Arc::new(Live(
        Mutex::new(LiveProfile {
            pin: live_pin,
            class,
            folder: vec!["lab".into()],
        }),
        std::sync::atomic::AtomicUsize::new(0),
    ));
    let events: Arc<Mutex<Vec<Event>>> = Arc::default();
    let ev = events.clone();
    let audit =
        AuditWriter::spawn(AuditLog::open(&audit_dir, Retention::default()).unwrap()).unwrap();
    let hooks = audit.test_hooks();
    let vault = Arc::new(Vault {
        port: server.port(),
        exact,
        ..Vault::default()
    });
    let service = Service::new(
        Config {
            known_hosts: vec![dir.path().join("known_hosts")],
        },
        Grants::new(vec![grant(p)]).unwrap(),
        live.clone(),
        vault.clone(),
        audit,
        move |e| ev.lock().unwrap().push(e),
        tokio::runtime::Handle::current(),
    );
    service
        .allow_this_run(&service.review().digest)
        .expect("review unchanged");
    service.pair_client(CLIENT);
    Rig {
        server,
        service,
        events,
        live,
        vault,
        audit_dir,
        hooks,
        _dir: dir,
    }
}

fn rig() -> Rig {
    rig_with(EnvClass::Lab, None, true)
}

fn run(command: &str, wait_s: u32) -> ToolCall {
    ToolCall::RunCommand {
        profile_id: "p1".into(),
        command: command.into(),
        timeout_s: 10,
        max_output_bytes: 32 * 1024,
        wait_s,
        reason: Some("check uptime".into()),
        expected: None,
    }
}

fn status(id: &str, wait_s: u32) -> ToolCall {
    ToolCall::CommandStatus {
        request_id: id.into(),
        wait_s,
    }
}

async fn call(r: &Rig, c: ToolCall) -> ToolResult {
    r.service.call(1, CLIENT, c, |_| {}, |_| {}).await
}

fn cards(r: &Rig) -> Vec<myxterm_agent_service::ApprovalCard> {
    r.events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            Event::Approval(c) => Some((**c).clone()),
            _ => None,
        })
        .collect()
}

/// The UI shows the card: returns its render token.
fn present(r: &Rig, id: &str) -> u64 {
    let render = cards(r)
        .iter()
        .find(|c| c.request_id == id)
        .map(|c| c.render)
        .unwrap();
    r.service.card_presented(id, render);
    render
}

/// Presents the card, waits out the arming delay, approves.
async fn approve_with(r: &Rig, id: &str, repeat: Option<Duration>) -> Result<(), DecideError> {
    let render = present(r, id);
    tokio::time::sleep(Duration::from_millis(650)).await;
    r.service
        .decide(id, render, UserDecision::Approve { repeat })
}

async fn approve(r: &Rig, id: &str) {
    approve_with(r, id, None).await.unwrap();
}

fn audit_text(r: &Rig) -> String {
    std::fs::read_dir(&r.audit_dir)
        .unwrap()
        .map(|e| std::fs::read_to_string(e.unwrap().path()).unwrap_or_default())
        .collect()
}

fn audit_events(r: &Rig) -> Vec<String> {
    let mut out = Vec::new();
    let mut files: Vec<_> = std::fs::read_dir(&r.audit_dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
        .collect();
    files.sort();
    for f in files {
        for line in std::fs::read_to_string(f).unwrap().lines() {
            let v: serde_json::Value = serde_json::from_str(line).unwrap();
            out.push(v["event"].as_str().unwrap_or_default().to_string());
        }
    }
    out
}

/// GHSA-46cm-f6wh-mw2h: a login read for a session that was edited meanwhile isn't sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_login_of_a_session_edited_meanwhile_isnt_sent() {
    let r = rig();
    *r.vault.edits.lock().unwrap() = Some(r.live.clone());
    let id = call(&r, run("uptime", 0)).await.request_id.unwrap();
    approve(&r, &id).await;
    let done = call(&r, status(&id, 10)).await;
    assert_ne!(done.status, Status::Completed, "{done:?}");
    assert_eq!(r.vault.reads.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(!r.server.events().iter().any(|e| e.starts_with("exec:")));
    let ev = audit_events(&r);
    assert!(ev.iter().any(|e| e == "secret_refused"), "{ev:?}");
    assert!(!ev.iter().any(|e| e == "secret_released"), "{ev:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_is_sent_before_the_human_approves() {
    let r = rig();
    let first = call(&r, run("uptime", 0)).await;
    assert_eq!(first.status, Status::PendingApproval, "{first:?}");
    let id = first.request_id.clone().unwrap();
    assert_eq!(r.server.count("auth:"), 0, "no connection before approval");
    let c = cards(&r);
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].command, "uptime");
    assert_eq!(
        c[0].destination,
        format!("{USER}@127.0.0.1:{}", r.server.port())
    );
    assert!(c[0].new_command && c[0].repeat_allowed);
    // The card names what goes with the command (review M6).
    assert_eq!(c[0].grant, "g1");
    assert_eq!(c[0].releases.len(), 1);
    assert_eq!(c[0].releases[0].credential, "cred-1");
    assert_eq!(c[0].releases[0].used_for, SecretUse::SshHop(0));
    assert!(c[0].proxy.is_none() && c[0].proxy_command.is_empty() && c[0].legacy.is_empty());
    // The approve control is armed only after the card was presented for the delay, also in the service.
    assert_eq!(
        r.service
            .decide(&id, c[0].render, UserDecision::Approve { repeat: None }),
        Err(DecideError::NotArmed)
    );
    approve(&r, &id).await;
    let done = call(&r, status(&id, 10)).await;
    assert_eq!(done.status, Status::Completed, "{done:?}");
    assert_eq!(done.exit_code, Some(7));
    assert_eq!(done.stdout.as_ref().unwrap().head, "ran: uptime\n");
    assert_eq!(done.stderr.as_ref().unwrap().head, "err\n");
    assert!(
        done.host.as_ref().unwrap().address.is_none(),
        "addresses hidden by default"
    );
    assert_eq!(
        r.server
            .events()
            .iter()
            .filter(|e| e.starts_with("exec:"))
            .count(),
        1
    );
    // Audit: request, then approval, then finish; and the chain verifies.
    let ev = audit_events(&r);
    let pos = |name: &str| ev.iter().position(|e| e == name).unwrap();
    assert!(pos("command_requested") < pos("approved"));
    assert!(pos("approved") < pos("secret_released"));
    assert!(pos("secret_released") < pos("command_finished"));
    assert!(
        !audit_text(&r).contains("pw-lab-1"),
        "never the secret itself"
    );
    drop(r.service);
    assert!(matches!(
        verify(&r.audit_dir).unwrap().verdict,
        Verdict::Consistent
    ));
}

/// SSH-006: the certificate file of the session signs the agent's command in, on the pinned host key.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chosen_certificate_signs_an_agents_command_in() {
    use russh::keys::ssh_key::certificate::{Builder, CertType};
    let files = tempfile::tempdir().unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let user_key = ed25519(60);
    let key = write_key(files.path(), "id_agent", &user_key);
    let mut b = Builder::new(
        vec![3; 16],
        user_key.public_key().key_data().clone(),
        now - 60,
        now + 600,
    )
    .unwrap();
    b.cert_type(CertType::User).unwrap();
    b.key_id("agent cert").unwrap();
    b.valid_principal(USER).unwrap();
    let chosen = files.path().join("chosen.pub");
    let cert = b.sign(&ed25519(70)).unwrap();
    std::fs::write(&chosen, cert.to_openssh().unwrap()).unwrap();
    let server = TestServer::start(
        3,
        ServerOpts {
            methods: vec![MethodKind::PublicKey],
            user_authority: Some(ed25519(70).public_key().clone()),
            ..Default::default()
        },
    );
    let r = rig_pinned(server, EnvClass::Lab, None, true, |p| {
        p.target.identity_files = vec![key.display().to_string()];
        p.target.certificate_files = vec![chosen.display().to_string()];
        p.target.methods.password = false;
        p.target.methods.key_files = true;
        p.target.credential = None;
    });
    let first = call(&r, run("uptime", 0)).await;
    let id = first.request_id.clone().unwrap();
    approve(&r, &id).await;
    let done = call(&r, status(&id, 10)).await;
    assert_eq!(done.status, Status::Completed, "{done:?}");
    assert_eq!(r.server.count("auth:certificate:agent cert:ok"), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejection_returns_the_note_and_sends_nothing() {
    let r = rig();
    let id = call(&r, run("rm -rf /tmp/x", 0)).await.request_id.unwrap();
    r.service
        .decide(
            &id,
            1,
            UserDecision::Reject {
                note: Some("not on this host\u{1b}[2J".into()),
            },
        )
        .unwrap();
    let res = call(&r, status(&id, 5)).await;
    assert_eq!(res.status, Status::Rejected);
    assert_eq!(res.note.as_deref(), Some("not on this host"));
    assert_eq!(r.server.count("auth:"), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn permission_pairing_and_pause_come_first() {
    let r = rig();
    let other = r
        .service
        .call(1, "claude-code-91c0", run("id", 0), |_| {}, |_| {})
        .await;
    assert_eq!(other.error, Some(ErrorCode::UnknownClient));
    let waiting = call(&r, run("uptime", 0)).await.request_id.unwrap();
    r.service.pause_client(CLIENT);
    assert_eq!(
        call(&r, run("id", 0)).await.error,
        Some(ErrorCode::ClientPaused)
    );
    // A pause withdraws the client's waiting cards; status still works for a paused client (review S3, S4).
    let w = call(&r, status(&waiting, 0)).await;
    // Addendum 7.1: nothing was sent, so `withdrawn`, not `cancelled` (which means "may have run").
    assert_eq!(w.status, Status::Withdrawn, "{w:?}");
    assert_eq!(w.error, Some(ErrorCode::ClientPaused));
    r.service.resume_client(CLIENT);
    assert_eq!(call(&r, run("id", 0)).await.status, Status::PendingApproval);

    let fresh = rig();
    let svc = Service::new(
        Config {
            known_hosts: vec![],
        },
        Grants::default(),
        fresh.live.clone(),
        Arc::new(myxterm_agent_service::connect::NoSecrets),
        AuditWriter::spawn(
            AuditLog::open(&fresh.audit_dir.join("x"), Retention::default()).unwrap(),
        )
        .unwrap(),
        |_| {},
        tokio::runtime::Handle::current(),
    );
    svc.pair_client(CLIENT);
    let r2 = svc.call(1, CLIENT, run("id", 0), |_| {}, |_| {}).await;
    assert_eq!(
        r2.error,
        Some(ErrorCode::ReviewNeeded),
        "per-run permission first"
    );
    // Before Allow a malformed call gets the same answer as any other (step-3d review).
    let bad = svc.call(2, CLIENT, run("", 0), |_| {}, |_| {}).await;
    assert_eq!(bad.error, Some(ErrorCode::ReviewNeeded));
    assert!(!svc.status().allowed);
    // After Allow it is refused for what it is.
    svc.allow_this_run(&svc.review().digest).unwrap();
    let bad = svc.call(3, CLIENT, run("", 0), |_| {}, |_| {}).await;
    assert_eq!(bad.error, Some(ErrorCode::InvalidArguments));
    assert!(svc.status().allowed);
    svc.stop_all();
    let st = svc.status();
    assert!(!st.allowed && st.stopped_by_user && !st.stopped);
}

/// The start-up review lists suspensions before anything is allowed (step-3d review S10).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pin_recheck_suspends_before_any_call() {
    let r = rig();
    assert_eq!(r.service.status().suspended, 0);
    r.live.0.lock().unwrap().pin.target.port += 1;
    r.service.recheck_pins();
    assert_eq!(r.service.status().suspended, 1);
    assert_eq!(r.service.review().suspended.len(), 1);
    // Rechecking again changes nothing.
    r.service.recheck_pins();
    assert_eq!(r.service.status().suspended, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_changed_profile_suspends_without_a_card() {
    let r = rig();
    r.live.0.lock().unwrap().pin.target.port += 1;
    let res = call(&r, run("id", 0)).await;
    assert_eq!(res.error, Some(ErrorCode::GrantSuspended));
    assert!(cards(&r).is_empty());
    assert!(r.events.lock().unwrap().iter().any(|e| matches!(
        e,
        Event::GrantSuspended {
            host_key: false,
            ..
        }
    )));
    // Confirm clears a non-host-key suspension only after the human looked.
    r.live.0.lock().unwrap().pin.target.port -= 1;
    let repinned = r.service.grants().get("g1").unwrap().profiles[0].clone();
    assert!(r.service.confirm_suspension("g1", "p1", repinned));
    assert_eq!(call(&r, run("id", 0)).await.status, Status::PendingApproval);
    // Design 7.3: the suspension (with what changed) and the confirmation are both audited.
    assert!(r.service.flush_audit(Duration::from_secs(5)));
    let ev = audit_events(&r);
    let at = |e: &str| ev.iter().position(|x| x == e);
    assert!(
        at("grant_suspended") < at("grant_confirmed") && at("grant_suspended").is_some(),
        "{ev:?}"
    );
    assert!(
        audit_text(&r).contains("\"changes\":[{"),
        "the changed pins are recorded"
    );
}

/// Review 3e S2: confirm_suspension holds the invariants itself: only the live profile, the pinned key for a
/// host:port already pinned, and the notes the grant had.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn confirm_takes_only_the_live_profile_with_the_pinned_keys_and_notes() {
    let r = rig();
    r.live.0.lock().unwrap().pin.target.user = "other".into();
    assert_eq!(
        call(&r, run("id", 0)).await.error,
        Some(ErrorCode::GrantSuspended)
    );
    let old = r.service.grants().get("g1").unwrap().profiles[0].clone();
    let mut live = old.clone();
    live.target.user = "other".into();
    let mut not_live = live.clone();
    not_live.target.user = "third".into();
    assert!(!r.service.confirm_suspension("g1", "p1", not_live));
    let mut other_key = live.clone();
    other_key.target.host_key = r.server.host_key.to_openssh().replace('A', "B");
    assert!(!r.service.confirm_suspension("g1", "p1", other_key));
    let mut other_notes = live.clone();
    other_notes.notes = "new advice".into();
    assert!(!r.service.confirm_suspension("g1", "p1", other_notes));
    assert!(r.service.confirm_suspension("g1", "p1", live));
    assert_eq!(call(&r, run("id", 0)).await.status, Status::PendingApproval);
}

fn run_on(profile: &str, command: &str) -> ToolCall {
    ToolCall::RunCommand {
        profile_id: profile.into(),
        command: command.into(),
        timeout_s: 10,
        max_output_bytes: 32 * 1024,
        wait_s: 0,
        reason: None,
        expected: None,
    }
}

/// Addendum 7.1 (review M3): for an id the client holds no grant for, the answer is byte-identical whether the
/// profile is absent, LAB or PROD, and the app's resolver is never asked: no oracle for which profiles exist.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ungranted_id_learns_nothing_about_the_profile() {
    let r = rig();
    r.service.set_grants(Grants::default());
    let wire = |t: &ToolResult| t.to_mcp().to_string();
    let absent = call(&r, run_on("no-such-profile", "id")).await;
    let lab = call(&r, run_on("p1", "id")).await;
    r.live.0.lock().unwrap().class = EnvClass::Prod;
    let prod = call(&r, run_on("p1", "id")).await;
    assert_eq!(absent.error, Some(ErrorCode::NotGranted));
    assert_eq!(wire(&absent), wire(&lab));
    assert_eq!(wire(&lab), wire(&prod));
    assert_eq!(
        r.live.1.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "no lookup for an ungranted id"
    );
    assert!(cards(&r).is_empty());
}

/// Addendum 7.1 (review M8, S11): list_profiles keeps its "LAB or STG" promise after a granted profile became PROD,
/// and an empty first page says why.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_profiles_lists_only_profiles_an_agent_could_use_now() {
    let r = rig();
    let list = ToolCall::ListProfiles {
        filter: None,
        limit: 50,
        cursor: None,
    };
    let before = call(&r, list.clone()).await;
    assert_eq!(before.profiles.as_ref().map(Vec::len), Some(1));
    assert!(before.hint.is_none());
    r.live.0.lock().unwrap().class = EnvClass::Prod;
    let after = call(&r, list).await;
    assert_eq!(after.profiles.as_ref().map(Vec::len), Some(0), "{after:?}");
    assert!(
        after
            .hint
            .as_deref()
            .unwrap_or_default()
            .contains("Agents page")
    );
}

/// Fable 3d-2 Q8: list_profiles serves the grant's copy of the notes for agents in a block of its own; notes that
/// hold a private key are left out with no sign to the agent, flagged for the human and audited once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_profiles_serves_the_grants_notes_and_withholds_secrets() {
    let r = rig();
    let list = ToolCall::ListProfiles {
        filter: None,
        limit: 50,
        cursor: None,
    };
    let plain = call(&r, list.clone()).await;
    assert!(plain.agent_notes.is_empty());
    let with_notes = |id: &str, text: &str| {
        let mut g = r.service.grants().list()[0].clone();
        g.id = id.into();
        g.profiles[0].notes = text.into();
        g
    };
    let old = r.service.grants().list()[0].id.clone();
    r.service
        .add_grant(
            with_notes("g2", "restart with systemctl restart web"),
            &[old],
        )
        .unwrap();
    let served = call(&r, list.clone()).await;
    assert_eq!(
        served.agent_notes.get("p1").map(String::as_str),
        Some("restart with systemctl restart web")
    );
    // The session's own notes changing later does not reach the agent: the live pin is not consulted for notes.
    r.live.0.lock().unwrap().pin.notes = "something else".into();
    let still = call(&r, list.clone()).await;
    assert_eq!(still.agent_notes, served.agent_notes);
    let key = concat!("-----BEGIN ", "OPENSSH PRIVATE KEY-----");
    r.service
        .add_grant(with_notes("g3", &format!("key: {key}")), &["g2".into()])
        .unwrap();
    let withheld = call(&r, list.clone()).await;
    let _ = call(&r, list).await;
    assert!(withheld.agent_notes.is_empty());
    assert!(!withheld.notes_omitted, "no sign to the agent");
    assert_eq!(withheld.profiles.as_ref().map(Vec::len), Some(1));
    assert!(
        r.service
            .notes_withheld()
            .contains(&("g3".to_string(), "p1".to_string()))
    );
    assert!(r.service.flush_audit(Duration::from_secs(5)));
    let ev = audit_events(&r);
    assert_eq!(
        ev.iter().filter(|e| *e == "agent_notes_withheld").count(),
        1,
        "{ev:?}"
    );
    assert!(!audit_text(&r).contains("PRIVATE KEY"));
}

/// Addendum 7.1 (review S3): every way a waiting request can end reaches a waiting `command_status` at once, not at
/// the end of its wait_s, and says nothing ran.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_end_reaches_the_waiting_call_at_once() {
    for case in [
        "reject",
        "pause",
        "revoke",
        "stop",
        "grants",
        "connection",
        "cancel",
    ] {
        let r = rig();
        let id = call(&r, run("uptime", 0)).await.request_id.unwrap();
        let waiting = call(&r, status(&id, 25));
        let trigger = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            match case {
                "reject" => {
                    let render = present(&r, &id);
                    r.service
                        .decide(&id, render, UserDecision::Reject { note: None })
                        .unwrap();
                }
                "pause" => r.service.pause_client(CLIENT),
                "revoke" => r.service.revoke_client(CLIENT),
                "stop" => r.service.stop_all(),
                "grants" => r.service.set_grants(Grants::default()),
                "connection" => r.service.end_connection(1),
                _ => {
                    let c = ToolCall::CancelCommand {
                        request_id: id.clone(),
                    };
                    r.service.call(2, CLIENT, c, |_| {}, |_| {}).await;
                }
            }
        };
        let started = std::time::Instant::now();
        let (res, ()) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(waiting, trigger)
        })
        .await
        .unwrap_or_else(|_| panic!("{case}: still waiting after 2 s"));
        assert!(started.elapsed() < Duration::from_secs(2), "{case}");
        let expected = if case == "reject" {
            Status::Rejected
        } else {
            Status::Withdrawn
        };
        assert_eq!(res.status, expected, "{case}: {res:?}");
        assert_eq!(
            res.status.ran(res.error),
            myxterm_mcp::wire::Ran::No,
            "{case}"
        );
    }
}

/// Addendum 7.1 (review S1): a pending result says when the card expires.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pending_result_says_when_the_card_expires() {
    let r = rig();
    let res = call(&r, run("uptime", 0)).await;
    assert_eq!(res.status, Status::PendingApproval);
    let left = res.approval_expires_in_s.expect("expiry");
    let wait = myxterm_agent_policy::rules::limits::APPROVAL_WAIT.as_secs();
    assert!(left <= wait && left + 5 >= wait, "{left}");
    let meta: serde_json::Value =
        serde_json::from_str(res.to_mcp()["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(meta["ran"], "no");
    assert_eq!(meta["next"], "wait");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_profile_that_became_prod_is_not_granted() {
    let r = rig();
    r.live.0.lock().unwrap().class = EnvClass::Prod;
    // The client holds a grant naming it: it is told the profile can't be used any more (addendum 7.1).
    assert_eq!(
        call(&r, run("id", 0)).await.error,
        Some(ErrorCode::NotGrantable)
    );
    assert!(cards(&r).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_key_mismatch_refuses_before_sign_in_and_suspends_for_good() {
    let other = host_key_of(&ed25519(77)).to_openssh();
    let r = rig_with(EnvClass::Lab, Some(other), true);
    let id = call(&r, run("id", 0)).await.request_id.unwrap();
    approve(&r, &id).await;
    let res = call(&r, status(&id, 10)).await;
    assert_eq!(res.status, Status::NotStarted, "{res:?}");
    assert_eq!(res.error, Some(ErrorCode::HostKeyMismatch));
    assert_eq!(
        r.server.count("auth:"),
        0,
        "no credential before the key matched"
    );
    assert!(
        r.events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, Event::GrantSuspended { host_key: true, .. }))
    );
    let repinned = r.service.grants().get("g1").unwrap().profiles[0].clone();
    assert!(
        !r.service.confirm_suspension("g1", "p1", repinned),
        "never cleared by Confirm"
    );
    assert_eq!(
        call(&r, run("id", 0)).await.error,
        Some(ErrorCode::GrantSuspended)
    );
}

/// HOST_KEY_REPLACE_R3 N2: the grant pins the host's current key, so the connection is verified, but that key was
/// replaced on the card and nobody signed in to the host since: the vault isn't read, nothing is sent, and the agent is
/// told what the user has to do. Once somebody signed in, the same grant works.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_saved_password_never_goes_to_a_replaced_host_key_nobody_signed_in_to() {
    use std::sync::atomic::Ordering::SeqCst;
    let r = rig();
    r.vault.replaced.store(true, SeqCst);
    let id = call(&r, run("id", 0)).await.request_id.unwrap();
    approve(&r, &id).await;
    let res = call(&r, status(&id, 10)).await;
    assert_eq!(res.status, Status::NotStarted, "{res:?}");
    assert_eq!(res.error, Some(ErrorCode::HostKeyReplaced));
    let text = res.to_mcp().to_string();
    assert!(text.contains("must open the session in MyXterm"), "{text}");
    assert_eq!(r.vault.reads.load(SeqCst), 0, "the vault wasn't read");
    assert_eq!(
        r.server.count("auth:password"),
        0,
        "{:?}",
        r.server.events()
    );
    let events = audit_events(&r);
    assert!(events.iter().any(|e| e == "secret_refused"), "{events:?}");
    assert!(!events.iter().any(|e| e == "secret_released"), "{events:?}");
    assert!(
        r.service.grants().get("g1").is_some(),
        "the grant stays as it is"
    );

    r.vault.replaced.store(false, SeqCst);
    let id = call(&r, run("id", 0)).await.request_id.unwrap();
    approve(&r, &id).await;
    let res = call(&r, status(&id, 10)).await;
    assert_eq!(res.status, Status::Completed, "{res:?}");
    assert_eq!(r.vault.reads.load(SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_password_without_exact_scope_is_never_released() {
    let r = rig_with(EnvClass::Lab, None, false);
    let id = call(&r, run("id", 0)).await.request_id.unwrap();
    approve(&r, &id).await;
    let res = call(&r, status(&id, 10)).await;
    assert_eq!(res.status, Status::NotStarted, "{res:?}");
    assert_eq!(res.error, Some(ErrorCode::SignInNeeded));
    assert_eq!(
        r.server.count("auth:password"),
        0,
        "{:?}",
        r.server.events()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_private_key_in_the_command_is_withheld_and_pauses() {
    let r = rig();
    let cmd = concat!("echo '-----BEGIN ", "OPENSSH PRIVATE KEY-----' > k");
    let res = call(&r, run(cmd, 0)).await;
    // Review 3b-3 M1: nothing ran and there was no output, so not `withheld` (which reads as "ran").
    assert_eq!(
        (res.status, res.error, res.ran),
        (
            Status::Withdrawn,
            Some(ErrorCode::ClientPaused),
            Some(Ran::No)
        )
    );
    assert!(cards(&r).is_empty());
    assert!(r.events.lock().unwrap().iter().any(|e| matches!(
        e,
        Event::ClientPaused {
            reason: PauseReason::KnownSecret,
            ..
        }
    )));
    // The refused record holds a hash, never the text.
    let text: String = std::fs::read_dir(&r.audit_dir)
        .unwrap()
        .map(|e| std::fs::read_to_string(e.unwrap().path()).unwrap_or_default())
        .collect();
    assert!(!text.contains("PRIVATE KEY"));
    assert_eq!(
        call(&r, run("id", 0)).await.error,
        Some(ErrorCode::ClientPaused)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn duplicates_queue_limits_and_the_connection_bind_requests() {
    let r = rig();
    let a = call(&r, run("id", 0)).await.request_id.unwrap();
    let b = call(&r, run("id", 0)).await.request_id.unwrap();
    assert_eq!(a, b, "the same pending request is returned");
    for i in 0..4 {
        assert_eq!(
            call(&r, run(&format!("echo {i}"), 0)).await.status,
            Status::PendingApproval
        );
    }
    assert_eq!(
        call(&r, run("echo 9", 0)).await.error,
        Some(ErrorCode::Busy)
    );
    // The bridge goes away: every request of that connection ends.
    r.service.end_connection(1);
    let res = call(&r, status(&a, 1)).await;
    assert_eq!(res.status, Status::Withdrawn);
    // Another client can't read it.
    let foreign = r
        .service
        .call(2, "claude-code-91c0", status(&a, 0), |_| {}, |_| {})
        .await;
    assert_eq!(foreign.error, Some(ErrorCode::UnknownClient));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_exact_repeat_window_covers_identical_bytes_only() {
    let r = rig();
    let id = call(&r, run("uptime", 0)).await.request_id.unwrap();
    approve_with(&r, &id, Some(Duration::from_secs(5 * 60)))
        .await
        .unwrap();
    assert_eq!(call(&r, status(&id, 10)).await.status, Status::Completed);
    let again = call(&r, run("uptime", 10)).await;
    assert_eq!(again.status, Status::Completed, "{again:?}");
    assert_eq!(cards(&r).len(), 1, "no second card");
    let other = call(&r, run("uptime ", 0)).await;
    assert_eq!(other.status, Status::PendingApproval);
    assert_eq!(cards(&r).len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repeat_windows_take_only_the_fixed_lengths() {
    // STG and LAB allow exact-repeat windows (design 7.6); PROD is never grantable at all.
    let r = rig_with(EnvClass::Stg, None, true);
    let first = call(&r, run("uptime", 0)).await;
    let id = first
        .request_id
        .clone()
        .unwrap_or_else(|| panic!("{first:?}"));
    assert!(cards(&r)[0].repeat_allowed);
    assert_eq!(
        approve_with(&r, &id, Some(Duration::from_secs(7 * 60))).await,
        Err(DecideError::RepeatNotAllowed)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_and_timeout_report_what_may_have_happened() {
    // The second one has reached the server, which hasn't said so yet (BUG-260).
    for command in ["hang", "no answer"] {
        cancel_reports_what_may_have_happened(command).await;
    }
}

async fn cancel_reports_what_may_have_happened(command: &str) {
    let r = rig();
    let id = call(&r, run(command, 0)).await.request_id.unwrap();
    approve(&r, &id).await;
    // Wait until it runs, then cancel the running command.
    for _ in 0..100 {
        if r.server.count("exec:") == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let c = call(
        &r,
        ToolCall::CancelCommand {
            request_id: id.clone(),
        },
    )
    .await;
    // Review 3b-3 M1: the cancel answers with the command's state, never a bare "done": it was running.
    assert_eq!(
        (c.status, c.ran),
        (Status::Running, Some(Ran::Unknown)),
        "{c:?}"
    );
    let res = call(&r, status(&id, 10)).await;
    assert_eq!(res.status, Status::Cancelled, "{res:?}");
}

/// REG-299 (TEAM-001, review R2, question 3): a person has taken the new place of a session, so what runs at the old one ends
/// and what waited for it is withdrawn; another session's isn't touched.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_that_leads_elsewhere_ends_what_runs_at_the_old_place() {
    let r = rig();
    let id = call(&r, run("hang", 0)).await.request_id.unwrap();
    approve(&r, &id).await;
    for _ in 0..100 {
        if r.server.count("exec:") == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    r.service.end_profile("p2");
    assert_eq!(call(&r, status(&id, 0)).await.status, Status::Running);
    r.service.end_profile("p1");
    let res = call(&r, status(&id, 10)).await;
    assert_eq!(res.status, Status::Cancelled, "{res:?}");

    let r = rig();
    let id = call(&r, run("uptime", 0)).await.request_id.unwrap();
    r.service.end_profile("p1");
    assert!(ended(&r, &id));
    let res = call(&r, status(&id, 0)).await;
    assert_eq!((res.status, res.ran), (Status::Withdrawn, Some(Ran::No)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn arming_counts_from_presentation_and_needs_the_current_render() {
    let r = rig();
    let id = call(&r, run("uptime", 0)).await.request_id.unwrap();
    let render = cards(&r)[0].render;
    let approve_now = || {
        r.service
            .decide(&id, render, UserDecision::Approve { repeat: None })
    };
    // Waiting in a background tab arms nothing (review M4).
    tokio::time::sleep(Duration::from_millis(650)).await;
    assert_eq!(approve_now(), Err(DecideError::NotArmed));
    r.service.card_presented(&id, render);
    assert_eq!(approve_now(), Err(DecideError::NotArmed), "too soon");
    assert_eq!(
        r.service
            .decide(&id, render + 1, UserDecision::Approve { repeat: None }),
        Err(DecideError::StaleRender)
    );
    tokio::time::sleep(Duration::from_millis(650)).await;
    r.service.card_hidden(&id);
    assert_eq!(approve_now(), Err(DecideError::NotArmed), "hidden again");
    assert_eq!(r.server.count("auth:"), 0);
    approve(&r, &id).await;
    assert_eq!(call(&r, status(&id, 10)).await.status, Status::Completed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rejected_card_can_not_be_approved_while_the_rejection_is_written() {
    let r = rig();
    let id = call(&r, run("reboot", 0)).await.request_id.unwrap();
    let render = present(&r, &id);
    tokio::time::sleep(Duration::from_millis(650)).await;
    // The rejection record is still being written while the second click arrives (step-2 recheck R5).
    let hold = r.hooks.hold.lock().unwrap();
    r.service
        .decide(&id, render, UserDecision::Reject { note: None })
        .unwrap();
    // One transition per card (review M2).
    assert_eq!(
        r.service
            .decide(&id, render, UserDecision::Approve { repeat: None }),
        Err(DecideError::NotPending)
    );
    drop(hold);
    assert_eq!(call(&r, status(&id, 5)).await.status, Status::Rejected);
    assert_eq!(r.server.count("auth:"), 0);
    assert!(!audit_events(&r).iter().any(|e| e == "approved"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
// The audit writer is held on purpose while the cancel call runs: the call never waits for the writer.
#[allow(clippy::await_holding_lock)]
async fn a_cancel_right_after_the_approval_is_not_lost() {
    let r = rig();
    let id = call(&r, run("uptime", 0)).await.request_id.unwrap();
    let render = present(&r, &id);
    tokio::time::sleep(Duration::from_millis(650)).await;
    let hold = r.hooks.hold.lock().unwrap();
    r.service
        .decide(&id, render, UserDecision::Approve { repeat: None })
        .unwrap();
    // While the approval record is written: the cancel is stored and the run never starts (review M1).
    let c = call(
        &r,
        ToolCall::CancelCommand {
            request_id: id.clone(),
        },
    )
    .await;
    // The approval is being written: the command is not on the host yet.
    assert!(
        matches!(c.status, Status::Connecting | Status::PendingApproval),
        "{c:?}"
    );
    assert_ne!(c.ran, Some(Ran::Yes));
    drop(hold);
    let res = call(&r, status(&id, 10)).await;
    assert_eq!(res.status, Status::Cancelled, "{res:?}");
    assert_eq!(r.server.count("exec:"), 0, "{:?}", r.server.events());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_released_earlier_in_the_run_is_refused_in_a_later_command() {
    let r = rig();
    let id = call(&r, run("id", 0)).await.request_id.unwrap();
    approve(&r, &id).await;
    assert_eq!(call(&r, status(&id, 10)).await.status, Status::Completed);
    // The saved password was released for the first command; the agent now puts it in a command (review M3).
    let res = call(&r, run("echo pw-lab-1 | sudo -S id", 0)).await;
    assert_eq!(
        (res.status, res.error, res.ran),
        (
            Status::Withdrawn,
            Some(ErrorCode::ClientPaused),
            Some(Ran::No)
        ),
        "{res:?}"
    );
    assert_eq!(cards(&r).len(), 1, "no card for it");
    assert!(r.events.lock().unwrap().iter().any(|e| matches!(
        e,
        Event::ClientPaused {
            reason: PauseReason::KnownSecret,
            ..
        }
    )));
    assert!(!audit_text(&r).contains("pw-lab-1"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removing_a_grant_withdraws_its_cards() {
    let r = rig();
    let id = call(&r, run("uptime", 0)).await.request_id.unwrap();
    r.service.set_grants(Grants::default());
    let res = call(&r, status(&id, 0)).await;
    assert_eq!(res.status, Status::Withdrawn);
    assert_eq!(res.error, Some(ErrorCode::NotGranted));
    assert!(
        r.events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, Event::RequestEnded { request_id } if *request_id == id))
    );
}

/// Review 3b-3 M1: `ran` only where it describes a command: a pruned or unknown request may have run; a list and a
/// follow-up refused at call level (agents turned off) say nothing about any command.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ran_is_said_only_about_a_command() {
    let r = rig();
    let list = call(
        &r,
        ToolCall::ListProfiles {
            filter: None,
            limit: 50,
            cursor: None,
        },
    )
    .await;
    assert_eq!((list.status, list.ran), (Status::Ok, None), "{list:?}");
    let unknown = call(&r, status("r-0000", 0)).await;
    assert_eq!(
        (unknown.error, unknown.ran),
        (Some(ErrorCode::UnknownRequest), Some(Ran::Unknown))
    );
    let unknown = call(&r, cancel("r-0000")).await;
    assert_eq!(
        (unknown.error, unknown.ran),
        (Some(ErrorCode::UnknownRequest), Some(Ran::Unknown))
    );
    let pending = call(&r, run("uptime", 0)).await;
    assert_eq!(
        (pending.status, pending.ran),
        (Status::PendingApproval, Some(Ran::No))
    );
    let id = pending.request_id.unwrap();
    r.service.stop_all();
    let off = call(&r, status(&id, 0)).await;
    assert_eq!(
        (off.error, off.ran),
        (Some(ErrorCode::AgentsOff), None),
        "{off:?}"
    );
}

fn cancel(id: &str) -> ToolCall {
    ToolCall::CancelCommand {
        request_id: id.into(),
    }
}

fn ended(r: &Rig, id: &str) -> bool {
    r.events
        .lock()
        .unwrap()
        .iter()
        .any(|e| matches!(e, Event::RequestEnded { request_id } if request_id == id))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_all_ends_everything_and_serving_again_needs_a_new_review() {
    let r = rig();
    let waiting = call(&r, run("uptime", 0)).await.request_id.unwrap();
    r.service.pause_client("other-client");
    r.service.stop_all();
    assert!(ended(&r, &waiting), "the waiting card is withdrawn");
    let res = call(&r, status(&waiting, 0)).await;
    assert_eq!(res.error, Some(ErrorCode::AgentsOff), "{res:?}");
    assert_eq!(
        call(&r, run("uptime", 0)).await.error,
        Some(ErrorCode::AgentsOff)
    );
    assert!(r.service.is_stopped_by_user() && !r.service.is_allowed());
    // Pauses survive the stop (step-3 review M10): the switch is no way to resume a paused client.
    assert_eq!(r.service.paused_clients().len(), 1);
    r.service
        .allow_this_run(&r.service.review().digest)
        .expect("same review");
    assert!(r.service.is_allowed() && !r.service.is_stopped_by_user());
    assert_eq!(
        call(&r, run("uptime", 0)).await.status,
        Status::PendingApproval
    );
    assert_eq!(r.server.count("auth:"), 0, "nothing was sent");
    tokio::time::sleep(Duration::from_millis(200)).await;
    let events = audit_events(&r);
    assert!(events.contains(&"agents_stopped".to_string()), "{events:?}");
    assert_eq!(
        events.iter().filter(|e| *e == "agents_allowed").count(),
        2,
        "{events:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_review_allowed_is_the_review_shown() {
    let r = rig();
    r.service.stop_all();
    let shown = r.service.review();
    assert_eq!(shown.clients, vec![CLIENT.to_string()]);
    assert_eq!(shown.grants.list().len(), 1);
    // An agent pairs itself, or edits a grant, after the sheet was drawn: Allow is refused.
    r.service.pair_client("planted-client");
    assert_eq!(r.service.allow_this_run(&shown.digest), Err(ReviewChanged));
    r.service.revoke_client("planted-client");
    assert_eq!(r.service.review().digest, shown.digest);
    r.service.set_grants(Grants::default());
    assert_eq!(r.service.allow_this_run(&shown.digest), Err(ReviewChanged));
    assert!(!r.service.is_allowed());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_that_keeps_withdrawing_seen_cards_is_paused() {
    let r = rig();
    // Withdrawing a card nobody looked at does not count.
    let unseen = call(&r, run("uptime 0", 0)).await.request_id.unwrap();
    assert_eq!(call(&r, cancel(&unseen)).await.status, Status::Withdrawn);
    for i in 1..=4 {
        let id = call(&r, run(&format!("uptime {i}"), 0))
            .await
            .request_id
            .unwrap();
        present(&r, &id);
        assert_eq!(call(&r, cancel(&id)).await.status, Status::Withdrawn);
        let paused = r.service.paused_clients();
        if i <= 3 {
            assert!(paused.is_empty(), "paused after {i}: {paused:?}");
        } else {
            assert_eq!(paused, vec![(CLIENT.to_string(), PauseReason::Withdrawals)]);
        }
    }
    assert_eq!(
        call(&r, run("uptime", 0)).await.error,
        Some(ErrorCode::ClientPaused)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_card_names_the_pinned_key_the_expiry_and_how_often_it_was_approved() {
    let r = rig();
    let first = call(&r, run("uptime", 0)).await.request_id.unwrap();
    let card = cards(&r).pop().unwrap();
    assert!(card.new_command && card.times_approved == 0);
    assert_eq!(card.host_keys.len(), 1);
    assert_eq!(
        card.host_keys[0].fingerprint,
        r.server.host_key.fingerprint()
    );
    assert!(
        card.host_keys[0]
            .hop
            .starts_with(&format!("{USER}@127.0.0.1:"))
    );
    assert_eq!(
        card.grant_expires,
        r.service.grants().get(&card.grant).unwrap().expires_at()
    );
    approve(&r, &first).await;
    assert_eq!(call(&r, status(&first, 10)).await.status, Status::Completed);
    let second = call(&r, run("uptime", 0)).await.request_id.unwrap();
    let card = cards(&r)
        .into_iter()
        .find(|c| c.request_id == second)
        .unwrap();
    assert!(!card.new_command);
    assert_eq!((card.times_approved, card.recent_approvals), (1, 1));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_the_card_could_not_show_whole_is_refused_before_a_card() {
    let r = rig();
    let long = "echo x\n".repeat(101);
    let res = call(&r, run(&long, 0)).await;
    assert_eq!(res.error, Some(ErrorCode::InvalidArguments), "{res:?}");
    let big = "x".repeat(4 * 1024 + 1);
    assert_eq!(
        call(&r, run(&big, 0)).await.error,
        Some(ErrorCode::InvalidArguments)
    );
    assert!(cards(&r).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_revoke_while_the_approval_is_written_runs_nothing() {
    let r = rig();
    let id = call(&r, run("uptime", 0)).await.request_id.unwrap();
    let render = present(&r, &id);
    tokio::time::sleep(Duration::from_millis(650)).await;
    let hold = r.hooks.hold.lock().unwrap();
    r.service
        .decide(&id, render, UserDecision::Approve { repeat: None })
        .unwrap();
    r.service.revoke_client(CLIENT);
    drop(hold);
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(r.server.count("auth:"), 0, "{:?}", r.server.events());
    assert_eq!(r.server.count("exec:"), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_approval_record_sends_nothing_and_stops_the_service() {
    let r = rig();
    let id = call(&r, run("uptime", 0)).await.request_id.unwrap();
    let render = present(&r, &id);
    tokio::time::sleep(Duration::from_millis(650)).await;
    r.hooks
        .fail
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = r
        .service
        .decide(&id, render, UserDecision::Approve { repeat: None });
    for _ in 0..100 {
        if r.service.is_stopped() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(r.service.is_stopped());
    assert_eq!(r.server.count("auth:"), 0, "{:?}", r.server.events());
    assert!(
        r.events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, Event::AuditFailed))
    );
    // Nothing more is approved or started; status and cancel answer the agent.
    let next = call(&r, run("id", 0)).await;
    assert_eq!(next.error, Some(ErrorCode::AuditUnavailable), "{next:?}");
}

/// Replaces the grant's pin (and the live profile, so nothing is suspended) with `edit` applied.
fn edit_pin(r: &Rig, edit: impl Fn(&mut ProfilePin)) {
    let mut g = r.service.grants().list()[0].clone();
    edit(&mut g.profiles[0]);
    let mut live = r.live.0.lock().unwrap();
    edit(&mut live.pin);
    drop(live);
    r.service.set_grants(Grants::new(vec![g]).unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_saved_password_goes_to_a_port_other_than_22_only_when_the_human_ticked_it() {
    let r = rig();
    let id = call(&r, run("uptime", 0)).await.request_id.unwrap();
    let card = cards(&r).pop().unwrap();
    assert_eq!(card.releases.len(), 1);
    assert!(card.releases[0].other_port, "drawn in the warning style");
    r.service.cancel_request(CLIENT, &id);
    edit_pin(&r, |p| p.target.password_to_port = false);
    let id = call(&r, run("uptime", 0)).await.request_id.unwrap();
    let card = cards(&r).into_iter().find(|c| c.request_id == id).unwrap();
    assert!(card.releases.is_empty(), "nothing would be sent: {card:?}");
    approve(&r, &id).await;
    let res = call(&r, status(&id, 10)).await;
    assert_eq!(res.error, Some(ErrorCode::SignInNeeded), "{res:?}");
    assert!(!audit_events(&r).iter().any(|e| e == "secret_released"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_proxy_that_needs_a_password_gets_no_card() {
    let r = rig();
    edit_pin(&r, |p| {
        p.proxy = Some(ProxyPin {
            kind: "socks5".into(),
            host: "127.0.0.1".into(),
            port: 1080,
            username: Some("proxyuser".into()),
            credential: Some("cred-1".into()),
        })
    });
    let res = call(&r, run("uptime", 0)).await;
    assert_eq!(res.error, Some(ErrorCode::SignInNeeded), "{res:?}");
    assert!(cards(&r).is_empty());
    assert_eq!(r.server.count("auth:"), 0);
}

fn report(name: &str, mut d: Vec<Duration>) {
    d.sort();
    let at = |q: f64| d[((d.len() as f64 * q) as usize).min(d.len() - 1)];
    println!(
        "BENCH {name}: n={} p50={}us p95={}us max={}us",
        d.len(),
        at(0.5).as_micros(),
        at(0.95).as_micros(),
        d.last().unwrap().as_micros()
    );
}

/// Seconds of CPU this process has used, from `ps` (macOS and Linux).
fn cpu_seconds() -> f64 {
    let out = std::process::Command::new("ps")
        .args(["-o", "time=", "-p", &std::process::id().to_string()])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    // [[dd-]hh:]mm:ss[.cc]
    text.trim()
        .rsplit(['-', ':'])
        .zip([1.0, 60.0, 3600.0, 86400.0])
        .map(|(p, m)| p.parse::<f64>().unwrap_or(0.0) * m)
        .sum()
}

/// Step-3 addendum 7.3, spans 4 to 6 (benchmark, not a gate; run with
/// `cargo test --release -p myxterm-agent-service --test service -- --ignored --nocapture latency`):
/// the human's approval to the result of `true` (each approved command opens its own SSH connection, so this includes
/// connecting and signing in to the in-process server on loopback), `list_profiles` over a 500-profile grant among
/// 10 000 known profiles, and the CPU an idle service uses while one card waits.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "benchmark"]
async fn latency_of_approval_and_listing() {
    use std::time::Instant;
    // 4. Approve -> result. Ten approvals per rig stay under the velocity brake.
    let mut approve = Vec::new();
    for _ in 0..22 {
        let r = rig();
        for k in 0..10 {
            let id = call(&r, run(&format!("true {k}"), 0))
                .await
                .request_id
                .unwrap();
            let render = present(&r, &id);
            tokio::time::sleep(Duration::from_millis(650)).await;
            let t0 = Mutex::new(None);
            let (res, ()) = tokio::join!(call(&r, status(&id, 25)), async {
                tokio::time::sleep(Duration::from_millis(20)).await;
                *t0.lock().unwrap() = Some(Instant::now());
                r.service
                    .decide(&id, render, UserDecision::Approve { repeat: None })
                    .unwrap();
            });
            let took = t0.lock().unwrap().unwrap().elapsed();
            assert_eq!(res.status, Status::Completed, "{res:?}");
            approve.push(took);
        }
    }
    report(
        "approve -> result of `true` (incl. SSH connect + sign-in, loopback, in-process server)",
        approve,
    );

    // 5. list_profiles: a 500-profile grant, 10 000 profiles known to the resolver.
    struct Many(std::collections::HashMap<String, LiveProfile>);
    impl Profiles for Many {
        fn live(&self, id: &str) -> Option<LiveProfile> {
            self.0.get(id).cloned()
        }
    }
    let server = server();
    let dir = tempfile::tempdir().unwrap();
    let base = pin(&server, EnvClass::Lab, server.host_key.to_openssh());
    let mut known = std::collections::HashMap::new();
    let mut pins = Vec::new();
    for i in 0..10_000 {
        let mut p = base.clone();
        p.profile_id = format!("p{i}");
        p.name = format!("lab-host-{i}");
        let mut live = p.clone();
        live.target.host_key.clear();
        known.insert(
            p.profile_id.clone(),
            LiveProfile {
                pin: live,
                class: EnvClass::Lab,
                folder: vec!["lab".into(), format!("rack-{}", i / 100)],
            },
        );
        if i % 20 == 0 {
            pins.push(p);
        }
    }
    let mut g = grant(base);
    g.profiles = pins;
    g.scope = Scope::FolderSnapshot {
        folder: vec!["lab".into()],
    };
    let service = Service::new(
        Config {
            known_hosts: vec![],
        },
        Grants::new(vec![g]).unwrap(),
        Arc::new(Many(known)),
        Arc::new(Vault {
            port: server.port(),
            exact: true,
            ..Vault::default()
        }),
        AuditWriter::spawn(
            AuditLog::open(&dir.path().join("audit"), Retention::default()).unwrap(),
        )
        .unwrap(),
        |_| {},
        tokio::runtime::Handle::current(),
    );
    service.allow_this_run(&service.review().digest).unwrap();
    service.pair_client(CLIENT);
    let mut list = Vec::new();
    for i in 0..20 {
        let c = ToolCall::ListProfiles {
            filter: None,
            limit: 100,
            cursor: None,
        };
        let t0 = Instant::now();
        let res = service.call(1, CLIENT, c, |_| {}, |_| {}).await;
        if i >= 5 {
            list.push(t0.elapsed());
        }
        assert_eq!(res.profiles.as_ref().map(Vec::len), Some(100));
    }
    report(
        "list_profiles, first page of 100 (500 granted of 10 000)",
        list,
    );

    // 6. Idle: one card waiting, nothing else; CPU used by the whole test process over 10 s.
    let r = rig();
    let _id = call(&r, run("uptime", 0)).await.request_id.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    let c0 = cpu_seconds();
    tokio::time::sleep(Duration::from_secs(10)).await;
    println!(
        "BENCH idle, one card waiting: {:.2} s of CPU in 10 s (whole test process, ps resolution 0.01 s)",
        cpu_seconds() - c0
    );
}

/// Step-3d review M4: what the human does on the Agents page is in the audit log (design 12), and a grant made to
/// replace another for the same client and profile leaves one grant, not two (M2).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn page_actions_are_audited_and_a_replacing_grant_leaves_one() {
    let r = rig();
    r.service.add_client("codex-0a1b2c3d");
    let old = r.service.grants().list()[0].clone();
    let mut new = old.clone();
    new.id = "g-new".into();
    new.client = "codex-0a1b2c3d".into();
    r.service
        .add_grant(new.clone(), &[])
        .expect("a second client's grant");
    let mut mine = old.clone();
    mine.id = "g-mine".into();
    r.service
        .add_grant(mine, std::slice::from_ref(&old.id))
        .expect("replaces the old one");
    let ids: Vec<String> = r
        .service
        .grants()
        .list()
        .iter()
        .map(|g| g.id.clone())
        .collect();
    assert_eq!(ids, ["g-new", "g-mine"], "one grant per client and profile");
    r.service.pause_client("codex-0a1b2c3d");
    r.service.resume_client("codex-0a1b2c3d");
    r.service.resume_client("codex-0a1b2c3d"); // not paused: nothing to record
    assert!(r.service.revoke_grant("g-mine"));
    assert!(!r.service.revoke_grant("g-mine"), "gone already");
    r.service.remove_client("codex-0a1b2c3d");
    assert!(
        r.service.grants().list().is_empty(),
        "its grant went with it"
    );
    assert!(!r.service.is_paired("codex-0a1b2c3d"));
    assert!(r.service.flush_audit(Duration::from_secs(5)));
    let ev: Vec<String> = audit_events(&r)
        .into_iter()
        .filter(|e| e.starts_with("client_") || e.starts_with("grant_"))
        .collect();
    assert_eq!(
        ev,
        [
            "client_paired",
            "grant_created",
            "grant_revoked",
            "grant_created",
            "client_paused",
            "client_resumed",
            "grant_revoked",
            "client_removed",
        ]
    );
    let text = audit_text(&r);
    assert!(text.contains("\"grants_revoked\":[\"g-new\"]"), "{text}");
    assert!(
        text.contains(&old.profiles[0].target.host_key),
        "the pinned key is recorded"
    );
    assert!(
        text.contains("\"grant_sha256\":\""),
        "the whole grant is bound by a hash"
    );
    assert!(!text.contains("pw-lab-1"));
    assert!(matches!(
        verify(&r.audit_dir).unwrap().verdict,
        Verdict::Consistent
    ));
}

/// Code review of SRV-102, C3: a guest who controls this computer gets nothing out of the endpoint, whatever was granted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_call_is_refused_while_a_guest_controls_this_computer() {
    let r = rig();
    let guest = Arc::new(std::sync::atomic::AtomicBool::new(false));
    r.service.refuse_while(guest.clone());
    let waiting = call(&r, run("uptime", 0)).await.request_id.unwrap();
    guest.store(true, std::sync::atomic::Ordering::SeqCst);
    let list = ToolCall::ListProfiles {
        filter: None,
        limit: 20,
        cursor: None,
    };
    for c in [list, run("id", 0), status(&waiting, 0), cancel(&waiting)] {
        let res = call(&r, c.clone()).await;
        assert_eq!(res.error, Some(ErrorCode::ScreenShared), "{c:?}: {res:?}");
        assert!(res.request_id.is_none(), "{res:?}");
    }
    guest.store(false, std::sync::atomic::Ordering::SeqCst);
    // The person's own request is where it was.
    let after = call(&r, status(&waiting, 0)).await;
    assert_eq!(after.status, Status::PendingApproval, "{after:?}");
}
