//! Files and folders of one server copied to another (SFTP-112).
//!
//! The connection of the server they come from lends its files ([`crate::Files::lender`]); the one of the server they go
//! to asks for them and writes them like an upload: temporary file, checksum, checked commit, the same questions. The
//! bytes go through this program's memory, at most [`PIECES`] pieces of a file at a time, and never to this computer's
//! disk. A copy is only called verified when both servers' own checksums are that of the bytes that went through.
//!
//! What the lending server says is as untrusted here as on its own: names are checked before they become paths, links
//! are not followed inside folders, and a folder that is no longer the one it was is not read.
//!
//! Both sides need SFTP. Connections that act as root lend nothing.

use super::*;
use std::collections::VecDeque;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::sync::oneshot;

/// Pieces of [`CHUNK`] bytes of one file that wait here for the other server.
const PIECES: usize = 8;
/// Questions of other connections that wait, per connection.
pub(crate) const MAX_ASKS: usize = 256;
/// Answered at once; a file being read is one.
const AT_ONCE: usize = 16;

const GONE: &str = "the connection to the server the files come from ended";
const NEEDS_SFTP: &str = "copying from server to server needs SFTP on both";

/// Lends the files of a connection to other connections. It doesn't keep the connection open.
#[derive(Debug, Clone)]
pub struct Lender(pub(crate) mpsc::WeakUnboundedSender<Request>);

type Reply<T> = oneshot::Sender<Result<T, String>>;

/// What another connection asks.
#[derive(Debug)]
pub(crate) enum Ask {
    /// The file itself, or what a link leads to.
    Look {
        path: String,
        follow: bool,
        reply: Reply<Meta>,
    },
    /// The path with all links resolved.
    Real { path: String, reply: Reply<String> },
    List {
        path: String,
        reply: Reply<tree::Listing>,
    },
    Read {
        path: String,
        out: mpsc::Sender<io::Result<Vec<u8>>>,
    },
    /// The server's own SHA-256 of the file, or of its first bytes.
    Hash {
        path: String,
        size: u64,
        first: bool,
        reply: oneshot::Sender<Result<String, NoHash>>,
    },
}

impl Ask {
    pub(crate) fn refuse(self, why: &str) {
        match self {
            Ask::Look { reply, .. } => drop(reply.send(Err(why.into()))),
            Ask::Real { reply, .. } => drop(reply.send(Err(why.into()))),
            Ask::List { reply, .. } => drop(reply.send(Err(why.into()))),
            Ask::Read { out, .. } => drop(out.try_send(Err(io::Error::other(why.to_owned())))),
            Ask::Hash { reply, .. } => {
                let _ = reply.send(Err(NoHash::ThisFile(why.into())));
            }
        }
    }
}

impl Lender {
    fn send(&self, ask: Ask) {
        // Refused by the drop of its answer when the connection is gone.
        if let Some(tx) = self.0.upgrade() {
            let _ = tx.send(Request::Lend(ask));
        }
    }

    async fn ask<T>(&self, make: impl FnOnce(Reply<T>) -> Ask) -> Result<T, String> {
        let (reply, answer) = oneshot::channel();
        self.send(make(reply));
        match tokio::time::timeout(STALL_TIMEOUT, answer).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err(GONE.into()),
            Err(_) => Err("the server the files come from didn't answer in time".into()),
        }
    }

    pub(crate) async fn look(&self, path: &str, follow: bool) -> Result<Meta, String> {
        let path = path.to_owned();
        (self.ask(|reply| Ask::Look {
            path,
            follow,
            reply,
        }))
        .await
    }

    pub(crate) async fn real(&self, path: &str) -> Result<String, String> {
        let path = path.to_owned();
        self.ask(|reply| Ask::Real { path, reply }).await
    }

    pub(crate) async fn list(&self, path: &str) -> Result<tree::Listing, String> {
        let path = path.to_owned();
        self.ask(|reply| Ask::List { path, reply }).await
    }

    pub(crate) fn read(&self, path: &str) -> Incoming {
        let (out, rx) = mpsc::channel(PIECES);
        self.send(Ask::Read {
            path: path.to_owned(),
            out,
        });
        Incoming {
            rx,
            piece: Vec::new(),
            at: 0,
            over: false,
        }
    }

    async fn hash(&self, path: &str, size: u64, first: bool) -> Result<String, NoHash> {
        let (reply, answer) = oneshot::channel();
        self.send(Ask::Hash {
            path: path.to_owned(),
            size,
            first,
            reply,
        });
        // The lender has the same limit for its own work; more than that is a connection that hangs.
        match tokio::time::timeout(hash_limit(size) + STALL_TIMEOUT, answer).await {
            Ok(r) => r.unwrap_or_else(|_| Err(NoHash::ThisFile(GONE.into()))),
            Err(_) => Err(NoHash::ThisFile(
                "the server the files come from didn't answer in time".into(),
            )),
        }
    }
}

