//! An S3 connection as the app opens it, against the mock server of crates/s3 on a thread of its own.

#![allow(dead_code)]

use super::s3_mock::{ID, Mock, Opts, SECRET};
use myxterm_files::ftp_signin::{FtpPassword, FtpVault, Remember};
use myxterm_files::{Event, FileEntry, Files, NotShown, S3Login, S3SignedIn, UploadState};
use myxterm_s3::{BucketName, Config, Prefix};
use myxterm_vault::{CredentialStore, MemoryStore, Secret};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

pub type Store = Mutex<CredentialStore<MemoryStore>>;

/// A folder of this test's own.
pub fn temp() -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("mx-s3-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

pub fn vault() -> Arc<Store> {
    Arc::new(Mutex::new(
        CredentialStore::load(temp().join("credentials.toml"), MemoryStore::new()).unwrap(),
    ))
}

pub fn server(opts: Opts) -> (Mock, tokio::sync::oneshot::Sender<()>) {
    let (tx, rx) = mpsc::channel();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            tx.send(Mock::start(opts).await).ok().unwrap();
            let _ = stopped.await;
        });
    });
    (rx.recv().unwrap(), stop)
}

pub fn typed(secret: &str, remember: Option<Remember>) -> FtpPassword {
    FtpPassword::Typed {
        password: Secret::from_slice(secret.as_bytes()),
        remember,
    }
}

pub fn login(config: Config, vault: Arc<dyn FtpVault>) -> S3Login {
    S3Login {
        config,
        user: ID.into(),
        password: typed(SECRET, None),
        token: None,
        bucket: Some(BucketName::new("bucket").unwrap()),
        folder: Prefix::root(),
        prod: false,
        plain_http_confirmed: true,
        vault,
    }
}

pub struct Open {
    pub files: Files,
    pub rx: mpsc::Receiver<Event>,
    /// What was told of unfinished uploads, as (upload ID, state).
    pub unfinished: std::cell::RefCell<Vec<(String, UploadState)>>,
}

impl Open {
    pub fn start(login: S3Login) -> Open {
        let (tx, rx) = mpsc::channel();
        let files = Files::start_s3_sign_in(login, "mock", move |e| {
            let _ = tx.send(e);
        });
        Open {
            files,
            rx,
            unfinished: Default::default(),
        }
    }

    pub fn next(&self) -> Event {
        loop {
            let e = (self.rx.recv_timeout(Duration::from_secs(30))).expect("event in time");
            match e {
                Event::TransferStarted { .. }
                | Event::TransferProgress { .. }
                | Event::FolderProgress { .. } => {}
                Event::UnfinishedUpload { upload, state } => {
                    self.unfinished.borrow_mut().push((upload.upload_id, state));
                }
                e => return e,
            }
        }
    }

    pub fn signed_in(&self) -> S3SignedIn {
        match self.next() {
            Event::S3SignedIn(s) => *s,
            e => panic!("expected S3SignedIn, got {e:?}"),
        }
    }

    pub fn ready(&self) -> String {
        self.signed_in();
        match self.next() {
            Event::Ready { home } => home,
            e => panic!("expected Ready, got {e:?}"),
        }
    }

    pub fn list(&self, dir: &str) -> (Vec<FileEntry>, NotShown) {
        self.files.list(dir, 1);
        self.listing()
    }

    /// The listing that ends an operation, or answers a request.
    pub fn listing(&self) -> (Vec<FileEntry>, NotShown) {
        match self.next() {
            Event::Listing {
                entries, not_shown, ..
            } => (entries, not_shown),
            e => panic!("expected a listing, got {e:?}"),
        }
    }

    /// Folders end in `/`.
    pub fn names(&self, dir: &str) -> Vec<String> {
        names(&self.list(dir).0)
    }
}

pub fn names(entries: &[FileEntry]) -> Vec<String> {
    let name = |e: &FileEntry| format!("{}{}", e.name, if e.is_dir { "/" } else { "" });
    entries.iter().map(name).collect()
}
