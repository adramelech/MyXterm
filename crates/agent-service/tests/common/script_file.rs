//! The file an agent's command runs (MCP_SCRIPT_FILES): checked from the card, compared before the command is sent,
//! bound to the repeat window. Files are read through the system's own `sftp-server`; without one a test says so and
//! passes, except where no SFTP is the point.

use super::*;
use myxterm_agent_service::script_file::ReadError;
use myxterm_agent_service::{ApprovalCard, CardFile, CheckedFile, Compared, FileCheck};
use std::path::Path;

const LEN: Duration = Duration::from_secs(5 * 60);

fn sftp_server() -> Option<PathBuf> {
    let found = [
        "/usr/libexec/sftp-server",
        "/usr/lib/openssh/sftp-server",
        "/usr/lib/ssh/sftp-server",
        "/usr/libexec/openssh/sftp-server",
    ]
    .into_iter()
    .map(PathBuf::from)
    .find(|p| p.exists());
    if found.is_none() {
        eprintln!("skipped: no sftp-server on this machine");
    }
    found
}

fn opts(sftp: Option<PathBuf>) -> ServerOpts {
    ServerOpts {
        methods: vec![MethodKind::Password],
        password: Some("pw-lab-1".into()),
        sftp_server: sftp,
        ..Default::default()
    }
}

/// A rig whose host serves SFTP, a folder on it, and a script in the folder.
struct Files {
    r: Rig,
    _folder: tempfile::TempDir,
    script: PathBuf,
}

impl Files {
    fn new() -> Option<Files> {
        Files::with(opts(Some(sftp_server()?)))
    }

    fn with(o: ServerOpts) -> Option<Files> {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().canonicalize().unwrap().join("deploy.sh");
        std::fs::write(&script, "echo one\n").unwrap();
        Some(Files {
            r: rig_on(TestServer::start(3, o), EnvClass::Lab, None, true),
            _folder: dir,
            script,
        })
    }

    fn cmd(&self) -> String {
        self.script.display().to_string()
    }

    fn execs(&self) -> usize {
        self.r.server.count("exec:")
    }
}

/// The card as the service last showed it.
fn latest(r: &Rig, id: &str) -> ApprovalCard {
    let events = r.events.lock().unwrap();
    let c = events.iter().rev().find_map(|e| match e {
        Event::Approval(c) | Event::CardChanged(c) if c.request_id == id => Some((**c).clone()),
        _ => None,
    });
    c.expect("a card")
}

fn state(c: &ApprovalCard) -> FileCheck {
    match &c.file {
        CardFile::File { state, .. } => state.clone(),
        other => panic!("{other:?}"),
    }
}

async fn armed(r: &Rig, id: &str) -> u64 {
    let render = latest(r, id).render;
    r.service.card_presented(id, render);
    tokio::time::sleep(Duration::from_millis(650)).await;
    render
}

/// Clicks "Check the file" and waits for the card to come back.
async fn check(r: &Rig, id: &str) -> FileCheck {
    let render = armed(r, id).await;
    r.service.check_file(id, render).unwrap();
    for _ in 0..500 {
        let s = state(&latest(r, id));
        if !matches!(s, FileCheck::Checking | FileCheck::NotChecked) {
            return s;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the check never ended");
}

async fn checked(r: &Rig, id: &str) -> CheckedFile {
    match check(r, id).await {
        FileCheck::Checked(c) => *c,
        other => panic!("{other:?}"),
    }
}

async fn approve_latest(r: &Rig, id: &str, repeat: Option<Duration>) -> Result<(), DecideError> {
    let render = armed(r, id).await;
    r.service
        .decide(id, render, UserDecision::Approve { repeat })
}

async fn ask(r: &Rig, command: &str) -> String {
    let t = call(r, run(command, 0)).await;
    assert_eq!(t.status, Status::PendingApproval, "{t:?}");
    t.request_id.unwrap()
}

fn sha(bytes: &[u8]) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(bytes))
}

