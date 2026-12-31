//! The engine's FTP back end against real servers (FTP_APP_R1 MUST-2, engine part), opt-in:
//!
//! `MYXTERM_LAB_FTP="tls|plain,port,user-or-anonymous,sha256-of-the-certificate"` with the password in the file
//! `MYXTERM_LAB_FTP_PASSWORD_FILE`; the server is on 127.0.0.1 (a tunnel to the lab: control and passive ports). For
//! the lost connection, `MYXTERM_LAB_FTP_CUT` and `MYXTERM_LAB_FTP_RESTORE` are shell commands that end the tunnel and
//! bring it back. Everything happens in one new folder in the login's home, which is removed at the end. No address
//! and no secret is in this file; without the variable the tests do nothing.

use myxterm_files::{
    ConflictChoice, DeleteItem, Event, FileEntry, Files, FtpSource, Op, Verified, is_temp_name,
};
use myxterm_ftp::{CertPin, Config, Credentials, Password, Security};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

struct Lab {
    files: Files,
    rx: mpsc::Receiver<Event>,
    dir: PathBuf,
    base: String,
}

struct Target {
    security: Security,
    port: u16,
    user: String,
    pin: Option<CertPin>,
}

fn fingerprint(s: &str) -> Option<[u8; 32]> {
    let bytes: Option<Vec<u8>> = (s.split(':'))
        .map(|b| u8::from_str_radix(b, 16).ok())
        .collect();
    bytes?.try_into().ok()
}

fn target() -> Option<Target> {
    let v = std::env::var("MYXTERM_LAB_FTP").ok()?;
    let mut f = v.split(',');
    Some(Target {
        security: match f.next()? {
            "tls" => Security::ExplicitTls,
            _ => Security::Unencrypted,
        },
        port: f.next()?.parse().ok()?,
        user: f.next()?.to_owned(),
        pin: f.next().and_then(fingerprint).map(CertPin),
    })
}

fn connect(t: &Target, pin: Option<CertPin>) -> (Files, mpsc::Receiver<Event>) {
    let mut config = Config::new("127.0.0.1", t.security);
    config.port = t.port;
    config.pinned_cert = pin;
    config.data_timeout = Duration::from_secs(10);
    config.reply_timeout = Duration::from_secs(10);
    let credentials = if t.user == "anonymous" {
        Credentials::Anonymous
    } else {
        let file = std::env::var("MYXTERM_LAB_FTP_PASSWORD_FILE").expect("password file");
        let text = std::fs::read_to_string(file).expect("password file");
        let pw = (text.lines().find_map(|l| l.strip_prefix("password="))).expect("password=");
        Credentials::User {
            user: t.user.clone(),
            password: Password::from_slice(pw.as_bytes()),
            account: None,
        }
    };
    let source = FtpSource {
        config,
        credentials,
    };
    let (tx, rx) = mpsc::channel();
    let files = Files::start_ftp(source, "lab", move |e| {
        let _ = tx.send(e);
    });
    (files, rx)
}

