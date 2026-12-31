//! Folders of many small files as one stream (XFER-106) over the built-in engine, against OpenSSH's own `sshd` as an
//! ordinary user on loopback: the way the app does it, with its channels, their flow control and a busy terminal beside
//! them. `MYXTERM_NEEDS_SSHD=1` (CI on Linux) makes a machine that can't do it a failure instead of a skip.
//!
//! The same on a real host, over `ssh -L 2200:127.0.0.1:22 user@host` or directly:
//! `MYXTERM_LAB_ENGINE=user@127.0.0.1:2200 MYXTERM_LAB_KEY=~/.ssh/id_ed25519 MYXTERM_LAB_DIR=/home/user/scratch`. The
//! folder must exist; everything this makes in it is removed. No address is ever kept here.

#![cfg(unix)]

use myxterm_files::{
    BoxFuture, Channels, CommandOutput, Event, Files, FolderSummary, OpenError, SftpIo,
    is_staging_name, is_temp_name,
};
use myxterm_ssh::{AgentSource, Answer, PromptKind};
use myxterm_sshterm::{Ask, EngineLink, Hop, Reply, Request, Target, UiBroker};
use myxterm_terminal::{Palette, Session, Size};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

const LOCAL: &str = "127.0.0.1";

struct Kill(Child);

impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Where to sign in, and a folder there.
struct Host {
    port: u16,
    user: String,
    key: PathBuf,
    dir: String,
    _own: Option<(Kill, tempfile::TempDir)>,
}

fn output(program: &str, args: &[&str]) -> String {
    let out = Command::new(program).args(args).output().expect(program);
    String::from_utf8(out.stdout)
        .expect("text")
        .trim()
        .to_string()
}

