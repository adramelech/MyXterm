//! Opt-in round trip against a real host: `MYXTERM_LAB_SFTP=user@host cargo nextest run -p myxterm-files --test lab`.
//! Uses the caller's own ssh-agent/default keys (BatchMode: never prompts, never takes a password), a throw-away
//! known_hosts file and a private ControlMaster; it writes one file under /tmp on the remote and removes it again.
//! The target comes only from the environment, so no lab address is ever committed.

use myxterm_files::{Event, Files, Remote};
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant};

struct Master {
    options: Vec<String>,
    dest: String,
    dir: PathBuf,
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
fn round_trip_on_a_real_host() {
    let Ok(dest) = std::env::var("MYXTERM_LAB_SFTP") else {
        return;
    };
    let dir = std::env::temp_dir().join(format!("mx-lab-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("tmp");
    let options = vec![
        "-o".to_string(),
        format!("ControlPath={}", dir.join("cm").display()),
        "-o".into(),
        format!("UserKnownHostsFile={}", dir.join("known_hosts").display()),
        "-o".into(),
        "StrictHostKeyChecking=accept-new".into(),
    ];
    let t0 = Instant::now();
    let ok = Command::new("/usr/bin/ssh")
        .args(&options)
        .args([
            "-o",
            "ControlMaster=yes",
            "-o",
            "ControlPersist=60",
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=10",
            "-N",
            "-f",
            "--",
            &dest,
        ])
        .status()
        .expect("ssh")
        .success();
    assert!(ok, "master connection (key auth) failed");
    let master = Master { options, dest, dir };
    eprintln!("master up in {:?}", t0.elapsed());

    let (tx, rx) = mpsc::channel();
    let t1 = Instant::now();
    let files = Files::start(
        Remote {
            options: master.options.clone(),
            destination: master.dest.clone(),
            label: "lab".into(),
        },
        move |e| {
            let _ = tx.send(e);
        },
    );
    let Event::Ready { home } = next(&rx, 15) else {
        panic!("expected Ready")
    };
    eprintln!(
        "sftp ready in {:?} (home is {} chars)",
        t1.elapsed(),
        home.len()
    );

    files.list(home.clone(), 1);
    let Event::Listing { generation, .. } = next(&rx, 15) else {
        panic!("expected Listing")
    };
    assert_eq!(generation, 1);

    // 1 MiB of non-repeating bytes, uploaded, downloaded back, compared.
    let payload: Vec<u8> = (0..1u32 << 20)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
        .collect();
    let name = format!("myxterm-lab-{}.bin", std::process::id());
    let up = master.dir.join(&name);
    std::fs::write(&up, &payload).expect("write");
    let t2 = Instant::now();
    files.upload(up, "/tmp");
    let Event::TransferDone { bytes, .. } = next(&rx, 60) else {
        panic!("expected upload done")
    };
    assert_eq!(bytes, payload.len() as u64);
    eprintln!("upload 1 MiB in {:?}", t2.elapsed());

    let back = master.dir.join("back");
    std::fs::create_dir_all(&back).expect("mkdir");
    let t3 = Instant::now();
    files.download(format!("/tmp/{name}"), back.clone());
    let Event::TransferDone {
        local_or_remote, ..
    } = next(&rx, 60)
    else {
        panic!("expected download done")
    };
    eprintln!("download 1 MiB in {:?}", t3.elapsed());
    assert_eq!(std::fs::read(&local_or_remote).expect("read"), payload);

    // Clean up the remote file through the same master (structured args, no shell interpolation of our data).
    let rm = Command::new("/usr/bin/ssh")
        .args(&master.options)
        .args(["-o", "BatchMode=yes", "--", &master.dest, "rm", "-f", "--"])
        .arg(format!("/tmp/{name}"))
        .status()
        .expect("ssh rm");
    assert!(rm.success());
}
