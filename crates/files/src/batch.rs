//! Many small files of a folder transfer as one `tar` stream (XFER-106, docs/design/TAR_STREAM.md).
//!
//! The walk ([`tree`]) stays what it is and decides what is copied. A batch only carries the bytes of files whose
//! target needs no question; the archive's own words are never used for a path: a name in it is looked up among the
//! files that were asked for, everything else is read past. Each file is still written under a temporary name,
//! checked, made durable and moved onto a free name without replacing anything. Whatever isn't perfect goes back as
//! [`Outcome::Untouched`] and is copied file by file, the way it always was.
//!
//! The commands are constants (ADR-0006): the folder and the names travel on stdin. Nothing is sent before the script
//! has said that it is really running.

use super::*;
use crate::remote::{DirEntry, DirList};
use crate::scp::Opener;
use crate::tar::{self, BLOCK, Broken};
use std::cell::Cell;
use std::collections::HashSet;
use std::future::Future;
use std::task::Poll;
use tokio::io::{AsyncBufReadExt, BufReader};

/// Bigger files gain nothing.
pub(super) const MAX_FILE: u64 = 1024 * 1024;
pub(super) const MAX_FILES: usize = 1000;
pub(super) const MAX_BYTES: u64 = 32 * 1024 * 1024;
/// Fewer go file by file: a batch costs some twenty round trips of its own.
pub(super) const MIN_FILES: usize = 16;

/// `$((6*7))`: a device that only echoes the command line doesn't say these words.
const PROBE: &str = "command -v tar >/dev/null && echo myxterm-$((6*7))-tar";
const PROBED: &[u8] = b"myxterm-42-tar\n";
/// Reads the folder, then the names (`./…`), and writes the archive after a line that says it began. The line after
/// the archive comes only if `tar` ended with status 0 and said nothing: a file that got shorter, or couldn't be read,
/// is filled up with zeros (GNU: a warning and status 1), or the archive ends there (busybox: status 1).
const PACK: &str = "export TAR_OPTIONS= COPYFILE_DISABLE=1 LC_ALL=C; IFS= read -r d && cd -- \"$d\" && echo myxterm-$((6*7))-go && exec 3>&1 && s=$({ tar -cf - -T - >&3; echo rc=$?; } 2>&1) && test \"$s\" = rc=0 && echo myxterm-$((6*7))-good";
/// Reads the staging folder and the name of a file that only this transfer knows is in it, then the archive.
const UNPACK: &str = "export TAR_OPTIONS= LC_ALL=C; IFS= read -r d && IFS= read -r m && cd -- \"$d\" && test -f \"./$m\" && echo myxterm-$((6*7))-go && tar -xpof - && echo myxterm-$((6*7))-done";
/// Reads the folder, then names with a NUL after each. The empty line ends a greeting that had no end of its own.
const HASH_MANY: &str = "export LC_ALL=C; IFS= read -r d && cd -- \"$d\" || exit 1; echo; if command -v sha256sum >/dev/null; then exec xargs -0 sha256sum --; elif command -v shasum >/dev/null; then exec xargs -0 shasum -a 256 --; else echo myxterm-$((6*7))-none; fi";
const GO: &[u8] = b"myxterm-42-go\n";
const GOOD: &[u8] = b"myxterm-42-good\n";
const UNPACKED: &[u8] = b"myxterm-42-done\n";
const NO_TOOL: &str = "myxterm-42-none";

/// What a server may say (a greeting) before the script does.
const NOISE: u64 = 64 * 1024;
/// So long it may take to say anything.
const PROBE_LIMIT: Duration = Duration::from_secs(20);
/// Requests at once. Those that make a file durable hold it open: servers allow at least some hundred.
pub(super) const WIDE: usize = 64;
/// So much goes to the disk in one go.
const GROUP_BYTES: usize = 4 * 1024 * 1024;
const GROUP_FILES: usize = 64;

/// One file of a batch, as it was when the batch was put together.
pub(super) struct Member {
    pub t: TransferRequest,
    /// Its path below the folder that is copied.
    pub rel: String,
    pub size: u64,
    pub mtime: u32,
    pub mode: Option<u32>,
}

impl Member {
    fn seen(&self) -> Seen {
        Seen::new(self.size, Some(self.mtime))
    }
}

/// Both sides' names of a batch's files, as [`TransferRequest::ends`].
#[derive(Default)]
pub(super) struct Ends {
    local: HashSet<String>,
    remote: HashSet<String>,
}

impl Ends {
    pub fn add(&mut self, (local, remote): (String, String)) {
        self.local.insert(local);
        self.remote.insert(remote);
    }

    pub fn touch(&self, (local, remote): &(String, String)) -> bool {
        self.local.contains(local) || self.remote.contains(remote)
    }
}

pub(super) struct Batch {
    /// The folder transfer.
    pub tree: u64,
    pub upload: bool,
    /// The remote folder the paths are below; of an upload it was made by this transfer.
    pub root: String,
    pub members: Vec<Member>,
    pub ends: Ends,
}

pub(super) enum Outcome {
    Done(Done),
    /// Nothing was written under its name: it may go file by file.
    Untouched,
    /// The same, because transfers were paused: it goes in a batch again.
    Again,
    Failed(Stop),
}

/// What a batch learned about the server's `tar`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tar {
    Works,
    /// No free channel just now.
    Refused,
    /// It ran and brought little or nothing.
    Failed,
    /// The batch was stopped before anything could be told.
    Unknown,
    /// Not there, not a shell, or not to be trusted.
    Unusable,
}

pub(super) struct Ended {
    pub tree: u64,
    pub upload: bool,
    pub root: String,
    pub files: Vec<(Member, Outcome)>,
    pub tar: Tar,
    /// The server has shown that it has a shell with `tar`.
    pub probed: bool,
    pub note: Option<String>,
}

/// Why the stream of a batch ended early.
#[derive(Debug)]
enum Cut {
    Cancelled,
    /// No channel.
    Refused,
    /// The connection, the command or the disk; what arrived whole may still be good.
    Io,
    /// The archive makes no sense.
    Broken,
}

impl From<std::io::Error> for Cut {
    fn from(_: std::io::Error) -> Cut {
        Cut::Io
    }
}

impl From<Broken> for Cut {
    fn from(_: Broken) -> Cut {
        Cut::Broken
    }
}

fn command(script: &str) -> String {
    format!("sh -c '{script}'")
}

/// Whether a path can be one line of a list: no control characters (they are never sent), no backslash, which `tar`
/// takes for an escape, and no blank at the end, which by its manual GNU `tar` may cut off.
pub(super) fn plain(path: &str) -> bool {
    !path.contains(|c: char| c.is_control() || c == '\\') && !path.ends_with(' ')
}

