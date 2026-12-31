//! The Files engine over a built-in-engine tab's own connection (SFTP-001 on SSH-013), against the in-process russh
//! server of crates/ssh with a real local `sftp-server` behind its `sftp` subsystem and `/bin/sh` behind exec:
//! one sign-in for terminal and Files, verified transfers, a refused subsystem that stays quiet, and SFTP failures
//! that never touch the shell.

#[path = "../../ssh/tests/support/mod.rs"]
mod support;

use myxterm_files::{Event, Files, Kept, Verified};
use myxterm_ssh::{AgentSource, Answer, PromptKind, Secret};
use myxterm_sshterm::{Ask, EngineLink, Hop, Reply, Request, Target, UiBroker};
use myxterm_terminal::{Palette, Session, Size};
use russh::MethodKind;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use support::{ServerOpts, TestServer};
use tokio::sync::mpsc;

const PW: &str = "files-over-the-engine";

const SIZE: Size = Size {
    cols: 100,
    rows: 30,
    cell_width: 8,
    cell_height: 16,
};

fn sftp_server() -> Option<PathBuf> {
    [
        "/usr/libexec/sftp-server",
        "/usr/lib/openssh/sftp-server",
        "/usr/lib/ssh/sftp-server",
        "/usr/libexec/openssh/sftp-server",
    ]
    .iter()
    .map(PathBuf::from)
    .find(|p| p.exists())
}

fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn server(sftp: Option<PathBuf>) -> TestServer {
    server_that(sftp, false)
}

fn server_that(sftp: Option<PathBuf>, refuse_streams: bool) -> TestServer {
    TestServer::start(
        3,
        ServerOpts {
            refuse_streams,
            methods: vec![MethodKind::Password],
            password: Some(PW.into()),
            sftp_server: sftp,
            exec_shell: true,
            ..Default::default()
        },
    )
}

fn known_hosts(dir: &Path, server: &TestServer) -> PathBuf {
    let p = dir.join("known_hosts");
    std::fs::write(
        &p,
        format!(
            "[127.0.0.1]:{} {}\n",
            server.port(),
            server.host_key.to_openssh()
        ),
    )
    .unwrap();
    p
}

/// A pane that types the password into the one card it is shown.
fn pane(mut rx: mpsc::Receiver<Request>) {
    std::thread::spawn(move || {
        while let Some(r) = rx.blocking_recv() {
            if let Request::Card(card) = r {
                let reply = match &card.ask {
                    Ask::Ssh(p) if p.kind == PromptKind::Password => {
                        Reply::Answer(Answer::Secret(Secret::new(PW)))
                    }
                    _ => Reply::Answer(Answer::Cancel),
                };
                card.answer(reply);
            }
        }
    });
}