/// OpenSSH's `sshd` on a free loopback port. `None` where the machine can't do it.
fn own_sshd() -> Option<Host> {
    let skip = |why: &str| {
        let needed = cfg!(target_os = "macos") || std::env::var_os("MYXTERM_NEEDS_SSHD").is_some();
        assert!(!needed, "this machine should have everything: {why}");
        eprintln!("SKIP: {why}");
        None
    };
    let sshd = Path::new("/usr/sbin/sshd");
    if !sshd.is_file() {
        return skip("no /usr/sbin/sshd");
    }
    let dir = tempfile::tempdir().expect("tmp");
    let d = dir.path().canonicalize().expect("canonical");
    for name in ["host", "id"] {
        let made = Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(d.join(name))
            .status();
        if !made.is_ok_and(|s| s.success()) {
            return skip("no ssh-keygen");
        }
    }
    std::fs::copy(d.join("id.pub"), d.join("authorized")).expect("copy");
    std::fs::create_dir(d.join("files")).expect("mkdir");
    let port = (TcpListener::bind((LOCAL, 0)).and_then(|l| l.local_addr()))
        .expect("a port")
        .port();
    let p = d.display();
    let conf = format!(
        "Port {port}\nListenAddress {LOCAL}\nHostKey {p}/host\nAuthorizedKeysFile {p}/authorized\nPidFile {p}/pid\n\
         StrictModes no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\nSubsystem sftp internal-sftp\n"
    );
    std::fs::write(d.join("sshd.conf"), conf).expect("write");
    let child = Command::new(sshd)
        .args(["-D", "-e", "-f"])
        .arg(d.join("sshd.conf"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let child = Kill(child.expect("sshd"));
    for _ in 0..100 {
        if TcpStream::connect((LOCAL, port)).is_ok() {
            return Some(Host {
                port,
                user: output("id", &["-un"]),
                key: d.join("id"),
                dir: d.join("files").display().to_string(),
                _own: Some((child, dir)),
            });
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    skip("sshd doesn't run as an ordinary user here")
}

/// The host the environment names.
fn lab() -> Option<Host> {
    let var = |n: &str| std::env::var(n).ok();
    let at = var("MYXTERM_LAB_ENGINE")?;
    let (user, port) = at.split_once("@127.0.0.1:").expect("user@127.0.0.1:port");
    Some(Host {
        port: port.parse().expect("a port"),
        user: user.into(),
        key: var("MYXTERM_LAB_KEY").expect("MYXTERM_LAB_KEY").into(),
        dir: var("MYXTERM_LAB_DIR").expect("MYXTERM_LAB_DIR"),
        _own: None,
    })
}

/// The network between the tab and the host, which can be cut.
struct Wire {
    port: u16,
    moved: Arc<AtomicU64>,
    /// Cut once so many bytes have moved.
    cut_at: Arc<AtomicU64>,
    cut: Arc<AtomicBool>,
}

impl Wire {
    fn to(port: u16) -> Wire {
        let l = TcpListener::bind((LOCAL, 0)).expect("listen");
        let w = Wire {
            port: l.local_addr().expect("address").port(),
            moved: Arc::default(),
            cut_at: Arc::new(AtomicU64::new(u64::MAX)),
            cut: Arc::default(),
        };
        let (moved, cut_at, cut) = (w.moved.clone(), w.cut_at.clone(), w.cut.clone());
        std::thread::spawn(move || {
            let Ok((near, _)) = l.accept() else { return };
            let far = TcpStream::connect((LOCAL, port)).expect("the host");
            let pipe = |mut from: TcpStream, mut to: TcpStream| {
                let (moved, cut_at, cut) = (moved.clone(), cut_at.clone(), cut.clone());
                std::thread::spawn(move || {
                    let mut b = [0; 16 * 1024];
                    while let Ok(n @ 1..) = from.read(&mut b) {
                        let all = moved.fetch_add(n as u64, Ordering::Relaxed) + n as u64;
                        if all >= cut_at.load(Ordering::Relaxed) {
                            cut.store(true, Ordering::Relaxed);
                            break;
                        }
                        if to.write_all(&b[..n]).is_err() {
                            break;
                        }
                    }
                    let _ = from.shutdown(Shutdown::Both);
                    let _ = to.shutdown(Shutdown::Both);
                });
            };
            pipe(
                near.try_clone().expect("clone"),
                far.try_clone().expect("clone"),
            );
            pipe(far, near);
        });
        w
    }

    fn cut_after(&self, bytes: u64) {
        let now = self.moved.load(Ordering::Relaxed);
        self.cut_at.store(now + bytes, Ordering::Relaxed);
    }
}

/// The tab's connection; notes what the engine asks it to run.
struct Noted(EngineLink, Mutex<Vec<String>>);

impl Channels for Noted {
    fn is_ready(&self) -> bool {
        self.0.is_ready()
    }
    fn ready(&self) -> BoxFuture<'_, Result<(), String>> {
        self.0.ready()
    }
    fn open_sftp(&self) -> BoxFuture<'_, Result<Box<dyn SftpIo>, OpenError>> {
        self.0.open_sftp()
    }
    fn exec(
        &self,
        argv: Vec<String>,
        stdin: Vec<u8>,
        max: usize,
    ) -> BoxFuture<'_, Result<CommandOutput, String>> {
        self.1.lock().expect("lock").push(argv.join(" "));
        self.0.exec(argv, stdin, max)
    }
    fn closed(&self) -> BoxFuture<'static, String> {
        self.0.closed()
    }
    fn open_exec(&self, command: String) -> BoxFuture<'_, Result<Box<dyn SftpIo>, String>> {
        self.1.lock().expect("lock").push(command.clone());
        self.0.open_exec(command)
    }
    fn server_software(&self) -> Option<String> {
        self.0.server_software()
    }
}

/// A terminal tab on the built-in engine with its Files.
struct Tab {
    session: Session,
    link: Arc<Noted>,
    files: Files,
    rx: Receiver<Event>,
    wire: Wire,
    _dir: tempfile::TempDir,
}

const SIZE: Size = Size {
    cols: 100,
    rows: 30,
    cell_width: 8,
    cell_height: 16,
};