/// Runs a batch. Every file has an outcome in the end, and nothing of it is left under a temporary name (or the note
/// says so).
pub(super) async fn run<F: RemoteFs>(ctx: Ctx<'_, F>, b: Batch, probed: bool) -> Ended {
    let _transferring = Transferring::start(ctx.fs);
    // The batch leads the folder's progress like any other file of it.
    let key = b.members.first().map(|m| (b.tree, m.t.id()));
    if let (Some(key), Ok(mut c)) = (key, ctx.control.copying.lock()) {
        c.insert(key);
    }
    let mut run = Run {
        ctx,
        b: &b,
        key,
        out: b.members.iter().map(|_| None).collect(),
        moved: Cell::new(tokio::time::Instant::now()),
        held: Cell::new(false),
        left: Cell::new(NOISE),
        probed,
        note: None,
    };
    let tar = match run.go().await {
        Ok(tar) => tar,
        Err(Cut::Cancelled) => Tar::Unknown,
        Err(Cut::Refused) => Tar::Refused,
        Err(Cut::Io) => Tar::Failed,
        Err(Cut::Broken) => Tar::Unusable,
    };
    let (out, note, probed) = (run.out, run.note, run.probed);
    if let (Some(key), Ok(mut c)) = (key, ctx.control.copying.lock()) {
        c.remove(&key);
    }
    let stopped = ctx.control.stopped(b.tree);
    let files = (b.members.into_iter().zip(out))
        .map(|(m, o)| match o {
            Some(Outcome::Untouched | Outcome::Again) | None if stopped => {
                (m, Outcome::Failed(Stop::Cancelled))
            }
            o => (m, o.unwrap_or(Outcome::Untouched)),
        })
        .collect();
    Ended {
        tree: b.tree,
        upload: b.upload,
        root: b.root,
        files,
        tar,
        probed,
        note,
    }
}

struct Run<'a, F> {
    ctx: Ctx<'a, F>,
    b: &'a Batch,
    key: Option<(u64, u64)>,
    out: Vec<Option<Outcome>>,
    /// When bytes last moved.
    moved: Cell<tokio::time::Instant>,
    /// Transfers are paused: standing still is right.
    held: Cell<bool>,
    /// Bytes the server may still send.
    left: Cell<u64>,
    probed: bool,
    note: Option<String>,
}

/// The reading side of a command: notes that bytes moved and ends when the server sends more than it may.
struct Heard<'r, R> {
    io: R,
    moved: &'r Cell<tokio::time::Instant>,
    left: &'r Cell<u64>,
}

impl<R: tokio::io::AsyncRead + Unpin> tokio::io::AsyncRead for Heard<'_, R> {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.left.get() == 0 {
            return Poll::Ready(Err(std::io::Error::other(
                "the server sent more than was asked for",
            )));
        }
        let before = buf.filled().len();
        let polled = std::pin::Pin::new(&mut self.io).poll_read(cx, buf);
        let n = buf.filled().len().saturating_sub(before) as u64;
        if n > 0 {
            self.moved.set(tokio::time::Instant::now());
            self.left.set(self.left.get().saturating_sub(n));
        }
        polled
    }
}

/// Reads past everything up to a line that ends with `line`.
async fn wait_for<R: tokio::io::AsyncRead + Unpin>(
    rd: &mut BufReader<R>,
    line: &[u8],
) -> std::io::Result<()> {
    let mut said = Vec::new();
    loop {
        said.clear();
        // Bounded by what the server may send.
        if rd.read_until(b'\n', &mut said).await? == 0 {
            return Err(std::io::Error::other("the command ended early"));
        }
        if said.ends_with(line) {
            return Ok(());
        }
    }
}

/// Runs jobs with at most `wide` at once; the results are in the order of the jobs.
pub(super) async fn each<T, Fut: Future<Output = T>>(
    wide: usize,
    jobs: impl IntoIterator<Item = Fut>,
) -> Vec<T> {
    let mut jobs = jobs.into_iter().enumerate();
    let mut running = Vec::with_capacity(wide);
    let mut out: Vec<Option<T>> = Vec::new();
    std::future::poll_fn(move |cx| {
        loop {
            while running.len() < wide
                && let Some((i, job)) = jobs.next()
            {
                out.push(None);
                running.push((i, Box::pin(job)));
            }
            let before = running.len();
            running.retain_mut(|(i, job)| match job.as_mut().poll(cx) {
                Poll::Ready(v) => {
                    out[*i] = Some(v);
                    false
                }
                Poll::Pending => true,
            });
            if running.is_empty() && before < wide {
                return Poll::Ready(std::mem::take(&mut out).into_iter().flatten().collect());
            }
            if running.len() == before {
                return Poll::Pending;
            }
        }
    })
    .await
}

fn sha256(data: &[u8]) -> String {
    use sha2::Digest;
    hex(&sha2::Sha256::digest(data))
}

