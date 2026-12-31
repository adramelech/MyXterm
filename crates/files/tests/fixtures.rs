//! Integration tests against the local SSH fixtures (`cargo xtask ssh-fixtures up`).
//! Opt-in: set MYXTERM_FIXTURES=1. They create a private master connection with the fixture key, never touch
//! ~/.ssh/known_hosts (a temp file is used), and close the master at the end.

use myxterm_files::{Event, Files, Remote};
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

fn enabled() -> bool {
    std::env::var_os("MYXTERM_FIXTURES").is_some()
}

fn key() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../test-infrastructure/ssh/.generated/client_ed25519")
}

struct Master {
    options: Vec<String>,
    dest: String,
    dir: PathBuf,
}

impl Master {
    fn start(port: u16, tag: &str) -> Master {
        let dir = std::env::temp_dir().join(format!("mx-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("tmp");
        let options = vec![
            "-o".into(),
            format!("ControlPath={}", dir.join("cm").display()),
            "-o".into(),
            format!("UserKnownHostsFile={}", dir.join("known_hosts").display()),
            "-o".into(),
            "StrictHostKeyChecking=accept-new".into(),
            "-o".into(),
            "IdentitiesOnly=yes".into(),
            "-i".into(),
            key().display().to_string(),
            "-p".into(),
            port.to_string(),
        ];
        let dest = "tester@127.0.0.1".to_string();
        let ok = Command::new("/usr/bin/ssh")
            .args(&options)
            .args([
                "-o",
                "ControlMaster=yes",
                "-o",
                "ControlPersist=60",
                "-o",
                "BatchMode=yes",
                "-N",
                "-f",
                "--",
                &dest,
            ])
            .status()
            .expect("ssh")
            .success();
        assert!(
            ok,
            "master connection to fixture on {port} (is `cargo xtask ssh-fixtures up` running?)"
        );
        Master { options, dest, dir }
    }

    fn remote(&self) -> Remote {
        Remote {
            options: self.options.clone(),
            destination: self.dest.clone(),
            label: self.dest.clone(),
        }
    }
}

impl Drop for Master {
    fn drop(&mut self) {
        let _ = Command::new("/usr/bin/ssh")
            .args(&self.options)
            .args(["-O", "exit", "--", &self.dest])
            .output();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn next(rx: &mpsc::Receiver<Event>, secs: u64) -> Event {
    loop {
        let e = rx
            .recv_timeout(Duration::from_secs(secs))
            .expect("event in time");
        if !matches!(
            e,
            Event::TransferStarted { .. }
                | Event::TransferProgress { .. }
                | Event::Waiting
                | Event::RemoteHost { .. }
        ) {
            return e;
        }
    }
}

#[test]
fn browse_download_upload_through_the_master_connection() {
    if !enabled() {
        return;
    }
    let master = Master::start(2201, "modern");
    let (tx, rx) = mpsc::channel();
    let files = Files::start(master.remote(), move |e| {
        let _ = tx.send(e);
    });
    let Event::Ready { home } = next(&rx, 15) else {
        panic!("expected Ready")
    };
    assert_eq!(home, "/home/tester");

    files.list("data", 1);
    let Event::Listing {
        generation,
        path,
        entries,
        ..
    } = next(&rx, 15)
    else {
        panic!("expected Listing")
    };
    assert_eq!((generation, path.as_str()), (1, "/home/tester/data"));
    assert!(
        entries
            .iter()
            .any(|e| e.name == "64M.bin" && e.size == 64 << 20)
    );
    assert!(
        entries
            .iter()
            .filter(|e| e.name.starts_with("small_"))
            .count()
            >= 100
    );

    let local = master.dir.join("downloads");
    std::fs::create_dir_all(&local).expect("mkdir");
    files.download("/home/tester/data/small_1.bin", local.clone());
    let Event::TransferDone {
        bytes,
        local_or_remote,
        ..
    } = next(&rx, 30)
    else {
        panic!("expected TransferDone")
    };
    assert_eq!(bytes, 4096);
    assert_eq!(
        std::fs::metadata(&local_or_remote)
            .expect("downloaded")
            .len(),
        4096
    );

    let up = master
        .dir
        .join(format!("upload-{}.txt", std::process::id()));
    std::fs::write(&up, b"hello from myxterm").expect("write");
    files.upload(up.clone(), "/tmp");
    let Event::TransferDone {
        local_or_remote,
        bytes,
        ..
    } = next(&rx, 30)
    else {
        panic!("expected upload done")
    };
    assert_eq!(bytes, 18);
    assert!(local_or_remote.starts_with("/tmp/upload-"));
    // Uploading the same name again must refuse to overwrite.
    files.upload(up, "/tmp");
    assert!(matches!(next(&rx, 30), Event::TransferFailed { .. }));
}

#[test]
fn server_without_sftp_is_reported_and_the_connection_survives() {
    if !enabled() {
        return;
    }
    let master = Master::start(2204, "nosftp");
    let (tx, rx) = mpsc::channel();
    let _files = Files::start(master.remote(), move |e| {
        let _ = tx.send(e);
    });
    let started = std::time::Instant::now();
    assert!(matches!(next(&rx, 15), Event::Unavailable { .. }));
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "reported within the init timeout (REG-059)"
    );
    // The master (the terminal's connection) still works.
    let out = Command::new("/usr/bin/ssh")
        .args(&master.options)
        .args([
            "-o",
            "ControlMaster=no",
            "-o",
            "BatchMode=yes",
            "--",
            &master.dest,
            "echo",
            "still-alive",
        ])
        .output()
        .expect("ssh");
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "still-alive");
}
