//! What interrupted downloads had received (TRANSFER_QUEUE_R1, build step 5): the next try goes on from there.
//!
//! The parts live above the engine, with whoever owns the connection, because the engine ends with the link. A part is
//! only a head start, never trusted: a continued download is saved only when the whole file, read back from the disk,
//! has the SHA-256 the server it is connected to now computes for its own file (M3). Where the server can't, or the two
//! differ, the download starts from zero. That is also why nothing here says which server a part came from: a part of
//! another one can cost time, not content.

use super::*;
use std::collections::VecDeque;

/// Parts kept per connection; the oldest goes when there are more (S3).
const MAX_PARTS: usize = 64;
/// Less than this is received again sooner than it is checked.
const MIN_PART: u64 = 1024 * 1024;

/// What there is of a file when its download starts.
#[derive(Debug)]
pub(crate) enum Taken {
    Nothing,
    Part(Part),
    /// The server's file has another size or time than the part's; the part is gone.
    Changed,
}

/// The parts of one connection's interrupted downloads. Dropping it, or [`Kept::clear`], removes their files.
#[derive(Debug, Default)]
pub struct Kept(Mutex<Parts>);

#[derive(Debug, Default)]
struct Parts {
    list: VecDeque<Part>,
    stranded: VecDeque<Stranded>,
    /// The app ends: a download that is only stopped now leaves nothing ([`Kept::close`]).
    closed: bool,
}

/// What an upload left on the server because the connection was gone when it cleared up (BUG-248). The next
/// connection of the same tab removes it. The names hold a random tag, so another server can't have them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stranded {
    pub path: String,
    /// Who the server said owns the folder it is in, or it.
    pub owner: Option<u32>,
    pub what: Rest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Rest {
    /// The temporary file of one upload.
    File,
    /// The folder a batch was unpacked in: files `0`, `1`, … of at most these sizes, and an empty marker.
    Folder { marker: String, sizes: Vec<u64> },
    /// The old file of a replacement in two steps, while it runs: `part`, an upload of `size` bytes, takes its place at
    /// `target`.
    Replaced {
        target: String,
        part: String,
        size: Option<u64>,
        /// The person knows the names: nothing of it is removed any more.
        told: bool,
    },
}

/// Most of them remembered; the oldest go first and stay where they are.
const MAX_STRANDED: usize = 64;

impl Kept {
    /// Remembers what couldn't be removed.
    pub(crate) fn strand(&self, s: Stranded) {
        if let Ok(mut p) = self.0.lock()
            && !p.closed
            && !p.stranded.contains(&s)
        {
            if p.stranded.len() >= MAX_STRANDED {
                p.stranded.pop_front();
            }
            p.stranded.push_back(s);
        }
    }

    /// It is no longer left behind.
    pub(crate) fn settled(&self, s: &Stranded) {
        if let Ok(mut p) = self.0.lock() {
            p.stranded.retain(|x| x != s);
        }
    }

    pub(crate) fn stranded(&self) -> Vec<Stranded> {
        (self.0.lock()).map_or_else(|_| Vec::new(), |mut p| p.stranded.drain(..).collect())
    }

    /// Removes every part and its file.
    pub fn clear(&self) {
        let all = self.0.lock().map(|mut p| std::mem::take(&mut p.list));
        drop(all);
    }

    /// Like [`Kept::clear`], and nothing is kept from here on.
    pub fn close(&self) {
        if let Ok(mut p) = self.0.lock() {
            p.closed = true;
        }
        self.clear();
    }

    /// Tests of what shows it: `received` bytes of `remote`, without a file.
    #[doc(hidden)]
    pub fn pretend(&self, remote: &str, dir: &Path, received: u64) {
        let Some(id) = std::fs::metadata(dir).ok().map(|m| file_id(&m)) else {
            return;
        };
        self.put(Part {
            remote: remote.into(),
            version: (received, None),
            path: PathBuf::new(),
            id,
            received,
            dir: dir.into(),
            asked: dir.into(),
            file: None,
        });
    }

    /// What was being replaced in two steps when the connection ended and nobody was told: the file, and where its old and
    /// its new content are then.
    pub fn replacing(&self) -> Vec<[String; 3]> {
        let all = self.0.lock();
        let list = all.iter().flat_map(|p| p.stranded.iter());
        list.filter_map(|s| match &s.what {
            Rest::Replaced {
                target,
                part,
                told: false,
                ..
            } => Some([target.clone(), s.path.clone(), part.clone()]),
            _ => None,
        })
        .collect()
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.0.lock().map_or(0, |p| p.list.len())
    }