impl<F: RemoteFs> Run<'_, F> {
    fn stopped(&self) -> bool {
        self.ctx.control.stopped(self.b.tree)
    }

    fn check(&self) -> Result<(), Cut> {
        if self.stopped() {
            Err(Cut::Cancelled)
        } else {
            Ok(())
        }
    }

    async fn go(&mut self) -> Result<Tar, Cut> {
        self.check()?;
        if !self.probed && !self.probe().await? {
            return Ok(Tar::Unusable);
        }
        self.probed = true;
        if self.b.upload {
            self.upload().await
        } else {
            self.download().await
        }
    }

    /// What the outcomes tell about the server.
    fn learned(&self) -> Tar {
        let over = |o: &&Option<Outcome>| matches!(o, Some(Outcome::Done(_) | Outcome::Failed(_)));
        let over = self.out.iter().filter(over).count();
        if self.stopped() {
            Tar::Unknown
        } else if over * 2 < self.out.len() {
            // The bytes went twice: that must not go on for a whole connection.
            Tar::Failed
        } else {
            Tar::Works
        }
    }

    async fn open(&self, script: &str) -> Result<Box<dyn SftpIo>, Cut> {
        let commands = self.ctx.fs.commands().ok_or(Cut::Refused)?;
        self.moved.set(tokio::time::Instant::now());
        self.left.set(NOISE);
        self.watch(async { (commands.open(command(script)).await).map_err(|_| Cut::Refused) })
            .await
    }

    /// Waits for a step of a stream: its end, a cancel, or no byte moving for the stall limit.
    async fn watch<T>(&self, step: impl Future<Output = Result<T, Cut>>) -> Result<T, Cut> {
        let limit = self.ctx.control.stall();
        let still = async {
            loop {
                let quiet = if self.held.get() {
                    Duration::ZERO
                } else {
                    self.moved.get().elapsed()
                };
                if quiet >= limit {
                    return;
                }
                tokio::time::sleep(limit - quiet).await;
            }
        };
        tokio::select! {
            r = step => r,
            () = until_stopped(self.ctx.control, self.b.tree) => Err(Cut::Cancelled),
            () = still => Err(Cut::Io),
        }
    }

    /// Whether there is a shell that finds `tar`. Nothing about any file is sent.
    async fn probe(&self) -> Result<bool, Cut> {
        let io = self.open(PROBE).await?;
        let (rd, mut wr) = tokio::io::split(io);
        let said = self.watch(async {
            let _ = wr.shutdown().await;
            let mut said = Vec::new();
            rd.take(NOISE).read_to_end(&mut said).await?;
            Ok(said)
        });
        match tokio::time::timeout(PROBE_LIMIT, said).await {
            Ok(Ok(said)) => Ok(said
                .split_inclusive(|b| *b == b'\n')
                .any(|l| l.ends_with(PROBED))),
            Ok(Err(Cut::Cancelled)) => Err(Cut::Cancelled),
            Ok(Err(_)) => Ok(false),
            // A slow login script is no answer yet: asked again a few times.
            Err(_) => Err(Cut::Refused),
        }
    }

    fn progress(&self, last: &Cell<Option<std::time::Instant>>, i: usize, done: u64, total: u64) {
        if last
            .get()
            .is_some_and(|at| at.elapsed() < Duration::from_millis(200))
        {
            return;
        }
        last.set(Some(std::time::Instant::now()));
        let leads = self.key.is_some_and(|key| {
            (self.ctx.control.copying.lock())
                .is_ok_and(|c| c.range((key.0, 0)..).next() == Some(&key))
        });
        if leads {
            (self.ctx.notify)(Event::TransferProgress {
                id: self.b.tree,
                name: self.b.members[i].t.name(),
                done,
                total,
            });
        }
    }

    /// The server's SHA-256 of files below `root`, by name. A name that isn't in it wasn't checked; `Err` = the server
    /// has no tool for it.
    async fn hashes(
        &self,
        root: &str,
        names: &[String],
    ) -> Result<Result<HashMap<String, String>, String>, Cut> {
        let io = match self.open(HASH_MANY).await {
            Ok(io) => io,
            Err(Cut::Cancelled) => return Err(Cut::Cancelled),
            Err(_) => return Ok(Ok(HashMap::new())),
        };
        let size: usize = names.iter().map(|n| n.len() + 80).sum();
        self.left.set(NOISE + size as u64);
        let (rd, mut wr) = tokio::io::split(io);
        let mut rd = Heard {
            io: rd,
            moved: &self.moved,
            left: &self.left,
        };
        let mut said = Vec::new();
        // The tool reads all files before it may say anything: as long as one file of that size could take.
        let bytes = self.b.members.iter().map(|m| m.size).sum();
        let work = async {
            let send = async {
                let mut list = format!("{root}\n").into_bytes();
                for n in names {
                    list.extend_from_slice(n.as_bytes());
                    list.push(0);
                }
                let _ = wr.write_all(&list).await;
                let _ = wr.shutdown().await;
            };
            let _ = tokio::join!(send, rd.read_to_end(&mut said));
        };
        tokio::select! {
            () = work => {}
            () = until_stopped(self.ctx.control, self.b.tree) => return Err(Cut::Cancelled),
            () = tokio::time::sleep(hash_limit(bytes)) => {}
        }
        let said = String::from_utf8_lossy(&said);
        if said.lines().any(|l| l.ends_with(NO_TOOL)) {
            return Ok(Err("the server has neither sha256sum nor shasum".into()));
        }
        Ok(Ok(parse_hashes(&said)))
    }

    /// What was checked of file `name`, whose bytes here have the hash `ours`. `None`: not enough, copy it alone.
    fn verdict(
        ours: &str,
        name: &str,
        theirs: &Option<Result<HashMap<String, String>, String>>,
    ) -> Option<Verified> {
        match theirs {
            None => Some(Verified::Size {
                checksum_unavailable: None,
            }),
            Some(Err(why)) => Some(Verified::Size {
                checksum_unavailable: Some(why.clone()),
            }),
            Some(Ok(all)) => (all.get(name)? == ours).then(|| Verified::Sha256(ours.to_owned())),
        }
    }

    /// Whether SFTP shows the same bytes as the command did: they may not see the same file system.
    async fn sample(&self, path: &str, size: u64, ours: &str) -> bool {
        let read = async {
            let file = self.ctx.fs.open_read(path).await.ok()?;
            let mut data = Vec::new();
            file.take(size + 1).read_to_end(&mut data).await.ok()?;
            Some(sha256(&data) == ours)
        };
        let limit = self.ctx.control.stall();
        matches!(tokio::time::timeout(limit, read).await, Ok(Some(true)))
    }

    // ---- From the server ----

    async fn download(&mut self) -> Result<Tar, Cut> {
        let mut disk = Disk::new(self.ctx.control, self.b);
        let received = self.receive(&mut disk).await;
        // Whatever happened, the writes under way end and are known.
        disk.finish().await;
        let tar = match received {
            Ok(true) => self.settle(&mut disk).await,
            // Paused: without the archive's end nothing that arrived is good. It is asked for again afterwards.
            Ok(false) => {
                self.out.fill_with(|| Some(Outcome::Again));
                Ok(Tar::Unknown)
            }
            Err(e) => Err(e),
        };
        disk.clear().await;
        tar
    }

    /// Reads the archive. `Ok(true)`: up to its end, and `tar` is content with it. `Ok(false)`: transfers were paused.
    async fn receive(&self, disk: &mut Disk<'_>) -> Result<bool, Cut> {
        let b = self.b;
        let (rd, mut wr) = tokio::io::split(self.open(PACK).await?);
        let mut rd = BufReader::with_capacity(
            CHUNK,
            Heard {
                io: rd,
                moved: &self.moved,
                left: &self.left,
            },
        );
        self.watch(async {
            wr.write_all(format!("{}\n", b.root).as_bytes()).await?;
            wr.flush().await?;
            let began = tokio::time::timeout(PROBE_LIMIT, wait_for(&mut rd, GO));
            began.await.map_err(|_| Cut::Io)??;
            Ok(())
        })
        .await?;
        self.left.set(budget(&b.members));
        let send = async {
            // A command that ended early is seen on the other side.
            for m in b.members.chunks(256) {
                let list: String = m.iter().map(|m| format!("./{}\n", m.rel)).collect();
                if wr.write_all(list.as_bytes()).await.is_err() {
                    return;
                }
                self.moved.set(tokio::time::Instant::now());
            }
            let _ = wr.shutdown().await;
        };
        let receive = self.unpack(&mut rd, disk);
        self.watch(async {
            tokio::pin!(send, receive);
            let mut sent = false;
            loop {
                tokio::select! {
                    r = &mut receive => return r,
                    () = &mut send, if !sent => sent = true,
                }
            }
        })
        .await
    }

    async fn unpack<R: tokio::io::AsyncRead + Unpin>(
        &self,
        rd: &mut BufReader<R>,
        disk: &mut Disk<'_>,
    ) -> Result<bool, Cut> {
        let members = &self.b.members;
        let total = members.iter().map(|m| m.size).sum();
        let mut wanted: HashMap<&[u8], usize> = (members.iter().enumerate())
            .map(|(i, m)| (m.rel.as_bytes(), i))
            .collect();
        let mut next = Next::default();
        let mut done = 0;
        let last = Cell::new(None);
        let mut block = [0u8; BLOCK];
        loop {
            if self.ctx.control.paused() {
                return Ok(false);
            }
            rd.read_exact(&mut block).await?;
            let Some(head) = tar::head(&block)? else {
                // `tar` may be wrong about any of the files until it has said that it isn't.
                return ending(rd).await.map(|()| true);
            };
            match head.kind {
                tar::Kind::LongName | tar::Kind::Pax | tar::Kind::Ignored => {
                    next.extras += 1;
                    if next.extras > 3 {
                        return Err(Cut::Broken);
                    }
                    if head.kind == tar::Kind::Ignored || head.size > tar::MAX_EXTRA {
                        // Too long to be kept: whatever comes next isn't known well enough.
                        next.vague |= head.kind != tar::Kind::Ignored;
                        skip(rd, tar::padded(head.size)?).await?;
                        continue;
                    }
                    let data = data(rd, head.size).await?;
                    if head.kind == tar::Kind::Pax {
                        next.pax = tar::pax(&data)?;
                    } else {
                        next.long = Some(data);
                    }
                    continue;
                }
                // Links, folders, devices: never made. A second name of a file has no data and goes alone.
                tar::Kind::HardLink | tar::Kind::NoData => {}
                tar::Kind::File => {
                    let size = next.pax.size.unwrap_or(head.size);
                    let name = (next.pax.path.take())
                        .or_else(|| next.long.take())
                        .unwrap_or(head.name);
                    let name = name.split(|b| *b == 0).next().unwrap_or(&[]);
                    let name = name.strip_prefix(b"./").unwrap_or(name);
                    let known = !next.vague && !next.pax.sparse;
                    if let Some(i) = wanted.remove(name).filter(|_| known) {
                        if members[i].size != size {
                            // Somebody writes in this folder.
                            return Err(Cut::Io);
                        }
                        disk.put(i, data(rd, size).await?).await;
                        done += size;
                        self.progress(&last, i, done, total);
                    } else {
                        skip(rd, tar::padded(size)?).await?;
                    }
                }
            }
            next = Next::default();
        }
    }

    /// Checks what arrived and moves it into place.
    async fn settle(&mut self, disk: &mut Disk<'_>) -> Result<Tar, Cut> {
        self.check()?;
        let b = self.b;
        let fs = self.ctx.fs;
        // The file must not have changed on the server while it was read.
        let run = &*self;
        let look = |i: usize| async move {
            if run.stopped() {
                return false;
            }
            let TransferRequest::Download { remote, .. } = &b.members[i].t else {
                return false;
            };
            let now = fs.lstat(remote).await;
            now.is_ok_and(|m| m.is_regular() && m.seen() == b.members[i].seen())
        };
        let mut good: Vec<usize> = disk.parts.keys().copied().collect();
        good.sort_unstable();
        let same = each(WIDE, good.iter().map(|i| look(*i))).await;
        self.check()?;
        if good.is_empty() || same.contains(&false) {
            return Ok(Tar::Failed);
        }
        if let Some(probe) = pick(&good, &b.members)
            && let TransferRequest::Download { remote, .. } = &b.members[probe].t
            && !self
                .sample(remote, b.members[probe].size, &disk.parts[&probe].sha)
                .await
        {
            self.check()?;
            return Ok(Tar::Unusable);
        }
        let theirs = if self.ctx.control.checksum.load(Ordering::Relaxed) {
            let names: Vec<String> = (good.iter())
                .map(|i| format!("./{}", b.members[*i].rel))
                .collect();
            Some(self.hashes(&b.root, &names).await?)
        } else {
            None
        };
        // bsdtar fills up a file that got shorter without a word and ends with status 0. Zeros at the end that no
        // checksum of the server vouches for may be such a filling: that file goes alone.
        let vouched = matches!(theirs, Some(Ok(_)));
        let mut verified: HashMap<usize, Verified> = (good.iter())
            .filter(|i| vouched || !disk.parts[i].zero_end)
            .filter_map(|i| {
                let name = format!("./{}", b.members[*i].rel);
                Some((*i, Self::verdict(&disk.parts[i].sha, &name, &theirs)?))
            })
            .collect();
        good.retain(|i| verified.contains_key(i));
        disk.flush_parts(&good).await;
        let mut placed: Vec<(usize, Part)> = Vec::new();
        for group in good.chunks(GROUP_FILES) {
            // A commit that began is waited for: what is on disk is what is counted.
            if self.stopped() {
                break;
            }
            let _turn = self.ctx.control.turn(false).await;
            placed.extend(disk.place(group).await);
        }
        for (i, part) in &placed {
            if let TransferRequest::Download { id, remote, .. } = &b.members[*i].t {
                self.ctx.control.note_saved(*id, &part.to, remote).await;
            }
        }
        disk.flush_folders(&placed).await;
        for (i, part) in placed {
            if let Some(verified) = verified.remove(&i) {
                self.out[i] = Some(Outcome::Done(self.done(
                    i,
                    part.to.display().to_string(),
                    verified,
                    Commit::Local,
                )));
            }
        }
        Ok(self.learned())
    }

    fn done(&self, i: usize, at: String, verified: Verified, commit: Commit) -> Done {
        let m = &self.b.members[i];
        Done {
            at,
            bytes: m.size,
            verified,
            commit,
            source: m.seen(),
            edit: None,
            continued: None,
            changed: false,
            kept_private: false,
        }
    }

    // ---- To the server ----

    async fn upload(&mut self) -> Result<Tar, Cut> {
        let Some(staging) = self.staging().await else {
            self.check()?;
            return Ok(Tar::Failed);
        };
        let tar = self.fill(&staging).await;
        if let Some(note) = self.clear(&staging).await {
            self.note = Some(note);
        }
        tar
    }

    /// A folder of this batch alone in the folder that this transfer made, with a file in it whose name nobody else
    /// knows.
    async fn staging(&self) -> Option<Staging> {
        let fs = self.ctx.fs;
        let name = format!(".tar.myxterm-{}{PART_SUFFIX}", random_tag());
        let path = join_remote(&self.b.root, &name)?;
        let owner = fs.lstat(&self.b.root).await.ok()?.uid;
        // Fails when anything has the name.
        fs.mkdir(&path).await.ok()?;
        let mut s = Staging {
            path,
            marker: random_tag(),
            owner,
            mode: 0,
        };
        let made = async {
            let mode = fs.lstat(&s.path).await.ok()?.permissions?;
            // The setgid bit decides which group the files get: it stays.
            fs.set_mode(&s.path, (mode & 0o7000) | 0o700).await.ok()?;
            let mut f = fs.create_temp(&s.file(&s.marker), None).await.ok()?;
            f.shutdown().await.ok()?;
            Some(fs.lstat(&s.file(&s.marker)).await.ok()?.permissions? & 0o777)
        };
        let mode = made.await;
        s.mode = mode.unwrap_or_default();
        if mode.is_none() || !self.private(&s).await {
            let _ = self.clear(&s).await;
            return None;
        }
        Some(s)
    }

    /// The staging folder is a real folder, ours and closed to everybody else.
    async fn private(&self, s: &Staging) -> bool {
        self.ctx.fs.lstat(&s.path).await.is_ok_and(|m| {
            m.is_dir()
                && !m.is_symlink()
                && m.permissions.is_some_and(|p| p & 0o077 == 0)
                && m.uid == s.owner
        })
    }

    async fn fill(&mut self, s: &Staging) -> Result<Tar, Cut> {
        let b = self.b;
        let fs = self.ctx.fs;
        let sent = self.send(s).await?;
        self.check()?;
        // What is there now, by the server's own list.
        let there: HashMap<String, Meta> = (fs.list(&s.path).await)
            .map_err(|_| Cut::Io)?
            .entries
            .into_iter()
            .map(|e| (e.name, e.meta))
            .collect();
        let mut good: Vec<usize> = (0..b.members.len())
            .filter(|i| {
                let m = &b.members[*i];
                sent.contains_key(i)
                    && there.get(&i.to_string()).is_some_and(|t| {
                        t.is_regular()
                            && t.size == Some(m.size)
                            && t.mtime.is_some_and(|t| t.abs_diff(m.mtime) <= 2)
                            && (t.permissions)
                                .is_some_and(|p| p & 0o777 == m.mode.unwrap_or(s.mode))
                    })
            })
            .collect();
        if good.is_empty() {
            return Ok(Tar::Failed);
        }
        if let Some(probe) = pick(&good, &b.members)
            && !self
                .sample(
                    &s.file(&probe.to_string()),
                    b.members[probe].size,
                    &sent[&probe],
                )
                .await
        {
            self.check()?;
            return Ok(Tar::Unusable);
        }
        let theirs = if self.ctx.control.checksum.load(Ordering::Relaxed) {
            let names: Vec<String> = good.iter().map(|i| format!("./{i}")).collect();
            Some(self.hashes(&s.path, &names).await?)
        } else {
            None
        };
        let mut verified: HashMap<usize, Verified> = (good.iter())
            .filter_map(|i| {
                let v = Self::verdict(&sent[i], &format!("./{i}"), &theirs)?;
                Some((*i, v.by_name()))
            })
            .collect();
        good.retain(|i| verified.contains_key(i));
        let run = &*self;
        let durable = each(
            WIDE,
            good.iter().map(|i| {
                let path = s.file(&i.to_string());
                async move { !run.stopped() && fs.sync(&path).await.is_ok() }
            }),
        )
        .await;
        let mut durable = durable.into_iter();
        good.retain(|_| durable.next() == Some(true));
        self.check()?;
        if !self.private(s).await {
            return Ok(Tar::Unusable);
        }
        let _turn = self.ctx.control.turn(false).await;
        let ends = each(
            WIDE,
            good.iter().map(|i| {
                let from = s.file(&i.to_string());
                async move {
                    // A commit that began is waited for.
                    if run.stopped() {
                        return None;
                    }
                    let TransferRequest::Upload {
                        local, remote_dir, ..
                    } = &b.members[*i].t
                    else {
                        return None;
                    };
                    let name = local.file_name()?.to_str()?;
                    let to = join_remote(remote_dir, name)?;
                    Some((place(&run.ctx, &from, &to, &b.members[*i]).await, to))
                }
            }),
        )
        .await;
        for (i, end) in good.iter().zip(ends) {
            self.out[*i] = match (end, verified.remove(i)) {
                (Some((Placed::As(commit), to)), Some(v)) => {
                    Some(Outcome::Done(self.done(*i, to, v, commit)))
                }
                (Some((Placed::Unknown, target)), _) => Some(Outcome::Failed(Stop::Unknown {
                    message: format!(
                        "the server's answer to moving it into place was lost; look at {target}"
                    ),
                    target,
                })),
                _ => None,
            };
        }
        Ok(self.learned())
    }

    /// Sends the files; their hashes. Files that are no longer what the batch was made of are left out.
    async fn send(&self, s: &Staging) -> Result<HashMap<usize, String>, Cut> {
        let b = self.b;
        let (rd, mut wr) = tokio::io::split(self.open(UNPACK).await?);
        let mut rd = BufReader::new(Heard {
            io: rd,
            moved: &self.moved,
            left: &self.left,
        });
        self.watch(async {
            wr.write_all(format!("{}\n{}\n", s.path, s.marker).as_bytes())
                .await?;
            wr.flush().await?;
            let began = tokio::time::timeout(PROBE_LIMIT, wait_for(&mut rd, GO));
            began.await.map_err(|_| Cut::Io)??;
            Ok(())
        })
        .await?;
        let total = b.members.iter().map(|m| m.size).sum();
        let send = async {
            let mut sent = HashMap::with_capacity(b.members.len());
            let mut done = 0;
            let last = Cell::new(None);
            for group in groups(&b.members) {
                self.held.set(true);
                self.ctx.control.hold(b.tree).await;
                self.held.set(false);
                self.moved.set(tokio::time::Instant::now());
                let files: Vec<_> = (b.members[group.clone()].iter())
                    .map(|m| match &m.t {
                        TransferRequest::Upload { local, .. } => (local.clone(), m.seen()),
                        _ => (PathBuf::new(), m.seen()),
                    })
                    .collect();
                let read = tokio::task::spawn_blocking(move || {
                    files.iter().map(|(p, seen)| whole(p, *seen)).collect()
                });
                let read: Vec<Option<(Vec<u8>, String)>> = read.await.map_err(|_| Cut::Io)?;
                for (i, file) in group.zip(read) {
                    let Some((data, sha)) = file else { continue };
                    let m = &b.members[i];
                    let head = tar::write_head(i as u32, m.size, m.mode.unwrap_or(s.mode), m.mtime);
                    self.put(&mut wr, &head).await?;
                    self.put(&mut wr, &data).await?;
                    let end = (tar::padded(m.size)? - m.size) as usize;
                    self.put(&mut wr, &[0; BLOCK][..end]).await?;
                    sent.insert(i, sha);
                    done += m.size;
                    self.progress(&last, i, done, total);
                }
            }
            self.put(&mut wr, &[0; 2 * BLOCK]).await?;
            wr.shutdown().await?;
            Ok::<_, Cut>(sent)
        };
        self.watch(async {
            // A command that gives up says nothing more; then nobody waits for the rest to be sent.
            let (sent, ()) =
                tokio::try_join!(send, async { Ok(wait_for(&mut rd, UNPACKED).await?) })?;
            Ok(sent)
        })
        .await
    }

    async fn put(&self, wr: &mut (impl AsyncWriteExt + Unpin), data: &[u8]) -> Result<(), Cut> {
        for piece in data.chunks(32 * 1024) {
            wr.write_all(piece).await?;
            self.moved.set(tokio::time::Instant::now());
        }
        Ok(())
    }

    /// Removes the staging folder: only what this batch put there, then the folder if it is empty. A note when it
    /// stays.
    async fn clear(&self, s: &Staging) -> Option<String> {
        let sizes: Vec<u64> = self.b.members.iter().map(|m| m.size).collect();
        let work = clear_folder(self.ctx.fs, &s.path, s.owner, &s.marker, &sizes);
        if tokio::time::timeout(CLEANUP_WAIT, work).await == Ok(true) {
            return None;
        }
        self.ctx.control.strand(Stranded {
            path: s.path.clone(),
            owner: s.owner,
            what: Rest::Folder {
                marker: s.marker.clone(),
                sizes,
            },
        });
        Some(format!(
            "the temporary folder {} couldn't be removed; it can be deleted",
            s.path
        ))
    }
}