fn records(r: &Rig, event: &str) -> Vec<serde_json::Value> {
    audit_text(r)
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| v["event"] == event)
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_checked_file_that_did_not_change_runs() {
    let Some(f) = Files::new() else { return };
    let r = &f.r;
    let id = ask(r, &f.cmd()).await;
    let first = latest(r, &id);
    assert_eq!(state(&first), FileCheck::NotChecked);
    assert_eq!(r.server.count("auth:"), 0, "nothing before a click");
    let c = checked(r, &id).await;
    assert_eq!(hex::encode(c.file.binding.sha256), sha(b"echo one\n"));
    assert_eq!(c.file.binding.size, 9);
    assert_eq!(Path::new(&c.file.binding.real_path), f.script);
    assert_eq!(&*c.file.bytes, b"echo one\n");
    assert!(c.file.modified.is_some());
    assert_eq!(c.compared, Compared::First);
    assert_eq!(f.execs(), 0, "a check runs nothing");
    // Still the same undecided request for the agent, on a new render of the card.
    assert_eq!(
        call(r, status(&id, 0)).await.status,
        Status::PendingApproval
    );
    assert_eq!(
        r.service
            .decide(&id, first.render, UserDecision::Approve { repeat: None }),
        Err(DecideError::StaleRender)
    );
    assert_eq!(
        r.service.check_file(&id, latest(r, &id).render),
        Err(DecideError::NotArmed),
        "the delay starts over"
    );
    approve_latest(r, &id, None).await.unwrap();
    let t = call(r, status(&id, 10)).await;
    assert_eq!(t.status, Status::Completed, "{t:?}");
    assert_eq!(f.execs(), 1);
    let order: Vec<String> = audit_events(r)
        .into_iter()
        .filter(|e| !matches!(e.as_str(), "agents_allowed" | "file_start"))
        .collect();
    assert_eq!(
        order,
        [
            "command_requested",
            "file_check_approved",
            "secret_released",
            "file_checked",
            "approved",
            "secret_released",
            "file_checked",
            "command_finished"
        ]
    );
    assert_eq!(records(r, "file_checked")[1]["sha256"], sha(b"echo one\n"));
    // A check is not an approval.
    let again = ask(r, &f.cmd()).await;
    let card = latest(r, &again);
    assert_eq!((card.times_approved, card.recent_approvals), (1, 1));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_that_changed_after_the_check_is_not_run() {
    let Some(f) = Files::new() else { return };
    let r = &f.r;
    let id = ask(r, &f.cmd()).await;
    checked(r, &id).await;
    std::fs::write(&f.script, "echo two!\n").unwrap();
    approve_latest(r, &id, Some(LEN)).await.unwrap();
    let t = call(r, status(&id, 10)).await;
    assert_eq!(
        (t.status, t.error, t.ran),
        (
            Status::NotStarted,
            Some(ErrorCode::FileChanged),
            Some(Ran::No)
        )
    );
    assert_eq!(f.execs(), 0);
    let rec = &records(r, "file_changed")[0];
    assert_eq!(rec["old_sha256"], sha(b"echo one\n"));
    assert_eq!(rec["sha256"], sha(b"echo two!\n"));
    assert!(r.events.lock().unwrap().iter().any(|e| matches!(
        e,
        Event::FileChanged { request_id, window: false, .. } if *request_id == id
    )));
    // No window. The next card says it before any click, and a check compares with what the human saw, never with what
    // the refused run read (code review R2 M1).
    let again = ask(r, &f.cmd()).await;
    let card = latest(r, &again);
    assert!(refused(&card));
    assert_eq!(card.armed_after, Duration::from_secs(2));
    let c = checked_slowly(r, &again).await;
    assert!(
        matches!(&c.compared, Compared::Changed { old, .. } if old.size == 9),
        "{c:?}"
    );
    assert_eq!(latest(r, &again).armed_after, Duration::from_secs(2));
    // Now the human has seen it.
    let c = checked_slowly(r, &again).await;
    assert!(matches!(c.compared, Compared::Same { .. }), "{c:?}");
    approve_latest(r, &again, None).await.unwrap();
    assert_eq!(call(r, status(&again, 10)).await.status, Status::Completed);
    assert!(!refused(&latest(r, &ask(r, &f.cmd()).await)));
}

fn refused(c: &ApprovalCard) -> bool {
    matches!(&c.file, CardFile::File { refused, .. } if refused.is_some())
}

/// Like [`checked`], on a card with the long arming delay.
async fn checked_slowly(r: &Rig, id: &str) -> CheckedFile {
    let render = latest(r, id).render;
    r.service.card_presented(id, render);
    tokio::time::sleep(Duration::from_millis(2050)).await;
    r.service.check_file(id, render).unwrap();
    for _ in 0..500 {
        let c = latest(r, id);
        if c.render > render + 1 {
            match state(&c) {
                FileCheck::Checked(c) => return *c,
                other => panic!("{other:?}"),
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the check never ended");
}

/// Code review R2 M1: an approval without a check moves no baseline, and neither does a run inside a window; another
/// spelling of the path is the same file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_check_compares_with_what_the_human_saw() {
    let Some(f) = Files::new() else { return };
    let r = &f.r;
    let cmd = f.cmd();
    let id = ask(r, &cmd).await;
    assert_eq!(checked(r, &id).await.compared, Compared::First);
    approve_latest(r, &id, None).await.unwrap();
    assert_eq!(call(r, status(&id, 10)).await.status, Status::Completed);
    // Changed, and approved unseen, with a window.
    std::fs::write(&f.script, "echo two!\n").unwrap();
    let id = ask(r, &cmd).await;
    approve_latest(r, &id, Some(LEN)).await.unwrap();
    assert_eq!(call(r, status(&id, 10)).await.status, Status::Completed);
    assert_eq!(call(r, run(&cmd, 10)).await.status, Status::Completed);
    // The run that ends the window reads a third content.
    std::fs::write(&f.script, "echo three\n").unwrap();
    let t = call(r, run(&cmd, 10)).await;
    assert_eq!(t.error, Some(ErrorCode::FileChanged), "{t:?}");
    let base = f.script.parent().unwrap().display().to_string();
    for other in [
        format!("cd {base} && ./deploy.sh"),
        format!("bash {base}/./deploy.sh"),
    ] {
        let id = ask(r, &other).await;
        let c = checked(r, &id).await;
        let expect_changed = other.starts_with("cd");
        match &c.compared {
            Compared::Changed { old, .. } if expect_changed => assert_eq!(old.size, 9),
            Compared::Same { .. } if !expect_changed => {}
            other => panic!("{other:?}"),
        }
        r.service.cancel_request(CLIENT, &id);
        r.service.resume_client(CLIENT);
    }
}

/// Code review R2, test 5: a check that failed after one that worked leaves nothing to compare with.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_check_after_a_good_one_leaves_nothing_checked() {
    let Some(f) = Files::new() else { return };
    let r = &f.r;
    let id = ask(r, &f.cmd()).await;
    checked(r, &id).await;
    std::fs::remove_file(&f.script).unwrap();
    assert_eq!(
        check_again(r, &id).await,
        FileCheck::Failed(ReadError::NotFound)
    );
    assert_eq!(
        approve_latest(r, &id, Some(LEN)).await,
        Err(DecideError::RepeatNotAllowed)
    );
    approve_latest(r, &id, None).await.unwrap();
    assert_eq!(call(r, status(&id, 10)).await.status, Status::Completed);
    let rec = records(r, "file_checked");
    let last = rec.last().unwrap();
    assert_eq!(
        (&last["for"], &last["result"]),
        (&"run".into(), &"not_found".into())
    );
    assert!(records(r, "file_changed").is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opening_the_content_is_recorded() {
    let Some(f) = Files::new() else { return };
    let r = &f.r;
    let id = ask(r, &f.cmd()).await;
    r.service.file_shown(&id);
    checked(r, &id).await;
    r.service.file_shown(&id);
    for _ in 0..100 {
        if !records(r, "file_shown").is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let shown = records(r, "file_shown");
    assert_eq!(shown.len(), 1, "nothing to show before the check");
    assert_eq!(shown[0]["sha256"], sha(b"echo one\n"));
}

/// A host whose SFTP takes the request and then says nothing for `secs` seconds.
#[cfg(unix)]
fn stuck_sftp(secs: u32) -> (tempfile::TempDir, Rig) {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let prog = dir.path().join("sftp");
    std::fs::write(&prog, format!("#!/bin/sh\nexec sleep {secs}\n")).unwrap();
    std::fs::set_permissions(&prog, std::fs::Permissions::from_mode(0o755)).unwrap();
    let r = rig_on(
        TestServer::start(3, opts(Some(prog))),
        EnvClass::Lab,
        None,
        true,
    );
    (dir, r)
}

#[cfg(unix)]
async fn until(what: &str, mut ok: impl FnMut() -> bool) {
    for _ in 0..500 {
        if ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("never: {what}");
}

/// Code review R2, test 4: a cancel in the middle of the reading, for a check and for a run.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancel_while_the_file_is_read_ends_it() {
    let (_dir, r) = stuck_sftp(60);
    let reading = |n| r.server.count("subsystem:sftp") == n;
    let id = ask(&r, "/opt/x.sh").await;
    let render = armed(&r, &id).await;
    r.service.check_file(&id, render).unwrap();
    until("the check reads", || reading(1)).await;
    r.service.cancel_request(CLIENT, &id);
    let t = call(&r, status(&id, 5)).await;
    assert_eq!((t.status, t.ran), (Status::Withdrawn, Some(Ran::No)));
    r.service.resume_client(CLIENT);

    let id = ask(&r, "/opt/x.sh").await;
    approve_latest(&r, &id, Some(LEN)).await.unwrap();
    until("the run reads", || reading(2)).await;
    r.service.cancel_request(CLIENT, &id);
    let t = call(&r, status(&id, 5)).await;
    assert_eq!(t.ran, Some(Ran::No), "{t:?}");
    assert_eq!(r.server.count("exec:"), 0);
    r.service.resume_client(CLIENT);
    let before = cards(&r).len();
    ask(&r, "/opt/x.sh").await;
    assert_eq!(cards(&r).len(), before + 1, "no window");
}

/// Code review R2, test 3: the profile changed while the file was read, and a result that can't be recorded.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_changed_profile_or_a_failed_record_ends_a_check() {
    let (_dir, r) = stuck_sftp(60);
    let id = ask(&r, "/opt/x.sh").await;
    let render = armed(&r, &id).await;
    r.service.check_file(&id, render).unwrap();
    until("the check reads", || r.server.count("subsystem:sftp") == 1).await;
    r.live.0.lock().unwrap().pin.target.port += 1;
    r.service.recheck_pins();
    let t = call(&r, status(&id, 5)).await;
    assert_eq!(
        (t.status, t.ran),
        (Status::Withdrawn, Some(Ran::No)),
        "{t:?}"
    );

    let (_dir, r) = stuck_sftp(1);
    let id = ask(&r, "/opt/x.sh").await;
    let render = armed(&r, &id).await;
    r.service.check_file(&id, render).unwrap();
    until("the check reads", || r.server.count("subsystem:sftp") == 1).await;
    r.hooks
        .fail
        .store(true, std::sync::atomic::Ordering::SeqCst);
    until("the service stops", || r.service.is_stopped()).await;
    assert!(ended(&r, &id));
    assert_eq!(state(&latest(&r, &id)), FileCheck::Checking);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_repeat_window_ends_when_the_file_changes() {
    let Some(f) = Files::new() else { return };
    let r = &f.r;
    let id = ask(r, &f.cmd()).await;
    approve_latest(r, &id, Some(LEN)).await.unwrap();
    assert_eq!(call(r, status(&id, 10)).await.status, Status::Completed);
    // Same bytes written again: another time, the same file.
    std::fs::write(&f.script, "echo one\n").unwrap();
    let t = call(r, run(&f.cmd(), 10)).await;
    assert_eq!(t.status, Status::Completed, "{t:?}");
    assert_eq!((f.execs(), cards(r).len()), (2, 1));
    std::fs::write(&f.script, "echo two\n").unwrap();
    let t = call(r, run(&f.cmd(), 10)).await;
    assert_eq!(
        (t.status, t.error),
        (Status::NotStarted, Some(ErrorCode::FileChanged)),
        "{t:?}"
    );
    assert_eq!(f.execs(), 2, "nothing was sent");
    assert_eq!(records(r, "file_changed")[0]["window"], 1);
    // Back to the first bytes: the window is gone all the same.
    std::fs::write(&f.script, "echo one\n").unwrap();
    ask(r, &f.cmd()).await;
    assert_eq!(cards(r).len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_that_is_gone_ends_the_window_too() {
    let Some(f) = Files::new() else { return };
    let r = &f.r;
    let id = ask(r, &f.cmd()).await;
    approve_latest(r, &id, Some(LEN)).await.unwrap();
    assert_eq!(call(r, status(&id, 10)).await.status, Status::Completed);
    std::fs::remove_file(&f.script).unwrap();
    let t = call(r, run(&f.cmd(), 10)).await;
    assert_eq!(t.error, Some(ErrorCode::FileChanged), "{t:?}");
    assert_eq!(records(r, "file_changed")[0]["result"], "not_found");
    assert_eq!(f.execs(), 1);
}

/// The same bytes behind a link that moved are another file: it may use other files next to it.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_link_that_moved_is_a_change() {
    let Some(f) = Files::new() else { return };
    let r = &f.r;
    let base = f.script.parent().unwrap().to_path_buf();
    for v in ["v1", "v2"] {
        std::fs::create_dir(base.join(v)).unwrap();
        std::fs::write(base.join(v).join("x.sh"), "echo\n").unwrap();
    }
    let link = base.join("current");
    std::os::unix::fs::symlink(base.join("v1"), &link).unwrap();
    let cmd = format!("cd {} && ./x.sh", link.display());
    let id = ask(r, &cmd).await;
    let c = checked(r, &id).await;
    assert!(c.file.binding.real_path.ends_with("/v1/x.sh"), "{c:?}");
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(base.join("v2"), &link).unwrap();
    approve_latest(r, &id, None).await.unwrap();
    let t = call(r, status(&id, 10)).await;
    assert_eq!(t.error, Some(ErrorCode::FileChanged), "{t:?}");
}

// The test server runs on this machine, and a Windows path isn't recognised as a script.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_sftp_the_command_runs_and_opens_no_window() {
    let f = Files::with(opts(None)).unwrap();
    let r = &f.r;
    let id = ask(r, &f.cmd()).await;
    approve_latest(r, &id, Some(LEN)).await.unwrap();
    let t = call(r, status(&id, 10)).await;
    assert_eq!(t.status, Status::Completed, "{t:?}");
    assert_eq!(records(r, "file_checked")[0]["result"], "no_sftp");
    let no_window = |id: &str| {
        r.events.lock().unwrap().iter().any(|e| {
            matches!(e, Event::NoRepeatWindow { request_id, why: ReadError::NoSftp, .. }
                if request_id == id)
        })
    };
    assert!(no_window(&id));
    assert_eq!(r.server.count("subsystem:sftp"), 1);
    // The second run doesn't ask the host for SFTP again, and says the same.
    let again = ask(r, &f.cmd()).await;
    assert_eq!(cards(r).len(), 2, "no window");
    approve_latest(r, &again, Some(LEN)).await.unwrap();
    assert_eq!(call(r, status(&again, 10)).await.status, Status::Completed);
    assert_eq!(r.server.count("subsystem:sftp"), 1);
    assert!(no_window(&again));
    // A check says why, and then no window can be asked for at all.
    let third = ask(r, &f.cmd()).await;
    assert_eq!(check(r, &third).await, FileCheck::Failed(ReadError::NoSftp));
    assert!(!latest(r, &third).repeat_allowed);
    assert_eq!(
        approve_latest(r, &third, Some(LEN)).await,
        Err(DecideError::RepeatNotAllowed)
    );
    approve_latest(r, &third, None).await.unwrap();
    assert_eq!(call(r, status(&third, 10)).await.status, Status::Completed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_regular_file_of_a_bounded_size_is_read() {
    let Some(f) = Files::new() else { return };
    let r = &f.r;
    let base = f.script.parent().unwrap().to_path_buf();
    let max = myxterm_agent_policy::rules::limits::SCRIPT_MAX;
    std::fs::write(base.join("empty"), "").unwrap();
    std::fs::write(base.join("full"), vec![b'x'; max]).unwrap();
    std::fs::write(base.join("large"), vec![b'x'; max + 1]).unwrap();
    std::fs::create_dir(base.join("folder")).unwrap();
    let id = ask(r, &base.join("empty").display().to_string()).await;
    assert_eq!(checked(r, &id).await.file.binding.size, 0);
    let id = ask(r, &base.join("full").display().to_string()).await;
    assert_eq!(checked(r, &id).await.file.bytes.len(), max);
    let mut bad = vec![
        ("large", ReadError::TooLarge),
        ("folder", ReadError::NotAFile),
        ("missing", ReadError::NotFound),
    ];
    if cfg!(unix) {
        let pipe = base.join("pipe");
        let ok = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(ok.unwrap().success());
        bad.push(("pipe", ReadError::NotAFile));
        // Endless, and not a regular file.
        assert_eq!(
            {
                let id = ask(r, "/dev/zero").await;
                check(r, &id).await
            },
            FileCheck::Failed(ReadError::NotAFile)
        );
    }
    // At most five cards wait at once.
    r.service.end_connection(1);
    for (name, why) in bad {
        let id = ask(r, &base.join(name).display().to_string()).await;
        assert_eq!(check(r, &id).await, FileCheck::Failed(why), "{name}");
        r.service.cancel_request(CLIENT, &id);
        r.service.resume_client(CLIENT);
    }
    assert_eq!(f.execs(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn max_sessions_one_still_runs_the_command_after_the_read() {
    let Some(sftp) = sftp_server() else { return };
    let mut o = opts(Some(sftp));
    o.max_sessions = Some(1);
    let f = Files::with(o).unwrap();
    let id = ask(&f.r, &f.cmd()).await;
    approve_latest(&f.r, &id, None).await.unwrap();
    let t = call(&f.r, status(&id, 10)).await;
    assert_eq!(t.status, Status::Completed, "{t:?}");
    assert_eq!(records(&f.r, "file_checked")[0]["result"], "read");
}

/// Commands MyXterm can't tell the file of get neither a check nor a window; the rest is as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unclear_commands_have_no_check_and_no_window() {
    let r = rig();
    let id = ask(&r, "sudo ./deploy.sh").await;
    let card = latest(&r, &id);
    assert_eq!(card.file, CardFile::Unclear);
    assert!(!card.repeat_allowed);
    assert_eq!(
        approve_latest(&r, &id, Some(LEN)).await,
        Err(DecideError::RepeatNotAllowed)
    );
    let render = latest(&r, &id).render;
    assert_eq!(r.service.check_file(&id, render), Err(DecideError::NoFile));
    let id = ask(&r, "make deploy").await;
    let card = latest(&r, &id);
    assert_eq!(card.file, CardFile::NotDetected);
    assert!(card.repeat_allowed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approved_run_that_could_not_connect_opens_no_window() {
    let mut r = rig();
    let id = ask(&r, "uptime").await;
    let server = std::mem::replace(&mut r.server, server());
    drop(server);
    approve_with(&r, &id, Some(LEN)).await.unwrap();
    let t = call(&r, status(&id, 10)).await;
    assert_eq!(t.status, Status::NotStarted, "{t:?}");
    ask(&r, "uptime").await;
    assert_eq!(cards(&r).len(), 2, "a card, not a window");
}

/// A server that takes the connection and says nothing: the check hangs in its sign-in until something ends it.
struct Silent {
    r: Rig,
    listener: std::net::TcpListener,
}

impl Silent {
    fn new() -> Silent {
        let r = rig();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        edit_pin(&r, |p| p.target.port = port);
        Silent { r, listener }
    }

    /// Starts a check and returns the server's end of its connection.
    async fn checking(&self) -> (String, std::net::TcpStream) {
        let id = ask(&self.r, "/opt/x.sh").await;
        let render = armed(&self.r, &id).await;
        self.r.service.check_file(&id, render).unwrap();
        assert_eq!(state(&latest(&self.r, &id)), FileCheck::Checking);
        let l = self.listener.try_clone().unwrap();
        let (s, _) = tokio::task::spawn_blocking(move || l.accept().unwrap())
            .await
            .unwrap();
        (id, s)
    }
}

async fn closed(mut s: std::net::TcpStream) -> bool {
    tokio::task::spawn_blocking(move || {
        use std::io::Read;
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut b = [0u8; 256];
        loop {
            match s.read(&mut b) {
                Ok(0) => return true,
                Ok(_) => {}
                Err(e) => return e.kind() == std::io::ErrorKind::ConnectionReset,
            }
        }
    })
    .await
    .unwrap()
}

/// Everything that can end a waiting request ends one whose file is being read: the socket closes, the request ends
/// once, and the agent never saw anything but "pending".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_end_reaches_a_check_that_is_signing_in() {
    type End = fn(&Service, &str);
    let ends: [(&str, End, Status); 6] = [
        (
            "agent cancel",
            |s, id| s.cancel_request(CLIENT, id),
            Status::Withdrawn,
        ),
        ("bridge gone", |s, _| s.end_connection(1), Status::Withdrawn),
        (
            "reject",
            |s, id| {
                s.decide(id, 0, UserDecision::Reject { note: None })
                    .unwrap()
            },
            Status::Rejected,
        ),
        ("pause", |s, _| s.pause_client(CLIENT), Status::Withdrawn),
        (
            "revoke",
            |s, _| {
                s.revoke_grant("g1");
            },
            Status::Withdrawn,
        ),
        ("stop all", |s, _| s.stop_all(), Status::Withdrawn),
    ];
    for (name, end, expect) in ends {
        let s = Silent::new();
        let (id, socket) = s.checking().await;
        // Undecided for the agent; one connection at a time; Approve is refused.
        let t = call(&s.r, status(&id, 0)).await;
        assert_eq!(t.status, Status::PendingApproval, "{name}");
        assert_eq!(
            call(&s.r, run("uptime", 0)).await.error,
            Some(ErrorCode::Busy),
            "{name}"
        );
        assert_eq!(
            call(&s.r, run("/opt/x.sh", 0)).await.request_id,
            Some(id.clone()),
            "{name}: a duplicate joins"
        );
        let render = latest(&s.r, &id).render;
        assert_eq!(
            s.r.service
                .decide(&id, render, UserDecision::Approve { repeat: None }),
            Err(DecideError::NotPending),
            "{name}"
        );
        end(&s.r.service, &id);
        assert!(closed(socket).await, "{name}: the socket stays open");
        for _ in 0..100 {
            if ended(&s.r, &id) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let ends =
            s.r.events
                .lock()
                .unwrap()
                .iter()
                .filter(|e| matches!(e, Event::RequestEnded { request_id } if *request_id == id))
                .count();
        assert_eq!(ends, 1, "{name}");
        assert_eq!(state(&latest(&s.r, &id)), FileCheck::Checking, "{name}");
        if name != "stop all" {
            let t = call(&s.r, status(&id, 5)).await;
            assert_eq!(t.status, expect, "{name}: {t:?}");
            assert_eq!(t.ran, Some(Ran::No), "{name}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_host_key_during_a_check_suspends_the_grant() {
    let other = host_key_of(&ed25519(99)).to_openssh();
    let r = rig_on(
        TestServer::start(3, opts(None)),
        EnvClass::Lab,
        Some(other),
        true,
    );
    let id = ask(&r, "/opt/x.sh").await;
    let render = armed(&r, &id).await;
    r.service.check_file(&id, render).unwrap();
    let t = call(&r, status(&id, 10)).await;
    assert_eq!(
        (t.status, t.error),
        (Status::Withdrawn, Some(ErrorCode::GrantSuspended)),
        "{t:?}"
    );
    assert_eq!(r.server.count("auth:"), 0);
    // The waiting call hears of the end before the page does.
    let suspended = || {
        let events = r.events.lock().unwrap();
        events
            .iter()
            .any(|e| matches!(e, Event::GrantSuspended { host_key: true, .. }))
    };
    for _ in 0..100 {
        if suspended() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(suspended());
}

/// The check's own record comes before its connection: if it can't be written, nothing connects.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_check_that_can_not_be_recorded_connects_nowhere() {
    let r = rig();
    let id = ask(&r, "/opt/x.sh").await;
    let render = armed(&r, &id).await;
    r.hooks
        .fail
        .store(true, std::sync::atomic::Ordering::SeqCst);
    r.service.check_file(&id, render).unwrap();
    for _ in 0..100 {
        if r.service.is_stopped() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(r.service.is_stopped());
    assert!(ended(&r, &id));
    assert_eq!(r.server.count("auth:"), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checks_are_limited_and_a_failed_sign_in_gives_the_card_back() {
    // No exact-scope password: the sign-in fails, and the card says so.
    let r = rig_with(EnvClass::Lab, None, false);
    let id = ask(&r, "/opt/x.sh").await;
    for _ in 0..myxterm_agent_policy::rules::limits::CHECKS_MAX {
        assert_eq!(
            check_again(&r, &id).await,
            FileCheck::Failed(ReadError::SignIn(ErrorCode::SignInNeeded))
        );
    }
    let render = armed(&r, &id).await;
    assert_eq!(
        r.service.check_file(&id, render),
        Err(DecideError::TooManyChecks)
    );
    // Only the check is limited: the human can still decide.
    assert_eq!(
        call(&r, status(&id, 0)).await.status,
        Status::PendingApproval
    );
}

async fn check_again(r: &Rig, id: &str) -> FileCheck {
    let render = armed(r, id).await;
    r.service.check_file(id, render).unwrap();
    for _ in 0..500 {
        let c = latest(r, id);
        if c.render > render + 1 {
            return state(&c);
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the check never ended");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_the_agent_expects_is_on_the_card_and_in_the_log() {
    let r = rig();
    let with = |expected: &str| {
        let mut c = run("uptime", 0);
        if let ToolCall::RunCommand { expected: e, .. } = &mut c {
            *e = Some(expected.into());
        }
        c
    };
    let id = call(&r, with("exit 0\u{202e}\nand one line"))
        .await
        .request_id
        .unwrap();
    let card = latest(&r, &id);
    let text = card.expected.clone().unwrap();
    assert!(!text.contains(['\n', '\u{202e}']), "{text:?}");
    assert_eq!(
        records(&r, "command_requested")[0]["expected"],
        text.as_str()
    );
    // The same command again joins the card, and the card keeps its words.
    let dup = call(&r, with("something else")).await;
    assert_eq!(dup.request_id.as_deref(), Some(id.as_str()));
    assert_eq!(latest(&r, &id).expected.as_deref(), Some(text.as_str()));
    // A secret in it is refused like one in the command.
    let t = call(&r, with("-----BEGIN OPENSSH PRIVATE KEY-----")).await;
    assert_eq!(t.error, Some(ErrorCode::ClientPaused), "{t:?}");
    assert!(!audit_text(&r).contains("BEGIN OPENSSH"));
}
