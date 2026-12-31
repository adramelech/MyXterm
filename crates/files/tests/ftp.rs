//! The engine over FTP (PROTO-006, FTP_COMMANDER_R1 §3 Q1 and acceptance tests 11, 18, 20, 21 in their engine
//! part): the same integrity layer as SFTP, degraded honestly. Against the in-process mock server only (loopback,
//! plain FTP, no external host, no Docker); real servers are not verified here.

mod ftp_mock;

use ftp_mock::{Mock, Opts};
use myxterm_files::{
    Commit, ConflictChoice, EditBaseline, Event, Files, FolderSummary, FtpSource, Verified,
    is_temp_name,
};
use myxterm_ftp::{Config, Credentials, Password, Security};
use sha2::Digest;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

struct Harness {
    files: Files,
    rx: mpsc::Receiver<Event>,
    mock: Mock,
    dir: PathBuf,
}

impl Harness {
    fn start(tag: &str, opts: Opts) -> Harness {
        let mock = Mock::spawn(opts);
        let dir = std::env::temp_dir().join(format!("mx-ftp-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("local")).expect("mkdir");
        let dir = dir.canonicalize().expect("canonical");
        let mut config = Config::new("127.0.0.1", Security::Unencrypted);
        config.port = mock.addr.port();
        config.reply_timeout = Duration::from_secs(5);
        config.data_timeout = Duration::from_secs(5);
        let source = FtpSource {
            config,
            credentials: Credentials::User {
                user: "tester".into(),
                password: Password::from_slice(b"pw-for-tests"),
                account: None,
            },
        };
        let (tx, rx) = mpsc::channel();
        let files = Files::start_ftp(source, "tester@mock", move |e| {
            let _ = tx.send(e);
        });
        let h = Harness {
            files,
            rx,
            mock,
            dir,
        };
        match h.next() {
            Event::Ready { home } => assert_eq!(home, "/"),
            other => panic!("expected Ready, got {other:?}"),
        }
        h
    }

    /// The next event that isn't progress.
    fn next(&self) -> Event {
        loop {
            let e = self
                .rx
                .recv_timeout(Duration::from_secs(20))
                .expect("event in time");
            if !matches!(
                e,
                Event::TransferStarted { .. }
                    | Event::TransferProgress { .. }
                    | Event::FolderProgress { .. }
            ) {
                return e;
            }
        }
    }

    fn done(&self) -> (String, Verified, Commit) {
        match self.next() {
            Event::TransferDone {
                local_or_remote,
                verified,
                commit,
                ..
            } => (local_or_remote, verified, commit),
            other => panic!("expected TransferDone, got {other:?}"),
        }
    }

    fn local_file(&self, name: &str, data: &[u8]) -> PathBuf {
        let p = self.dir.join(name);
        std::fs::write(&p, data).expect("write");
        p
    }

    fn local(&self) -> PathBuf {
        self.dir.join("local")
    }

    /// Temporary or set-aside names left on the server.
    fn leftovers(&self) -> Vec<String> {
        self.mock
            .file_names()
            .into_iter()
            .filter(|p| is_temp_name(p.rsplit('/').next().unwrap_or("")))
            .collect()
    }

    fn sent(&self, verb: &str) -> Vec<String> {
        self.mock
            .log()
            .into_iter()
            .filter(|l| l.starts_with(verb))
            .collect()
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn sha256_hex(data: &[u8]) -> String {
    sha2::Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn data(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i % 251) as u8).collect()
}

#[test]
fn upload_and_download_round_trip_verified_by_sha256_where_the_server_has_hash() {
    let h = Harness::start("sha", Opts::with_hash());
    for (name, bytes) in [
        ("empty", Vec::new()),
        ("one", vec![7u8]),
        ("big.bin", data(700_000)),
    ] {
        let src = h.local_file(name, &bytes);
        h.files.upload(src, "/");
        let (at, verified, commit) = h.done();
        assert_eq!(at, format!("/{name}"));
        assert_eq!(
            verified,
            Verified::ByName {
                sha256: Some(sha256_hex(&bytes)),
                checksum_unavailable: None
            },
            "an FTP upload is checked by name: {name}"
        );
        assert_eq!(verified.label(), "SHA-256 verified (checked by name)");
        assert_eq!(
            commit,
            Commit::Rename,
            "probe then RNTO: checked just before, not guaranteed"
        );
        assert_eq!(h.mock.file(at.as_bytes()).expect("on the server"), bytes);

        h.files.download(format!("/{name}"), h.local());
        let (at, verified, commit) = h.done();
        assert_eq!(commit, Commit::Local);
        assert_eq!(verified, Verified::Sha256(sha256_hex(&bytes)));
        assert_eq!(std::fs::read(at).expect("downloaded"), bytes);
    }
    assert!(h.leftovers().is_empty(), "{:?}", h.leftovers());
    // The temporary name was 128 random bits, probed, then renamed; MFMT kept the time.
    let stor = h.sent("STOR");
    assert!(
        stor.iter()
            .all(|l| is_temp_name(l.rsplit('/').next().unwrap())),
        "{stor:?}"
    );
    assert!(!h.sent("MFMT").is_empty());
    assert!(h.sent("XMD5").is_empty() && h.sent("XCRC").is_empty());

    h.files.list("/", 4);
    match h.next() {
        Event::Listing {
            generation: 4,
            entries,
            ..
        } => assert!(
            entries
                .iter()
                .any(|e| e.name == "big.bin" && e.size == 700_000)
        ),
        other => panic!("expected a listing, got {other:?}"),
    }
}

#[test]
fn without_a_checksum_command_it_is_size_verified_and_says_why() {
    let h = Harness::start("size", Opts::default());
    let bytes = data(70_000);
    h.files.upload(h.local_file("s.bin", &bytes), "/");
    let (_, verified, _) = h.done();
    match &verified {
        Verified::ByName {
            sha256: None,
            checksum_unavailable: Some(why),
        } => assert!(why.contains("SHA-256"), "{why}"),
        other => panic!("expected size verified by name, got {other:?}"),
    }
    assert_eq!(verified.label(), "size verified (checked by name)");
    h.files.download("/s.bin", h.local());
    let (at, verified, _) = h.done();
    assert!(
        matches!(
            verified,
            Verified::Size {
                checksum_unavailable: Some(_)
            }
        ),
        "{verified:?}"
    );
    assert_eq!(std::fs::read(at).expect("read"), bytes);
    assert!(h.sent("HASH").is_empty() && h.sent("XSHA256").is_empty());
}

#[test]
fn an_existing_name_is_a_conflict_and_each_answer_lands_right() {
    let h = Harness::start("conflict", Opts::default());
    h.mock.add_file(b"/c.txt", b"old");
    let src = h.local_file("c.txt", b"mine!");
    let id = h.files.upload(src.clone(), "/");
    match h.next() {
        Event::Conflict {
            id: cid,
            target,
            local_size,
            remote_size,
            ..
        } => assert_eq!(
            (cid, target.as_str(), local_size, remote_size),
            (id, "/c.txt", 5, 3)
        ),
        other => panic!("expected a conflict, got {other:?}"),
    }
    assert!(
        h.sent("STOR").is_empty(),
        "nothing is written before the answer"
    );
    h.files.resolve(id, ConflictChoice::Skip, false);
    assert!(matches!(h.next(), Event::TransferSkipped { .. }));
    assert_eq!(h.mock.file(b"/c.txt").unwrap(), b"old");

    let id = h.files.upload(src.clone(), "/");
    assert!(matches!(h.next(), Event::Conflict { .. }));
    h.files.resolve(id, ConflictChoice::Rename, false);
    let (at, _, commit) = h.done();
    assert_eq!((at.as_str(), commit), ("/c (1).txt", Commit::Rename));
    assert_eq!(h.mock.file(b"/c.txt").unwrap(), b"old");

    // Overwrite: one RNTO over the old file (this server allows it), not claimed atomic.
    let id = h.files.upload(src, "/");
    assert!(matches!(h.next(), Event::Conflict { .. }));
    h.files.resolve(id, ConflictChoice::Overwrite, false);
    let (_, _, commit) = h.done();
    assert_eq!(commit, Commit::RenameOver);
    assert_eq!(h.mock.file(b"/c.txt").unwrap(), b"mine!");
    assert!(h.leftovers().is_empty(), "{:?}", h.leftovers());
}

#[test]
fn a_server_that_wont_rename_over_a_file_gets_the_old_one_put_aside() {
    let h = Harness::start(
        "aside",
        Opts {
            rnto_overwrites: false,
            ..Opts::default()
        },
    );
    h.mock.add_file(b"/r.txt", b"original");
    h.files
        .set_conflict_policy(myxterm_files::ConflictPolicy::Overwrite);
    h.files.upload(h.local_file("r.txt", b"replacement"), "/");
    let (_, _, commit) = h.done();
    assert_eq!(commit, Commit::ReplaceFallback);
    assert_eq!(h.mock.file(b"/r.txt").unwrap(), b"replacement");
    assert!(h.leftovers().is_empty(), "{:?}", h.leftovers());
}

/// R1 acceptance 20 (engine part): a file that appears at the target while the upload runs (this server's RNTO
/// would overwrite it silently) is caught by the probe before the rename and asked about again.
#[test]
fn a_target_that_appears_during_the_upload_is_not_overwritten() {
    let h = Harness::start(
        "appear",
        Opts {
            plant_on_temp_stor: Some((b"/late.txt".to_vec(), b"someone else's".to_vec())),
            ..Opts::default()
        },
    );
    let id = h.files.upload(h.local_file("late.txt", b"mine"), "/");
    match h.next() {
        Event::Conflict {
            id: cid, target, ..
        } => assert_eq!((cid, target.as_str()), (id, "/late.txt")),
        other => panic!("expected the question again, got {other:?}"),
    }
    h.files.resolve(id, ConflictChoice::Skip, false);
    assert!(matches!(h.next(), Event::TransferSkipped { .. }));
    assert_eq!(h.mock.file(b"/late.txt").unwrap(), b"someone else's");
    assert!(
        h.sent("RNTO").is_empty(),
        "the upload was never renamed over it"
    );
    assert!(h.leftovers().is_empty(), "{:?}", h.leftovers());
}

/// R1 B1 / acceptance 11: CR, LF and NUL in a name are refused locally; no command line carries them.
#[cfg(unix)]
#[test]
fn names_with_line_breaks_are_refused_before_anything_is_sent() {
    let h = Harness::start("crlf", Opts::default());
    let before = h.mock.raw_log().len();
    let evil = h.local_file("evil\r\nDELE keep.txt", b"x");
    h.mock.add_file(b"/keep.txt", b"precious");
    h.files.upload(evil, "/");
    match h.next() {
        Event::TransferFailed { message, .. } => {
            assert!(message.contains("line break"), "{message}")
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    h.files.operate(
        "/",
        myxterm_files::Op::Rename {
            from: "keep.txt".into(),
            to: "a\nDELE keep.txt".into(),
        },
        1,
    );
    assert!(matches!(h.next(), Event::OperationFailed { .. }));
    assert!(matches!(h.next(), Event::Listing { generation: 1, .. }));
    let sent = &h.mock.raw_log()[before..];
    assert!(
        sent.iter()
            .all(|l| !l.contains(&b'\r') && !l.contains(&b'\n')),
        "{sent:?}"
    );
    assert!(
        sent.iter()
            .all(|l| !l.starts_with(b"DELE") && !l.starts_with(b"STOR")),
        "{:?}",
        h.mock.log()
    );
    assert_eq!(h.mock.file(b"/keep.txt").unwrap(), b"precious");
}

/// R1 B6 / acceptance 21 (engine part): a server without RNFR/RNTO gets a typed "needs an explicit in-place write"
/// result and nothing is written; the in-place write runs only when asked for, and says what it was.
#[test]
fn without_rename_an_upload_needs_an_explicit_in_place_write() {
    let h = Harness::start(
        "direct",
        Opts {
            rename: false,
            ..Opts::with_hash()
        },
    );
    let fw = h.local_file("fw.bin", &data(300_000));
    let id = h.files.upload(fw.clone(), "/");
    match h.next() {
        Event::NeedsDirectWrite {
            id: nid,
            target,
            reason,
            ..
        } => {
            assert_eq!((nid, target.as_str()), (id, "/fw.bin"));
            assert!(reason.contains("rename"), "{reason}");
        }
        other => panic!("expected NeedsDirectWrite, got {other:?}"),
    }
    assert!(h.sent("STOR").is_empty(), "nothing was written");
    assert!(h.mock.file_names().is_empty());

    // The user chose it: straight onto the final name, verified by name, reported as Direct.
    h.files.upload_direct(fw.clone(), "/");
    let (at, verified, commit) = h.done();
    assert_eq!((at.as_str(), commit), ("/fw.bin", Commit::Direct));
    assert_eq!(
        verified,
        Verified::ByName {
            sha256: Some(sha256_hex(&data(300_000))),
            checksum_unavailable: None
        }
    );
    assert_eq!(h.sent("STOR"), ["STOR /fw.bin"]);

    // An existing file is still a question first.
    let id = h.files.upload_direct(fw, "/");
    assert!(matches!(h.next(), Event::Conflict { .. }));
    h.files.resolve(id, ConflictChoice::Skip, false);
    assert!(matches!(h.next(), Event::TransferSkipped { .. }));
    assert_eq!(h.sent("STOR").len(), 1);
}

/// Cancel mid-upload: the short temporary file is removed by name, nothing reaches the final name, and the same
/// login keeps working (the upload is ended cleanly, not by dropping the connection).
#[test]
fn cancelling_an_upload_leaves_nothing_and_the_connection_keeps_working() {
    // The server reads slowly, so the cancel always lands mid-upload (a fast CI runner finished 128 MiB over
    // loopback before the first progress event).
    let h = Harness::start(
        "cancel",
        Opts {
            slow_stor: Some(Duration::from_millis(5)),
            ..Opts::default()
        },
    );
    let big = h.dir.join("big.bin");
    std::fs::File::create(&big)
        .and_then(|f| f.set_len(128 << 20))
        .expect("sparse file");
    let id = h.files.upload(big, "/");
    loop {
        match h.rx.recv_timeout(Duration::from_secs(20)).expect("event") {
            Event::TransferProgress { id: p, .. } if p == id => break,
            Event::TransferDone { .. } => panic!("finished before it could be cancelled"),
            _ => {}
        }
    }
    h.files.cancel(id);
    assert!(matches!(h.next(), Event::TransferCancelled { .. }));
    assert!(h.mock.file(b"/big.bin").is_none());
    assert!(h.leftovers().is_empty(), "{:?}", h.leftovers());
    let logins = h.sent("USER").len();
    h.files.list("/", 9);
    assert!(matches!(h.next(), Event::Listing { generation: 9, .. }));
    assert_eq!(h.sent("USER").len(), logins, "no second login was needed");
}

#[test]
fn folders_copy_both_ways_over_ftp() {
    let h = Harness::start("tree", Opts::default());
    let src = h.dir.join("site");
    std::fs::create_dir_all(src.join("empty")).expect("mkdir");
    std::fs::create_dir_all(src.join("css")).expect("mkdir");
    std::fs::write(src.join("index.html"), b"<p>hi</p>").expect("write");
    std::fs::write(src.join("css/a.css"), b"p{}").expect("write");
    h.files.upload(src, "/");
    let s: FolderSummary = match h.next() {
        Event::FolderDone { at, summary, .. } => {
            assert_eq!(at, "/site");
            summary
        }
        other => panic!("expected FolderDone, got {other:?}"),
    };
    assert!(s.complete(), "{s:?}");
    assert_eq!((s.files, s.folders), (2, 3), "{s:?}");
    assert!(h.mock.is_dir(b"/site/empty"));
    assert_eq!(h.mock.file(b"/site/css/a.css").unwrap(), b"p{}");

    h.files.download_batch(vec!["/site".into()], h.local());
    let s = match h.next() {
        Event::FolderDone { summary, .. } => summary,
        other => panic!("expected FolderDone, got {other:?}"),
    };
    assert!(s.complete(), "{s:?}");
    let l = h.local().join("site");
    assert_eq!(std::fs::read(l.join("css/a.css")).unwrap(), b"p{}");
    assert!(l.join("empty").is_dir());
    assert!(no_temp_files(&h.dir) && h.leftovers().is_empty());
}

fn no_temp_files(dir: &Path) -> bool {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            if is_temp_name(&e.file_name().to_string_lossy()) {
                return false;
            }
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(e.path());
            }
        }
    }
    true
}

/// SFTP-006: FTP has no checked replace, so editing is refused both ways and nothing is written on either side.
#[test]
fn edit_transfers_are_refused_over_ftp() {
    let h = Harness::start("edit", Opts::with_hash());
    h.mock.add_file(b"/app.conf", b"server");
    let local = h.local().join("app.conf");
    h.files.download_edit("/app.conf", local.clone());
    match h.next() {
        Event::TransferFailed { message, .. } => {
            assert!(message.contains("needs SFTP"), "{message}")
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert!(!local.exists());
    let mine = h.local_file("app.conf", b"mine");
    let baseline = EditBaseline {
        path: "/app.conf".into(),
        size: 6,
        mtime: None,
        sha256: sha256_hex(b"server"),
        uid: None,
        gid: None,
        permissions: None,
    };
    h.files.upload_edit(mine.clone(), baseline);
    match h.next() {
        Event::TransferFailed { message, .. } => {
            assert!(message.contains("needs SFTP"), "{message}")
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert_eq!(h.mock.file(b"/app.conf").as_deref(), Some(&b"server"[..]));
    assert_eq!(std::fs::read(&mine).expect("read"), b"mine");
    assert!(h.leftovers().is_empty());
}

/// Security review FTP_APP_R1 S1: a listing that left something out doesn't prove a name free. `SIZE` finds the file, or
/// nothing is written: never a silent replacement.
#[test]
fn a_name_the_listing_left_out_is_never_taken_as_free() {
    let gear = |feat, extra: Vec<&'static [u8]>| Opts {
        feat,
        unlisted: Some(b"router.cfg"),
        extra_lines: extra,
        ..Default::default()
    };
    let odd: &[u8] = b"?? 12 router.cfg";

    let h = Harness::start("left-size", gear(vec!["SIZE"], vec![odd]));
    h.mock.add_file(b"/router.cfg", b"theirs");
    let src = h.local_file("router.cfg", b"mine");
    let id = h.files.upload(src, "/");
    match h.next() {
        Event::Conflict { remote_size, .. } => assert_eq!(remote_size, 6),
        other => panic!("expected a conflict, got {other:?}"),
    }
    h.files.resolve(id, ConflictChoice::Skip, false);
    assert!(matches!(h.next(), Event::TransferSkipped { .. }));
    // A name that really is free still works there.
    let src = h.local_file("new.cfg", b"new");
    h.files.upload(src, "/");
    h.done();
    assert_eq!(h.mock.file(b"/new.cfg").unwrap(), b"new");

    let line: &[u8] = b"-rw-r--r--    1 u        g      1 Jan 31 23:59 x";
    let cases = [
        ("left-none", vec![odd], "couldn't tell"),
        ("left-cut", vec![line; 100_001], "more entries"),
    ];
    for (tag, extra, says) in cases {
        let opts = Opts {
            no_size: true,
            ..gear(vec![], extra)
        };
        let h = Harness::start(tag, opts);
        h.mock.add_file(b"/router.cfg", b"theirs");
        let src = h.local_file("router.cfg", b"mine");
        h.files.upload(src, "/");
        match h.next() {
            Event::TransferFailed { message, .. } => assert!(message.contains(says), "{message}"),
            other => panic!("{tag}: expected a failure, got {other:?}"),
        }
        assert!(h.sent("STOR").is_empty() && h.sent("RNTO").is_empty());
        assert_eq!(h.mock.file(b"/router.cfg").unwrap(), b"theirs");
    }
}

/// vsftpd has no `MLST` and lists no name that starts with a dot. Our temporary files start with one, so every upload
/// failed; and an existing `.profile` looked free, to be replaced without a question.
#[test]
fn names_the_server_hides_are_found_all_the_same() {
    let opts = |no_size| Opts {
        feat: vec![
            "EPSV",
            "MDTM",
            "PASV",
            "REST STREAM",
            "SIZE",
            "TVFS",
            "UTF8",
        ],
        hides_dots: true,
        no_size,
        ..Default::default()
    };
    let h = Harness::start("dots", opts(false));
    h.mock.add_file(b"/.profile", b"theirs");
    h.files.upload(h.local_file("notes.txt", b"mine"), "/");
    h.done();
    assert_eq!(h.mock.file(b"/notes.txt").unwrap(), b"mine");
    let id = h.files.upload(h.local_file(".profile", b"mine"), "/");
    match h.next() {
        Event::Conflict { remote_size, .. } => assert_eq!(remote_size, 6),
        other => panic!("expected a conflict, got {other:?}"),
    }
    assert_eq!(h.mock.file(b"/.profile").unwrap(), b"theirs");
    h.files.resolve(id, ConflictChoice::Overwrite, false);
    h.done();
    assert_eq!(h.mock.file(b"/.profile").unwrap(), b"mine");
    assert!(h.leftovers().is_empty());

    // A hidden folder is found as well: a file is never put in its place.
    h.mock.add_dir(b"/.config");
    h.files.upload(h.local_file(".config", b"mine"), "/");
    assert!(!matches!(h.next(), Event::TransferDone { .. }));
    assert!(h.mock.file(b"/.config").is_none());

    // Nothing can tell: nothing is written over.
    let h = Harness::start("dots-blind", opts(true));
    h.mock.add_file(b"/.profile", b"theirs");
    h.files.upload(h.local_file(".profile", b"mine"), "/");
    match h.next() {
        Event::TransferFailed { message, .. } => {
            assert!(message.contains("start with a dot"), "{message}")
        }
        other => panic!("expected a failure, got {other:?}"),
    }
    assert_eq!(h.mock.file(b"/.profile").unwrap(), b"theirs");
    assert!(h.sent("RNTO").is_empty());
}

/// QUEUE2_FTPLAB_R1 A2 to A4: neither a 550 from a server that has no `SIZE`, nor an answer to `CWD` that isn't about
/// the name, means "free"; and a copied folder says that names may be missing.
#[test]
fn an_answer_about_something_else_is_not_no_such_file() {
    let feat = |size: bool| {
        let mut f = vec!["EPSV", "MDTM", "PASV", "UTF8"];
        if size {
            f.push("SIZE");
        }
        f
    };
    let no_size = Opts {
        feat: feat(false),
        hides_dots: true,
        size_550: true,
        ..Default::default()
    };
    let busy = Opts {
        feat: feat(true),
        hides_dots: true,
        size_550: true,
        dot_cwd: Some("425 Try again later"),
        ..Default::default()
    };
    for (name, opts) in [("no-size", no_size), ("busy", busy)] {
        let h = Harness::start(name, opts);
        h.mock.add_file(b"/.profile", b"theirs");
        h.files.upload(h.local_file(".profile", b"mine"), "/");
        assert!(matches!(h.next(), Event::TransferFailed { .. }), "{name}");
        assert_eq!(h.mock.file(b"/.profile").unwrap(), b"theirs");
        assert!(h.sent("RNTO").is_empty());

        h.mock.add_dir(b"/site");
        h.mock.add_file(b"/site/index.html", b"x");
        h.mock.add_file(b"/site/.htaccess", b"y");
        let into = h.local_file("into", b"").with_file_name("copies");
        std::fs::create_dir_all(&into).unwrap();
        h.files.download("/site", into);
        let summary = loop {
            match h.next() {
                Event::FolderDone { summary, .. } => break summary,
                Event::TransferFailed { message, .. } => panic!("{message}"),
                _ => {}
            }
        };
        assert_eq!(summary.files, 1);
        assert!(summary.dots_unlisted);
        assert!(summary.describe().contains("names starting with a dot"));
    }
}

/// S2: what a listing can't show is counted, in the panel and in a folder's summary.
#[test]
fn entries_that_cant_be_shown_are_counted() {
    let h = Harness::start(
        "hidden",
        Opts {
            extra_lines: vec![
                b"type=file;size=1;modify=20240101120000; caf\xe9.txt",
                b"no facts at all",
            ],
            ..Default::default()
        },
    );
    h.mock.add_dir(b"/old");
    h.mock.add_file(b"/old/a.txt", b"a");
    h.files.list("/old", 1);
    match h.next() {
        Event::Listing {
            entries, not_shown, ..
        } => {
            assert_eq!(entries.len(), 1);
            assert_eq!((not_shown.entries, not_shown.more), (2, false));
        }
        other => panic!("expected a listing, got {other:?}"),
    }
    h.files.download_batch(vec!["/old".into()], h.local());
    match h.next() {
        Event::FolderDone { summary, .. } => {
            assert_eq!((summary.files, summary.names_skipped), (1, 2));
            assert!(!summary.complete());
            assert!(summary.describe().contains("2 names"), "{summary:?}");
        }
        other => panic!("expected FolderDone, got {other:?}"),
    }
}

/// As in tests/s3.rs: names this computer's disk takes for one, in a folder and picked one by one.
#[test]
fn names_the_disk_takes_for_one_never_replace_each_other() {
    let h = Harness::start("fold", Opts::default());
    h.files
        .set_conflict_policy(myxterm_files::ConflictPolicy::Overwrite);
    h.mock.add_dir(b"/tree");
    h.mock.add_dir(b"/other");
    let all = ["/tree/Report.txt", "/tree/report.txt", "/other/REPORT.txt"];
    for p in all {
        h.mock.add_file(p.as_bytes(), p.as_bytes());
    }
    let saved = |dir: &Path| -> Vec<String> {
        let all = std::fs::read_dir(dir).expect("dir");
        all.map(|e| std::fs::read_to_string(e.expect("entry").path()).expect("read"))
            .collect()
    };
    let one = h.local().join("one");
    std::fs::create_dir(&one).expect("mkdir");
    let picked = [all[0], all[2]];
    h.files.download_batch_as(
        picked.map(String::from).to_vec(),
        one.clone(),
        myxterm_files::Mode::Move,
    );
    for _ in picked {
        let e = h.next();
        assert!(
            matches!(e, Event::TransferDone { .. } | Event::TransferFailed { .. }),
            "{e:?}"
        );
    }
    let here = saved(&one);
    for p in picked {
        let left = h.mock.file(p.as_bytes()).is_some();
        assert_ne!(here.contains(&p.to_string()), left, "{p}: {here:?}");
        h.mock.add_file(p.as_bytes(), p.as_bytes());
    }
    h.files
        .download_batch_as(vec!["/tree".into()], h.local(), myxterm_files::Mode::Move);
    assert!(matches!(h.next(), Event::FolderDone { .. }));
    let here = saved(&h.local().join("tree"));
    for p in &all[..2] {
        let left = h.mock.file(p.as_bytes()).is_some();
        assert_ne!(here.contains(&p.to_string()), left, "{p}: {here:?}");
    }
}

/// BUG-246: a file that is written to all the time is copied up to where it ended, and says so; one that gets shorter
/// each time is not saved. The connection goes on after the reads that were given up.
#[test]
fn a_file_that_changes_while_it_is_read_is_no_silent_success() {
    let grows = |f: &mut Vec<u8>| f.extend(b"twenty-one bytes more");
    let shortens = |f: &mut Vec<u8>| f.truncate(f.len() - 1000);
    for (at_retr, copied) in [(grows as fn(&mut Vec<u8>), true), (shortens, false)] {
        let opts = Opts {
            at_retr: Some(at_retr),
            ..Opts::default()
        };
        let h = Harness::start(&format!("changes-{copied}"), opts);
        let old = data(3 << 20);
        h.mock.add_file(b"/a.log", &old);
        h.files.download("/a.log", h.local());
        let copy = h.local().join("a.log");
        match h.next() {
            Event::TransferDone { changed: true, .. } if copied => {
                // Of the second try: once is no proof that it only grew.
                let want = [&old[..], b"twenty-one bytes more"].concat();
                assert!(std::fs::read(&copy).expect("copy") == want);
            }
            Event::TransferFailed { message, .. } if !copied => {
                assert!(message.contains("kept changing"), "{message}");
                assert_eq!(std::fs::read_dir(h.local()).expect("dir").count(), 0);
            }
            e => panic!("{e:?}"),
        }
        assert_eq!(h.sent("RETR").len(), 2);
        let up = h.local_file("up", b"after it");
        h.files.upload(up, "/");
        h.done();
    }
}