/// The bytes of a lent file as they come. An end that wasn't announced is an error, never the end of the file.
pub(crate) struct Incoming {
    rx: mpsc::Receiver<io::Result<Vec<u8>>>,
    piece: Vec<u8>,
    at: usize,
    over: bool,
}

impl tokio::io::AsyncRead for Incoming {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        while self.at == self.piece.len() {
            if self.over {
                return Poll::Ready(Ok(()));
            }
            match self.rx.poll_recv(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => return Poll::Ready(Err(io::Error::other(GONE))),
                Poll::Ready(Some(Err(e))) => return Poll::Ready(Err(e)),
                Poll::Ready(Some(Ok(piece))) => {
                    self.over = piece.is_empty();
                    self.piece = piece;
                    self.at = 0;
                }
            }
        }
        let n = buf.remaining().min(self.piece.len() - self.at);
        buf.put_slice(&self.piece[self.at..self.at + n]);
        self.at += n;
        Poll::Ready(Ok(()))
    }
}

type Working<'f> = Pin<Box<dyn Future<Output = ()> + 'f>>;

/// Answers other connections, beside everything else of this one. Ends when `asks` closes; what runs then is dropped,
/// and whoever waits for it is told that the connection is gone.
pub(crate) async fn lend<F: RemoteFs>(fs: &F, control: &Control, mut asks: mpsc::Receiver<Ask>) {
    let mut running: Vec<Working<'_>> = Vec::new();
    let mut waiting: VecDeque<Ask> = VecDeque::new();
    loop {
        while running.len() < AT_ONCE
            && let Some(ask) = waiting.pop_front()
        {
            running.push(crate::heap(|| answer(fs, control, ask)));
        }
        tokio::select! {
            biased;
            ask = asks.recv() => match ask {
                Some(ask) if waiting.len() < MAX_ASKS => waiting.push_back(ask),
                Some(ask) => ask.refuse("too many files are being read from this server"),
                None => return,
            },
            () = one_ends(&mut running), if !running.is_empty() => {}
        }
    }
}

async fn one_ends(running: &mut Vec<Working<'_>>) {
    std::future::poll_fn(|cx| {
        for i in 0..running.len() {
            if running[i].as_mut().poll(cx).is_ready() {
                drop(running.swap_remove(i));
                return Poll::Ready(());
            }
        }
        Poll::Pending
    })
    .await
}

/// Works for an answer as long as somebody waits for it.
async fn told<T>(mut reply: oneshot::Sender<T>, work: impl Future<Output = T>) {
    let done = tokio::select! {
        r = work => Some(r),
        () = reply.closed() => None,
    };
    if let Some(r) = done {
        let _ = reply.send(r);
    }
}

async fn answer<F: RemoteFs>(fs: &F, control: &Control, ask: Ask) {
    if fs.as_root().is_some() || !can_relay(fs.caps()) {
        return ask.refuse(NEEDS_SFTP);
    }
    match ask {
        Ask::Look {
            path,
            follow,
            reply,
        } => {
            let look = async {
                let m = match follow {
                    true => fs.stat(&path).await,
                    false => fs.lstat(&path).await,
                };
                m.map_err(|e| format!("{path}: {e}"))
            };
            told(reply, look).await
        }
        Ask::Real { path, reply } => {
            let real = async { (fs.canonicalize(&path).await).map_err(|e| format!("{path}: {e}")) };
            told(reply, real).await
        }
        Ask::List { path, reply } => told(reply, tree::list_remote_dir(fs, &path)).await,
        Ask::Read { path, out } => {
            let read = async {
                let _transferring = Transferring::start(fs);
                let failed = |e: FsError| io::Error::other(e.to_string());
                let mut src = fs.open_read(&path).await.map_err(failed)?;
                fs.pace(&mut src, control.shared_limiter());
                loop {
                    let mut piece = vec![0; CHUNK];
                    let n = src.read(&mut piece).await?;
                    piece.truncate(n);
                    if n == 0 {
                        fs.finish_read(&mut src).await.map_err(failed)?;
                    }
                    if out.send(Ok(piece)).await.is_err() || n == 0 {
                        return Ok::<_, io::Error>(());
                    }
                }
            };
            let read = tokio::select! {
                r = read => r,
                () = out.closed() => Ok(()),
            };
            if let Err(e) = read {
                let _ = out.send(Err(e)).await;
            }
        }
        Ask::Hash {
            path,
            size,
            first,
            reply,
        } => {
            let limit = hash_limit(size);
            let hash = async {
                match first {
                    true => match fs.hash_first(&path, size, limit) {
                        Ok(run) => run.await,
                        Err(no) => Err(no),
                    },
                    false => match fs.hash(&path, limit) {
                        Ok(run) => run.await,
                        Err(no) => Err(no),
                    },
                }
            };
            told(reply, hash).await
        }
    }
}