/// Removes a staging folder: only what a batch put there, then the folder if it is empty. `false`: it may still be there.
pub(super) async fn clear_folder<F: RemoteFs>(
    fs: &F,
    path: &str,
    owner: Option<u32>,
    marker: &str,
    sizes: &[u64],
) -> bool {
    // A stopped `tar` may still write its last file.
    for wait in [0, 200, 1000] {
        tokio::time::sleep(Duration::from_millis(wait)).await;
        // The last file may be there in part.
        let ours = |e: &DirEntry| {
            let most = if e.name == marker {
                Some(0)
            } else {
                let i = e.name.parse().ok();
                i.and_then(|i: usize| sizes.get(i).copied())
            };
            e.meta.is_regular()
                && e.meta.uid == owner
                && most.is_some_and(|m| e.meta.size.is_some_and(|size| size <= m))
        };
        match fs.lstat(path).await {
            // Swapped for something else: nothing is removed through it.
            Ok(m) if !m.is_dir() || m.is_symlink() || m.uid != owner => return false,
            Ok(_) => {}
            // Nobody else removes it, so the connection is gone.
            Err(_) => return false,
        }
        let Ok(DirList { entries: left, .. }) = fs.list(path).await else {
            return false;
        };
        let names: Vec<String> = (left.iter())
            .filter(|e| ours(e))
            .map(|e| format!("{path}/{}", e.name))
            .collect();
        each(WIDE, names.iter().map(|p| fs.remove(p))).await;
        if fs.rmdir(path).await.is_ok() {
            return true;
        }
    }
    false
}

