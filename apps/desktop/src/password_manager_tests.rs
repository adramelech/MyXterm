//! VAULT-102 in the real workspace, in a throw-away profile with credentials in memory: what a password manager's program
//! gets of an MyXterm that has terminals and connections open, and the question before a PROD server gets its password.
//! No real manager and no real keychain.

use super::hosts_ui_tests::{in_profile_with, open};
use super::ssh_files::tests::support::{ServerOpts, TestServer};
use super::*;
use gpui::TestAppContext;
use myxterm_sshterm::{Ask, ManagerCard, Managers, Request};
use myxterm_vault::at_sign_in::{Event as Happens, Phase};
use myxterm_vault::external::CliProvider;
use myxterm_vault::{
    Credential, ExternalRef, FetchOptions, FetchQueue, Provider, ProviderKind, Providers,
};
use russh::MethodKind;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(super) fn known(server: &TestServer) {
    let file = crate::keys_view::known_hosts_path().expect("a home");
    std::fs::create_dir_all(file.parent().expect("a folder")).expect("made");
    let key = server.host_key.to_openssh();
    let line = format!("[127.0.0.1]:{} {key}\n", server.port());
    std::fs::write(file, line).expect("written");
}

fn session(server: &TestServer) -> Entry {
    let mut e = myxterm_sessions::entry("db", "127.0.0.1", Some("alice"), None);
    e.port = Some(server.port());
    e.ssh.engine = Some(myxterm_sessions::Engine::Builtin);
    e
}

pub(super) fn item() -> ExternalRef {
    ExternalRef::OnePassword {
        item_ref: "op://Lab/db/password".into(),
    }
}

#[test]
fn a_managers_program_gets_no_terminal_and_no_socket_of_ours() {
    in_profile_with(
        "workspace::password_manager_tests::descriptors_child",
        &[("MYXTERM_DEMO", "1"), ("SSH_AUTH_SOCK", "")],
    );
}

/// PASSWORD_MANAGERS_CODE_R1, M2: with a local shell and an SSH connection open, and with a file that a library left
/// inheritable.
#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn descriptors_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let server = TestServer::start(
        3,
        ServerOpts {
            accept_none: true,
            ..Default::default()
        },
    );
    known(&server);
    let (ws, cx) = open(cx, 0);
    let e = session(&server);
    ws.update_in(cx, |ws, window, cx| {
        ws.open_local(window, cx);
        ws.open_entry(&e, false, window, cx);
    });
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        let pty = ws.read_with(cx, |ws, cx| {
            (ws.tabs.iter()).any(|t| {
                matches!(t, Tab::Terminal(t) if t.pane().view.read(cx).local_shell_pid().is_some())
            })
        });
        if pty && server.count("shell") == 1 {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "a shell here ({pty}) and there: {:?}",
            server.events()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let dir = tempfile::tempdir().expect("a folder");
    let left = std::fs::File::open("/dev/null").expect("open");
    let none = nix::fcntl::FdFlag::empty();
    nix::fcntl::fcntl(&left, nix::fcntl::FcntlArg::F_SETFD(none)).expect("inheritable");

    // `ls` has the folder open, on macOS the current one, too: one more from here moves them up.
    let own = if cfg!(target_os = "macos") { 5 } else { 4 };
    let count = |list: &str| list.lines().count();
    let plain = {
        use myxterm_spawn_lock::SpawnAlone as _;
        let mut ls = std::process::Command::new("/bin/ls");
        let child = (ls.arg("/dev/fd").stdin(std::process::Stdio::null()))
            .stdout(std::process::Stdio::piped())
            .spawn_alone()
            .expect("started");
        let out = child.wait_with_output().expect("ended");
        String::from_utf8(out.stdout).expect("numbers")
    };
    eprintln!(
        "a program started without care has: {}",
        plain.replace('\n', " ")
    );
    assert!(
        count(&plain) > own,
        "the test sees what is left open: {plain}"
    );

    let (exe, list) = (dir.path().join("op"), dir.path().join("list"));
    let script = format!(
        "#!/bin/sh\n/bin/ls /dev/fd > '{0}'\n(: </dev/tty) 2>/dev/null && echo tty >> '{0}'\nprintf x\n",
        list.display()
    );
    std::fs::write(&exe, script).expect("written");
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let op = CliProvider::with_executable(ProviderKind::OnePassword, &exe);
    let program = op.identity().expect("the fake program");
    op.set_confirmed(Some(program.clone()));
    let queue = FetchQueue::new(Arc::new(Providers::new(
        Box::new(op),
        Box::new(CliProvider::system(ProviderKind::Bitwarden)),
        Box::new(CliProvider::system(ProviderKind::KeePassXc)),
    )));
    let options = FetchOptions {
        timeout: Duration::from_secs(20),
        ..Default::default()
    };
    let got = queue.fetch(item(), program, options).wait_result();
    assert_eq!(got.expect("fetched").secret.expose(), b"x");
    let seen = std::fs::read_to_string(&list).expect("its list");
    let want: String = (0..own).map(|n| format!("{n}\n")).collect();
    assert_eq!(seen, want);
    drop(left);
}

