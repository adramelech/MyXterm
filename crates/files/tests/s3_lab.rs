//! The engine's S3 back end against a real server, never by itself:
//! `cargo test -p myxterm-files --test s3_lab -- --ignored --nocapture` with the variables of crates/s3/tests/live.rs:
//! `MYXTERM_S3_BUCKET`, `MYXTERM_S3_ACCESS_KEY`, `MYXTERM_S3_SECRET_KEY`, `MYXTERM_S3_REGION` (default `us-east-1`),
//! `MYXTERM_S3_ENDPOINT` (without it, AWS), `MYXTERM_S3_ALLOW_UNENCRYPTED=1` for an `http://` one.
//!
//! It writes about 150 MiB in one new folder and removes that at the end; if it fails halfway, the folder
//! (`myxterm-engine-test-…`) stays.

use myxterm_files::ftp_signin::FtpPassword;
use myxterm_files::{
    ConflictChoice, ConflictPolicy, DeleteItem, Event, Files, Mode, Op, S3Login, S3Stop, Verified,
};
use myxterm_s3::{Addressing, BucketName, Config, Endpoint, Prefix, Region, Security};
use myxterm_vault::{CredentialStore, MemoryStore, Secret};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

fn var(name: &str) -> Option<String> {
    let v = std::env::var(format!("MYXTERM_S3_{name}")).ok();
    v.filter(|v| !v.is_empty())
}

fn need(name: &str) -> String {
    var(name).unwrap_or_else(|| panic!("MYXTERM_S3_{name} isn't set"))
}

struct Lab {
    files: Files,
    rx: mpsc::Receiver<Event>,
}

fn connect(dir: &std::path::Path, secret: &str, folder: &str) -> Lab {
    let region = Region::new(&var("REGION").unwrap_or("us-east-1".into())).unwrap();
    let endpoint = match var("ENDPOINT") {
        None => Endpoint::aws(region),
        Some(url) => {
            let security = match var("ALLOW_UNENCRYPTED") {
                Some(_) if url.starts_with("http://") => Security::Unencrypted,
                _ => Security::Tls,
            };
            Endpoint::from_url(&url, region, Addressing::Path, security)
        }
    };
    let store = CredentialStore::load(dir.join("credentials.toml"), MemoryStore::new());
    let login = S3Login {
        config: Config::new(endpoint.unwrap()),
        user: need("ACCESS_KEY"),
        password: FtpPassword::Typed {
            password: Secret::from_slice(secret.as_bytes()),
            remember: None,
        },
        token: None,
        bucket: Some(BucketName::new(&need("BUCKET")).unwrap()),
        folder: Prefix::new(folder).unwrap(),
        prod: false,
        plain_http_confirmed: var("ALLOW_UNENCRYPTED").is_some(),
        vault: Arc::new(Mutex::new(store.unwrap())),
    };
    let (tx, rx) = mpsc::channel();
    let files = Files::start_s3_sign_in(login, "lab", move |e| {
        let _ = tx.send(e);
    });
    Lab { files, rx }
}

fn data(n: usize, seed: u8) -> Vec<u8> {
    (0..n).map(|i| (i * 31 % 251) as u8 ^ seed).collect()
}