struct Staging {
    path: String,
    marker: String,
    owner: Option<u32>,
    /// What the server makes of a file that comes without permissions (its umask): that of a client without any.
    mode: u32,
}

impl Staging {
    fn file(&self, name: &str) -> String {
        format!("{}/{name}", self.path)
    }
}

enum Placed {
    As(Commit),
    /// Refused, or the name is taken: nothing is there under it from us.
    Not,
    /// The answer was lost, and a look doesn't tell.
    Unknown,
}

/// Moves a staged file onto a free name (as [`commit_remote`] without replacing). An answer that didn't come is looked
/// into once and never taken for "not done".
async fn place<F: RemoteFs>(ctx: &Ctx<'_, F>, from: &str, to: &str, m: &Member) -> Placed {
    let fs = ctx.fs;
    if ctx.options.hardlink && fs.caps().noclobber_commit == NoclobberCommit::Link {
        let linked = fs.commit_free(from, to).await;
        #[cfg(test)]
        let linked = tests::lose_answer(ctx, m, linked);
        match linked {
            // The staged name goes with the staging folder.
            Ok(true) => return Placed::As(Commit::Link),
            Ok(false) => {}
            Err(e) => {
                let there = fs.lstat(to).await.is_ok();
                // Asked last: an answer shows that the connection carried the look before it.
                let staged = fs.lstat(from).await.is_ok();
                match (staged, there) {
                    (false, _) => return Placed::Unknown,
                    (true, true) if e.kind == ErrorKind::TimedOut => return Placed::Unknown,
                    (true, true) => return Placed::Not,
                    // A file system without hard links: the checked rename.
                    (true, false) => {}
                }
            }
        }
    }
    if fs.lstat(to).await.is_ok() {
        return Placed::Not;
    }
    match fs.rename(from, to).await {
        Ok(()) => Placed::As(Commit::Rename),
        Err(e) => {
            let there = fs.lstat(to).await;
            let staged = fs.lstat(from).await.is_ok();
            match there {
                _ if staged && e.kind != ErrorKind::TimedOut => Placed::Not,
                Err(_) if staged => Placed::Not,
                Ok(t) if !staged && t.is_regular() && t.seen() == m.seen() => {
                    Placed::As(Commit::Rename)
                }
                _ => Placed::Unknown,
            }
        }
    }
}

