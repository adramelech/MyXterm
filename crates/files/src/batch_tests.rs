//! Batches against the machine's own `sftp-server`, `/bin/sh` and `tar`: no SSH, no network. Each test decides what a
//! command does before it runs, so a server can be missing things, broken or hostile.

use super::*;
use crate::tar::Kind;
use std::io::Write as _;
use std::sync::mpsc::{Receiver, channel};

/// What the server does with a command.
enum Does {
    /// Runs it.
    Runs,
    /// Runs this script instead (`$0` is the real one).
    Instead(String),
    Refuses,
}

type Plan = Box<dyn Fn(&str) -> Does + Send + Sync>;

struct Server {
    sftp: PathBuf,
    /// The umask of the SFTP server; commands keep the machine's.
    umask: Option<&'static str>,
    plan: Plan,
    /// The scripts asked for, in order.
    asked: Mutex<Vec<String>>,
    /// Checksums of single files.
    single: AtomicU64,
    /// Bytes read from commands.
    read: Arc<AtomicU64>,
}

struct Counted(ChildIo, Arc<AtomicU64>);

impl tokio::io::AsyncRead for Counted {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let polled = std::pin::Pin::new(&mut self.0).poll_read(cx, buf);
        (self.1).fetch_add((buf.filled().len() - before) as u64, Ordering::Relaxed);
        polled
    }
}

impl tokio::io::AsyncWrite for Counted {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.0).poll_write(cx, buf)
    }
    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.0).poll_flush(cx)
    }
    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

impl Channels for Server {
    fn is_ready(&self) -> bool {
        true
    }
    fn ready(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(std::future::ready(Ok(())))
    }
    fn open_sftp(&self) -> BoxFuture<'_, Result<Box<dyn SftpIo>, OpenError>> {
        Box::pin(async move {
            let mut c = tokio::process::Command::new("/bin/sh");
            c.arg("-c").arg(match self.umask {
                Some(m) => format!("umask {m}; exec \"$0\""),
                None => "exec \"$0\"".into(),
            });
            c.arg(&self.sftp);
            let io = ChildIo::spawn(c);
            Ok(Box::new(io.map_err(OpenError::Failed)?) as Box<dyn SftpIo>)
        })
    }
    fn exec(
        &self,
        argv: Vec<String>,
        stdin: Vec<u8>,
        max: usize,
    ) -> BoxFuture<'_, Result<CommandOutput, String>> {
        Box::pin(async move {
            if argv.last().is_some_and(|s| s == HASH_SCRIPT) {
                self.single.fetch_add(1, Ordering::Relaxed);
            }
            let mut c = tokio::process::Command::new(&argv[0]);
            c.args(&argv[1..]);
            let mut io = ChildIo::spawn(c)?;
            let _ = io.write_all(&stdin).await;
            let _ = io.shutdown().await;
            let mut stdout = Vec::new();
            let _ = io.take(max as u64).read_to_end(&mut stdout).await;
            Ok(CommandOutput {
                stdout,
                exit_status: Some(0),
            })
        })
    }
    fn closed(&self) -> BoxFuture<'static, String> {
        Box::pin(std::future::pending())
    }
    fn open_exec(&self, command: String) -> BoxFuture<'_, Result<Box<dyn SftpIo>, String>> {
        Box::pin(async move {
            let script = command
                .strip_prefix("sh -c '")
                .and_then(|s| s.strip_suffix('\''));
            let script = script.expect("one quoted script").to_owned();
            self.asked.lock().expect("lock").push(script.clone());
            let mut c = tokio::process::Command::new("/bin/sh");
            match (self.plan)(&script) {
                Does::Refuses => return Err("refused by the test".into()),
                Does::Runs => c.arg("-c").arg(command),
                Does::Instead(other) => c.arg("-c").arg(other).arg(script),
            };
            let io = Counted(ChildIo::spawn(c)?, self.read.clone());
            Ok(Box::new(io) as Box<dyn SftpIo>)
        })
    }
}

struct Rig {
    files: Files,
    rx: Receiver<Event>,
    server: Arc<Server>,
    dir: PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// `None`: this machine has no sftp-server.
fn rig(
    tag: &str,
    options: Options,
    plan: impl Fn(&str) -> Does + Send + Sync + 'static,
) -> Option<Rig> {
    rig_with(tag, options, None, plan)
}

fn rig_with(
    tag: &str,
    options: Options,
    umask: Option<&'static str>,
    plan: impl Fn(&str) -> Does + Send + Sync + 'static,
) -> Option<Rig> {
    let sftp = [
        "/usr/libexec/sftp-server",
        "/usr/lib/openssh/sftp-server",
        "/usr/libexec/openssh/sftp-server",
    ];
    let sftp = sftp.iter().map(PathBuf::from).find(|p| p.exists())?;
    let dir = std::env::temp_dir().join(format!("mx-batch-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for d in ["remote", "local", "else"] {
        std::fs::create_dir_all(dir.join(d)).expect("mkdir");
    }
    let dir = dir.canonicalize().expect("canonical");
    let server = Arc::new(Server {
        sftp,
        umask,
        plan: Box::new(plan),
        asked: Mutex::default(),
        single: AtomicU64::new(0),
        read: Arc::default(),
    });
    let (tx, rx) = channel();
    let files = Files::spawn(
        Transport::Channels(server.clone()),
        tag.into(),
        options,
        move |e| {
            let _ = tx.send(e);
        },
    );
    let rig = Rig {
        files,
        rx,
        server,
        dir,
    };
    assert!(matches!(rig.next(), Event::Ready { .. }));
    Some(rig)
}

fn runs(_: &str) -> Does {
    Does::Runs
}

/// `n` files of some bytes in a few folders below `root`, by path, some with names that need care.
fn tree(root: &Path, n: usize) -> Vec<(String, Vec<u8>)> {
    // Windows has no such name.
    let star = if cfg!(windows) { "a+b" } else { "a*b" };
    let odd = [
        "a b", "-x", "@y", "ü", "it's", "$HOME", star, "#1", "~", "%s", ".hidden", " lead",
    ];
    let mut out = Vec::new();
    for i in 0..n {
        let name = odd
            .get(i)
            .map_or_else(|| format!("f{i}"), |s| s.to_string());
        let rel = match i % 3 {
            0 => name,
            1 => format!("sub/{name}"),
            _ => format!("sub/deep er/{name}"),
        };
        let data = format!("{i}:").repeat(i * 7).into_bytes();
        out.push((rel, data));
    }
    write(root, &out);
    out
}

fn write(root: &Path, files: &[(String, Vec<u8>)]) {
    let old = std::time::UNIX_EPOCH + Duration::from_secs(1_500_000_000);
    for (i, (rel, data)) in files.iter().enumerate() {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        let mut f = std::fs::File::create(&path).expect("create");
        f.write_all(data).expect("write");
        f.set_modified(old + Duration::from_secs(i as u64))
            .expect("time");
        #[cfg(unix)]
        if i % 5 == 0 {
            let mode = std::os::unix::fs::PermissionsExt::from_mode(0o700);
            f.set_permissions(mode).expect("mode");
        }
    }
}

/// Every file below `root`, by path.
fn all(root: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    let mut out = std::collections::BTreeMap::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(d).expect("list") {
            let p = e.expect("entry").path();
            if std::fs::symlink_metadata(&p).expect("meta").is_dir() {
                dirs.push(p);
            } else {
                let rel = p.strip_prefix(root).expect("below").to_string_lossy();
                out.insert(rel.into_owned(), std::fs::read(&p).unwrap_or_default());
            }
        }
    }
    out
}

fn same(root: &Path, files: &[(String, Vec<u8>)]) {
    let want: std::collections::BTreeMap<_, _> = files.iter().cloned().collect();
    let got = all(root);
    assert_eq!(
        got.keys().collect::<Vec<_>>(),
        want.keys().collect::<Vec<_>>(),
        "exactly these files, nothing temporary"
    );
    for (rel, data) in &want {
        assert!(got[rel] == *data, "{rel}: other bytes");
    }
}

impl Rig {
    fn next(&self) -> Event {
        loop {
            match self
                .rx
                .recv_timeout(Duration::from_secs(60))
                .expect("in time")
            {
                Event::TransferProgress { .. }
                | Event::FolderProgress { .. }
                | Event::RemoteHost { .. } => {}
                e => return e,
            }
        }
    }