    #[cfg(test)]
    pub(crate) fn len_stranded(&self) -> usize {
        self.0.lock().map_or(0, |p| p.stranded.len())
    }

    pub(crate) fn put(&self, part: Part) {
        let mut out = Vec::new();
        let kept = self.0.lock();
        if let Ok(mut all) = kept {
            if all.closed {
                drop(all);
                // Its file is removed here.
                drop(part);
                return;
            }
            let parts = &mut all.list;
            if let Some(i) = parts.iter().position(|p| p.is_for(&part.remote, &part.dir)) {
                out.extend(parts.remove(i));
            }
            if parts.len() >= MAX_PARTS {
                out.extend(parts.pop_front());
            }
            parts.push_back(part);
        }
        // Files are removed outside the lock.
        drop(out);
    }

    /// How much a download of `remote` into `dir` would go on with, if the server's file is still the same.
    pub fn received(&self, remote: &str, dir: &Path) -> Option<u64> {
        let all = self.0.lock().ok()?;
        (all.list.iter())
            .find(|p| p.remote == remote && p.asked == dir)
            .map(|p| p.received)
    }

    /// The part of `remote` in `dir`, if the server's file still has the size and time it had. One of another version
    /// is removed.
    pub(crate) fn take(&self, remote: &str, dir: &Path, version: (u64, Option<u32>)) -> Taken {
        let part = self.0.lock().ok().and_then(|mut all| {
            let i = all.list.iter().position(|p| p.is_for(remote, dir))?;
            all.list.remove(i)
        });
        match part {
            None => Taken::Nothing,
            Some(p) if p.version == version => Taken::Part(p),
            Some(_) => Taken::Changed,
        }
    }
}

/// One temporary file with the beginning of a download. Its handle stays open (S2) and is what is
/// written to and checked. On Windows nothing tells whether the path still names that file: another program of the same
/// user could swap it, as it could any file there. Dropping it removes the file.
#[derive(Debug)]
pub(crate) struct Part {
    pub remote: String,
    /// Size and modification time of the server's file while this was read.
    pub version: (u64, Option<u32>),
    pub path: PathBuf,
    pub id: FileId,
    pub received: u64,
    dir: PathBuf,
    /// The folder the download was asked for: not `dir` when a link there led elsewhere.
    asked: PathBuf,
    file: Option<std::fs::File>,
}

impl Part {
    /// Keeps what `file` holds; `None` (the file is the caller's to remove) when it isn't worth it.
    pub(crate) async fn keep(
        remote: &str,
        asked: &Path,
        version: (u64, Option<u32>),
        path: &Path,
        id: FileId,
        mut file: tokio::fs::File,
    ) -> Option<Part> {
        // Without a time a changed file of the same size would only be noticed at the very end.
        version.1?;
        let settled = tokio::time::timeout(CLEANUP_WAIT, file.flush()).await;
        if !matches!(settled, Ok(Ok(()))) {
            return None;
        }
        let received = file.metadata().await.ok()?.len();
        if received < MIN_PART || received > version.0 || !still_ours(path, id).await {
            return None;
        }
        Some(Part {
            remote: remote.to_owned(),
            version,
            path: path.to_owned(),
            id,
            received,
            dir: path.parent()?.to_owned(),
            asked: asked.to_owned(),
            file: Some(file.into_std().await),
        })
    }

    /// The open file, positioned after what it holds; from here on the caller removes it. `None`: it isn't what was
    /// kept any more.
    pub(crate) fn reopen(mut self) -> Option<(PathBuf, tokio::fs::File, FileId, u64)> {
        use std::io::Seek;
        let file = self.file.as_mut()?;
        if !is_ours(&self.path, self.id) || file.metadata().ok()?.len() != self.received {
            return None;
        }
        file.seek(std::io::SeekFrom::Start(self.received)).ok()?;
        let file = tokio::fs::File::from_std(self.file.take()?);
        Some((std::mem::take(&mut self.path), file, self.id, self.received))
    }

    fn is_for(&self, remote: &str, dir: &Path) -> bool {
        self.remote == remote && self.dir == dir
    }
}

fn is_ours(path: &Path, id: FileId) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file() && file_id(&m) == id)
}

impl Drop for Part {
    fn drop(&mut self) {
        if self.file.take().is_some() && is_ours(&self.path, self.id) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}