fn open(host: &Host) -> Tab {
    let wire = Wire::to(host.port);
    let dir = tempfile::tempdir().expect("tmp");
    let mut hop = Hop::new(LOCAL, wire.port, host.user.clone());
    hop.identity_files = vec![host.key.clone()];
    let mut t = Target::new(hop, vec![dir.path().join("known_hosts")]);
    t.agent = AgentSource::Disabled;
    t.timeout = Some(Duration::from_secs(15));
    let (broker, mut asks) = UiBroker::new(&t, None, None);
    std::thread::spawn(move || {
        while let Some(r) = mpsc::Receiver::blocking_recv(&mut asks) {
            if let Request::Card(card) = r {
                // The host is this test's own, seen for the first time.
                let answer = match &card.ask {
                    Ask::Ssh(p) if matches!(p.kind, PromptKind::HostKey { .. }) => {
                        Answer::AcceptHostKey
                    }
                    _ => Answer::Cancel,
                };
                card.answer(Reply::Answer(answer));
            }
        }
    });
    let link = EngineLink::default();
    let spec = myxterm_sshterm::stream_spec_linked(&t, broker, (100, 30), link.clone());
    let session = Session::spawn_stream(spec, SIZE, |_| {}).expect("a session");
    let link = Arc::new(Noted(link, Mutex::default()));
    let (tx, rx) = std::sync::mpsc::channel();
    let files = Files::start_on(link.clone(), "test", move |e| {
        let _ = tx.send(e);
    });
    let tab = Tab {
        session,
        link,
        files,
        rx,
        wire,
        _dir: dir,
    };
    assert!(matches!(tab.next(), Event::Ready { .. }));
    tab
}

impl Tab {
    fn next(&self) -> Event {
        loop {
            let e = (self.rx.recv_timeout(Duration::from_secs(120))).expect("an event in time");
            if !matches!(
                e,
                Event::TransferStarted { .. }
                    | Event::TransferProgress { .. }
                    | Event::FolderProgress { .. }
                    | Event::RemoteHost { .. }
                    | Event::Waiting
            ) {
                return e;
            }
        }
    }

    fn done(&self) -> FolderSummary {
        match self.next() {
            Event::FolderDone { summary, .. } => summary,
            e => panic!("the end of a folder, not {e:?}"),
        }
    }

    /// How many archives went `up` or down, so far.
    fn streams(&self, up: bool) -> usize {
        let word = if up { "tar -x" } else { "tar -c" };
        let asked = self.link.1.lock().expect("lock");
        asked.iter().filter(|c| c.contains(word)).count()
    }

    /// Waits until an archive is on its way.
    fn flowing(&self, up: bool, before: usize) {
        let start = Instant::now();
        while self.streams(up) == before {
            assert!(start.elapsed() < Duration::from_secs(60), "no stream");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn sh(&self, script: &str, dir: &str) -> String {
        let argv = ["sh", "-c", script, dir].map(String::from).to_vec();
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        let out = rt.block_on(self.link.0.exec(argv, Vec::new(), 4 << 20));
        String::from_utf8(out.expect("a command").stdout).expect("text")
    }

    /// The server's own checksum of every file below `dir`, by path.
    fn sums(&self, dir: &str) -> BTreeMap<String, String> {
        let said = self.sh(
            "cd \"$0\" || exit; if command -v sha256sum >/dev/null; then find . -type f -exec sha256sum {} +; \
             else find . -type f -exec shasum -a 256 {} +; fi",
            dir,
        );
        said.lines()
            .map(|l| {
                (
                    l[66..].trim_start_matches("./").to_string(),
                    l[..64].to_string(),
                )
            })
            .collect()
    }
}

/// `n` files of 1 to 2 KB in 20 folders, by path; no two are the same and some end in zeros.
fn small_files(root: &Path, n: usize) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    for i in 0..n {
        let mut x = i as u32 + 1;
        let mut data: Vec<u8> = (0..1024 + i)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (x >> 24) as u8
            })
            .collect();
        if i % 50 == 0 {
            data.extend([0; 9]);
        }
        let rel = format!("d{:02}/file {i}", i % 20);
        let path = root.join(&rel);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, &data).expect("write");
        out.insert(rel, data);
    }
    out
}

/// Every file below `root`, by path.
fn read_all(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(d).into_iter().flatten() {
            let p = e.expect("entry").path();
            if p.is_dir() {
                dirs.push(p);
            } else {
                let rel = p.strip_prefix(root).expect("below").display().to_string();
                out.insert(rel, std::fs::read(p).expect("read"));
            }
        }
    }
    out
}