#[test]
fn a_prod_server_gets_a_managers_password_only_after_a_question() {
    in_profile_with(
        "workspace::password_manager_tests::prod_child",
        &[("MYXTERM_DEMO", "1"), ("SSH_AUTH_SOCK", "")],
    );
}

/// PASSWORD_MANAGERS_CODE_R1, S9: what a tab really hands to the engine after a press on Connect. Nothing is run: the program
/// isn't confirmed, and "Try again" on that card shows what would come next.
#[test]
#[ignore = "runs in a throw-away profile"]
fn prod_child() {
    super::hosts_ui_tests::profile(0);
    let server = TestServer::start(
        3,
        ServerOpts {
            methods: vec![MethodKind::Password],
            ..Default::default()
        },
    );
    known(&server);
    for kind in [ProviderKind::OnePassword, ProviderKind::Bitwarden] {
        let mut c = Credential::new("db", myxterm_vault::Kind::Password);
        c.username = Some("alice".into());
        c.hosts = vec!["127.0.0.1".into()];
        c.source = Some(match kind {
            ProviderKind::OnePassword => item(),
            _ => ExternalRef::Bitwarden {
                item_id: "0b2c5f3e-1a2b-4c3d-9e8f-0123456789ab".into(),
                field: myxterm_vault::BitwardenField::Password,
            },
        });
        let mut store = crate::credentials_view::open_store().expect("credentials");
        let login = store.add_external(c).expect("added");
        // The session is PROD, only its tab is, neither.
        for (env, tab, asks) in [
            (Some("prod"), true, true),
            (Some("prod"), false, true),
            (None, true, true),
            (None, false, false),
        ] {
            let mut e = session(&server);
            e.credential = Some(login.clone());
            e.environment = env.map(str::to_string);
            let card = first_card(&e, tab);
            assert_eq!(card.at.provider(), kind);
            assert!(matches!(card.at.phase(), Phase::Stopped(_)), "{card:?}");
            let mut at = card.at.clone();
            assert!(at.on(Happens::Again));
            let want = if asks { Phase::Consent } else { Phase::Working };
            assert_eq!(at.phase(), want, "{kind:?} {env:?}, tab {tab}");
        }
    }
    assert_eq!(server.count("auth:password"), 0);
}

/// Connects `e` as a press on Connect does and gives the first card its password manager shows.
pub(super) fn first_card(e: &Entry, prod: bool) -> ManagerCard {
    match first_question(e, prod, Some(Managers::OnConnect)) {
        Some(Request::Card(card)) => match card.ask {
            Ask::Manager(m) => *m,
            other => panic!("{other:?}"),
        },
        _ => panic!("it ended without a question"),
    }
}

/// The first question when `e` connects, or its end. `by`: who is there ([`crate::ssh_tab::prepare`]).
pub(super) fn first_question(e: &Entry, prod: bool, by: Option<Managers>) -> Option<Request> {
    let target = target_of(e).expect("a target");
    let (_, spec, mut requests) = crate::ssh_tab::prepare(
        &target,
        Some(e),
        std::slice::from_ref(e),
        prod,
        (80, 24),
        Default::default(),
        by,
    )
    .expect("prepared");
    let size = myxterm_terminal::Size {
        cols: 80,
        rows: 24,
        cell_width: 8,
        cell_height: 16,
    };
    let _session = myxterm_terminal::Session::spawn_stream(spec, size, |_| {}).expect("started");
    while let Some(r) = requests.blocking_recv() {
        if matches!(r, Request::Card(_) | Request::Failed(_)) {
            return Some(r);
        }
    }
    None
}