fn text(s: &Session) -> String {
    s.snapshot(&Palette::default())
        .lines
        .iter()
        .map(|l| l.text.trim_end().to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

/// A built-in-engine tab (Session on the engine stream) and its link.
struct Tab {
    session: Session,
    link: EngineLink,
    _dir: tempfile::TempDir,
}

fn open_tab(server: &TestServer) -> Tab {
    let dir = tempfile::tempdir().unwrap();
    let mut t = Target::new(
        Hop::new("127.0.0.1", server.port(), "alice"),
        vec![known_hosts(dir.path(), server)],
    );
    t.agent = AgentSource::Disabled;
    t.timeout = Some(Duration::from_secs(10));
    let (broker, rx) = UiBroker::new(&t, None, None);
    pane(rx);
    let link = EngineLink::default();
    let spec = myxterm_sshterm::stream_spec_linked(&t, broker, (100, 30), link.clone());
    let session = Session::spawn_stream(spec, SIZE, |_| {}).unwrap();
    Tab {
        session,
        link,
        _dir: dir,
    }
}

fn files_on(link: &EngineLink) -> (Files, Receiver<Event>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let files = Files::start_on(Arc::new(link.clone()), "alice@127.0.0.1", move |e| {
        let _ = tx.send(e);
    });
    (files, rx)
}

/// The next event that isn't progress, Waiting or the host name.
fn next(rx: &Receiver<Event>) -> Event {
    loop {
        let e = rx
            .recv_timeout(Duration::from_secs(20))
            .expect("event in time");
        if !matches!(
            e,
            Event::TransferProgress { .. } | Event::RemoteHost { .. } | Event::Waiting
        ) {
            return e;
        }
    }
}

fn shell_echoes(tab: &Tab, word: &str) {
    tab.session.write(format!("{word}\r").into_bytes());
    wait_for(word, || text(&tab.session).contains(word));
}

fn sha256(data: &[u8]) -> String {
    // Computed by the local tools, independently of the engine's own hashing.
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("x");
    std::fs::write(&p, data).unwrap();
    let out = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg("sha256sum -- \"$0\" 2>/dev/null || shasum -a 256 -- \"$0\"")
        .arg(&p)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)[..64].to_string()
}

#[test]
fn files_share_the_tabs_sign_in_and_transfers_are_verified() {
    let Some(sftp) = sftp_server() else {
        eprintln!("no sftp-server on this machine; skipped");
        return;
    };
    let server = server(Some(sftp));
    // Files is started before the shell is up: it waits for the tab, never signs in itself.
    let tab = open_tab(&server);
    let (files, rx) = files_on(&tab.link);
    let home = match next(&rx) {
        Event::Ready { home } => home,
        other => panic!("expected Ready, got {other:?}"),
    };
    assert!(home.starts_with('/'), "{home}");
    assert!(tab.link.is_up());
    assert_eq!(
        server.count("auth:password:alice:ok"),
        1,
        "{:?}",
        server.events()
    );
    assert_eq!(server.count("shell"), 1);
    assert_eq!(server.count("subsystem:sftp"), 1);

    let work = tempfile::tempdir().unwrap();
    let remote_dir = work.path().join("remote");
    let local_dir = work.path().join("local");
    std::fs::create_dir_all(&remote_dir).unwrap();
    std::fs::create_dir_all(&local_dir).unwrap();
    let remote = remote_dir.canonicalize().unwrap().display().to_string();

    files.list(remote.clone(), 1);
    match next(&rx) {
        Event::Listing {
            generation: 1,
            entries,
            ..
        } => assert!(entries.is_empty()),
        other => panic!("expected the listing, got {other:?}"),
    }

    let data: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    let src = work.path().join("payload.bin");
    std::fs::write(&src, &data).unwrap();
    files.upload(src, remote.clone());
    match next(&rx) {
        Event::TransferDone {
            local_or_remote,
            bytes,
            verified,
            ..
        } => {
            assert_eq!(bytes, data.len() as u64);
            assert_eq!(std::fs::read(&local_or_remote).unwrap(), data);
            assert_eq!(
                verified,
                Verified::Sha256(sha256(&data)),
                "checked on the server"
            );
        }
        other => panic!("expected the upload, got {other:?}"),
    }
    files.download(format!("{remote}/payload.bin"), local_dir.clone());
    match next(&rx) {
        Event::TransferDone {
            local_or_remote,
            verified,
            ..
        } => {
            assert_eq!(std::fs::read(&local_or_remote).unwrap(), data);
            assert_eq!(verified, Verified::Sha256(sha256(&data)));
        }
        other => panic!("expected the download, got {other:?}"),
    }
    files.list(remote, 2);
    match next(&rx) {
        Event::Listing {
            generation: 2,
            entries,
            ..
        } => {
            let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
            assert_eq!(names, vec!["payload.bin"], "no temp files left");
        }
        other => panic!("expected the listing, got {other:?}"),
    }

    // Still one sign-in: SFTP and the checksum helpers were channels on the tab's connection.
    assert_eq!(
        server.count("auth:password:alice:ok"),
        1,
        "{:?}",
        server.events()
    );
    assert!(server.count("exec:sh -c") >= 2, "{:?}", server.events());
    shell_echoes(&tab, "shell-after-transfers");
}

#[test]
fn a_refused_sftp_subsystem_is_quiet_and_the_shell_keeps_working() {
    // Like a switch or router: the shell works, the `sftp` subsystem is refused.
    let server = server(None);
    let tab = open_tab(&server);
    wait_for("shell", || server.count("shell") == 1);
    let (_files, rx) = files_on(&tab.link);
    match next(&rx) {
        Event::NoSftp { reason } => assert!(reason.contains("no SFTP"), "{reason}"),
        other => panic!("expected NoSftp, got {other:?}"),
    }
    assert_eq!(server.count("subsystem:sftp"), 1);
    shell_echoes(&tab, "shell-without-sftp");
    assert_eq!(server.count("auth:password:alice:ok"), 1);
}

#[test]
fn a_failed_sftp_channel_never_touches_the_shell() {
    let Some(sftp) = sftp_server() else {
        return;
    };
    let server = server(Some(sftp));
    let tab = open_tab(&server);
    let (_files, rx) = files_on(&tab.link);
    assert!(matches!(next(&rx), Event::Ready { .. }));
    shell_echoes(&tab, "before-the-failure");

    // The server's sftp-server dies: only that channel closes.
    let pid = server.sftp_pids.lock().unwrap()[0];
    std::process::Command::new("kill")
        .arg("-9")
        .arg(pid.to_string())
        .status()
        .unwrap();
    match next(&rx) {
        Event::Unavailable { reason } => {
            assert!(reason.contains("SFTP channel closed"), "{reason}")
        }
        other => panic!("expected Unavailable, got {other:?}"),
    }
    shell_echoes(&tab, "after-the-failure");
    assert!(tab.link.is_up(), "the connection is still up");

    // Reconnect = a new SFTP channel on the same connection, no second sign-in.
    let (_again, rx2) = files_on(&tab.link);
    assert!(matches!(next(&rx2), Event::Ready { .. }));
    assert_eq!(server.count("subsystem:sftp"), 2);
    assert_eq!(server.count("auth:password:alice:ok"), 1);
}

#[test]
fn closing_the_tab_closes_files_too() {
    let Some(sftp) = sftp_server() else {
        return;
    };
    let server = server(Some(sftp));
    let tab = open_tab(&server);
    let (_files, rx) = files_on(&tab.link);
    assert!(matches!(next(&rx), Event::Ready { .. }));
    let link = tab.link.clone();
    drop(tab); // the tab closes: its Session drops the connection
    match next(&rx) {
        Event::Unavailable { .. } => {}
        other => panic!("expected Unavailable, got {other:?}"),
    }
    assert!(!link.is_up());
    wait_for("the connection to end at the server", || {
        server.count("session:end") == 1
    });
    // A Files panel opened after the tab closed never connects (and never signs in).
    let (_late, rx3) = files_on(&link);
    assert!(matches!(next(&rx3), Event::Unavailable { .. }));
    assert_eq!(server.count("auth:password:alice:ok"), 1);
}

#[test]
fn without_sftp_files_fall_back_to_scp_and_the_shell_never_notices() {
    // Like a router: no `sftp` subsystem, but exec runs commands (here the machine's own `scp` behind `/bin/sh`).
    if !Path::new("/usr/bin/scp").exists() {
        eprintln!("no scp on this machine; skipped");
        return;
    }
    let server = server(None);
    let tab = open_tab(&server);
    wait_for("shell", || server.count("shell") == 1);
    let (files, rx) = files_on(&tab.link);
    assert!(matches!(next(&rx), Event::NoSftp { .. }));
    match next(&rx) {
        Event::ScpMode { reason } => assert!(reason.contains("SFTP"), "{reason}"),
        other => panic!("expected ScpMode, got {other:?}"),
    }
    shell_echoes(&tab, "shell-in-scp-mode");

    let work = tempfile::tempdir().unwrap();
    let remote_dir = work.path().join("remote dir; $(touch PWNED)");
    let local_dir = work.path().join("local");
    std::fs::create_dir_all(&remote_dir).unwrap();
    std::fs::create_dir_all(&local_dir).unwrap();
    let remote = remote_dir.canonicalize().unwrap().display().to_string();

    let data: Vec<u8> = (0..1_000_003u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
        .collect();
    let name = "fw image 'v2' ü.bin";
    let src = work.path().join(name);
    std::fs::write(&src, &data).unwrap();
    files.upload(src, remote.clone());
    let at = match next(&rx) {
        Event::TransferDone {
            local_or_remote,
            verified,
            commit,
            ..
        } => {
            assert_eq!(commit, myxterm_files::Commit::Direct);
            assert_eq!(
                verified,
                Verified::ByName {
                    sha256: Some(sha256(&data)),
                    checksum_unavailable: None
                },
                "read back over SCP"
            );
            local_or_remote
        }
        other => panic!("expected the upload, got {other:?}"),
    };
    assert_eq!(std::fs::read(remote_dir.join(name)).unwrap(), data);
    files.download(at, local_dir.clone());
    match next(&rx) {
        Event::TransferDone {
            local_or_remote,
            verified,
            ..
        } => {
            assert_eq!(std::fs::read(&local_or_remote).unwrap(), data);
            assert_eq!(verified, Verified::Sha256(sha256(&data)));
        }
        other => panic!("expected the download, got {other:?}"),
    }
    assert!(server.count("exec:scp -t '") >= 1, "{:?}", server.events());
    assert!(server.count("exec:scp -f '") >= 1, "{:?}", server.events());

    // An SCP failure stays in the Files panel: the shell keeps working, on the same single sign-in.
    files.download(format!("{remote}/missing.bin"), local_dir.clone());
    match next(&rx) {
        Event::TransferFailed { message, .. } => {
            assert!(message.contains("No such file"), "{message}")
        }
        other => panic!("expected the failure, got {other:?}"),
    }
    shell_echoes(&tab, "shell-after-scp-failure");
    assert!(tab.link.is_up());
    assert_eq!(server.count("auth:password:alice:ok"), 1);
    assert!(!Path::new("PWNED").exists() && !remote_dir.join("PWNED").exists());
}

// ---------- Files as root (SFTP-101) ----------

#[cfg(unix)]
mod as_root {
    use super::*;
    use myxterm_files::root::{Lost, Press, ROOT_IDLE, RootLogin, RootStop};
    use myxterm_files::{EditAnswer, EditQuestionKind};
    use myxterm_sshterm::NoRoot;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::sync::Mutex;

    /// Plays sudo: takes `open sesame`, runs the program as the test's own user.
    const SUDO: &str = r#"#!/bin/sh
printf '%s' "$4" | sed 's/%p/alice/' >&2
IFS= read -r pw || exit 1
[ "$pw" = 'open sesame' ] || {
  echo "Sorry, try again." >&2
  printf '%s' "$4" | sed 's/%p/alice/' >&2
  IFS= read -r pw || exit 1
  [ "$pw" = 'open sesame' ] || exit 1
}
shift 5
exec "$@"
"#;

    /// Folders under the build folder: `/tmp` is open to everybody, which is what is refused.
    struct Place(PathBuf);

    impl Place {
        fn new(tag: &str) -> Place {
            let exe = std::env::current_exe().unwrap();
            let dir = exe
                .parent()
                .unwrap()
                .join(format!("mx-sudo-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            for d in ["", "bin", "etc", "local"] {
                std::fs::create_dir_all(dir.join(d)).unwrap();
                std::fs::set_permissions(dir.join(d), std::fs::Permissions::from_mode(0o755))
                    .unwrap();
            }
            let dir = dir.canonicalize().unwrap();
            std::fs::write(dir.join("bin/sudo"), SUDO).unwrap();
            std::fs::set_permissions(
                dir.join("bin/sudo"),
                std::fs::Permissions::from_mode(0o4755),
            )
            .unwrap();
            Place(dir)
        }

        /// `login` with this place's programs, as the app would start it.
        fn start(&self, login: RootLogin, server: &Path) -> (Files, Receiver<Event>) {
            let bin = self.0.join("bin").display().to_string();
            let uid = self.0.metadata().unwrap().uid();
            let login = login.fake(
                &format!("{bin}/sudo"),
                &server.display().to_string(),
                &bin,
                uid,
                ROOT_IDLE,
            );
            let (tx, rx) = std::sync::mpsc::channel();
            let files = Files::start_as_root(login, "alice@127.0.0.1", move |e| {
                let _ = tx.send(e);
            });
            (files, rx)
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A tab whose person signs in with [`PW`] and gives `says`, one after another, to sudo's questions. What sudo
    /// asked, and how often a question ended.
    #[allow(clippy::type_complexity)]
    fn tab(
        server: &TestServer,
        says: Vec<Reply>,
    ) -> (Tab, Arc<Mutex<Vec<(String, bool)>>>, Arc<Mutex<usize>>) {
        tab_with(server, says, |_| {})
    }

    /// The same, with something else about the target.
    #[allow(clippy::type_complexity)]
    fn tab_with(
        server: &TestServer,
        says: Vec<Reply>,
        change: impl FnOnce(&mut Target),
    ) -> (Tab, Arc<Mutex<Vec<(String, bool)>>>, Arc<Mutex<usize>>) {
        let dir = tempfile::tempdir().unwrap();
        let mut t = Target::new(
            Hop::new("127.0.0.1", server.port(), "alice"),
            vec![known_hosts(dir.path(), server)],
        );
        t.agent = AgentSource::Disabled;
        t.timeout = Some(Duration::from_secs(10));
        change(&mut t);
        let (broker, mut rx) = UiBroker::new(&t, None, None);
        let (asked, gone) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(0)));
        let (a, g) = (asked.clone(), gone.clone());
        std::thread::spawn(move || {
            let mut says = says.into_iter();
            while let Some(r) = rx.blocking_recv() {
                match r {
                    Request::CardGone => *g.lock().unwrap() += 1,
                    Request::Card(card) => {
                        let reply = match &card.ask {
                            Ask::Ssh(p) if p.kind == PromptKind::Password => {
                                Reply::Answer(Answer::Secret(Secret::new(PW)))
                            }
                            Ask::Sudo { hop, question } => {
                                assert_eq!(hop.user, "alice");
                                assert!(!card.remember.has_checkbox() && card.code.is_none());
                                let whose = question.whose.clone().unwrap_or_default();
                                a.lock().unwrap().push((whose, question.wrong));
                                says.next().expect("another answer")
                            }
                            _ => Reply::Answer(Answer::Cancel),
                        };
                        card.answer(reply);
                    }
                    _ => {}
                }
            }
        });
        let link = EngineLink::default();
        let spec = myxterm_sshterm::stream_spec_linked(&t, broker, (100, 30), link.clone());
        let session = Session::spawn_stream(spec, SIZE, |_| {}).unwrap();
        wait_for("the link", || link.is_up());
        let tab = Tab {
            session,
            link,
            _dir: dir,
        };
        (tab, asked, gone)
    }

    fn typed(s: &str) -> Reply {
        Reply::Answer(Answer::Secret(Secret::new(s)))
    }

    #[test]
    fn a_file_is_opened_and_saved_as_root_on_the_tabs_connection() {
        let Some(sftp) = sftp_server() else {
            return;
        };
        let server = server(Some(sftp.clone()));
        let (tab, asked, gone) = tab(&server, vec![typed("a typo"), typed("open sesame")]);
        let place = Place::new("whole");
        let conf = place.0.join("etc/it's $(id) \"x\".conf");
        std::fs::write(&conf, "a=1\n").unwrap();
        std::fs::set_permissions(&conf, std::fs::Permissions::from_mode(0o640)).unwrap();

        let (login, _) = tab.link.root_login(Press::by_a_person()).expect("a login");
        // No typing in the tab from here until sudo has nothing more to ask, the wrong password in between included.
        let typing_waits = login.asked();
        assert!(typing_waits.is_on());
        let (files, rx) = place.start(login, &sftp);
        assert!(matches!(next(&rx), Event::RootReady { keeps: false }));
        assert!(!typing_waits.is_on());
        assert!(matches!(next(&rx), Event::Ready { .. }));
        assert_eq!(
            *asked.lock().unwrap(),
            [("alice".to_string(), false), ("alice".to_string(), true)],
            "in the tab's own pane; the second time it says that the first was wrong"
        );
        wait_for("both questions to end", || *gone.lock().unwrap() == 2);
        assert_eq!(server.count("auth:password:alice:ok"), 1, "no new sign-in");

        let local = place.0.join("local/x.conf");
        files.download_edit(conf.display().to_string(), local.clone());
        let baseline = match next(&rx) {
            Event::EditDownloaded { baseline, .. } => baseline,
            other => panic!("expected the copy, got {other:?}"),
        };
        std::fs::write(&local, "a=2\n").unwrap();
        files.upload_edit(local, baseline);
        match next(&rx) {
            Event::EditQuestion {
                id,
                kind: EditQuestionKind::AttributesLost { lost },
                ..
            } => {
                assert_eq!(lost, [Lost::Unknown], "no GNU cp here: said before writing");
                assert_eq!(std::fs::read(&conf).unwrap(), b"a=1\n");
                files.answer_edit(id, EditAnswer::Proceed);
            }
            other => panic!("expected the question, got {other:?}"),
        }
        assert!(matches!(next(&rx), Event::EditUploaded { .. }));
        assert_eq!(std::fs::read(&conf).unwrap(), b"a=2\n");
        assert_eq!(conf.metadata().unwrap().mode() & 0o7777, 0o640);

        let seen = server.events().join("\n");
        assert!(seen.contains("sudo"), "{seen}");
        for secret in ["open sesame", "a typo", PW] {
            assert!(!seen.contains(secret), "a password in a command");
        }
        shell_echoes(&tab, "shell-after-root");
    }

    #[test]
    fn only_a_typed_answer_reaches_sudo() {
        let Some(sftp) = sftp_server() else {
            return;
        };
        let secret = || Answer::Secret(Secret::new("open sesame"));
        let others = vec![
            Reply::AnswerAndRemember(secret()),
            Reply::Confirm(true),
            Reply::SendSaved,
            Reply::Answer(Answer::Responses(vec![Secret::new("open sesame")])),
            Reply::Answer(Answer::Cancel),
        ];
        for (i, reply) in others.into_iter().enumerate() {
            let server = server(Some(sftp.clone()));
            let (tab, asked, _) = tab(&server, vec![reply]);
            let place = Place::new(&format!("typed-{i}"));
            let (login, _) = tab.link.root_login(Press::by_a_person()).expect("a login");
            let typing_waits = login.asked();
            let (_files, rx) = place.start(login, &sftp);
            match next(&rx) {
                Event::RootStopped(RootStop::Cancelled) => {}
                other => panic!("answer {i}: {other:?}"),
            }
            assert!(!typing_waits.is_on());
            assert_eq!(asked.lock().unwrap().len(), 1);
        }
    }

    #[test]
    fn no_root_before_sign_in_after_the_end_or_right_after_a_replaced_key() {
        assert_eq!(
            EngineLink::default().root_login(Press::by_a_person()).err(),
            Some(NoRoot::NotUp)
        );
        let server = server(None);
        let (tab, _, _) = tab(&server, vec![]);
        let link = tab.link.clone();
        assert!(link.root_login(Press::by_a_person()).is_ok());
        drop(tab);
        wait_for("the end", || !link.is_up());
        assert_eq!(
            link.root_login(Press::by_a_person()).err(),
            Some(NoRoot::NotUp)
        );

        // Let in without a card right after the key was replaced: nobody has looked at this host yet.
        let open_door = TestServer::start(
            3,
            ServerOpts {
                accept_none: true,
                ..Default::default()
            },
        );
        let replaced = vec![myxterm_ssh::ReplacedHost {
            host: "127.0.0.1".into(),
            port: open_door.port(),
        }];
        let again = replaced.clone();
        let (tab, _, _) = tab_with(&open_door, vec![], |t| t.replaced = replaced);
        assert_eq!(
            tab.link.root_login(Press::by_a_person()).err(),
            Some(NoRoot::KeyReplaced)
        );
        // Reconnected by itself, with nobody at the tab (R2 S2).
        let (tab, _, _) = tab_with(&open_door, vec![], |t| t.unattended = true);
        assert_eq!(
            tab.link.root_login(Press::by_a_person()).err(),
            Some(NoRoot::NobodyHere)
        );
        // Somebody took it back (Enter in the pane): from here on it is a tab like any other.
        tab.link.taken_back();
        assert!(tab.link.root_login(Press::by_a_person()).is_ok());
        // Both: the key was replaced and nobody has looked at the host. Coming to the tab isn't enough for that.
        let (tab, _, _) = tab_with(&open_door, vec![], |t| {
            t.unattended = true;
            t.replaced = again;
        });
        for _ in 0..2 {
            assert_eq!(
                tab.link.root_login(Press::by_a_person()).err(),
                Some(NoRoot::KeyReplaced)
            );
            tab.link.taken_back();
        }
    }
}

// ---- Files only (SFTP-110): a connection with no terminal ----

/// `None`: this machine has no `sftp-server` to answer with, and the test shows nothing. Windows never has one: those tests
/// are ignored there, so that they don't count as passed.
fn sftp_or_skipped() -> Option<PathBuf> {
    let found = sftp_server();
    if found.is_none() {
        eprintln!("SKIPPED, nothing was tested: no sftp-server on this machine");
    }
    found
}

/// A server account made for files: a shell or a command gets `no_shell`, `sftp` works.
fn files_account(no_shell: support::NoShell) -> Option<TestServer> {
    let sftp = sftp_or_skipped()?;
    Some(TestServer::start(
        3,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some(PW.into()),
            sftp_server: Some(sftp),
            no_shell: Some(no_shell),
            ..Default::default()
        },
    ))
}

/// What only a terminal needs: a PTY, a shell, a command, X11, a forward.
fn asked_for_a_terminal(server: &TestServer) -> Vec<String> {
    (server.events().into_iter())
        .filter(|e| {
            ["pty:", "shell", "exec:", "x11", "resize:", "tcpip"]
                .iter()
                .any(|p| e.starts_with(p))
        })
        .collect()
}

fn files_only_target(server: &TestServer, dir: &Path) -> Target {
    let mut t = Target::new(
        Hop::new("127.0.0.1", server.port(), "alice"),
        vec![known_hosts(dir, server)],
    );
    t.agent = AgentSource::Disabled;
    t.timeout = Some(Duration::from_secs(10));
    t
}

fn open_files_only(server: &TestServer) -> Tab {
    let dir = tempfile::tempdir().unwrap();
    let mut t = files_only_target(server, dir.path());
    // Even if somebody leaves them set: nothing but the connection is made of a target here.
    t.command = Some("reboot".into());
    t.x11 = Some(myxterm_ssh::X11Mode::Trusted);
    let (broker, rx) = UiBroker::new(&t, None, None);
    pane(rx);
    let link = EngineLink::default();
    let spec = myxterm_sshterm::stream_spec_files(&t, broker, link.clone());
    let session = Session::spawn_stream(spec, SIZE, |_| {}).unwrap();
    Tab {
        session,
        link,
        _dir: dir,
    }
}

fn files_only_on(link: &EngineLink) -> (Files, Receiver<Event>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let files = Files::start_files_only_on(Arc::new(link.clone()), "alice@127.0.0.1", move |e| {
        let _ = tx.send(e);
    });
    (files, rx)
}

#[test]
#[cfg_attr(windows, ignore = "not verified on Windows: no sftp-server there")]
fn files_only_asks_for_no_pty_and_no_shell() {
    for no_shell in [
        support::NoShell::Refused,
        support::NoShell::Ends("This service allows sftp connections only.\r\n"),
    ] {
        let Some(server) = files_account(no_shell) else {
            return;
        };
        let mut tab = open_files_only(&server);
        let (files, rx) = files_only_on(&tab.link);
        assert!(matches!(next(&rx), Event::Ready { .. }));
        let work = tempfile::tempdir().unwrap();
        std::fs::write(work.path().join("report.txt"), b"numbers").unwrap();
        let dir = work.path().canonicalize().unwrap().display().to_string();
        files.list(dir, 1);
        match next(&rx) {
            Event::Listing { entries, .. } => assert_eq!(entries[0].name, "report.txt"),
            other => panic!("expected the listing, got {other:?}"),
        }
        // Typing and resizing reach nobody.
        tab.session.write(b"id\r".to_vec());
        tab.session.resize(Size { cols: 90, ..SIZE });
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(asked_for_a_terminal(&server), Vec::<String>::new());
        assert_eq!(server.count("subsystem:sftp"), 1);
        assert_eq!(server.count("auth:password:alice:ok"), 1);
        assert!(tab.link.is_up());
        // Files as root would run sudo.
        let press = myxterm_files::root::Press::by_a_person();
        assert_eq!(
            tab.link.root_login(press).err(),
            Some(myxterm_sshterm::NoRoot::NotUp)
        );
    }
}

/// Uploads a folder of many small files, asks for the terminal's and the temporary folder, and downloads `big` again after
/// the connection of the first try was lost. What each of them says about the check comes back.
fn work_on(
    server: &TestServer,
    start: fn(&EngineLink) -> (Files, Receiver<Event>),
) -> Vec<Verified> {
    // A second or more at the server's pace; progress is told five times a second.
    const BIG: usize = 16 << 20;
    let work = tempfile::tempdir().unwrap();
    let at = work.path().canonicalize().unwrap();
    for d in ["from", "to", "home"] {
        std::fs::create_dir(at.join(d)).unwrap();
    }
    for i in 0..40 {
        std::fs::write(at.join(format!("from/{i}.txt")), format!("number {i}")).unwrap();
    }
    std::fs::write(at.join("one.txt"), b"one").unwrap();
    let big: Vec<u8> = (0..BIG).map(|i| (i / 4096) as u8 ^ i as u8).collect();
    std::fs::write(at.join("big.bin"), &big).unwrap();
    let path = |name: &str| at.join(name).display().to_string();
    let kept = Arc::new(Kept::default());
    let mut checks = Vec::new();

    let tab = open_files_only(server);
    let (files, rx) = start(&tab.link);
    files.set_kept(kept.clone());
    assert!(matches!(next(&rx), Event::Ready { .. }));
    files.upload(at.join("from"), path("to"));
    loop {
        match next(&rx) {
            Event::FolderDone { summary, .. } => {
                assert_eq!((summary.files, summary.failed), (40, 0), "{summary:?}");
                break;
            }
            Event::FolderProgress { .. } => {}
            other => panic!("expected the folder, got {other:?}"),
        }
    }
    assert_eq!(
        std::fs::read(at.join("to/from/7.txt")).unwrap(),
        b"number 7"
    );
    files.upload(at.join("one.txt"), path("to"));
    match next(&rx) {
        Event::TransferDone { verified, .. } => checks.push(verified),
        other => panic!("expected the file, got {other:?}"),
    }
    files.probe_terminal_folder();
    files.temp_folder();
    for _ in 0..2 {
        match next(&rx) {
            Event::TempFolder(t) => assert!(t.is_some()),
            Event::TermFolder(_) => {}
            other => panic!("expected the folders, got {other:?}"),
        }
    }
    files.download(path("big.bin"), at.join("home"));
    loop {
        match rx.recv_timeout(Duration::from_secs(20)).expect("in time") {
            Event::TransferProgress { done, .. } if done > 0 => break,
            Event::TransferDone { .. } => panic!("too fast to be cut off"),
            _ => {}
        }
    }
    tab.link.end("cut off");
    drop(tab);
    let failed = |e: &Event| matches!(e, Event::TransferFailed { .. });
    while !failed(&next(&rx)) {}
    assert!(!at.join("home/big.bin").exists());

    let tab = open_files_only(server);
    let (files, rx) = start(&tab.link);
    files.set_kept(kept);
    assert!(matches!(next(&rx), Event::Ready { .. }));
    files.download(path("big.bin"), at.join("home"));
    match next(&rx) {
        Event::TransferDone { verified, .. } => checks.push(verified),
        other => panic!("expected the file, got {other:?}"),
    }
    assert!(std::fs::read(at.join("home/big.bin")).unwrap() == big);
    let left = std::fs::read_dir(at.join("home")).unwrap().count();
    assert_eq!(left, 1, "nothing of the first try is left");
    checks
}

/// Review R1 S1: no helper command either, on a server that would run them all. What can't be checked by a checksum then
/// says so.
#[test]
#[cfg_attr(windows, ignore = "not verified on Windows: no sftp-server there")]
fn files_only_runs_no_command_on_the_server() {
    let Some(sftp) = sftp_or_skipped() else {
        return;
    };
    let server = TestServer::start(
        3,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some(PW.into()),
            sftp_server: Some(sftp),
            sftp_bytes_per_second: Some(16 << 20),
            exec_shell: true,
            ..Default::default()
        },
    );
    for v in work_on(&server, files_only_on) {
        let Verified::Size {
            checksum_unavailable: Some(why),
        } = v
        else {
            panic!("only the size was checked, and it says {v:?}")
        };
        assert!(why.contains("files-only"), "{why}");
    }
    assert_eq!(asked_for_a_terminal(&server), Vec::<String>::new());
    assert_eq!(server.count("subsystem:sftp"), 2);

    // The same work as the Files panel of a terminal does it: this server does run the commands.
    for v in work_on(&server, files_on) {
        assert!(matches!(v, Verified::Sha256(_)), "{v:?}");
    }
    assert!(server.count("exec:") > 3, "{:?}", server.events());
}

#[test]
#[cfg_attr(windows, ignore = "not verified on Windows: no sftp-server there")]
fn closing_a_files_only_tab_ends_its_connection() {
    let Some(server) = files_account(support::NoShell::Refused) else {
        return;
    };
    let tab = open_files_only(&server);
    let (_files, rx) = files_only_on(&tab.link);
    assert!(matches!(next(&rx), Event::Ready { .. }));
    let link = tab.link.clone();
    drop(tab);
    assert!(matches!(next(&rx), Event::Unavailable { .. }));
    assert!(!link.is_up());
}

#[test]
#[cfg_attr(windows, ignore = "not verified on Windows: no sftp-server there")]
fn a_files_only_tab_says_when_its_connection_ends() {
    let Some(server) = files_account(support::NoShell::Refused) else {
        return;
    };
    let tab = open_files_only(&server);
    let (_files, rx) = files_only_on(&tab.link);
    assert!(matches!(next(&rx), Event::Ready { .. }));
    drop(server);
    wait_for("the end", || tab.session.exit_reason().is_some());
    assert!(matches!(next(&rx), Event::Unavailable { .. }));
    assert!(!tab.link.is_up());
}

/// No way around the host key check: the changed key stops the sign-in before a password is asked for.
#[test]
#[cfg_attr(windows, ignore = "not verified on Windows: no sftp-server there")]
fn files_only_stops_at_a_changed_host_key() {
    let Some(server) = files_account(support::NoShell::Refused) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let t = files_only_target(&server, dir.path());
    let other = support::host_key_of(&support::ed25519(77));
    std::fs::write(
        dir.path().join("known_hosts"),
        format!("[127.0.0.1]:{} {}\n", server.port(), other.to_openssh()),
    )
    .unwrap();
    let (broker, rx) = UiBroker::new(&t, None, None);
    pane(rx);
    let link = EngineLink::default();
    let spec = myxterm_sshterm::stream_spec_files(&t, broker, link.clone());
    let session = Session::spawn_stream(spec, SIZE, |_| {}).unwrap();
    wait_for("the refusal", || session.exit_reason().is_some());
    assert!(!link.is_up());
    assert_eq!(server.count("auth:"), 0, "{:?}", server.events());
}

// ---- An account without a terminal in a normal terminal tab (BUG-313) ----

/// A normal tab of `server`'s account, and the notes with "Open files" its pane got.
fn terminal_tab(server: &TestServer, command: Option<&str>) -> (Tab, Arc<Mutex<Vec<String>>>) {
    let dir = tempfile::tempdir().unwrap();
    let mut t = files_only_target(server, dir.path());
    t.command = command.map(str::to_string);
    let (broker, mut rx) = UiBroker::new(&t, None, None);
    let offers = Arc::new(Mutex::new(Vec::new()));
    let seen = offers.clone();
    std::thread::spawn(move || {
        while let Some(r) = rx.blocking_recv() {
            match r {
                Request::Card(card) => card.answer(Reply::Answer(Answer::Secret(Secret::new(PW)))),
                Request::Note(n) if n.action == Some(myxterm_sshterm::NoteAction::OpenFiles) => {
                    seen.lock().unwrap().push(n.text)
                }
                _ => {}
            }
        }
    });
    let link = EngineLink::default();
    let spec = myxterm_sshterm::stream_spec_linked(&t, broker, (100, 30), link.clone());
    let session = Session::spawn_stream(spec, SIZE, |_| {}).unwrap();
    let tab = Tab {
        session,
        link,
        _dir: dir,
    };
    (tab, offers)
}

/// The shell is refused, or taken and ended with status 1: the tab ends as always, and offers the files once.
#[test]
#[cfg_attr(windows, ignore = "not verified on Windows: no sftp-server there")]
fn an_account_without_a_terminal_is_offered_its_files() {
    for no_shell in [
        support::NoShell::Refused,
        support::NoShell::Ends("This account is currently not available.\r\n"),
    ] {
        let Some(server) = files_account(no_shell) else {
            return;
        };
        let (tab, offers) = terminal_tab(&server, None);
        wait_for("the end", || tab.session.exit_reason().is_some());
        wait_for("the offer", || !offers.lock().unwrap().is_empty());
        assert_eq!(offers.lock().unwrap().len(), 1);
        // Only an offer: nothing is opened, and the connection isn't kept.
        assert!(!tab.link.is_up());
        assert_eq!(server.count("subsystem:"), 0);
        assert_eq!(server.count("auth:password:alice:ok"), 1);
    }
}

/// `exit` in a normal session, and a session's startup command that ends at once: as before, no word about files.
#[test]
#[cfg_attr(windows, ignore = "not verified on Windows: no sftp-server there")]
fn a_normal_end_offers_nothing() {
    let Some(server) = files_account(support::NoShell::AfterInput) else {
        return;
    };
    let (tab, offers) = terminal_tab(&server, None);
    wait_for("the shell", || tab.link.is_up());
    tab.session.write(b"exit\r".to_vec());
    wait_for("the end", || tab.session.exit_reason().is_some());
    assert_eq!(
        tab.session.end_kind(),
        Some(myxterm_terminal::end::EndKind::Exited)
    );
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(*offers.lock().unwrap(), Vec::<String>::new());
    assert!(!tab.link.is_up());

    let Some(server) = files_account(support::NoShell::Ends("done\r\n")) else {
        return;
    };
    let (tab, offers) = terminal_tab(&server, Some("backup-now"));
    wait_for("the end", || tab.session.exit_reason().is_some());
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(*offers.lock().unwrap(), Vec::<String>::new());
}

/// DB-001: a stream to another address goes through the tab's own connection, says why when it doesn't, and ends with the
/// tab.
#[test]
fn a_stream_goes_through_the_tabs_connection_and_no_other() {
    use myxterm_sshterm::through::NotThrough;
    use std::io::ErrorKind;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let server = server_that(None, false);
    let tab = open_tab(&server);
    wait_for("the sign-in", || tab.link.is_up());
    let t = tab.link.through().expect("up");
    let [only] = t.way() else {
        panic!("{:?}", t.way());
    };
    assert_eq!(
        (only.user.as_str(), only.host.as_str(), only.port),
        ("alice", "127.0.0.1", server.port())
    );
    assert_eq!(only.key, server.host_key.fingerprint());

    let there = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = there.local_addr().unwrap().port();
    let echo = std::thread::spawn(move || {
        use std::io::{Read, Write};
        let (mut s, _) = there.accept().unwrap();
        let mut b = [0u8; 4];
        s.read_exact(&mut b).unwrap();
        s.write_all(&b).unwrap();
        // The other side lets go.
        assert_eq!(s.read(&mut b).unwrap(), 0);
    });
    t.runtime().block_on(async {
        let mut s = t.open("127.0.0.1", port).await.expect("a stream");
        s.write_all(b"ping").await.unwrap();
        s.flush().await.unwrap();
        let mut b = [0u8; 4];
        s.read_exact(&mut b).await.unwrap();
        assert_eq!(&b, b"ping");
    });
    echo.join().unwrap();
    // Nobody listens there any more.
    let no = t.runtime().block_on(t.open("127.0.0.1", port));
    assert_eq!(
        no.err().map(|e| e.kind()),
        Some(ErrorKind::ConnectionRefused)
    );
    shell_echoes(&tab, "still-here");
    assert_eq!(server.count("auth:password:alice:ok"), 1);

    let link = tab.link.clone();
    let rt = tokio::runtime::Runtime::new().unwrap();
    drop(tab);
    wait_for("the end", || !t.is_open());
    let no = rt.block_on(t.open("127.0.0.1", port));
    assert_eq!(no.err().map(|e| e.kind()), Some(ErrorKind::NotConnected));
    assert_eq!(link.through().err(), Some(NotThrough::NotUp));

    let strict = server_that(None, true);
    let tab = open_tab(&strict);
    wait_for("the sign-in", || tab.link.is_up());
    let t = tab.link.through().expect("up");
    let no = t.runtime().block_on(t.open("127.0.0.1", port));
    assert_eq!(
        no.err().map(|e| e.kind()),
        Some(ErrorKind::PermissionDenied)
    );
    shell_echoes(&tab, "still-here");
}