/// Files can be read while others are written, and an upload goes through a temporary file that is renamed: SFTP.
fn can_relay(caps: Caps) -> bool {
    caps.concurrent_ops && caps.exclusive_create && !caps.staged_upload && !caps.in_place_new
}

/// Whether files can be written from another server here.
pub(crate) fn takes<F: RemoteFs>(fs: &F) -> Result<(), String> {
    match can_relay(fs.caps()) && fs.as_root().is_none() {
        true => Ok(()),
        false => Err(NEEDS_SFTP.into()),
    }
}

const CHANGED_THERE: &str =
    "the file changed on the server it comes from while it was copied; nothing was replaced";

/// Before a commit: the lent file is still the one whose `total` bytes were read. `true`: it grew, and what was read is
/// its first part.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn still_as_sent<F>(
    ctx: &Ctx<'_, F>,
    (from, path): (&Lender, &str),
    strict: bool,
    was: Seen,
    done: u64,
    hasher: Option<&sha2::Sha256>,
    id: u64,
) -> Result<bool, Stop> {
    use sha2::Digest;
    // In a folder also not a link that took its place.
    let now = held(ctx, id, from.look(path, !strict)).await??;
    let since = was.since(now.seen());
    if done != was.size || !now.is_regular() || since == Since::Changed {
        return Err(Stop::Changed(CHANGED_THERE.into()));
    }
    if since == Since::Same {
        return Ok(false);
    }
    let only_longer = match hasher {
        Some(h) => {
            let sent = hex(&h.clone().finalize());
            match held(ctx, id, from.hash(path, was.size, true)).await? {
                Ok(first) => first == sent,
                Err(_) => ctx.again,
            }
        }
        None => ctx.again,
    };
    match only_longer {
        true => Ok(true),
        false => Err(Stop::Changed(CHANGED_THERE.into())),
    }
}

/// The checksum of the bytes that went through here (`sent`) against both servers' own.
pub(crate) async fn verify<F: RemoteFs>(
    ctx: &Ctx<'_, F>,
    (from, path): (&Lender, &str),
    sent: Option<String>,
    part: &str,
    (size, grew): (u64, bool),
    id: u64,
) -> Result<Verified, Stop> {
    let Some(sent) = sent else {
        return Ok(Verified::Size {
            checksum_unavailable: None,
        });
    };
    let (source, target) = tokio::join!(
        held(ctx, id, from.hash(path, size, grew)),
        hash_remote(ctx, part, size, id)
    );
    let there = judge(sent.clone(), target?)?;
    match source? {
        Ok(h) if h == sent => Ok(there),
        Ok(h) => Err(Stop::Failed(format!(
            "checksum mismatch: the server it comes from says {h}, {sent} arrived; the copy is not trusted"
        ))),
        Err(NoHash::Unavailable(why) | NoHash::ThisFile(why)) => Ok(match there {
            Verified::Sha256(_) => Verified::Size {
                checksum_unavailable: Some(format!("on the server it comes from: {why}")),
            },
            other => other,
        }),
    }
}

/// Waits for the lending server as long as the transfer isn't cancelled.
async fn held<F, T>(ctx: &Ctx<'_, F>, id: u64, step: impl Future<Output = T>) -> Result<T, Stop> {
    tokio::select! {
        r = step => Ok(r),
        () = until_stopped(ctx.control, id) => Err(Stop::Cancelled),
    }
}

/// What the file is before it is copied. In a folder a link is not followed.
pub(crate) async fn source<F>(
    ctx: &Ctx<'_, F>,
    (from, path): (&Lender, &str),
    strict: bool,
    id: u64,
) -> Result<Meta, Stop> {
    let m = held(ctx, id, from.look(path, !strict)).await??;
    if m.is_dir() {
        return Err("a folder is copied as a folder transfer, not as a file".into());
    }
    if !m.is_regular() {
        return Err(format!("{path} is no longer a regular file; not copied").into());
    }
    if m.size.is_none() {
        return Err(format!("{path}: the server doesn't say how big it is; not copied").into());
    }
    Ok(m)
}

/// Whether `from` leads to the server `fs` is on: an empty folder with a random name, made in `dir` here for a moment,
/// is there as well.
pub(crate) async fn same_server<F: RemoteFs>(
    fs: &F,
    from: &Lender,
    dir: &str,
) -> Result<bool, String> {
    let mark = join_remote(dir, &part_name("here")).ok_or("invalid folder")?;
    (fs.mkdir(&mark).await).map_err(|e| format!("{dir}: {e}"))?;
    let there = from.look(&mark, false).await;
    tree::remove_remote_dir(fs, &mark).await;
    match there {
        Ok(m) => Ok(m.is_dir()),
        Err(_) => (from.look("/", true).await).map(|_| false),
    }
}