/// The checksums of `files` by this machine's own tool, not the engine's.
fn local_sums(root: &Path) -> BTreeMap<String, String> {
    let sh = "cd \"$0\" || exit; if command -v sha256sum >/dev/null; then find . -type f -exec sha256sum {} +; \
              else find . -type f -exec shasum -a 256 {} +; fi";
    output("sh", &["-c", sh, &root.display().to_string()])
        .lines()
        .map(|l| {
            (
                l[66..].trim_start_matches("./").to_string(),
                l[..64].to_string(),
            )
        })
        .collect()
}

/// Whatever is there is one of the files, whole.
fn only_whole(got: &BTreeMap<String, String>, want: &BTreeMap<String, String>) {
    for (rel, sum) in got {
        assert_eq!(want.get(rel), Some(sum), "{rel}");
    }
}

fn staging(rel: &str) -> bool {
    rel.split('/').any(is_staging_name)
}

fn both_ways(host: &Host, n: usize) {
    let work = tempfile::tempdir().expect("tmp");
    let work = work.path().canonicalize().expect("canonical");
    let tag = format!("mx-small-{}", std::process::id());
    let base = format!("{}/{tag}", host.dir);
    let src = work.join("t");
    let files = small_files(&src, n);
    let want = local_sums(&src);
    assert_eq!(want.len(), n);

    let tab = open(host);
    tab.sh("mkdir \"$0\"", &base);
    let remote = |name: &str| {
        let dir = format!("{base}/{name}");
        tab.sh("mkdir \"$0\"", &dir);
        dir
    };
    let local = |name: &str| {
        let dir = work.join(name);
        std::fs::create_dir(&dir).expect("mkdir");
        dir
    };

    // 1. Up and down, with checksums on and off, while the terminal has a lot to show.
    for (i, checksum) in [true, false].into_iter().enumerate() {
        tab.files.set_checksum(checksum);
        let (r, l) = (remote(&format!("r{i}")), local(&format!("l{i}")));
        tab.session
            .write(b"i=0; while [ $i -lt 40000 ]; do echo $i; i=$((i+1)); done\r".to_vec());
        let start = Instant::now();
        tab.files.upload(src.clone(), r.clone());
        let s = tab.done();
        let up = start.elapsed();
        assert_eq!((s.files, s.failed, s.unknown), (n as u64, 0, 0), "{s:?}");
        assert!(s.errors.is_empty(), "{:?}", s.errors);
        assert_eq!(tab.sums(&format!("{r}/t")), want, "every file, whole");
        let start = Instant::now();
        tab.files.download(format!("{r}/t"), l.clone());
        let s = tab.done();
        let down = start.elapsed();
        assert_eq!((s.files, s.failed), (n as u64, 0), "{s:?}");
        assert_eq!(read_all(&l.join("t")), files, "every file, whole");
        eprintln!("checksums {checksum}: {n} files up in {up:.2?}, down in {down:.2?}");
    }
    // A listing that is still coming in makes several batches, but never one per folder.
    for up in [true, false] {
        assert!((2..=20).contains(&tab.streams(up)), "{}", tab.streams(up));
    }
    let asked = tab.link.1.lock().expect("lock").clone();
    let alone = |c: &&String| c.contains("sha256sum") && !c.contains("xargs");
    assert_eq!(asked.iter().find(alone), None, "no file was checked alone");
    tab.files.set_checksum(true);
    let from = format!("{base}/r0/t");

    // 2. Pause: nothing more comes; afterwards everything.
    for up in [true, false] {
        let (r, l) = (
            remote(&format!("pause-{up}")),
            local(&format!("pause-{up}")),
        );
        let before = tab.streams(up);
        if up {
            tab.files.upload(src.clone(), r.clone());
        } else {
            tab.files.download(from.clone(), l.clone());
        }
        tab.flowing(up, before);
        tab.files.set_paused(true);
        std::thread::sleep(Duration::from_millis(1500));
        while let Ok(e) = tab.rx.try_recv() {
            assert!(!matches!(e, Event::FolderDone { .. }), "over while paused");
        }
        tab.files.set_paused(false);
        let s = tab.done();
        assert_eq!((s.files, s.failed), (n as u64, 0), "{s:?}");
        if up {
            assert_eq!(tab.sums(&format!("{r}/t")), want);
        } else {
            assert_eq!(read_all(&l.join("t")), files);
        }
    }

    // 3. Cancel: what is there is what was counted, and nothing temporary.
    for up in [true, false] {
        let (r, l) = (remote(&format!("stop-{up}")), local(&format!("stop-{up}")));
        let before = tab.streams(up);
        let id = if up {
            tab.files.upload(src.clone(), r.clone())
        } else {
            tab.files.download(from.clone(), l.clone())
        };
        tab.flowing(up, before);
        std::thread::sleep(Duration::from_millis(30));
        tab.files.cancel(id);
        let s = tab.done();
        let there = if up {
            tab.sums(&format!("{r}/t"))
        } else {
            local_sums(&l.join("t"))
        };
        assert!(s.cancelled || s.files == n as u64, "{s:?}");
        assert_eq!(there.len() as u64, s.files, "{s:?}");
        only_whole(&there, &want);
    }
    let shell_lives = "alive-$((6*7))";
    tab.session
        .write(format!("echo {shell_lives}\r").into_bytes());
    let start = Instant::now();
    loop {
        let snapshot = tab.session.snapshot(&Palette::default());
        if snapshot.lines.iter().any(|l| l.text.contains("alive-42")) {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(60), "the terminal");
        std::thread::sleep(Duration::from_millis(20));
    }

    // 4. The network goes away in the middle of the stream, on a tab of its own.
    for up in [true, false] {
        let (r, l) = (remote(&format!("cut-{up}")), local(&format!("cut-{up}")));
        let lost = open(host);
        if up {
            lost.files.upload(src.clone(), r.clone());
        } else {
            lost.files.download(from.clone(), l.clone());
        }
        lost.flowing(up, 0);
        lost.wire
            .cut_after(files.values().map(|d| d.len() as u64).sum::<u64>() / 2);
        // Files says that the connection is gone; a folder that ended before isn't complete.
        loop {
            match lost.next() {
                Event::Unavailable { .. } => break,
                Event::FolderDone { summary: s, .. } => assert!(s.files < n as u64, "{s:?}"),
                e => panic!("the end of the connection, not {e:?}"),
            }
        }
        assert!(lost.wire.cut.load(Ordering::Relaxed), "it was the cut");
        drop(lost);
        // Files clears up behind a lost connection, on this computer.
        let start = Instant::now();
        // What had arrived before the cut is still being written for a moment: over is when nothing changes.
        let mut seen = read_all(&l);
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let now = read_all(&l);
            let mut names = now.keys();
            let left = names.find(|p| p.rsplit('/').next().is_some_and(is_temp_name));
            if left.is_none() && now == seen {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "left: {left:?}");
            seen = now;
        }
        let mut there = if up {
            tab.sums(&format!("{r}/t"))
        } else {
            local_sums(&l.join("t"))
        };
        // Uploads can't clear up without a connection; what is left is in one temporary folder.
        if up {
            there.retain(|rel, _| !staging(rel));
        }
        only_whole(&there, &want);
        assert!(there.len() < n, "the cut came in the middle");
        eprintln!("cut (up {up}): {} files were there, all whole", there.len());
        // Again, over the same folder: the rest comes, and the left-over is neither used nor copied.
        tab.files
            .set_conflict_policy(myxterm_files::ConflictPolicy::Skip);
        if up {
            tab.files.upload(src.clone(), r.clone());
        } else {
            tab.files.download(from.clone(), l.clone());
        }
        let s = tab.done();
        assert_eq!((s.files + s.skipped, s.failed), (n as u64, 0), "{s:?}");
        if up {
            let mut there = tab.sums(&format!("{r}/t"));
            there.retain(|rel, _| !staging(rel));
            assert_eq!(there, want);
        } else {
            assert_eq!(read_all(&l.join("t")), files);
        }
    }

    tab.sh(
        "case \"$0\" in */mx-small-*) rm -rf -- \"$0\" ;; esac",
        &base,
    );
}

#[test]
fn many_small_files_over_a_real_sshd() {
    if let Some(host) = own_sshd() {
        both_ways(&host, 300);
    }
}

#[test]
fn many_small_files_on_a_lab_host() {
    if let Some(host) = lab() {
        both_ways(&host, 1000);
    }
}