impl Lab {
    fn next(&self) -> Event {
        loop {
            let e = (self.rx.recv_timeout(Duration::from_secs(120))).expect("event in time");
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

    fn ready(&self) -> String {
        match self.next() {
            Event::S3SignedIn(s) => assert!(s.caps.staged_upload),
            // Never the event itself: it could name the server.
            Event::S3Stopped(s) => panic!("sign-in: {}", s.reason()),
            e => panic!("sign-in: {e:?}"),
        }
        match self.next() {
            Event::Ready { home } => home,
            e => panic!("{e:?}"),
        }
    }

    fn done(&self, step: &str) -> u64 {
        match self.next() {
            Event::TransferDone {
                id,
                verified,
                commit,
                source,
                ..
            } => {
                eprintln!("{step}: {verified:?}, {commit:?}, {source:?}");
                assert!(!matches!(verified, Verified::NotVerified { .. }), "{step}");
                id
            }
            e => panic!("{step}: {e:?}"),
        }
    }

    fn asked(&self, step: &str) -> u64 {
        match self.next() {
            Event::Conflict { id, .. } => id,
            e => panic!("{step}: {e:?}"),
        }
    }

    fn names(&self, dir: &str) -> Vec<String> {
        self.files.list(dir, 7);
        match self.next() {
            Event::Listing {
                entries, not_shown, ..
            } => {
                assert_eq!((not_shown.entries, not_shown.more), (0, false), "{dir}");
                let mut n: Vec<String> = entries.into_iter().map(|e| e.name).collect();
                n.sort();
                n
            }
            e => panic!("list {dir}: {e:?}"),
        }
    }

    fn op(&self, dir: &str, op: Op) -> Result<(), String> {
        self.files.operate(dir, op, 8);
        match self.next() {
            Event::Listing { .. } => Ok(()),
            Event::OperationFailed { message } => {
                assert!(matches!(self.next(), Event::Listing { .. }));
                Err(message)
            }
            e => panic!("{e:?}"),
        }
    }

    fn rename(&self, dir: &str, from: &str, to: &str) -> Result<(), String> {
        let (from, to) = (from.into(), to.into());
        self.op(dir, Op::Rename { from, to })
    }

    fn wait_for_bytes(&self, id: u64, at: u64) {
        loop {
            match (self.rx.recv_timeout(Duration::from_secs(120))).expect("progress") {
                Event::TransferProgress { id: got, done, .. } if got == id && done >= at => return,
                Event::TransferStarted { .. } | Event::TransferProgress { .. } => {}
                e => panic!("before {at} bytes: {e:?}"),
            }
        }
    }
}

struct Local(PathBuf);

impl Local {
    fn file(&self, name: &str, data: &[u8]) -> PathBuf {
        let p = self.0.join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, data).unwrap();
        p
    }

    fn dir(&self, name: &str) -> PathBuf {
        let p = self.0.join(name);
        std::fs::create_dir_all(&p).unwrap();
        p
    }
}

impl Drop for Local {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
#[ignore = "needs a real server and an access key, given by environment variables"]
fn a_real_s3_server_keeps_the_promises() {
    let local = Local(std::env::temp_dir().join(format!("mx-s3-lab-{}", std::process::id())));
    std::fs::create_dir_all(&local.0).unwrap();
    let mut reads = 0;
    // What the server holds, by a download of its own.
    let mut read = |l: &Lab, path: &str| {
        reads += 1;
        let to = local.dir(&format!("back{reads}"));
        l.files.download(path, to.clone());
        l.done(&format!("read {}", path.rsplit('/').next().unwrap()));
        let name = path.rsplit('/').next().unwrap();
        std::fs::read(to.join(name)).unwrap()
    };

    // 1: a wrong secret, then the right one.
    let wrong = connect(&local.0, "not-the-secret-key-0000000000000000000", "");
    match wrong.next() {
        Event::S3Stopped(S3Stop::Refused { reason, .. }) => eprintln!("1 refused: {reason}"),
        // Garage says "access denied" for a wrong signature too, which isn't the word for a wrong key.
        Event::S3Stopped(S3Stop::Failed { reason }) => eprintln!("1 failed: {reason}"),
        Event::S3Stopped(s) => panic!("1: {}", s.reason()),
        e => panic!("1: {e:?}"),
    }
    let l = connect(&local.0, &need("SECRET_KEY"), "");
    let home = l.ready();
    let bucket = need("BUCKET");
    assert_eq!(home, format!("/{bucket}"));
    assert!(l.names("/").contains(&bucket));
    let time = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis();
    let folder = format!("myxterm-engine-test-{time:x}");
    l.files.mkdir(&home, &folder, 1);
    assert!(matches!(l.next(), Event::Listing { .. }));
    let base = format!("{home}/{folder}");
    assert!(l.names(&base).is_empty());

    // 2: new names, in one request and in parts.
    for (n, size) in [("empty", 0), ("one", 1), ("few MiB ü+&.bin", 11 << 20)] {
        let d = data(size, 1);
        l.files.upload(local.file(n, &d), &base);
        l.done(&format!("2 upload {n}"));
        assert!(read(&l, &format!("{base}/{n}")) == d, "2 {n}");
    }
    assert_eq!(l.names(&base), ["empty", "few MiB ü+&.bin", "one"]);

    // 3: over an existing one, asked first; changed by another client while the question is open: asked again.
    let new = data(700_000, 9);
    let one = format!("{base}/one");
    let other = connect(&local.0, &need("SECRET_KEY"), &folder);
    assert_eq!(other.ready(), base);
    other.files.set_conflict_policy(ConflictPolicy::Overwrite);
    let id = l.files.upload(local.file("v2/one", &new), &base);
    assert_eq!(l.asked("3"), id);
    other.files.upload(local.file("theirs/one", b"2"), &base);
    other.done("3 the other client");
    l.files.resolve(id, ConflictChoice::Overwrite, false);
    assert_eq!(l.asked("3 again"), id);
    assert_eq!(read(&other, &one), b"2");
    l.files.resolve(id, ConflictChoice::Overwrite, false);
    l.done("3 overwrite");
    assert!(read(&l, &one) == new, "3");
    drop(other);

    // 4: cancelled in the middle, both ways: the old one stays and nothing is left (that would be a failure event).
    l.files.set_conflict_policy(ConflictPolicy::Overwrite);
    let id = l
        .files
        .upload(local.file("v3/one", &data(40 << 20, 3)), &base);
    l.wait_for_bytes(id, 12 << 20);
    l.files.cancel(id);
    assert!(matches!(l.next(), Event::TransferCancelled { .. }), "4 up");
    assert!(read(&l, &one) == new, "4 up: the old one");

    // 5: two at once.
    let (a, b) = (data(24 << 20, 4), data(24 << 20, 5));
    let ids = [
        l.files.upload(local.file("big a", &a), &base),
        l.files.upload(local.file("big b", &b), &base),
    ];
    let mut both = [l.done("5 two at once"), l.done("5 two at once")];
    both.sort_unstable();
    assert_eq!(both, ids);
    assert!(read(&l, &format!("{base}/big a")) == a && read(&l, &format!("{base}/big b")) == b);
    let to = local.dir("down");
    let id = l.files.download(format!("{base}/big a"), to.clone());
    l.wait_for_bytes(id, 1 << 20);
    l.files.cancel(id);
    assert!(
        matches!(l.next(), Event::TransferCancelled { .. }),
        "5 down"
    );
    assert_eq!(std::fs::read_dir(&to).unwrap().count(), 0, "5 down");

    // 6: rename, folders, move both ways, delete.
    l.rename(&base, "empty", "renamed ü").unwrap();
    let m = l.rename(&base, "renamed ü", "one").unwrap_err();
    assert!(m.contains("already exists"), "{m}");
    l.rename(&base, "big a", "big c").unwrap();
    assert!(read(&l, &format!("{base}/big c")) == a, "6");
    let t = local.file("tree/a/x", b"x");
    local.file("tree/y", b"y");
    local.dir("tree/none");
    let tree = t.parent().unwrap().parent().unwrap().to_path_buf();
    l.files
        .upload_batch_as(vec![tree.clone()], &base, Mode::Move);
    match l.next() {
        Event::FolderDone { summary, .. } => {
            eprintln!("6 move up: {}", summary.describe());
            assert!(summary.complete() && !tree.exists());
        }
        e => panic!("6: {e:?}"),
    }
    assert_eq!(l.names(&format!("{base}/tree")), ["a", "none", "y"]);
    let m = l.rename(&base, "tree", "tree2").unwrap_err();
    assert!(m.contains("can't rename a folder"), "{m}");
    let back = local.dir("moved");
    l.files
        .download_batch_as(vec![format!("{base}/tree/a")], back.clone(), Mode::Move);
    match l.next() {
        Event::FolderDone { summary, .. } => {
            eprintln!("6 move down: {}", summary.describe());
            assert!(summary.complete());
        }
        e => panic!("6: {e:?}"),
    }
    assert_eq!(std::fs::read(back.join("a/x")).unwrap(), b"x");
    assert_eq!(l.names(&format!("{base}/tree")), ["none", "y"]);
    let items = |n: &str| vec![DeleteItem::new(n, true)];
    let not_recursive = Op::Delete {
        items: items(&folder),
        recursive: false,
    };
    let m = l.op(&home, not_recursive).unwrap_err();
    assert!(m.contains("isn't empty"), "{m}");
    let all = Op::Delete {
        items: items(&folder),
        recursive: true,
    };
    l.op(&home, all).unwrap();
    assert!(!l.names(&home).contains(&folder));
}