/// What the headers before a file say about it.
#[derive(Default)]
struct Next {
    long: Option<Vec<u8>>,
    pax: tar::Pax,
    extras: u32,
    vague: bool,
}

/// `size` bytes of data and their padding. The caller has bounded `size`.
async fn data<R: tokio::io::AsyncRead + Unpin>(
    rd: &mut BufReader<R>,
    size: u64,
) -> Result<Vec<u8>, Cut> {
    let mut data = vec![0; size as usize];
    rd.read_exact(&mut data).await?;
    skip(rd, tar::padded(size)? - size).await?;
    Ok(data)
}

/// The end of the stream after the archive's first empty block: more zeros, then the line that says `tar` is content.
async fn ending<R: tokio::io::AsyncRead + Unpin>(rd: &mut BufReader<R>) -> Result<(), Cut> {
    let mut said = Vec::new();
    loop {
        let have = rd.fill_buf().await?;
        if have.is_empty() {
            return Err(Cut::Io);
        }
        let n = have.len();
        let zeros = if said.is_empty() {
            have.iter().take_while(|b| **b == 0).count()
        } else {
            0
        };
        said.extend_from_slice(&have[zeros..]);
        rd.consume(n);
        if said == GOOD {
            return Ok(());
        }
        if !GOOD.starts_with(&said) {
            return Err(Cut::Io);
        }
    }
}

