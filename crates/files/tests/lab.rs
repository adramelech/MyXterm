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
            Event::TransferProgress { .. } | Event::Waiting | Event::RemoteHost { .. }
        ) {
            return e;
        }
    }
}

/// Connects to `MYXTERM_LAB_SFTP`, for the test `tag`; `None` without it.
fn master(tag: &str) -> Option<Master> {
    let dest = std::env::var("MYXTERM_LAB_SFTP").ok()?;
    let dir = std::env::temp_dir().join(format!("mx-lab-{tag}-{}", std::process::id()));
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
    eprintln!("master up in {:?}", t0.elapsed());
    Some(Master { options, dest, dir })
}

#[test]
fn round_trip_on_a_real_host() {
    let Some(master) = master("round") else {
        return;
    };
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

#[cfg(unix)]
impl Master {
    /// What a command of ours prints on the server; `script` is a text of this file, `$1` is `arg`.
    fn run(&self, script: &str, arg: &str) -> String {
        let quoted = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
        let out = Command::new("/usr/bin/ssh")
            .args(&self.options)
            .args(["-o", "BatchMode=yes", "--", &self.dest])
            .arg(format!("sh -c {} sh {}", quoted(script), quoted(arg)))
            .output()
            .expect("ssh");
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).expect("text")
    }
}

/// SFTP-005 on a real Linux server: nobody else can read an upload before it is complete, and then it has the mode it
/// should have. `MYXTERM_LAB_SFTP=host` and `MYXTERM_LAB_SFTP_DIRS=<plain folder>,<folder that refuses chmod>`, such as a FAT
/// file system mounted with `uid=…,umask=077`; both folders are ours and empty.
#[cfg(unix)]
#[test]
fn modes_on_a_real_server() {
    use myxterm_files::{ConflictPolicy, is_temp_name};
    use std::os::unix::fs::PermissionsExt;
    let Ok(dirs) = std::env::var("MYXTERM_LAB_SFTP_DIRS") else {
        return;
    };
    const SIZE: usize = 96 << 20;
    let (plain, refusing) = dirs.split_once(',').expect("two folders");
    let master = master("modes").expect("MYXTERM_LAB_SFTP");
    let (tx, rx) = mpsc::channel();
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
    assert!(matches!(next(&rx, 15), Event::Ready { .. }));
    files.set_conflict_policy(ConflictPolicy::Overwrite);

    let up = master.dir.join("plan.bin");
    std::fs::write(&up, vec![7u8; SIZE]).expect("write");
    std::fs::set_permissions(&up, std::fs::Permissions::from_mode(0o644)).expect("chmod");
    let upload = |to: &str| {
        files.upload(up.clone(), to);
        match next(&rx, 120) {
            Event::TransferDone {
                bytes,
                kept_private,
                ..
            } => {
                assert_eq!(bytes, SIZE as u64);
                kept_private
            }
            e => panic!("{e:?}"),
        }
    };
    for dir in [plain, refusing] {
        // Of a run that failed.
        master.run("rm -f \"$1/plan.bin\"", dir);
    }
    let mode = |dir: &str| master.run("stat -c %a \"$1/plan.bin\"", dir);

    // A new file, watched from the server's side while it arrives.
    let watched = || {
        let seen = std::thread::scope(|s| {
            let watch = s.spawn(|| {
                master.run(
                    "cd \"$1\"; n=0; while [ $n -lt 3000 ]; do stat -c '%a %s %n' .*.part plan.bin 2>/dev/null; \
                     [ -e plan.bin ] && break; n=$((n+1)); sleep 0.01; done",
                    plain,
                )
            });
            std::thread::sleep(Duration::from_millis(500));
            assert!(!upload(plain));
            watch.join().expect("watched")
        });
        // (mode, whether every byte is there) of the temporary file, look by look.
        let parts: Vec<(&str, bool)> = seen
            .lines()
            .filter_map(|l| {
                let mut w = l.splitn(3, ' ');
                let (mode, size, name) = (w.next()?, w.next()?, w.next()?);
                is_temp_name(name).then_some((mode, size == SIZE.to_string()))
            })
            .collect();
        let sealed = parts.iter().filter(|p| p.0 != "600").count();
        eprintln!(
            "{} looks at the temporary file, {sealed} after the seal",
            parts.len()
        );
        assert!(
            parts.len() - sealed > 3,
            "the watcher saw the upload: {seen}"
        );
        // It gets its own mode once it is complete, and is then written to the disk and renamed.
        assert!(
            parts
                .iter()
                .all(|&(mode, whole)| mode == "600" || (mode == "644" && whole)),
            "{seen}"
        );
        assert_eq!(mode(plain), "644\n", "a new file");
    };
    watched();

    // One that is there keeps the mode it has.
    master.run("chmod 640 \"$1/plan.bin\"", plain);
    assert!(!upload(plain));
    assert_eq!(mode(plain), "640\n", "an overwritten file");

    // A folder that refuses every mode: the file arrives with the one it can have.
    assert!(!upload(refusing));
    eprintln!("refusing folder: mode {}", mode(refusing).trim());
    assert_ne!(mode(refusing), "600\n", "not shut to others for good");
    // And what was learned there says nothing about the other folder.
    master.run("rm \"$1/plan.bin\"", plain);
    watched();
    for dir in [plain, refusing] {
        assert_eq!(
            master.run("ls -A \"$1\"", dir),
            "plan.bin\n",
            "nothing left over"
        );
        master.run("rm \"$1/plan.bin\"", dir);
    }
}
