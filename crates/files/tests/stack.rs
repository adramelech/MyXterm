//! A connection works on the stack of one thread, which is 2 MiB unless a program asks for more. Here it gets half of
//! that, in a build whose frames are the biggest (debug), and does everything it can do; also with a tree as deep as a
//! server may send. In a process of its own: a stack that overflows ends it, and the size is taken from the environment.

mod ftp_mock;
#[path = "../../s3/tests/mock/mod.rs"]
mod s3_mock;
mod s3_open;

use myxterm_files::{Contents, DeleteItem, Event, Files, FtpLogin, FtpWho, Op};
use myxterm_ftp::{Config, Security};
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

const STACK: usize = 1 << 20;
const CHILD: &str = "MYXTERM_TEST_SMALL_STACK";
/// As deep as a delete goes ([`Op::Delete`]).
const DEEP: usize = 60;

fn on_a_small_stack(child: &str) {
    let me = std::env::current_exe().expect("this test");
    let out = std::process::Command::new(me)
        .args(["--exact", child, "--nocapture", "--test-threads=1"])
        .env("RUST_MIN_STACK", STACK.to_string())
        .env(CHILD, "1")
        .output()
        .expect("run");
    let said = String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{}\n{said}", out.status);
    assert!(said.contains("1 passed"), "{said}");
}

fn next(rx: &mpsc::Receiver<Event>) -> Event {
    loop {
        match rx.recv_timeout(Duration::from_secs(30)).expect("in time") {
            Event::TransferStarted { .. }
            | Event::TransferProgress { .. }
            | Event::FolderProgress { .. }
            | Event::UnfinishedUpload { .. } => {}
            e => return e,
        }
    }
}

/// `root`: where it works. In it is `deep`, [`DEEP`] folders in each other.
fn everything(files: &Files, rx: &mpsc::Receiver<Event>, root: &str, here: &Path) {
    let at = |name: &str| format!("{}/{name}", root.trim_end_matches('/'));
    files.list(root, 1);
    let e = next(rx);
    assert!(matches!(e, Event::Listing { .. }), "{e:?}");

    let site = here.join("site");
    std::fs::create_dir_all(site.join("css")).expect("mkdir");
    std::fs::write(site.join("a.txt"), vec![7; 300_000]).expect("write");
    std::fs::write(site.join("css/b.css"), b"p{}").expect("write");
    files.upload(site, root);
    match next(rx) {
        Event::FolderDone { summary, .. } => assert!(summary.complete(), "{summary:?}"),
        e => panic!("the upload: {e:?}"),
    }
    let back = here.join("back");
    std::fs::create_dir_all(&back).expect("mkdir");
    files.download_batch(vec![at("site")], back.clone());
    match next(rx) {
        Event::FolderDone { summary, .. } => assert!(summary.complete(), "{summary:?}"),
        e => panic!("the download: {e:?}"),
    }
    let css = std::fs::read(back.join("site/css/b.css")).expect("read");
    assert_eq!(css, b"p{}");

    files.read_edit(at("site/a.txt"));
    match next(rx) {
        Event::EditRead { read, .. } => {
            if let myxterm_files::EditRead::Whole { baseline, .. } = read {
                files.save_edit(Contents::new(b"new".to_vec()), *baseline);
                // Saved, or a question, or a refusal: whatever this kind of server allows.
                next(rx);
            }
        }
        // Not every kind of server can be edited on.
        Event::TransferFailed { .. } => {}
        e => panic!("read to edit: {e:?}"),
    }

    let op = Op::Delete {
        items: vec![DeleteItem::new("deep", true)],
        recursive: true,
    };
    files.operate(root, op, 2);
    match next(rx) {
        Event::Listing { entries, .. } => {
            assert!(entries.iter().all(|e| e.name != "deep"), "{entries:?}");
        }
        e => panic!("the delete: {e:?}"),
    }
}

#[test]
fn ftp_fits_on_a_small_stack() {
    on_a_small_stack("ftp_child");
}

#[test]
fn ftp_child() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let mock = ftp_mock::Mock::spawn(ftp_mock::Opts {
        user: "anonymous",
        pass: "anonymous@",
        ..ftp_mock::Opts::with_hash()
    });
    let mut dir = String::from("/deep");
    for _ in 1..DEEP {
        mock.add_dir(dir.as_bytes());
        dir.push_str("/d");
    }
    mock.add_dir(dir.as_bytes());
    mock.add_file(format!("{dir}/last").as_bytes(), b"x");
    let mut config = Config::new("127.0.0.1", Security::Unencrypted);
    config.port = mock.addr.port();
    let login = FtpLogin {
        config,
        user: String::new(),
        who: FtpWho::Anonymous,
        prod: false,
        vault: s3_open::vault(),
    };
    let (tx, rx) = mpsc::channel();
    let files = Files::start_ftp_sign_in(login, "mock", move |e| {
        let _ = tx.send(e);
    });
    assert!(matches!(next(&rx), Event::FtpSignedIn(_)));
    assert!(matches!(next(&rx), Event::Ready { .. }));
    everything(&files, &rx, "/", &s3_open::temp());
    assert!(!mock.is_dir(b"/deep") && mock.file(format!("{dir}/last").as_bytes()).is_none());
}

#[test]
fn s3_fits_on_a_small_stack() {
    on_a_small_stack("s3_child");
}

#[test]
fn s3_child() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let (m, _stop) = s3_open::server(s3_mock::Opts::default());
    m.put(&format!("deep/{}last", "d/".repeat(DEEP - 1)), b"x");
    let o = s3_open::Open::start(s3_open::login(m.config(), s3_open::vault()));
    let home = o.ready();
    everything(&o.files, &o.rx, &home, &s3_open::temp());
}