async fn skip<R: tokio::io::AsyncRead + Unpin>(
    rd: &mut BufReader<R>,
    mut n: u64,
) -> Result<(), Cut> {
    while n > 0 {
        let have = rd.fill_buf().await?.len();
        if have == 0 {
            return Err(Cut::Io);
        }
        let step = have.min(usize::try_from(n).unwrap_or(usize::MAX));
        rd.consume(step);
        n -= step as u64;
    }
    Ok(())
}

/// The most an honest archive of these files takes: data in whole blocks, a header, a long name and an extended header
/// each, and the end.
fn budget(members: &[Member]) -> u64 {
    let each = |m: &Member| m.size + 2 * BLOCK as u64 + 4096 + 2 * m.rel.len() as u64;
    members.iter().map(each).sum::<u64>() + 64 * 1024
}

/// A random one that has bytes to compare. `None` when none has.
fn pick(good: &[usize], members: &[Member]) -> Option<usize> {
    let some: Vec<usize> = (good.iter().copied())
        .filter(|i| members[*i].size > 0)
        .collect();
    let r = usize::from_str_radix(&random_hex::<4>(), 16).unwrap_or(0);
    some.get(r % some.len().max(1)).copied()
}

/// `<hash>  <name>` lines; anything else is left out.
fn parse_hashes(said: &str) -> HashMap<String, String> {
    (said.lines())
        .filter_map(|line| {
            let (hash, name) = line.split_at_checked(64)?;
            let name = name
                .strip_prefix("  ")
                .or_else(|| name.strip_prefix(" *"))?;
            (hash.bytes().all(|b| b.is_ascii_hexdigit()))
                .then(|| (name.to_owned(), hash.to_ascii_lowercase()))
        })
        .collect()
}

/// Neighbours that are read, or written, in one go.
fn groups(members: &[Member]) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let (mut from, mut bytes) = (0, 0);
    for (i, m) in members.iter().enumerate() {
        if i > from && (i - from == GROUP_FILES || bytes + m.size as usize > GROUP_BYTES) {
            out.push(from..i);
            (from, bytes) = (i, 0);
        }
        bytes += m.size as usize;
    }
    if from < members.len() {
        out.push(from..members.len());
    }
    out
}

/// A local file as it was seen, read in one go: its bytes and their hash. `None` if it is something else by now.
fn whole(path: &Path, seen: Seen) -> Option<(Vec<u8>, String)> {
    use std::io::Read;
    let as_seen = || {
        std::fs::symlink_metadata(path)
            .is_ok_and(|m| m.file_type().is_file() && Seen::new(m.len(), mtime_secs(&m)) == seen)
    };
    if !as_seen() {
        return None;
    }
    let size = seen.size;
    let file = std::fs::File::open(path).ok()?;
    let mut data = Vec::with_capacity(size as usize);
    file.take(size + 1).read_to_end(&mut data).ok()?;
    if data.len() as u64 != size || !as_seen() {
        return None;
    }
    let sha = sha256(&data);
    Some((data, sha))
}

// ---- The disk of this computer ----

/// Steps of making files durable, for the test of their order.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(super) enum Flush {
    Part,
    Device,
    Placed,
    Folder,
}

/// Tests read it; otherwise nothing is kept.
#[derive(Clone, Default)]
pub(super) struct FlushLog(#[cfg(test)] pub Arc<Mutex<Vec<Flush>>>);

impl FlushLog {
    fn note(&self, step: Flush) {
        #[cfg(test)]
        if let Ok(mut l) = self.0.lock() {
            l.push(step);
        }
        #[cfg(not(test))]
        let _ = step;
    }
}

/// A file that arrived, under its temporary name.
struct Part {
    path: PathBuf,
    to: PathBuf,
    ident: FileId,
    device: u64,
    sha: String,
    zero_end: bool,
}

struct Job {
    i: usize,
    dir: PathBuf,
    name: String,
    data: Vec<u8>,
    mtime: Option<u32>,
    #[cfg_attr(not(unix), allow(dead_code))]
    mode: Option<u32>,
}

/// Writes what arrives, one group while the next one is received.
struct Disk<'a> {
    members: &'a [Member],
    keep_dates: bool,
    log: FlushLog,
    jobs: Vec<Job>,
    bytes: usize,
    #[allow(clippy::type_complexity)]
    writing: Option<tokio::task::JoinHandle<Vec<(usize, Option<Part>)>>>,
    /// Written and not in place yet.
    parts: HashMap<usize, Part>,
}

