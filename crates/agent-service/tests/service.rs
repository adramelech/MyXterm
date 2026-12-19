//! The agent service against the in-process russh server of crates/ssh (loopback only, no Docker): approval before
//! anything is sent, audit order, pins, exact-scope secrets, the tripwire, limits and connection-bound requests.

#[path = "../../ssh/tests/support/mod.rs"]
mod support;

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
use myxterm_mcp::wire::{ErrorCode, Status, ToolResult};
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

struct Live(Mutex<LiveProfile>);

impl Profiles for Live {
    fn live(&self, id: &str) -> Option<LiveProfile> {
        let l = self.0.lock().unwrap().clone();
        (l.pin.profile_id == id).then_some(l)
    }
}

/// The vault: releases `cred-1` only for exactly 127.0.0.1:<port> as `tester`.
struct Vault {
    port: u16,
    exact: bool,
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
        (self.exact && c == "cred-1" && host == "127.0.0.1" && port == self.port && user == USER)
            .then(|| Secret::new("pw-lab-1"))
    }
}

struct Rig {
    server: TestServer,
    service: Service,
    events: Arc<Mutex<Vec<Event>>>,
    live: Arc<Live>,
    audit_dir: PathBuf,
    /// Holds or fails the audit writer, to force interleavings (step-2 recheck R5).
    hooks: Arc<TestHooks>,
    _dir: tempfile::TempDir,
}

fn rig_with(class: EnvClass, pinned_key: Option<String>, exact: bool) -> Rig {
    let server = server();
    let dir = tempfile::tempdir().unwrap();
    let audit_dir = dir.path().join("agents");
    let key = pinned_key.unwrap_or_else(|| server.host_key.to_openssh());
    let p = pin(&server, class, key);
    let mut live_pin = p.clone();
    live_pin.target.host_key.clear();
    let live = Arc::new(Live(Mutex::new(LiveProfile {
        pin: live_pin,
        class,
        folder: vec!["lab".into()],
    })));
    let events: Arc<Mutex<Vec<Event>>> = Arc::default();
    let ev = events.clone();
    let audit =
        AuditWriter::spawn(AuditLog::open(&audit_dir, Retention::default()).unwrap()).unwrap();
    let hooks = audit.test_hooks();
    let service = Service::new(
        Config {
            known_hosts: vec![dir.path().join("known_hosts")],
        },
        Grants::new(vec![grant(p)]).unwrap(),
        live.clone(),
        Arc::new(Vault {
            port: server.port(),
            exact,
        }),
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
    assert_eq!(w.status, Status::Cancelled, "{w:?}");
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
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_profile_that_became_prod_is_not_granted() {
    let r = rig();
    r.live.0.lock().unwrap().class = EnvClass::Prod;
    assert_eq!(
        call(&r, run("id", 0)).await.error,
        Some(ErrorCode::NotGranted)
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
    assert_eq!(res.status, Status::Withheld);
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
    assert_eq!(res.status, Status::Cancelled);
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
    let r = rig();
    let id = call(&r, run("hang", 0)).await.request_id.unwrap();
    approve(&r, &id).await;
    // Wait until it runs, then cancel the running command.
    for _ in 0..100 {
        if r.server.events().iter().any(|e| e == "exec:hang") {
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
    assert_eq!(c.status, Status::Ok);
    let res = call(&r, status(&id, 10)).await;
    assert_eq!(res.status, Status::Cancelled, "{res:?}");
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
    assert_eq!(c.status, Status::Ok);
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
    assert_eq!(res.status, Status::Withheld, "{res:?}");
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
    assert_eq!(res.status, Status::Cancelled);
    assert_eq!(res.error, Some(ErrorCode::NotGranted));
    assert!(
        r.events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, Event::RequestEnded { request_id } if *request_id == id))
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
    assert_eq!(call(&r, cancel(&unseen)).await.status, Status::Ok);
    for i in 1..=4 {
        let id = call(&r, run(&format!("uptime {i}"), 0))
            .await
            .request_id
            .unwrap();
        present(&r, &id);
        assert_eq!(call(&r, cancel(&id)).await.status, Status::Ok);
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
