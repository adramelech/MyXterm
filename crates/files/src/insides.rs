//! What is inside folders, as one list: a drag to Explorer needs all names at once (SFTP-108). The rules are those of
//! a download's walk (`tree.rs`): no link is followed, only files and folders count. Nothing is read or changed.

use crate::remote::RemoteFs;
use crate::{join_remote, local_name, tree};
use std::time::Duration;

/// A list longer than this isn't made: the user holds a mouse button meanwhile.
pub const MAX_INSIDES: usize = 10_000;
/// How long the server may take for it.
const PATIENCE: Duration = Duration::from_secs(20);
const MAX_DEPTH: usize = 64;

/// Something inside a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inside {
    /// Its path below the folder, with `/`.
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime: Option<u32>,
}

/// Why there is no list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoInsides {
    /// More than [`MAX_INSIDES`] entries.
    TooMany,
    /// The server took too long.
    TooSlow,
    /// A folder can't be read: the server's reason.
    Unreadable(String),
}

/// What is inside each of the folders `names` of `dir`, folders before their contents.
pub(crate) async fn look<F: RemoteFs>(
    fs: &F,
    dir: &str,
    names: &[String],
) -> Result<Vec<Vec<Inside>>, NoInsides> {
    tokio::time::timeout(PATIENCE, walk(fs, dir, names))
        .await
        .unwrap_or(Err(NoInsides::TooSlow))
}

async fn walk<F: RemoteFs>(
    fs: &F,
    dir: &str,
    names: &[String],
) -> Result<Vec<Vec<Inside>>, NoInsides> {
    let mut left = MAX_INSIDES;
    let mut all = Vec::with_capacity(names.len());
    for name in names {
        let path = join_remote(dir, name).ok_or_else(|| NoInsides::Unreadable(name.clone()))?;
        let root = (fs.canonicalize(&path).await)
            .map_err(|e| NoInsides::Unreadable(format!("{path}: {e}")))?;
        let mut out: Vec<Inside> = Vec::new();
        // (path below the folder, depth); the folder itself first.
        let mut folders = vec![(String::new(), 0)];
        while let Some((below, depth)) = folders.pop() {
            if depth > MAX_DEPTH {
                return Err(NoInsides::TooMany);
            }
            let at = match below.is_empty() {
                true => root.clone(),
                false => format!("{}/{below}", root.trim_end_matches('/')),
            };
            let listed = tree::list_remote_dir(fs, &at)
                .await
                .map_err(NoInsides::Unreadable)?;
            for (name, is_dir, size, mtime) in listed.entries() {
                // A download leaves these out, and says so.
                if local_name(&name).is_none() {
                    continue;
                }
                left = left.checked_sub(1).ok_or(NoInsides::TooMany)?;
                let path = match below.is_empty() {
                    true => name,
                    false => format!("{below}/{name}"),
                };
                if is_dir {
                    folders.push((path.clone(), depth + 1));
                }
                out.push(Inside {
                    path,
                    is_dir,
                    size,
                    mtime,
                });
            }
        }
        all.push(out);
    }
    Ok(all)
}