impl<'a> Disk<'a> {
    fn new(control: &Control, b: &'a Batch) -> Disk<'a> {
        Disk {
            members: &b.members,
            keep_dates: control.keep_dates.load(Ordering::Relaxed),
            #[cfg(test)]
            log: control.flushes.clone(),
            #[cfg(not(test))]
            log: FlushLog::default(),
            jobs: Vec::new(),
            bytes: 0,
            writing: None,
            parts: HashMap::new(),
        }
    }

    async fn put(&mut self, i: usize, data: Vec<u8>) {
        let members = self.members;
        let m = &members[i];
        let TransferRequest::Download { local_dir, .. } = &m.t else {
            return;
        };
        let Some(name) = local_name(&m.t.name()) else {
            return;
        };
        self.bytes += data.len();
        self.jobs.push(Job {
            i,
            dir: local_dir.clone(),
            name,
            data,
            mtime: self.keep_dates.then_some(m.mtime),
            mode: m.mode,
        });
        if self.jobs.len() == GROUP_FILES || self.bytes >= GROUP_BYTES {
            self.written().await;
            self.write();
        }
    }

    fn write(&mut self) {
        let jobs = std::mem::take(&mut self.jobs);
        self.bytes = 0;
        if !jobs.is_empty() {
            let log = self.log.clone();
            self.writing = Some(tokio::task::spawn_blocking(move || {
                (jobs.into_iter())
                    .map(|j| (j.i, write_part(&j, &log)))
                    .collect()
            }));
        }
    }

    /// Waits for the group being written. Can be dropped and called again.
    async fn written(&mut self) {
        if let Some(w) = &mut self.writing {
            let parts = w.await.unwrap_or_default();
            self.writing = None;
            (self.parts).extend(parts.into_iter().filter_map(|(i, p)| Some((i, p?))));
        }
    }

    async fn finish(&mut self) {
        self.written().await;
        self.write();
        self.written().await;
    }

    /// One flush of the disk's own cache per device, for all parts together ([`flush`]).
    async fn flush_parts(&mut self, good: &[usize]) {
        let mut devices = HashMap::new();
        for p in good.iter().filter_map(|i| self.parts.get(i)) {
            devices.entry(p.device).or_insert_with(|| p.path.clone());
        }
        let log = self.log.clone();
        let paths: Vec<PathBuf> = devices.into_values().collect();
        let flushed = tokio::task::spawn_blocking(move || {
            paths.iter().all(|p| flush_device(p, &log).is_ok())
        });
        if !matches!(flushed.await, Ok(true)) {
            // Not durable: nothing of it is moved into place.
            self.clear().await;
        }
    }

    /// Moves a group into place; those that are there now.
    async fn place(&mut self, group: &[usize]) -> Vec<(usize, Part)> {
        let parts: Vec<(usize, Part)> = (group.iter())
            .filter_map(|i| Some((*i, self.parts.remove(i)?)))
            .collect();
        let log = self.log.clone();
        let placed = tokio::task::spawn_blocking(move || {
            (parts.into_iter())
                .map(|(i, p)| {
                    let done = ours(&p) && place_new(&p.path, &p.to).is_ok();
                    if done {
                        log.note(Flush::Placed);
                    }
                    (i, p, done)
                })
                .collect::<Vec<_>>()
        });
        let mut out = Vec::new();
        for (i, p, done) in placed.await.unwrap_or_default() {
            if done {
                out.push((i, p));
            } else {
                self.parts.insert(i, p);
            }
        }
        out
    }

    /// The names are durable after this, as far as a system offers it.
    async fn flush_folders(&self, placed: &[(usize, Part)]) {
        let folders: HashMap<PathBuf, u64> = (placed.iter())
            .filter_map(|(_, p)| Some((p.to.parent()?.to_path_buf(), p.device)))
            .collect();
        let log = self.log.clone();
        let _ = tokio::task::spawn_blocking(move || flush_folders(&folders, &log)).await;
    }

    /// Removes what is not in place: only this batch's own files.
    async fn clear(&mut self) {
        let parts = std::mem::take(&mut self.parts);
        let _ = tokio::task::spawn_blocking(move || {
            for p in parts.values().filter(|p| ours(p)) {
                let _ = std::fs::remove_file(&p.path);
            }
        })
        .await;
    }
}

fn ours(p: &Part) -> bool {
    std::fs::symlink_metadata(&p.path)
        .is_ok_and(|m| m.file_type().is_file() && file_id(&m) == p.ident)
}

/// Writes one file under a temporary name beside its target. `None`: it couldn't, and nothing is left.
fn write_part(j: &Job, log: &FlushLog) -> Option<Part> {
    use std::io::{Read, Seek, Write};
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let path = j.dir.join(part_name(&j.name));
    let mut file = options.open(&path).ok()?;
    let written = (|| {
        file.write_all(&j.data)?;
        // The hash is of what the file holds, not of what was meant to be written.
        file.seek(std::io::SeekFrom::Start(0))?;
        let mut back = Vec::with_capacity(j.data.len());
        file.read_to_end(&mut back)?;
        if let Some(m) = j.mtime {
            let _ = file.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(m.into()));
        }
        #[cfg(unix)]
        file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(local_mode(
            j.mode,
        )))?;
        flush(&file)?;
        log.note(Flush::Part);
        let meta = file.metadata()?;
        std::io::Result::Ok((sha256(&back), file_id(&meta), device(&meta)))
    })();
    drop(file);
    match written {
        Ok((sha, ident, device)) => Some(Part {
            path,
            to: j.dir.join(&j.name),
            ident,
            device,
            sha,
            zero_end: j.data.last() == Some(&0),
        }),
        Err(_) => {
            // Exclusively made just now, under a name nobody else knows.
            let _ = std::fs::remove_file(&path);
            None
        }
    }
}

#[cfg(unix)]
fn device(m: &std::fs::Metadata) -> u64 {
    std::os::unix::fs::MetadataExt::dev(m)
}
#[cfg(not(unix))]
fn device(_: &std::fs::Metadata) -> u64 {
    0
}

/// Hands a file's data to the disk. On macOS that is not all: `sync_all` there also makes the disk write its own cache,
/// for everything on it at once and slowly, so a batch asks for that once ([`flush_device`]).
fn flush(file: &std::fs::File) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    return rustix::fs::fsync(file).map_err(Into::into);
    #[cfg(not(target_os = "macos"))]
    file.sync_all()
}

/// The disk that holds `path` writes its cache (macOS); elsewhere [`flush`] did it.
fn flush_device(path: &Path, log: &FlushLog) -> std::io::Result<()> {
    log.note(Flush::Device);
    #[cfg(target_os = "macos")]
    std::fs::File::open(path)?.sync_all()?;
    #[cfg(not(target_os = "macos"))]
    let _ = path;
    Ok(())
}

/// `folders` with the device each is on.
fn flush_folders(folders: &HashMap<PathBuf, u64>, log: &FlushLog) {
    #[cfg(unix)]
    {
        let mut devices = HashMap::new();
        for (dir, device) in folders {
            if let Ok(d) = std::fs::File::open(dir) {
                let _ = flush(&d);
                log.note(Flush::Folder);
                devices.entry(*device).or_insert(dir);
            }
        }
        for dir in devices.values() {
            let _ = flush_device(dir, log);
        }
    }
    #[cfg(not(unix))]
    let _ = (folders, log);
}

#[cfg(test)]
#[path = "batch_tests.rs"]
mod tests;
