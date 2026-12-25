//! Reading a remote file only to look at it (SFTP-004 preview): the start of the file in memory, never a local copy,
//! never more than [`MAX_PREVIEW_BYTES`]. Runs beside browsing and transfers; one read at a time per connection.

use crate::remote::RemoteFs;
use std::collections::VecDeque;
use std::fmt;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::mpsc;

/// The most a preview ever reads, whatever the caller or the server says.
pub const MAX_PREVIEW_BYTES: u64 = 16 << 20;
/// Previews waiting per connection.
pub(crate) const MAX_WAITING: usize = 16;
/// The first piece, from which the caller decides how much it wants.
const HEAD: usize = 4096;
/// A server that sends nothing for this long ends the preview (the connection is left alone).
const STALL: Duration = Duration::from_secs(30);

/// What was read of a file.
#[derive(Clone, PartialEq, Eq)]
pub struct Preview {
    /// The real file's path (links resolved).
    pub path: String,
    /// The size the server gives (0 for the files of `/proc`).
    pub size: Option<u64>,
    pub mtime: Option<u32>,
    pub data: Vec<u8>,
    /// `data` is the whole file.
    pub complete: bool,
}

/// File contents never reach a log.
impl fmt::Debug for Preview {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Preview")
            .field("bytes", &self.data.len())
            .field("complete", &self.complete)
            .finish_non_exhaustive()
    }
}

/// Given the first bytes, how many bytes are wanted in all.
pub type Want = fn(&[u8]) -> u64;

#[derive(Debug)]
pub(crate) enum Ask {
    Read {
        path: String,
        generation: u64,
        want: Want,
    },
    Forget(u64),
}

type Job = (String, u64, Want);

/// Serves previews until the sender is gone. A forgotten one stops at once, also half-way.
pub(crate) async fn run<F: RemoteFs>(
    fs: &F,
    mut asks: mpsc::Receiver<Ask>,
    answer: impl Fn(u64, Result<Preview, String>),
) {
    let mut waiting: VecDeque<Job> = VecDeque::new();
    let queue = |waiting: &mut VecDeque<Job>, ask: Ask| match ask {
        Ask::Read {
            path,
            generation,
            want,
        } => {
            if waiting.len() >= MAX_WAITING {
                answer(generation, Err("too many files are being opened".into()));
            } else {
                waiting.push_back((path, generation, want));
            }
        }
        Ask::Forget(g) => waiting.retain(|(_, generation, _)| *generation != g),
    };
    loop {
        let Some((path, generation, want)) = waiting.pop_front() else {
            match asks.recv().await {
                Some(ask) => queue(&mut waiting, ask),
                None => return,
            }
            continue;
        };
        let reading = read(fs, &path, want);
        tokio::pin!(reading);
        loop {
            tokio::select! {
                result = &mut reading => {
                    answer(generation, result);
                    break;
                }
                ask = asks.recv() => match ask {
                    Some(Ask::Forget(g)) if g == generation => break,
                    Some(ask) => queue(&mut waiting, ask),
                    None => return,
                }
            }
        }
    }
}

async fn read<F: RemoteFs>(fs: &F, path: &str, want: Want) -> Result<Preview, String> {
    let named = |at: &str, e: crate::remote::FsError| format!("{at}: {e}");
    let canon = fs.canonicalize(path).await.map_err(|e| named(path, e))?;
    let meta = fs.lstat(&canon).await.map_err(|e| named(&canon, e))?;
    if meta.is_dir() {
        return Err(format!("{canon} is a folder"));
    }
    // Opening a pipe or a device could hang, or do something.
    if !meta.is_regular() {
        return Err(format!("{canon} isn't a regular file"));
    }
    let mut src = fs.open_read(&canon).await.map_err(|e| named(&canon, e))?;
    let mut data = Vec::new();
    let mut complete = fill(&mut src, &mut data, HEAD).await?;
    if !complete {
        let limit = want(&data).min(MAX_PREVIEW_BYTES) as usize;
        // One byte more than wanted tells whether the file ends there.
        complete = fill(&mut src, &mut data, limit.max(HEAD) + 1).await?;
        if !complete {
            data.truncate(limit.max(HEAD));
        }
    }
    if complete {
        fs.finish_read(&mut src)
            .await
            .map_err(|e| named(&canon, e))?;
    }
    Ok(Preview {
        path: canon,
        size: meta.size,
        mtime: meta.mtime,
        data,
        complete,
    })
}

/// Reads until `data` holds `limit` bytes; `true` at the end of the file.
async fn fill<R: AsyncRead + Unpin>(
    src: &mut R,
    data: &mut Vec<u8>,
    limit: usize,
) -> Result<bool, String> {
    while data.len() < limit {
        let mut rest = (&mut *src).take((limit - data.len()) as u64);
        match tokio::time::timeout(STALL, rest.read_buf(data)).await {
            Ok(Ok(0)) => return Ok(true),
            Ok(Ok(_)) => {}
            Ok(Err(e)) => return Err(e.to_string()),
            Err(_) => return Err("the server stopped sending the file".into()),
        }
    }
    Ok(false)
}