    fn remote(&self) -> PathBuf {
        self.dir.join("remote/t")
    }

    fn local(&self) -> PathBuf {
        self.dir.join("local/t")
    }

    fn down(&self) -> u64 {
        let remote = self.remote().display().to_string();
        self.files.download(remote, self.dir.join("local"))
    }

    fn up(&self) -> u64 {
        self.files
            .upload(self.local(), self.dir.join("remote").display().to_string())
    }

    fn done(&self) -> FolderSummary {
        match self.next() {
            Event::FolderDone { summary, .. } => summary,
            e => panic!("expected the folder's end, got {e:?}"),
        }
    }

    /// How often this script was asked for.
    fn times(&self, script: &str) -> usize {
        let asked = self.server.asked.lock().expect("lock");
        asked.iter().filter(|s| *s == script).count()
    }

    fn single(&self) -> u64 {
        self.server.single.load(Ordering::Relaxed)
    }

    fn forgotten(&self) {
        let c = &self.files.control;
        assert!(c.transfers.lock().expect("lock").is_empty());
        assert!(c.batches.lock().expect("lock").is_empty());
        assert!(c.copying.lock().expect("lock").is_empty());
    }
}

/// The answer to the `lost`-th move never comes, though the move was made. At the `cancel`-th the folder is cancelled.
pub(super) fn lose_answer<F>(
    ctx: &Ctx<'_, F>,
    m: &Member,
    result: Result<bool, FsError>,
) -> Result<bool, FsError> {
    let n = ctx.control.placed.fetch_add(1, Ordering::Relaxed) + 1;
    if n == ctx.options.fail.lost {
        return Err(FsError::new(ErrorKind::TimedOut, "lost by the test"));
    }
    if n == ctx.options.fail.cancel
        && let Some(tree) = m.t.folder()
    {
        ctx.control.cancel(tree);
    }
    result
}

#[test]
fn the_scripts_pass_every_login_shell_unchanged() {
    for script in [PROBE, PACK, UNPACK, HASH_MANY] {
        assert!(!script.contains(['\'', '\\', '!', '\n']), "{script}");
    }
    for said in [PROBED, GO, GOOD, UNPACKED, NO_TOOL.as_bytes()] {
        let said = std::str::from_utf8(said).expect("text").trim_end();
        for script in [PROBE, PACK, UNPACK, HASH_MANY] {
            assert!(
                !script.contains(said),
                "an echo of the command isn't an answer"
            );
        }
    }
}

#[test]
fn a_folder_of_small_files_arrives_in_one_stream() {
    let Some(r) = rig("down", Options::default(), runs) else {
        return;
    };
    let files = tree(&r.remote(), 40);
    r.down();
    let s = r.done();
    assert_eq!((s.files, s.failed, s.unknown), (40, 0, 0), "{s:?}");
    same(&r.local(), &files);
    assert_eq!(
        (r.times(PROBE), r.times(PACK), r.times(HASH_MANY)),
        (1, 1, 1)
    );
    assert_eq!(r.single(), 0, "none went alone");
    for (rel, _) in &files {
        let meta = |root: PathBuf| std::fs::metadata(root.join(rel)).expect("meta");
        let (a, b) = (meta(r.remote()), meta(r.local()));
        assert_eq!(mtime_secs(&a), mtime_secs(&b), "{rel}");
        #[cfg(unix)]
        {
            // Not simply equal: a download never gets the write permission of others, whatever the umask made here.
            let mode = |m| std::os::unix::fs::PermissionsExt::mode(&m) & 0o777;
            let want = crate::local_mode(Some(mode(a.permissions())));
            assert_eq!(mode(b.permissions()), want, "{rel}");
        }
        #[cfg(not(unix))]
        assert_eq!(a.permissions(), b.permissions(), "{rel}");
    }
    // The bytes are safe before the names, and the names before the result (M8).
    let log = r.files.control.flushes.0.lock().expect("lock").clone();
    let folders = 3;
    let mut want = vec![Flush::Part; 40];
    want.push(Flush::Device);
    want.extend(vec![Flush::Placed; 40]);
    want.extend(vec![Flush::Folder; folders]);
    want.push(Flush::Device);
    assert_eq!(log, want);
    r.forgotten();
}

#[test]
fn a_folder_of_small_files_is_sent_in_one_stream() {
    sent_in_one_stream("up", Options::default());
}

/// On a file system or a server without hard links.
#[test]
fn a_folder_is_sent_without_hard_links_too() {
    let options = Options {
        hardlink: false,
        ..Options::default()
    };
    sent_in_one_stream("up-rename", options);
}

fn sent_in_one_stream(tag: &str, options: Options) {
    let Some(r) = rig(tag, options, runs) else {
        return;
    };
    let files = tree(&r.local(), 40);
    r.up();
    let s = r.done();
    assert_eq!((s.files, s.failed, s.unknown), (40, 0, 0), "{s:?}");
    assert!(s.errors.is_empty(), "{:?}", s.errors);
    same(&r.remote(), &files);
    assert_eq!((r.times(UNPACK), r.times(HASH_MANY), r.single()), (1, 1, 0));
    for (rel, _) in &files {
        let meta = |root: PathBuf| std::fs::metadata(root.join(rel)).expect("meta");
        let (a, b) = (meta(r.local()), meta(r.remote()));
        assert_eq!(mtime_secs(&a), mtime_secs(&b), "{rel}");
        assert_eq!(a.permissions(), b.permissions(), "{rel}");
    }
    r.forgotten();
}

/// Long names need extra headers; the budget has room for them.
#[test]
fn long_names_fit_the_budget() {
    let Some(r) = rig("long", Options::default(), runs) else {
        return;
    };
    let files: Vec<_> = (0..1000)
        .map(|i| (format!("{i:04}{}", "n".repeat(146)), vec![b'x'; i % 3]))
        .collect();
    write(&r.remote(), &files);
    r.files.set_checksum(false);
    r.down();
    assert_eq!(r.done().files, 1000);
    same(&r.local(), &files);
    assert_eq!(r.times(PACK), 1);
    assert_eq!(
        r.files
            .control
            .flushes
            .0
            .lock()
            .expect("lock")
            .iter()
            .filter(|f| **f == Flush::Placed)
            .count(),
        1000
    );
}

#[test]
fn few_files_or_a_folder_that_was_there_go_file_by_file() {
    let Some(r) = rig("few", Options::default(), runs) else {
        return;
    };
    let files = tree(&r.remote(), 15);
    r.down();
    assert_eq!(r.done().files, 15);
    same(&r.local(), &files);
    // Into a folder somebody made: anybody may be in it.
    let more: Vec<_> = (0..30).map(|i| (format!("m{i}"), vec![b'm'; i])).collect();
    write(&r.local(), &more);
    r.files.set_conflict_policy(ConflictPolicy::Skip);
    r.up();
    let s = r.done();
    assert_eq!((s.files, s.skipped), (30, 15), "{s:?}");
    assert_eq!(r.times(PROBE) + r.times(PACK) + r.times(UNPACK), 0);
}

#[test]
fn a_file_that_is_there_is_asked_about() {
    let Some(r) = rig("ask", Options::default(), runs) else {
        return;
    };
    let mut files = tree(&r.remote(), 40);
    std::fs::create_dir_all(r.local()).expect("mkdir");
    std::fs::write(r.local().join("f30"), b"mine").expect("write");
    r.down();
    let Event::Conflict { id, name, .. } = r.next() else {
        panic!("a question");
    };
    assert_eq!(name, "f30");
    assert_eq!(std::fs::read(r.local().join("f30")).expect("read"), b"mine");
    r.files.resolve(id, ConflictChoice::Skip, false);
    let s = r.done();
    assert_eq!((s.files, s.skipped), (39, 1), "{s:?}");
    files.iter_mut().find(|(n, _)| n == "f30").expect("it").1 = b"mine".to_vec();
    same(&r.local(), &files);
    assert_eq!(r.times(PACK), 1);
}

/// A target that appears while the stream runs is not replaced; the question comes as always.
#[test]
fn a_file_that_appears_meanwhile_is_asked_about() {
    let dir = std::env::temp_dir().join(format!("mx-batch-appear-{}", std::process::id()));
    let target = dir.join("local/t/f30");
    let Some(r) = rig("appear", Options::default(), move |s| {
        if s == PACK {
            std::fs::write(&target, b"mine").expect("write");
        }
        Does::Runs
    }) else {
        return;
    };
    tree(&r.remote(), 40);
    r.down();
    let Event::Conflict { id, name, .. } = r.next() else {
        panic!("a question");
    };
    assert_eq!(name, "f30");
    assert_eq!(std::fs::read(r.local().join("f30")).expect("read"), b"mine");
    r.files.resolve(id, ConflictChoice::Overwrite, false);
    assert_eq!(r.done().files, 40);
    assert_ne!(std::fs::read(r.local().join("f30")).expect("read"), b"mine");
}

/// A file that is written while the batch is on its way arrives as it is in the end, never half old and half new.
#[test]
fn a_source_that_changes_meanwhile_goes_alone() {
    let dir = std::env::temp_dir().join(format!("mx-batch-change-{}", std::process::id()));
    let source = dir.join("local/t/f30");
    let Some(r) = rig("change", Options::default(), move |s| {
        if s == UNPACK {
            std::fs::write(&source, b"new").expect("write");
        }
        Does::Runs
    }) else {
        return;
    };
    let mut files = tree(&r.local(), 40);
    r.up();
    assert_eq!(r.done().files, 40);
    files.iter_mut().find(|(n, _)| n == "f30").expect("it").1 = b"new".to_vec();
    same(&r.remote(), &files);
    assert_eq!((r.times(UNPACK), r.single()), (1, 1));
}

/// A big file goes beside the batch.
#[test]
fn a_big_file_goes_beside_the_small_ones() {
    for upload in [false, true] {
        let Some(r) = rig(&format!("mixed-{upload}"), Options::default(), runs) else {
            return;
        };
        let (from, to) = if upload {
            (r.local(), r.remote())
        } else {
            (r.remote(), r.local())
        };
        let mut files = tree(&from, 60);
        let big = [("sub/big".to_string(), vec![b'b'; 3 << 20])];
        write(&from, &big);
        files.extend(big);
        if upload {
            r.up()
        } else {
            r.down()
        };
        assert_eq!(r.done().files, 61);
        same(&to, &files);
        assert_eq!(r.single(), 1);
    }
}

/// M1: the move was made and its answer lost. It isn't made again under another name.
#[test]
fn a_lost_answer_is_never_repeated() {
    let mut options = Options::default();
    options.fail.lost = 7;
    let Some(r) = rig("lost", options, runs) else {
        return;
    };
    let files = tree(&r.local(), 30);
    r.files.set_conflict_policy(ConflictPolicy::Rename);
    r.up();
    let s = r.done();
    assert_eq!((s.files, s.unknown, s.failed), (29, 1, 0), "{s:?}");
    same(&r.remote(), &files);
}

/// M2: a device that takes any command and records what it is told learns nothing.
#[test]
fn a_device_that_ignores_the_command_is_sent_nothing() {
    let dir = std::env::temp_dir().join(format!("mx-batch-sink-{}", std::process::id()));
    let sink = dir.join("else/heard");
    let script = format!("cat >> '{}'; echo ok", sink.display());
    let Some(r) = rig("sink", Options::default(), move |_| {
        Does::Instead(script.clone())
    }) else {
        return;
    };
    let files = tree(&r.local(), 40);
    r.up();
    assert_eq!(r.done().files, 40);
    same(&r.remote(), &files);
    let heard = std::fs::read(r.dir.join("else/heard")).expect("it ran");
    assert!(heard.is_empty(), "{:?}", String::from_utf8_lossy(&heard));
    assert_eq!(r.times(PROBE), 1, "asked once");
}

/// M2, the other half: tar was there for the probe and then the command does something else.
#[test]
fn no_file_is_sent_before_the_script_answers() {
    let dir = std::env::temp_dir().join(format!("mx-batch-mute-{}", std::process::id()));
    let sink = dir.join("else/heard");
    let script = format!("cat >> '{}'", sink.display());
    let Some(r) = rig("mute", Options::default(), move |s| match s {
        PROBE => Does::Runs,
        _ => Does::Instead(script.clone()),
    }) else {
        return;
    };
    r.files.set_stall_timeout(Duration::from_millis(500));
    let files = tree(&r.local(), 40);
    r.up();
    assert_eq!(r.done().files, 40);
    same(&r.remote(), &files);
    let heard = std::fs::read_to_string(r.dir.join("else/heard")).expect("it ran");
    assert_eq!(
        heard.lines().count(),
        2,
        "the folder and the marker: {heard}"
    );
}

#[test]
fn a_greeting_before_the_answer_is_read_past() {
    let greets =
        |_: &str| Does::Instead("echo Welcome; echo; printf hello; exec sh -c \"$0\"".into());
    let Some(r) = rig("greet", Options::default(), greets) else {
        return;
    };
    let files = tree(&r.remote(), 40);
    r.down();
    assert_eq!(r.done().files, 40);
    same(&r.local(), &files);
    assert_eq!((r.times(PACK), r.single()), (1, 0));
}

/// M3: the staging folder is swapped for a link before the command runs.
#[test]
fn nothing_is_unpacked_through_a_link() {
    let dir = std::env::temp_dir().join(format!("mx-batch-swap-{}", std::process::id()));
    let elsewhere = dir.join("else");
    let script = format!(
        "IFS= read -r d; IFS= read -r m; mv \"$d\" \"$d.moved\"; ln -s '{}' \"$d\"; {{ printf \"%s\\n%s\\n\" \"$d\" \"$m\"; cat; }} | sh -c \"$0\"",
        elsewhere.display()
    );
    let Some(r) = rig("swap", Options::default(), move |s| match s {
        UNPACK => Does::Instead(script.clone()),
        _ => Does::Runs,
    }) else {
        return;
    };
    r.files.set_stall_timeout(Duration::from_secs(1));
    // Named like the batch's own files.
    std::fs::write(r.dir.join("else/3"), b"mine").expect("write");
    let files = tree(&r.local(), 40);
    r.up();
    let s = r.done();
    assert_eq!((s.files, s.failed), (40, 0), "{s:?}");
    let there = all(&r.dir.join("else"));
    assert_eq!(there.len(), 1, "nothing went through the link: {there:?}");
    assert_eq!(there["3"], b"mine");
    assert!(s.errors.iter().any(|e| e.contains("temporary folder")));
    for (rel, data) in &files {
        assert_eq!(&std::fs::read(r.remote().join(rel)).expect("there"), data);
    }
}

/// M4: what is on the disk is what is counted, wherever the cancel comes.
#[test]
fn a_cancel_leaves_what_it_counts_and_nothing_else() {
    for (tag, upload) in [("cancel-up", true), ("cancel-down", false)] {
        for wait in [0, 60, 200, 400] {
            let Some(r) = rig(&format!("{tag}-{wait}"), Options::default(), runs) else {
                return;
            };
            let (from, to) = if upload {
                (r.local(), r.remote())
            } else {
                (r.remote(), r.local())
            };
            let files = tree(&from, 600);
            let id = if upload { r.up() } else { r.down() };
            std::thread::sleep(Duration::from_millis(wait));
            r.files.cancel(id);
            let s = match r.next() {
                Event::FolderDone { summary, .. } => summary,
                // Before the folder was even looked at.
                Event::TransferCancelled { .. } => FolderSummary::default(),
                e => panic!("{e:?}"),
            };
            let there = if to.exists() {
                all(&to)
            } else {
                Default::default()
            };
            assert_eq!(
                there.len() as u64,
                s.files,
                "{tag} {wait}: {s:?} {:?}",
                there.keys()
            );
            for (rel, data) in &there {
                assert!(files.iter().any(|(n, d)| n == rel && d == data), "{rel}");
            }
            r.forgotten();
        }
    }
}

/// M4, S6: a pause ends the stream; what is left goes together again afterwards.
#[test]
fn a_pause_holds_and_the_rest_comes_afterwards() {
    for upload in [false, true] {
        let Some(r) = rig(&format!("pause-{upload}"), Options::default(), runs) else {
            return;
        };
        let (from, to) = if upload {
            (r.local(), r.remote())
        } else {
            (r.remote(), r.local())
        };
        let files = tree(&from, 600);
        if upload {
            r.up()
        } else {
            r.down()
        };
        let start = std::time::Instant::now();
        while r.times(if upload { UNPACK } else { PACK }) == 0 {
            assert!(start.elapsed() < Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(1));
        }
        r.files.set_paused(true);
        std::thread::sleep(Duration::from_millis(700));
        while let Ok(e) = r.rx.try_recv() {
            assert!(!matches!(e, Event::FolderDone { .. }), "over while paused");
        }
        r.files.set_paused(false);
        let s = r.done();
        assert_eq!((s.files, s.failed), (600, 0), "{s:?}");
        same(&to, &files);
        assert_eq!(r.single(), 0, "none went alone");
        r.forgotten();
    }
}

/// M5: a checksum that didn't come isn't "verified".
#[test]
fn a_missing_checksum_sends_the_file_alone() {
    let drops = |s: &str| match s {
        HASH_MANY => Does::Instead("sh -c \"$0\" | grep -v f30".into()),
        _ => Does::Runs,
    };
    let Some(r) = rig("line", Options::default(), drops) else {
        return;
    };
    let files = tree(&r.remote(), 50);
    r.down();
    assert_eq!(r.done().files, 50);
    same(&r.local(), &files);
    assert_eq!(r.single(), 1, "one was checked alone");
}

#[test]
fn a_server_without_a_checksum_tool_says_so_once() {
    let none = |s: &str| match s {
        HASH_MANY => Does::Instead("cat >/dev/null; echo myxterm-42-none".into()),
        _ => Does::Runs,
    };
    let Some(r) = rig("notool", Options::default(), none) else {
        return;
    };
    let files = tree(&r.remote(), 50);
    r.down();
    assert_eq!(r.done().files, 50);
    same(&r.local(), &files);
    assert_eq!(r.single(), 0);
}

/// Names a server may have and Windows may not get the same names here in a batch as file by file, and two that
/// become one are never written over each other.
#[test]
fn names_that_windows_forbids_arrive_as_they_do_file_by_file() {
    let odd = [
        "a:b",
        "a_b",
        "x\\y",
        "con",
        "nul.txt",
        "COM1.log",
        "dot.",
        "blank ",
        "q?",
        "lt<gt>",
        "sub/aux/f1",
        "sub/a|b/f2",
        "sub/dot./f3",
    ];
    let mut got = Vec::new();
    for one_stream in [true, false] {
        let options = Options {
            fail: Fail {
                windows_names: true,
                no_modes: true,
                ..Fail::default()
            },
            ..Options::default()
        };
        let Some(r) = rig_with("winnames", options, None, runs) else {
            return;
        };
        r.files.set_one_stream(one_stream);
        r.files.set_conflict_policy(ConflictPolicy::Rename);
        let mut files: Vec<(String, Vec<u8>)> = (odd.iter())
            .map(|n| (n.to_string(), n.as_bytes().to_vec()))
            .collect();
        files.extend((0..40).map(|i| (format!("f{i}"), vec![b'x'; i])));
        write(&r.remote(), &files);
        r.down();
        let s = r.done();
        assert_eq!(
            (s.files, s.failed),
            (files.len() as u64, 0),
            "{:?}",
            s.errors
        );
        let packed = r
            .server
            .asked
            .lock()
            .expect("lock")
            .iter()
            .any(|a| a == PACK);
        assert_eq!(packed, one_stream);
        got.push(all(&r.local()));
    }
    assert_eq!(got[0], got[1], "one stream and file by file");
    let of = |name: &str| got[0].get(name).map(|d| &d[..]);
    for (here, there) in [
        ("x_y", "x\\y"),
        ("_con", "con"),
        ("_nul.txt", "nul.txt"),
        ("_COM1.log", "COM1.log"),
        ("dot_", "dot."),
        ("blank_", "blank "),
        ("q_", "q?"),
        ("lt_gt_", "lt<gt>"),
        ("sub/_aux/f1", "sub/aux/f1"),
        ("sub/a_b/f2", "sub/a|b/f2"),
        ("sub/dot_/f3", "sub/dot./f3"),
    ] {
        assert_eq!(of(here), Some(there.as_bytes()), "{here}");
    }
    let (first, second) = (of("a_b"), of("a_b (1)"));
    let mut both = [first.expect("the first"), second.expect("the second")];
    both.sort_unstable();
    assert_eq!(both, [&b"a:b"[..], b"a_b"]);
}

/// What a batch writes itself, on the system this runs on: on Windows these names would be a stream, a folder, a
/// device or cut short.
#[test]
fn a_batch_writes_names_this_system_can_have() {
    let dir = std::env::temp_dir().join(format!("mx-batch-names-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let names = [
        ("a:b", "a_b"),
        ("x\\y", "x_y"),
        ("con", "_con"),
        ("nul.txt", "_nul.txt"),
        ("dot.", "dot_"),
        ("blank ", "blank_"),
    ];
    let members: Vec<Member> = (names.iter())
        .map(|(there, _)| Member {
            t: TransferRequest::Download {
                id: 0,
                remote: format!("/r/{there}"),
                local_dir: dir.clone(),
                answer: None,
                mode: Mode::Copy,
                folder: Some(1),
                existing: ExistingFolder::Merge,
            },
            rel: there.to_string(),
            size: there.len() as u64,
            mtime: 1_500_000_000,
            mode: None,
        })
        .collect();
    let b = Batch {
        tree: 1,
        upload: false,
        root: "/r".into(),
        members,
        ends: Ends::default(),
    };
    let control = Control::default();
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    rt.block_on(async {
        let mut disk = Disk::new(&control, &b);
        for (i, (there, _)) in names.iter().enumerate() {
            disk.put(i, there.as_bytes().to_vec()).await;
        }
        disk.finish().await;
        let group: Vec<usize> = (0..names.len()).collect();
        assert_eq!(disk.place(&group).await.len(), names.len());
        disk.clear().await;
    });
    let want: std::collections::BTreeMap<String, Vec<u8>> = (names.iter())
        .map(|(there, windows)| {
            let here = if cfg!(windows) { windows } else { there };
            (here.to_string(), there.as_bytes().to_vec())
        })
        .collect();
    assert_eq!(all(&dir), want);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The checksum script with odd names in the shells of this machine (Windows has none: it is only a client here).
#[test]
fn checksums_come_back_by_name_in_every_shell() {
    let dir = std::env::temp_dir().join(format!("mx-batch-shells-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let files = tree(&dir, 12);
    for shell in ["/bin/sh", "/bin/bash", "/bin/zsh", "/bin/dash", "/bin/ksh"] {
        if !Path::new(shell).exists() {
            continue;
        }
        let mut child = std::process::Command::new(shell)
            .args(["-c", &command(HASH_MANY)])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("shell");
        let mut said = format!("{}\n", dir.display()).into_bytes();
        for (rel, _) in &files {
            said.extend_from_slice(format!("./{rel}\0").as_bytes());
        }
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(&said)
            .expect("write");
        let out = child.wait_with_output().expect("run").stdout;
        let got = parse_hashes(&String::from_utf8_lossy(&out));
        assert_eq!(got.len(), files.len(), "{shell}");
        for (rel, data) in &files {
            assert_eq!(got[&format!("./{rel}")], sha256(data), "{shell}: {rel}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// M6: names that a disk may take for one never go together.
#[test]
fn names_that_may_be_one_file_never_share_a_batch() {
    let ends = |name: &str| {
        let t = TransferRequest::Download {
            id: 0,
            remote: format!("/r/{name}"),
            local_dir: "/l".into(),
            answer: None,
            mode: Mode::Copy,
            folder: Some(1),
            existing: ExistingFolder::Merge,
        };
        t.ends()
    };
    let mut e = Ends::default();
    e.add(ends("Readme"));
    e.add(ends("\u{e9}"));
    assert!(e.touch(&ends("README")) && e.touch(&ends("e\u{301}")));
    assert!(!e.touch(&ends("Readme2")));

    // Where this machine can have both, both arrive (or the second is asked about).
    let Some(r) = rig("case", Options::default(), runs) else {
        return;
    };
    let mut files = tree(&r.remote(), 40);
    let pair = [
        ("Readme".to_string(), b"1".to_vec()),
        ("README".into(), b"22".to_vec()),
    ];
    write(&r.remote(), &pair);
    files.extend(pair);
    if all(&r.remote()).len() < files.len() {
        return;
    }
    r.down();
    assert_eq!(r.done().files, 42);
    same(&r.local(), &files);
}

/// An archive entry: header, data, padding.
fn entry(name: &str, kind: u8, data: &[u8], link: &str) -> Vec<u8> {
    let mut h = tar::write_head(0, data.len() as u64, 0o644, 1_500_000_000);
    h[..100].fill(0);
    h[..name.len()].copy_from_slice(name.as_bytes());
    h[156] = kind;
    h[157..157 + link.len()].copy_from_slice(link.as_bytes());
    h[148..156].fill(b' ');
    let sum: u32 = h.iter().map(|b| u32::from(*b)).sum();
    h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    let mut out = [&h[..], data].concat();
    out.resize(out.len().next_multiple_of(BLOCK), 0);
    out
}

/// A server whose tar sends whatever it likes: nothing but the files that were asked for appears, with their own
/// bytes, and nothing outside the folder.
#[test]
fn a_hostile_archive_makes_nothing() {
    let dir = std::env::temp_dir().join(format!("mx-batch-evil-{}", std::process::id()));
    let archive = dir.join("else/archive");
    let script = format!("echo myxterm-42-go; cat '{}'", archive.display());
    let Some(r) = rig("evil", Options::default(), move |s| match s {
        PACK => Does::Instead(script.clone()),
        _ => Does::Runs,
    }) else {
        return;
    };
    let files = tree(&r.remote(), 40);
    let outside = r.dir.join("outside").display().to_string();
    let link = entry("./f30", b'2', b"", &outside);
    assert_eq!(
        tar::head(link[..BLOCK].try_into().expect("block"))
            .expect("good")
            .expect("one")
            .kind,
        Kind::NoData
    );
    let mut a = Vec::new();
    for evil in [
        "../outside",
        "./../outside",
        "./sub/../../outside",
        "unasked",
        "./sub/unasked",
        "",
    ] {
        a.extend(entry(evil, b'0', b"evil", ""));
    }
    a.extend(entry(&outside, b'0', b"evil", ""));
    a.extend(link);
    a.extend(entry("./f31", b'1', b"", &outside));
    for (kind, name) in [
        (b'3', "./f32"),
        (b'4', "./f33"),
        (b'6', "./f34"),
        (b'5', "./f35"),
    ] {
        a.extend(entry(name, kind, b"", ""));
    }
    a.extend(entry("./f36", b'0', b"another size", ""));
    // Names of files that were asked for, with their sizes and other bytes.
    for (rel, data) in files.iter().filter(|(rel, _)| rel.len() < 90).skip(20) {
        a.extend(entry(
            &format!("./{rel}"),
            b'0',
            &vec![b'!'; data.len()],
            "",
        ));
    }
    a.extend([0; 2 * BLOCK]);
    std::fs::write(r.dir.join("else/archive"), a).expect("write");
    r.down();
    let s = r.done();
    assert_eq!((s.files, s.failed), (40, 0), "{s:?}");
    same(&r.local(), &files);
    assert!(!r.dir.join("outside").exists() && !r.dir.join("local/outside").exists());
}

/// M7: an archive without an end is given up after what an honest one could take.
#[test]
fn an_endless_archive_is_given_up() {
    let dir = std::env::temp_dir().join(format!("mx-batch-endless-{}", std::process::id()));
    let one = dir.join("else/one");
    let script = format!(
        "echo myxterm-42-go; while cat '{}'; do :; done",
        one.display()
    );
    let Some(r) = rig("endless", Options::default(), move |s| match s {
        PACK => Does::Instead(script.clone()),
        _ => Does::Runs,
    }) else {
        return;
    };
    let files = tree(&r.remote(), 40);
    std::fs::write(
        r.dir.join("else/one"),
        entry("unasked", b'0', &vec![7; 1 << 20], ""),
    )
    .expect("write");
    r.down();
    assert_eq!(r.done().files, 40);
    same(&r.local(), &files);
    let read = r.server.read.load(Ordering::Relaxed);
    assert!(read < 2 << 20, "{read} bytes were read");
}

/// The stream breaks in the middle: what arrived whole counts, the rest comes file by file, no half file stays.
#[test]
fn a_broken_stream_loses_nothing() {
    let cuts = |s: &str| match s {
        PACK => Does::Instead("sh -c \"$0\" | dd bs=1 count=20000 2>/dev/null".into()),
        UNPACK => Does::Instead("dd bs=1 count=20000 2>/dev/null | sh -c \"$0\"".into()),
        _ => Does::Runs,
    };
    for upload in [false, true] {
        let Some(r) = rig(&format!("broken-{upload}"), Options::default(), cuts) else {
            return;
        };
        let (from, to) = if upload {
            (r.local(), r.remote())
        } else {
            (r.remote(), r.local())
        };
        let files = tree(&from, 60);
        if upload {
            r.up()
        } else {
            r.down()
        };
        let s = r.done();
        assert_eq!((s.files, s.failed), (60, 0), "{s:?}");
        same(&to, &files);
        assert!(r.single() > 0, "some went alone");
    }
}

/// S4: commands that see another file system than SFTP shows: the right files are saved, and tar isn't asked again.
#[test]
fn a_shell_that_sees_other_files_is_not_believed() {
    let dir = std::env::temp_dir().join(format!("mx-batch-jail-{}", std::process::id()));
    let other = dir.join("else/t");
    let script = format!(
        "IFS= read -r d; {{ echo '{}'; cat; }} | sh -c \"$0\"",
        other.display()
    );
    let Some(r) = rig("jail", Options::default(), move |s| match s {
        PROBE => Does::Runs,
        _ => Does::Instead(script.clone()),
    }) else {
        return;
    };
    let files = tree(&r.remote(), 40);
    let wrong: Vec<_> = (files.iter())
        .map(|(n, d)| (n.clone(), vec![b'?'; d.len()]))
        .collect();
    write(&r.dir.join("else/t"), &wrong);
    r.down();
    assert_eq!(r.done().files, 40);
    same(&r.local(), &files);
    std::fs::remove_dir_all(r.local()).expect("again");
    r.down();
    assert_eq!(r.done().files, 40);
    assert_eq!(r.times(PACK), 1, "not asked again");
}

/// S6: a server that is short of channels now and then has a tar all the same.
#[test]
fn a_refused_channel_is_not_a_missing_tar() {
    let n = AtomicU64::new(0);
    let every_second = move |_: &str| match n.fetch_add(1, Ordering::Relaxed) % 2 {
        0 => Does::Refuses,
        _ => Does::Runs,
    };
    let Some(r) = rig("refuse", Options::default(), every_second) else {
        return;
    };
    r.files.set_checksum(false);
    let files = tree(&r.remote(), 20);
    let mut asked = 0;
    for i in 0..10 {
        r.down();
        assert_eq!(r.done().files, 20);
        same(&r.local(), &files);
        std::fs::remove_dir_all(r.local()).expect("again");
        if i == 7 {
            asked = r.times(PACK);
        }
    }
    assert_eq!(r.times(PROBE), 2, "one was refused, one said yes");
    assert_eq!(r.times(PACK), asked + 2, "still asked in the end");
}

/// R2 S2: a server that never checks anything makes every byte go twice. Not for long.
#[test]
fn batches_that_bring_nothing_are_not_tried_for_ever() {
    let Some(r) = rig("nohash", Options::default(), |s| match s {
        HASH_MANY => Does::Refuses,
        _ => Does::Runs,
    }) else {
        return;
    };
    let files = tree(&r.remote(), 20);
    for _ in 0..5 {
        r.down();
        assert_eq!(r.done().files, 20);
        same(&r.local(), &files);
        std::fs::remove_dir_all(r.local()).expect("again");
    }
    assert_eq!(r.times(PACK), 3);
}

/// R2 S1: a cancel before the server has answered teaches nothing.
#[test]
fn a_cancel_is_no_answer_of_the_server() {
    let first = AtomicU64::new(0);
    let Some(r) = rig("cancel-probe", Options::default(), move |s| match s {
        PROBE if first.fetch_add(1, Ordering::Relaxed) == 0 => Does::Instead("sleep 20".into()),
        _ => Does::Runs,
    }) else {
        return;
    };
    let files = tree(&r.remote(), 20);
    let id = r.down();
    let start = std::time::Instant::now();
    while r.times(PROBE) == 0 {
        assert!(start.elapsed() < Duration::from_secs(30));
        std::thread::sleep(Duration::from_millis(1));
    }
    r.files.cancel(id);
    assert!(r.done().cancelled);
    let _ = std::fs::remove_dir_all(r.local());
    r.down();
    assert_eq!(r.done().files, 20);
    same(&r.local(), &files);
    assert_eq!((r.times(PROBE), r.times(PACK)), (2, 1));
}

/// Switched off in Settings: no command runs but the checksums' of single files.
#[test]
fn it_can_be_switched_off() {
    let Some(r) = rig("off", Options::default(), runs) else {
        return;
    };
    let files = tree(&r.remote(), 40);
    r.files.set_one_stream(false);
    r.down();
    assert_eq!(r.done().files, 40);
    same(&r.local(), &files);
    assert!(r.server.asked.lock().expect("lock").is_empty());
    r.files.set_one_stream(true);
    std::fs::remove_dir_all(r.local()).expect("again");
    r.down();
    assert_eq!(r.done().files, 40);
    assert_eq!(r.times(PACK), 1);
}

/// The names of the ways a server may be unable to vouch for a file.
const CHECKS: [&str; 3] = ["on", "off", "no tool"];

fn check(r: &Rig, how: &str) {
    r.files.set_checksum(how != "off");
}

fn no_tool(how: &str, s: &str) -> bool {
    how == "no tool" && s == HASH_MANY
}

/// R2 M1: a `tar` that fills one file up with zeros. GNU's then ends with status 1 (no last line), bsdtar's with 0.
#[test]
fn a_file_filled_up_with_zeros_is_never_taken() {
    let mut taken = 0;
    for how in CHECKS {
        for content in [false, true] {
            let tag = format!("filled-{how}-{content}").replace(' ', "");
            let dir = std::env::temp_dir().join(format!("mx-batch-{tag}-{}", std::process::id()));
            let archive = dir.join("else/archive");
            let last = if content { "echo myxterm-42-good" } else { ":" };
            let script = format!("echo myxterm-42-go; cat '{}'; {last}", archive.display());
            let Some(r) = rig(&tag, Options::default(), move |s| match s {
                PACK => Does::Instead(script.clone()),
                _ if no_tool(how, s) => {
                    Does::Instead("cat >/dev/null; echo myxterm-42-none".into())
                }
                _ => Does::Runs,
            }) else {
                return;
            };
            check(&r, how);
            let files = tree(&r.remote(), 40);
            let mut a = Vec::new();
            for (rel, data) in &files {
                let mut data = data.clone();
                if rel.ends_with("f30") {
                    data[5..].fill(0);
                }
                a.extend(entry(&format!("./{rel}"), b'0', &data, ""));
            }
            a.extend([0; 20 * BLOCK]);
            std::fs::write(r.dir.join("else/archive"), a).expect("write");
            r.down();
            assert_eq!(r.done().files, 40, "{how} {content}");
            same(&r.local(), &files);
            let placed = |f: &&Flush| **f == Flush::Placed;
            let log = r.files.control.flushes.0.lock().expect("lock").clone();
            // Without the last line nothing at all is taken; with it all but the one, or nothing when the file that is
            // compared as a sample (a random one) is the filled one.
            let n = log.iter().filter(placed).count();
            assert!(n == 0 || content && n == 39, "{how} {content}: {n}");
            taken += n;
        }
    }
    assert!(taken >= 39, "the sample hits one of 39, not each time");
}

/// The same with this machine's real `tar`: a file is cut while it is read, and is as before when anybody looks.
#[test]
fn a_file_cut_while_tar_reads_it_is_never_taken() {
    for how in ["off", "no tool"] {
        let tag = format!("cut-{how}").replace(' ', "");
        let dir = std::env::temp_dir().join(format!("mx-batch-{tag}-{}", std::process::id()));
        let (f, kept, got) = (
            dir.join("remote/t/0big"),
            dir.join("else/kept"),
            dir.join("else/got"),
        );
        // `tar` waits for room in the pipe with most of the first file unread.
        let script = format!(
            "cp -p '{f}' '{kept}'; sh -c \"$0\" | {{ dd bs=512 count=1 2>/dev/null; sleep 1; printf 12345 > '{f}'; cat > '{got}'; cp -p '{kept}' '{f}'; cat '{got}'; }}",
            f = f.display(),
            kept = kept.display(),
            got = got.display()
        );
        let Some(r) = rig(&tag, Options::default(), move |s| match s {
            PACK => Does::Instead(script.clone()),
            _ if no_tool(how, s) => Does::Instead("cat >/dev/null; echo myxterm-42-none".into()),
            _ => Does::Runs,
        }) else {
            return;
        };
        check(&r, how);
        let mut files = tree(&r.remote(), 40);
        let big = [("0big".to_string(), vec![b'x'; 1_000_000])];
        write(&r.remote(), &big);
        files.extend(big);
        r.down();
        assert_eq!(r.done().files, 41, "{how}");
        let archive = std::fs::read(r.dir.join("else/got")).expect("it ran");
        let x = archive.iter().filter(|b| **b == b'x').count();
        assert!(x < 900_000, "the file was cut in time: {x}");
        same(&r.local(), &files);
    }
}

/// Real warnings: a file that can't be read, and one that is gone.
#[cfg(unix)]
#[test]
fn a_warning_sends_every_file_alone() {
    let dir = std::env::temp_dir().join(format!("mx-batch-warn-{}", std::process::id()));
    let gone = dir.join("remote/t/f30");
    let Some(r) = rig("warn", Options::default(), move |s| {
        if s == PACK {
            let _ = std::fs::remove_file(&gone);
        }
        Does::Runs
    }) else {
        return;
    };
    let mut files = tree(&r.remote(), 40);
    r.down();
    let s = r.done();
    assert_eq!((s.files, s.failed), (39, 1), "{s:?}");
    files.retain(|(n, _)| n != "f30");
    same(&r.local(), &files);
    assert_eq!(r.single(), 39);

    let Some(r) = rig("unreadable", Options::default(), runs) else {
        return;
    };
    let mut files = tree(&r.remote(), 40);
    let shut = r.remote().join("f30");
    std::fs::set_permissions(&shut, std::os::unix::fs::PermissionsExt::from_mode(0o0))
        .expect("mode");
    if std::fs::read(&shut).is_ok() {
        // As root nothing is unreadable.
        return;
    }
    r.down();
    let s = r.done();
    assert_eq!((s.files, s.failed), (39, 1), "{s:?}");
    files.retain(|(n, _)| n != "f30");
    same(&r.local(), &files);
    assert_eq!(r.single(), 39);
}

/// R2 M2: a client without file modes (Windows) leaves them to the server, as file by file.
#[cfg(unix)]
#[test]
fn without_local_modes_the_servers_umask_decides() {
    for (umask, want) in [("077", 0o600), ("002", 0o664)] {
        let mut options = Options::default();
        options.fail.no_modes = true;
        let Some(r) = rig_with(&format!("umask-{umask}"), options, Some(umask), runs) else {
            return;
        };
        let files = tree(&r.local(), 40);
        r.up();
        assert_eq!(r.done().files, 40);
        same(&r.remote(), &files);
        assert_eq!((r.times(UNPACK), r.single()), (1, 0), "in one stream");
        for (rel, _) in &files {
            let m = std::fs::metadata(r.remote().join(rel)).expect("meta");
            let mode = std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o777;
            assert_eq!(mode, want, "umask {umask}: {rel} is {mode:o}");
        }
    }
}

/// R2 S3: a file that goes alone keeps its turn before a later batch with a name that may be the same.
#[test]
fn a_later_batch_never_passes_a_file_of_the_same_name() {
    let drops = |s: &str| match s {
        HASH_MANY => Does::Instead("sh -c \"$0\" | grep -v Zz".into()),
        _ => Does::Runs,
    };
    let Some(r) = rig("turns", Options::default(), drops) else {
        return;
    };
    let mut files = vec![("Zz".to_string(), b"first".to_vec())];
    files.extend((0..20).map(|i| (format!("f{i:02}"), vec![b'f'; i])));
    files.push(("zz".into(), b"second".to_vec()));
    files.extend((0..20).map(|i| (format!("zz{i:02}"), vec![b'z'; i])));
    write(&r.remote(), &files);
    if all(&r.remote()).len() < files.len() {
        eprintln!("SKIP: this disk takes Zz and zz for one name");
        return;
    }
    r.down();
    assert_eq!(r.done().files, files.len() as u64);
    same(&r.local(), &files);
    assert_eq!(r.times(PACK), 1, "the second batch gave way");
}

/// R2 S7: files on two devices: each is flushed before any file gets its name.
#[test]
fn every_device_is_flushed_before_the_names() {
    let dir = std::env::temp_dir().join(format!("mx-batch-devices-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("sub")).expect("mkdir");
    let members = |i: usize| Member {
        t: TransferRequest::Download {
            id: i as u64,
            remote: format!("/r/f{i}"),
            local_dir: if i.is_multiple_of(2) {
                dir.clone()
            } else {
                dir.join("sub")
            },
            answer: None,
            mode: Mode::Copy,
            folder: Some(1),
            existing: ExistingFolder::Merge,
        },
        rel: format!("f{i}"),
        size: 1,
        mtime: 1,
        mode: None,
    };
    let b = Batch {
        tree: 1,
        upload: false,
        root: "/r".into(),
        members: (0..6).map(members).collect(),
        ends: Ends::default(),
    };
    let control = Control::default();
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    rt.block_on(async {
        let mut disk = Disk::new(&control, &b);
        for i in 0..6 {
            disk.put(i, vec![b'x']).await;
        }
        disk.finish().await;
        for (i, p) in &mut disk.parts {
            // As if `sub` were another disk.
            p.device = (*i % 2) as u64;
        }
        let good: Vec<usize> = (0..6).collect();
        disk.flush_parts(&good).await;
        let placed = disk.place(&good).await;
        assert_eq!(placed.len(), 6);
        disk.flush_folders(&placed).await;
    });
    let log = control.flushes.0.lock().expect("lock").clone();
    let mut want = vec![Flush::Part; 6];
    want.extend(vec![Flush::Device; 2]);
    want.extend(vec![Flush::Placed; 6]);
    if cfg!(unix) {
        want.extend(vec![Flush::Folder; 2]);
        want.extend(vec![Flush::Device; 2]);
    }
    assert_eq!(log, want);
    let _ = std::fs::remove_dir_all(&dir);
}

/// R2 S7 (M3.2): a folder that somebody else made in the new one is never unpacked into.
#[test]
fn a_subfolder_somebody_else_made_is_never_in_a_batch() {
    let Some(r) = rig("theirs", Options::default(), runs) else {
        return;
    };
    let mut files: Vec<_> = (0..20).map(|i| (format!("f{i}"), vec![b'f'; i])).collect();
    files.extend((0..20).map(|i| (format!("sub/s{i}"), vec![b's'; i])));
    files.extend((0..20).map(|i| (format!("sub/deep/d{i}"), vec![b'd'; i])));
    write(&r.local(), &files);
    let made = r.files.control.before_mkdir.set(Box::new(|path| {
        if path.ends_with("/sub") {
            std::fs::create_dir(path).expect("theirs");
        }
    }));
    assert!(made.is_ok());
    r.up();
    assert_eq!(r.done().files, 60);
    same(&r.remote(), &files);
    assert_eq!((r.times(UNPACK), r.single()), (1, 40));
}

/// R2 S7: a cancel while the files are being moved into place.
#[test]
fn a_cancel_between_the_moves_counts_what_is_there() {
    let mut options = Options::default();
    options.fail.cancel = 70;
    let Some(r) = rig("cancel-moves", options, runs) else {
        return;
    };
    let files = tree(&r.local(), 400);
    r.up();
    let s = r.done();
    assert!(s.cancelled && s.files >= 70 && s.files < 400, "{s:?}");
    let there = all(&r.remote());
    assert_eq!(there.len() as u64, s.files, "{:?}", there.keys());
    for (rel, data) in &there {
        assert!(files.iter().any(|(n, d)| n == rel && d == data), "{rel}");
    }
    r.forgotten();
}

/// R2 S5: what an upload that broke off left behind is not copied along.
#[test]
fn a_left_over_temporary_folder_is_not_copied() {
    let Some(r) = rig("leftover", Options::default(), runs) else {
        return;
    };
    let files = tree(&r.remote(), 20);
    let name = ".tar.myxterm-0123456789abcdef01234567.part";
    assert!(crate::is_staging_name(name) && !crate::is_staging_name(".tar.myxterm-01.part"));
    write(&r.remote(), &[(format!("sub/{name}/0"), b"half".to_vec())]);
    r.down();
    let s = r.done();
    assert_eq!((s.files, s.failed), (20, 0), "{s:?}");
    assert!(s.errors.iter().any(|e| e.contains(name)), "{:?}", s.errors);
    same(&r.local(), &files);
}

#[test]
fn a_server_without_tar_or_channels_is_asked_only_so_often() {
    let none = |s: &str| match s {
        PROBE => Does::Instead("PATH=/nowhere; eval \"$0\"".into()),
        _ => Does::Runs,
    };
    let Some(r) = rig("notar", Options::default(), none) else {
        return;
    };
    let files = tree(&r.remote(), 40);
    for _ in 0..2 {
        r.down();
        assert_eq!(r.done().files, 40);
        same(&r.local(), &files);
        std::fs::remove_dir_all(r.local()).expect("again");
    }
    assert_eq!((r.times(PROBE), r.times(PACK)), (1, 0));

    let Some(r) = rig("nochannel", Options::default(), |_| Does::Refuses) else {
        return;
    };
    tree(&r.remote(), 20);
    for _ in 0..5 {
        r.down();
        assert_eq!(r.done().files, 20);
        std::fs::remove_dir_all(r.local()).expect("again");
    }
    assert_eq!(r.times(PROBE), 3);
}

/// A move removes its sources one by one, each after its own check: file by file.
#[test]
fn a_move_never_goes_in_a_batch() {
    let Some(r) = rig("move", Options::default(), runs) else {
        return;
    };
    let files = tree(&r.remote(), 40);
    let remote = r.remote().display().to_string();
    r.files
        .download_batch_as(vec![remote], r.dir.join("local"), Mode::Move);
    assert_eq!(r.done().files, 40);
    same(&r.local(), &files);
    assert!(!r.remote().exists());
    assert_eq!(r.times(PROBE), 0);
}

#[test]
fn jobs_run_side_by_side_and_answer_in_order() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime");
    rt.block_on(async {
        let most = Cell::new((0, 0));
        let out = each(
            4,
            (0..50u64).map(|i| {
                let most = &most;
                async move {
                    let now = most.get().0 + 1;
                    most.set((now, most.get().1.max(now)));
                    tokio::time::sleep(Duration::from_millis(i * 7 % 5)).await;
                    most.set((most.get().0 - 1, most.get().1));
                    i
                }
            }),
        )
        .await;
        assert_eq!(out, (0..50).collect::<Vec<_>>());
        assert_eq!(most.get(), (0, 4));
        assert!(
            each(4, std::iter::empty::<std::future::Ready<()>>())
                .await
                .is_empty()
        );
    });
}

/// BUG-248: a cut connection left the temporary folder on the server, and nothing removed it later.
#[test]
fn what_couldnt_be_removed_goes_with_the_next_connection() {
    let foreign = |s: &str| match s {
        // Somebody's file in the folder: it can't be removed then.
        UNPACK => Does::Instead(
            "IFS= read -r d; IFS= read -r m; cd -- \"$d\"; echo x > notes; echo y > 3; exit 1"
                .into(),
        ),
        _ => Does::Runs,
    };
    let Some(r) = rig("stranded", Options::default(), foreign) else {
        return;
    };
    let kept = Arc::new(Kept::default());
    r.files.set_kept(kept.clone());
    let files = tree(&r.local(), 40);
    r.up();
    assert_eq!(r.done().files, 40);
    let left = || -> Vec<PathBuf> {
        (std::fs::read_dir(r.remote()).expect("list"))
            .map(|e| e.expect("entry").path())
            .filter(|p| is_staging_name(&p.file_name().expect("name").to_string_lossy()))
            .collect()
    };
    let folders = left();
    assert!(!folders.is_empty(), "it stays, with the stranger's file");
    let part = r.remote().join(part_name("a.txt"));
    std::fs::write(&part, "half").expect("write");
    kept.strand(Stranded {
        path: part.display().to_string(),
        owner: None,
        what: Rest::File,
    });
    // One that is there with files of the batch, and one with a file that is no part of it.
    for f in &folders {
        std::fs::remove_file(f.join("notes")).expect("remove");
        std::fs::write(f.join("0"), "").expect("write");
    }
    let stranger = &folders[0];
    std::fs::write(stranger.join("notes"), "mine").expect("write");
    let connect = |tag: &str| {
        let (tx, rx) = channel();
        let again = Files::spawn(
            Transport::Channels(r.server.clone()),
            tag.into(),
            Options::default(),
            move |e| {
                let _ = tx.send(e);
            },
        );
        again.set_kept(kept.clone());
        (again, rx)
    };
    let gone = |all: &dyn Fn() -> bool| {
        for _ in 0..200 {
            if all() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("still there: {:?}", left());
    };
    let first = connect("again");
    gone(&|| !part.exists() && left().len() == 1 && kept.len_stranded() == 1);
    assert_eq!(
        std::fs::read(stranger.join("notes")).expect("read"),
        b"mine",
        "never somebody else's file"
    );
    drop(first);
    std::fs::remove_file(stranger.join("notes")).expect("remove");
    let _second = connect("third");
    gone(&|| left().is_empty() && kept.len_stranded() == 0);
    same(&r.remote(), &files);
}