impl Lab {
    fn next(&self) -> Event {
        loop {
            let e = (self.rx.recv_timeout(Duration::from_secs(60))).expect("event in time");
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

    fn done(&self, step: &str) -> String {
        match self.next() {
            Event::TransferDone {
                local_or_remote,
                verified,
                commit,
                source,
                ..
            } => {
                eprintln!("{step}: {verified:?}, {commit:?}, {source:?}");
                assert!(!matches!(verified, Verified::NotVerified { .. }), "{step}");
                local_or_remote
            }
            e => panic!("{step}: {e:?}"),
        }
    }

    fn entries(&self, dir: &str) -> Vec<FileEntry> {
        self.files.list(dir, 7);
        loop {
            match self.next() {
                Event::Listing {
                    generation: 7,
                    entries,
                    ..
                } => return entries,
                Event::Listing { .. } => {}
                e => panic!("list {dir}: {e:?}"),
            }
        }
    }

    fn names(&self, dir: &str) -> Vec<String> {
        let mut n: Vec<String> = self.entries(dir).into_iter().map(|e| e.name).collect();
        n.sort();
        assert!(!n.iter().any(|n| is_temp_name(n)), "left behind: {n:?}");
        n
    }

    fn op(&self, op: Op) {
        self.files.operate(&self.base, op, 8);
        match self.next() {
            Event::Listing { generation: 8, .. } => {}
            e => panic!("{e:?}"),
        }
    }

    fn file(&self, name: &str, data: &[u8]) -> PathBuf {
        let p = self.dir.join(name);
        std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        std::fs::write(&p, data).expect("write");
        p
    }

    /// What the server holds, by a download of its own.
    fn read(&self, name: &str) -> Vec<u8> {
        let to = self
            .dir
            .join(format!("back-{:?}", Instant::now()).replace([' ', ':'], "_"));
        std::fs::create_dir_all(&to).expect("mkdir");
        self.files.download(format!("{}/{name}", self.base), to);
        std::fs::read(self.done(&format!("read {name}"))).expect("read")
    }

    fn wait_for_bytes(&self, id: u64, at: u64) {
        loop {
            match (self.rx.recv_timeout(Duration::from_secs(60))).expect("progress") {
                Event::TransferProgress { id: got, done, .. } if got == id && done >= at => return,
                Event::TransferStarted { .. } | Event::TransferProgress { .. } => {}
                e => panic!("before {at} bytes: {e:?}"),
            }
        }
    }
}

fn data(n: usize, seed: u8) -> Vec<u8> {
    (0..n).map(|i| ((i * 31) % 251) as u8 ^ seed).collect()
}

fn sh(var: &str) -> bool {
    let Ok(cmd) = std::env::var(var) else {
        return false;
    };
    let ok = std::process::Command::new("/bin/sh")
        .args(["-c", &cmd])
        .status()
        .expect("sh")
        .success();
    assert!(ok, "{var}");
    true
}

#[test]
fn a_real_ftp_server_keeps_the_promises() {
    let Some(t) = target() else { return };
    if t.security == Security::ExplicitTls {
        // Step 7: an unknown certificate, and another one than the pinned: refused before any login.
        for pin in [None, Some(CertPin([7; 32]))] {
            let (_files, rx) = connect(&t, pin);
            match rx.recv_timeout(Duration::from_secs(30)).expect("answer") {
                Event::Unavailable { reason } => eprintln!("7 pin {}: {reason}", pin.is_some()),
                e => panic!("a certificate nobody trusted was taken: {e:?}"),
            }
        }
    }
    let (files, rx) = connect(&t, t.pin);
    let dir = std::env::temp_dir().join(format!("mx-ftp-lab-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    let mut l = Lab {
        files,
        rx,
        dir,
        base: String::new(),
    };
    let home = match l.next() {
        Event::Ready { home } => home,
        e => panic!("1 sign in: {e:?}"),
    };
    eprintln!("1 home {home}: {:?}", l.names(&home));
    if t.user == "anonymous" {
        return;
    }
    let name = format!("mxlab-{}", std::process::id());
    l.files.mkdir(&home, &name, 1);
    assert!(matches!(l.next(), Event::Listing { .. }));
    l.base = format!("{}/{name}", home.trim_end_matches('/'));

    // 2: new names.
    for (n, size) in [("empty", 0), ("one", 1), ("few MiB ü.bin", 5 << 20)] {
        let d = data(size, 1);
        l.files.upload(l.file(n, &d), &l.base);
        l.done(&format!("2 upload {n}"));
        assert!(l.read(n) == d, "2 {n}");
    }
    assert_eq!(l.names(&l.base), ["empty", "few MiB ü.bin", "one"]);

    // 3: over an existing one, asked first.
    let new = data(700_000, 9);
    let id = l.files.upload(l.file("v2/one", &new), &l.base);
    match l.next() {
        Event::Conflict { id: got, .. } => assert_eq!(got, id),
        e => panic!("3: {e:?}"),
    }
    l.files.resolve(id, ConflictChoice::Overwrite, false);
    l.done("3 overwrite");
    assert!(l.read("one") == new, "3");
    assert_eq!(l.names(&l.base).len(), 3, "no set-aside file left");

    // 4: cancelled in the middle, both ways. The old file stays, and no new login is needed after it.
    let big = l.file("v3/one", &data(24 << 20, 3));
    l.files
        .set_conflict_policy(myxterm_files::ConflictPolicy::Overwrite);
    let id = l.files.upload(big.clone(), &l.base);
    l.wait_for_bytes(id, 1 << 20);
    l.files.cancel(id);
    assert!(matches!(l.next(), Event::TransferCancelled { .. }), "4 up");
    assert!(l.read("one") == new, "4 up: the old file");
    assert_eq!(l.names(&l.base).len(), 3, "4 up");
    l.files.upload(l.file("big", &data(24 << 20, 4)), &l.base);
    l.done("4 upload 24 MiB");
    let to = l.dir.join("down");
    std::fs::create_dir_all(&to).expect("mkdir");
    let id = l.files.download(format!("{}/big", l.base), to.clone());
    l.wait_for_bytes(id, 1 << 20);
    l.files.cancel(id);
    assert!(
        matches!(l.next(), Event::TransferCancelled { .. }),
        "4 down"
    );
    assert_eq!(std::fs::read_dir(&to).expect("dir").count(), 0, "4 down");
    assert_eq!(l.names(&l.base).len(), 4, "4: works on");

    // 5: the network goes away in the middle.
    let id = l.files.upload(big, &l.base);
    l.wait_for_bytes(id, 1 << 20);
    if sh("MYXTERM_LAB_FTP_CUT") {
        let lost = match l.next() {
            Event::TransferFailed { message, .. } => message,
            e => panic!("5: {e:?}"),
        };
        eprintln!("5 lost: {lost}");
        assert!(sh("MYXTERM_LAB_FTP_RESTORE"));
        // The connection is over, as in the app: the next one is a sign-in of its own.
        (l.files, l.rx) = connect(&t, t.pin);
        assert!(matches!(l.next(), Event::Ready { .. }), "5 sign in again");
        let mut left: Vec<String> = Vec::new();
        for e in l.entries(&l.base) {
            if is_temp_name(&e.name) {
                left.push(e.name);
            }
        }
        eprintln!("5 left on the server after the cut: {left:?}");
        if left.is_empty() {
            // vsftpd doesn't list it; the message names it.
            let named = (lost.split([' ', '/'])).find(|w| is_temp_name(w));
            left.extend(named.map(str::to_owned));
        }
        assert!(l.read("one") == new, "5: the old file");
        if !left.is_empty() {
            let items = left
                .into_iter()
                .map(|n| DeleteItem::new(n, false))
                .collect();
            l.op(Op::Delete {
                items,
                recursive: false,
            });
        }
    } else {
        l.files.cancel(id);
        assert!(matches!(l.next(), Event::TransferCancelled { .. }));
        eprintln!("5 skipped");
    }

    // 6: rename, folder, move both ways, delete.
    l.op(Op::Rename {
        from: "empty".into(),
        to: "renamed".into(),
    });
    l.files.operate(
        &l.base,
        Op::Rename {
            from: "renamed".into(),
            to: "one".into(),
        },
        8,
    );
    match l.next() {
        Event::OperationFailed { message } => eprintln!("6 rename onto a file: {message}"),
        e => panic!("6: a rename replaced a file: {e:?}"),
    }
    assert!(matches!(l.next(), Event::Listing { .. }));
    assert!(l.read("one") == new, "6");
    l.file("tree/a/x", b"x");
    l.file("tree/y", b"y");
    let tree = l.dir.join("tree");
    let mode = myxterm_files::Mode::Move;
    l.files.upload_batch_as(vec![tree.clone()], &l.base, mode);
    match l.next() {
        Event::FolderDone { summary, .. } => {
            eprintln!("6 move up: {}", summary.describe());
            assert!(summary.complete() && !tree.exists());
        }
        e => panic!("6: {e:?}"),
    }
    let back = l.dir.join("moved");
    std::fs::create_dir_all(&back).expect("mkdir");
    (l.files).download_batch_as(vec![format!("{}/tree/a", l.base)], back.clone(), mode);
    match l.next() {
        Event::FolderDone { summary, .. } => {
            eprintln!("6 move down: {}", summary.describe());
            assert!(summary.complete());
        }
        e => panic!("6: {e:?}"),
    }
    assert_eq!(std::fs::read(back.join("a/x")).expect("moved"), b"x");
    assert_eq!(l.names(&format!("{}/tree", l.base)), ["y"]);
    // All of it, by the folder.
    let base = std::mem::replace(&mut l.base, home.clone());
    l.op(Op::Delete {
        items: vec![DeleteItem::new(name.clone(), true)],
        recursive: true,
    });
    assert!(!l.names(&home).contains(&name), "{base}");
    // A link to a folder: what the listing calls it decides whether its target is safe.
    for e in l.entries(&home) {
        eprintln!("S3 {}: folder {}, link {}", e.name, e.is_dir, e.is_symlink);
    }
    let _ = std::fs::remove_dir_all(&l.dir);
}
