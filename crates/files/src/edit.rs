//! Edit a remote file in a local editor, safe save (SFTP-006, issue #270; review SFTP_EDIT_R1).
//!
//! Two transfers of their own, next to the ordinary ones and through the same transfer loop:
//!
//! - [`crate::Files::download_edit`] copies one regular file (at most [`MAX_EDIT_BYTES`]) to exactly the local path the
//!   caller chose, created exclusively with mode 0600 (never the remote mode, R1 B1/M9), and reports the
//!   [`EditBaseline`]: the canonical remote path and the file's size, time, owner, mode and the SHA-256 of the bytes
//!   that arrived.
//! - [`crate::Files::upload_edit`] writes a local copy back onto `baseline.path` itself (never a name derived from the
//!   local file name, R1 B2). It ignores the connection's conflict policy and every "apply to all" answer (R1 M1):
//!   whenever the server's file is not the baseline any more it asks ([`crate::Event::EditQuestion`]): changed (size,
//!   time or SHA-256, R1 M2), missing (R1 B4), no longer the same file (a link now, or the path resolves elsewhere: only
//!   "keep" is accepted), or the owner would change (R1 M4). An answer applies only while the server still shows what
//!   the question showed. The upload goes through a temporary file and a checked rename like every SFTP upload, from a
//!   snapshot of the local copy (R1 M10), and reports the new baseline from its own temporary file before the rename
//!   (R1 M3). A failure never touches the local copy (R1 M11).
//!
//! A file edited in MyXterm itself (EDIT-001) takes the same way without the copy on this computer's disk: it is read into
//! memory ([`crate::Files::read_edit`]) and written from there ([`crate::Files::save_edit`]), see [`serve`].
//!
//! Only SFTP can do this: FTP and SCP have no checked replace, so both requests are refused there.
//!
//! The check and the rename are separate SFTP requests: a write by someone else in that instant is not detected (SFTP
//! has no compare-and-swap). Hard links, ACLs, extended attributes and SELinux labels of the replaced file are not
//! carried over to the new one (a replace is a new inode).

use super::*;
use crate::root::{AsRoot, Lost, only_roots_folders};
use std::collections::VecDeque;

/// Largest file [`crate::Files::download_edit`] copies: larger ones are refused ("download it instead"), by the size
/// the server reports when the file is opened and by the bytes that actually arrive.
pub const MAX_EDIT_BYTES: u64 = 8 << 20;

/// The server's file as it was when it was copied for editing (or when our last edit upload replaced it): what an
/// edit upload compares against before it replaces anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditBaseline {
    /// Canonical absolute remote path (links resolved). Edit uploads write here, never elsewhere.
    pub path: String,
    pub size: u64,
    pub mtime: Option<u32>,
    /// SHA-256 (lowercase hex) of the bytes downloaded, or of the bytes our edit upload wrote.
    pub sha256: String,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    pub permissions: Option<u32>,
}

/// Why an edit upload stopped to ask ([`crate::Event::EditQuestion`]). Nothing has been replaced yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditQuestionKind {
    /// The server's file is not the baseline any more (size, modification time or SHA-256 differ): what it is now.
    /// [`EditAnswer::Proceed`] replaces exactly this version.
    Changed {
        size: u64,
        mtime: Option<u32>,
        sha256: Option<String>,
    },
    /// The file is gone from the server. [`EditAnswer::Proceed`] creates it again (never replacing a file that
    /// appeared meanwhile).
    Missing,
    /// The path is no longer the file that was copied: it is a link now, not a regular file, or it resolves to
    /// `now`. Only [`EditAnswer::Keep`] is accepted: an edit is never written through a changed path.
    Retargeted { now: String },
    /// The replaced file would get another owner (the new file is ours; setting the old owner was not allowed).
    /// `(uid, gid)`, `None` where the server doesn't say.
    OwnerChange {
        from: (Option<u32>, Option<u32>),
        to: (Option<u32>, Option<u32>),
    },
    /// Files as root only: the new file wouldn't have everything the old one has, or nobody can tell
    /// ([`Lost::Unknown`]).
    AttributesLost { lost: Vec<Lost> },
}

/// An answer to [`crate::Event::EditQuestion`] ([`crate::Files::answer_edit`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditAnswer {
    /// Go on, as long as the server still shows exactly what the question showed (else it asks again).
    Proceed,
    /// Stop: nothing is written on the server and the local copy stays as it is.
    Keep,
}

/// A version of the remote file: size, time and SHA-256 (`None` when no hash could be had).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sig {
    size: u64,
    mtime: Option<u32>,
    sha256: Option<String>,
}

type Owner = (Option<u32>, Option<u32>);

/// What a parked edit question was about (an answer applies to exactly this).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EditShown {
    Changed(Sig),
    Missing,
    Retargeted,
    Owner(Owner, Owner),
    Lost(Vec<Lost>),
}

/// What the user allowed so far for one edit upload. Each covers exactly the state the question showed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct EditApprovals {
    /// Replace the server's file while it is this version.
    replace: Option<Sig>,
    /// Create the file again while it is missing.
    recreate: bool,
    /// Accept this owner change (from, to).
    owner: Option<(Owner, Owner)>,
    /// Accept that the new file hasn't got these.
    lost: Option<Vec<Lost>>,
}

impl EditApprovals {
    /// Adds the user's "proceed" to the question `shown`. `false` for a question that can only be answered "keep".
    pub(crate) fn approve(&mut self, shown: &EditShown) -> bool {
        match shown {
            EditShown::Changed(sig) => self.replace = Some(sig.clone()),
            EditShown::Missing => self.recreate = true,
            EditShown::Owner(from, to) => self.owner = Some((*from, *to)),
            EditShown::Lost(lost) => self.lost = Some(lost.clone()),
            EditShown::Retargeted => return false,
        }
        true
    }
}

/// Only a back end with exclusive create, handle-based checks and an atomic replace can do a checked edit save
/// (SFTP). FTP and SCP are refused, for downloads too (the UI offers edit only where saving can work).
pub(crate) fn edit_capable(caps: Caps) -> Result<(), Stop> {
    if caps.exclusive_create
        && caps.verify_by_handle
        && caps.atomic_replace
        && caps.lstat
        && !caps.in_place_new
        && caps.noclobber_commit == NoclobberCommit::Link
    {
        Ok(())
    } else {
        Err(Stop::Failed(
            "editing a remote file needs SFTP: this connection (FTP, SCP or S3) can't replace a file with a checked \
             rename, so a save could lose someone else's change; download the file instead"
                .into(),
        ))
    }
}

/// The server's file compared with the baseline.
#[derive(Debug)]
enum Verdict {
    /// Still the baseline; its attributes now.
    Same(Meta),
    /// Another version is there.
    Changed(Sig, Meta),
    Missing,
    /// No longer the file that was copied: `now` names what the path is or resolves to.
    Retargeted {
        now: String,
        why: String,
    },
}

/// The file an edit starts from.
struct Opened<R> {
    /// Its canonical path: links are resolved, never followed silently, so the baseline (and every later save) names the
    /// real file.
    path: String,
    /// As it was once it was open (a growing log, `/proc`), not as a listing had it (R1 S5).
    meta: Meta,
    /// `None`: larger than [`MAX_EDIT_BYTES`].
    src: Option<R>,
}

impl<R> Opened<R> {
    fn size(&self) -> u64 {
        self.meta.size.unwrap_or(0)
    }

    fn baseline(&self, sha256: String) -> EditBaseline {
        EditBaseline {
            path: self.path.clone(),
            size: self.size(),
            mtime: self.meta.mtime,
            sha256,
            uid: self.meta.uid,
            gid: self.meta.gid,
            permissions: self.meta.permissions,
        }
    }
}

async fn open_editable<F: RemoteFs>(
    ctx: &Ctx<'_, F>,
    remote: &str,
) -> Result<Opened<F::Reader>, Stop> {
    let fs = ctx.fs;
    edit_capable(fs.caps())?;
    let path = (fs.canonicalize(remote).await).map_err(|e| format!("{remote}: {e}"))?;
    if let Some(root) = fs.as_root() {
        only_roots_folders(fs, &path, root.uid).await?;
    }
    let named = |e: FsError| format!("{path}: {e}");
    let meta = fs.lstat(&path).await.map_err(named)?;
    refuse_unless_file(&path, &meta)?;
    let small = |m: &Meta| m.size.unwrap_or(0) <= MAX_EDIT_BYTES;
    if !small(&meta) {
        let src = None;
        return Ok(Opened { path, meta, src });
    }
    let src = fs.open_read(&path).await.map_err(named)?;
    let meta = fs.lstat(&path).await.map_err(named)?;
    refuse_unless_file(&path, &meta)?;
    let src = small(&meta).then_some(src);
    Ok(Opened { path, meta, src })
}

/// Reads all of `from` into `dst` and checks it: its size, that it didn't change meanwhile, and the server's own hash
/// where it can compute one. The SHA-256 of what arrived.
async fn fetch_editable<F: RemoteFs, W: tokio::io::AsyncWrite + Unpin>(
    ctx: &Ctx<'_, F>,
    from: &Opened<F::Reader>,
    src: &mut F::Reader,
    dst: &mut W,
    id: u64,
    name: &str,
) -> Result<(String, Verified), Stop> {
    use sha2::Digest;
    let (fs, path, total) = (ctx.fs, from.path.as_str(), from.size());
    let mut hasher = sha2::Sha256::new();
    // Never more than one byte past the limit is read, whatever the server reported.
    let done = {
        let mut capped = (&mut *src).take(MAX_EDIT_BYTES + 1);
        let hasher = Some(&mut hasher);
        pump(ctx, &mut capped, dst, id, name, total, hasher, false).await?
    };
    if done > MAX_EDIT_BYTES {
        return Err(too_large(path, done).into());
    }
    fs.finish_read(src).await.map_err(|e| e.to_string())?;
    dst.flush().await.map_err(|e| e.to_string())?;
    if done != total {
        return Err(format!("size mismatch: got {done} bytes, server reports {total}").into());
    }
    let after = fs.lstat(path).await.map_err(|e| e.to_string())?;
    if !after.is_regular() || after.size.unwrap_or(0) != total || after.mtime != from.meta.mtime {
        return Err("the file changed on the server during the download; try again".into());
    }
    let ours = hex(&hasher.finalize());
    let verified = check(ctx, &ours, path, total, id).await?;
    Ok((ours, verified))
}

/// Copies one regular remote file (≤ [`MAX_EDIT_BYTES`]) to exactly `local_file` (exclusive create, 0600) and reports
/// its [`EditBaseline`] in [`Done::edit`].
pub(crate) async fn download_edit<F: RemoteFs>(
    ctx: &Ctx<'_, F>,
    remote: &str,
    local_file: &Path,
    id: u64,
    name: &str,
) -> Result<Done, Stop> {
    let mut from = open_editable(ctx, remote).await?;
    let total = from.size();
    let Some(mut src) = from.src.take() else {
        return Err(too_large(&from.path, total).into());
    };
    let mut o = tokio::fs::OpenOptions::new();
    o.read(true).write(true).create_new(true);
    // Private from the first byte, whatever the remote mode (an executable script must not land executable, R1 B1).
    #[cfg(unix)]
    o.mode(0o600);
    let mut dst = o
        .open(local_file)
        .await
        .map_err(|e| format!("couldn't create {}: {e}", local_file.display()))?;
    let ident = dst
        .metadata()
        .await
        .map(|m| file_id(&m))
        .map_err(|e| e.to_string());
    let result: Result<(String, Verified), Stop> = async {
        let _ = ident.clone()?;
        let read = fetch_editable(ctx, &from, &mut src, &mut dst, id, name).await?;
        dst.sync_all().await.map_err(|e| e.to_string())?;
        Ok(read)
    }
    .await;
    drop(dst);
    let (sha256, verified) = match result {
        Ok(r) => r,
        Err(e) => {
            // Only the file this transfer created is removed.
            if let Ok(ident) = &ident
                && still_ours(local_file, *ident).await
            {
                let _ = tokio::fs::remove_file(local_file).await;
            }
            return Err(e);
        }
    };
    Ok(Done {
        continued: None,
        changed: false,
        at: local_file.display().to_string(),
        bytes: total,
        verified,
        commit: Commit::Local,
        source: Seen::new(total, from.meta.mtime),
        edit: Some(from.baseline(sha256)),
    })
}

fn refuse_unless_file(path: &str, meta: &Meta) -> Result<(), Stop> {
    if meta.is_dir() {
        return Err(format!("{path} is a folder; only files can be edited").into());
    }
    if !meta.is_regular() {
        return Err(format!("{path} isn't a regular file; it can't be edited").into());
    }
    Ok(())
}

fn too_large(path: &str, size: u64) -> String {
    format!(
        "{path} is too large to edit here ({size} bytes; the limit is {} MiB): download it instead",
        MAX_EDIT_BYTES >> 20
    )
}

/// The SHA-256 of a remote file: computed on the server where it can be, else by reading the file (only up to
/// [`MAX_EDIT_BYTES`]). `None` when neither works. `Err` = cancelled.
async fn remote_sha256<F: RemoteFs>(
    ctx: &Ctx<'_, F>,
    path: &str,
    size: u64,
    id: u64,
) -> Result<Option<String>, Stop> {
    if let Ok(h) = hash_remote(ctx, path, size, id).await? {
        return Ok(Some(h));
    }
    if size > MAX_EDIT_BYTES {
        return Ok(None);
    }
    use sha2::Digest;
    let Ok(mut src) = ctx.fs.open_read(path).await else {
        return Ok(None);
    };
    let mut capped = (&mut src).take(MAX_EDIT_BYTES + 1);
    let mut h = sha2::Sha256::new();
    let mut buf = vec![0u8; CHUNK];
    let mut read = 0u64;
    loop {
        if ctx.control.stopped(id) {
            return Err(Stop::Cancelled);
        }
        match capped.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => {
                h.update(&buf[..n]);
                read += n as u64;
            }
            Err(_) => return Ok(None),
        }
    }
    drop(capped);
    if read > MAX_EDIT_BYTES || ctx.fs.finish_read(&mut src).await.is_err() {
        return Ok(None);
    }
    Ok(Some(hex(&h.finalize())))
}

/// Compares the hash of what we have with the remote file. As root no command can hash it: it is read back, and a file
/// that can't be is not trusted.
async fn check<F: RemoteFs>(
    ctx: &Ctx<'_, F>,
    ours: &str,
    path: &str,
    size: u64,
    id: u64,
) -> Result<Verified, Stop> {
    if ctx.fs.as_root().is_none() {
        return verify_checksum(ctx, Some(ours.to_string()), path, size, id).await;
    }
    match remote_sha256(ctx, path, size, id).await? {
        Some(theirs) => judge(ours.to_string(), Ok(theirs)),
        None => Err(format!("couldn't read {path} back to check it").into()),
    }
}

/// Owner, group and mode bits, when the server names all three.
fn identity(m: &Meta) -> Option<(u32, u32, u32)> {
    Some((m.uid?, m.gid?, m.permissions? & 0o7777))
}

/// As root: the finished temporary file `part` gets what only the keeper can carry over, and must then have the owner,
/// group and mode of `old`, the file it replaces (R1 M1). What it still lacks is asked about, before anything is
/// replaced.
#[allow(clippy::too_many_arguments)]
async fn as_the_old_one<F: RemoteFs>(
    ctx: &Ctx<'_, F>,
    root: &AsRoot,
    old: &Meta,
    target: &str,
    part: &str,
    approvals: &EditApprovals,
    id: u64,
    name: &str,
) -> Result<Meta, Stop> {
    let lost = root.keep(target, part).await;
    let m = ctx.fs.lstat(part).await.map_err(|e| e.to_string())?;
    if !m.is_regular() || identity(old).is_none() || identity(&m) != identity(old) {
        return Err(format!(
            "the new file didn't get the owner, group and permissions of {target}; nothing was replaced"
        )
        .into());
    }
    if lost.is_empty() {
        return Ok(m);
    }
    if approvals.lost.as_ref() == Some(&lost) {
        if !root.keeps() {
            root.accepted(target);
        }
        return Ok(m);
    }
    let what: Vec<&str> = (lost.iter())
        .map(|l| match l {
            Lost::Attributes => "extended attributes",
            Lost::Acl => "the access list (ACL)",
            Lost::Label => "the SELinux label",
            Lost::Links => "its other names (hard links), which keep the old content",
            Lost::Unknown => "maybe an access list (ACL) or a label: this server can't tell",
        })
        .collect();
    let detail = format!("replacing {target} would lose {}", what.join(", "));
    let kind = EditQuestionKind::AttributesLost { lost: lost.clone() };
    let shown = EditShown::Lost(lost);
    Err(ask(ctx, id, name, target, kind, shown, detail))
}

/// What is at `baseline.path` now, compared with the baseline: by kind, canonical path, size, time and SHA-256.
async fn verdict<F: RemoteFs>(
    ctx: &Ctx<'_, F>,
    baseline: &EditBaseline,
    id: u64,
) -> Result<Verdict, Stop> {
    let fs = ctx.fs;
    let path = &baseline.path;
    let m = match fs.lstat(path).await {
        Ok(m) => m,
        Err(e) => {
            // Only "known not to exist" is missing; "couldn't check" stops.
            return match fs.exists(path).await {
                Ok(false) => Ok(Verdict::Missing),
                _ => Err(format!(
                    "couldn't check {path} on the server ({e}); nothing was uploaded"
                )
                .into()),
            };
        }
    };
    if m.is_symlink() {
        let now = fs
            .canonicalize(path)
            .await
            .unwrap_or_else(|_| "a missing file".into());
        let why = format!("{path} is now a link to {now}");
        return Ok(Verdict::Retargeted { now, why });
    }
    if !m.is_regular() {
        let what = if m.is_dir() {
            "a folder"
        } else {
            "not a regular file"
        };
        return Ok(Verdict::Retargeted {
            now: path.clone(),
            why: format!("{path} is now {what}"),
        });
    }
    let canon = fs
        .canonicalize(path)
        .await
        .map_err(|e| format!("couldn't check {path} on the server ({e}); nothing was uploaded"))?;
    if &canon != path {
        let why = format!("{path} now resolves to {canon} (a folder on the way is a link now)");
        return Ok(Verdict::Retargeted { now: canon, why });
    }
    let size = m.size.unwrap_or(0);
    let sha256 = remote_sha256(ctx, path, size, id).await?;
    let same = size == baseline.size
        && m.mtime == baseline.mtime
        && match &sha256 {
            Some(h) => *h == baseline.sha256,
            // No hash to be had: size and time decide, and only when the server reports a time (R1 M2).
            None => m.mtime.is_some(),
        };
    Ok(if same {
        Verdict::Same(m)
    } else {
        Verdict::Changed(
            Sig {
                size,
                mtime: m.mtime,
                sha256,
            },
            m,
        )
    })
}

/// How an approved edit upload lands: over the file (`Some(meta)`, its attributes now) or onto a free name.
type Landing = Option<Meta>;

/// Applies the user's approvals to a verdict: where the upload may land, or the question to ask (sent here, then the
/// transfer parks).
fn admit<F: RemoteFs>(
    ctx: &Ctx<'_, F>,
    id: u64,
    name: &str,
    baseline: &EditBaseline,
    approvals: &EditApprovals,
    verdict: Verdict,
) -> Result<Landing, Stop> {
    let as_root = ctx.fs.as_root().is_some();
    let (kind, shown, detail) = match verdict {
        Verdict::Same(m) => return Ok(Some(m)),
        Verdict::Changed(sig, m) if approvals.replace.as_ref() == Some(&sig) => return Ok(Some(m)),
        // Root makes no new files here.
        Verdict::Missing if approvals.recreate && !as_root => return Ok(None),
        Verdict::Changed(sig, _) => (
            EditQuestionKind::Changed {
                size: sig.size,
                mtime: sig.mtime,
                sha256: sig.sha256.clone(),
            },
            EditShown::Changed(sig.clone()),
            format!(
                "{} changed on the server since it was opened for editing ({} bytes then, {} bytes now)",
                baseline.path, baseline.size, sig.size
            ),
        ),
        Verdict::Missing => (
            EditQuestionKind::Missing,
            EditShown::Missing,
            format!("{} is no longer on the server", baseline.path),
        ),
        Verdict::Retargeted { now, why } => (
            EditQuestionKind::Retargeted { now },
            EditShown::Retargeted,
            format!("{why}; your copy was not written there"),
        ),
    };
    Err(ask(ctx, id, name, &baseline.path, kind, shown, detail))
}

fn ask<F>(
    ctx: &Ctx<'_, F>,
    id: u64,
    name: &str,
    path: &str,
    kind: EditQuestionKind,
    shown: EditShown,
    detail: String,
) -> Stop {
    ctx.control.set_asked(id, true);
    (ctx.notify)(Event::EditQuestion {
        id,
        name: name.to_string(),
        kind,
        path: path.to_string(),
        detail,
    });
    Stop::Ask(Box::new(shown))
}

/// A private copy of the local file taken right before an upload, so a save during the upload can't mix two versions
/// (R1 M10). Removed when the upload ends, whatever happened.
struct Snapshot {
    path: PathBuf,
    ident: FileId,
    len: u64,
    mtime: Option<u32>,
}

impl Snapshot {
    async fn take(local: &Path) -> Result<Snapshot, Stop> {
        let dir = local
            .parent()
            .ok_or_else(|| format!("{} has no folder", local.display()))?;
        let name = local
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "edit".into());
        let stamp = |m: &std::fs::Metadata| (m.len(), m.modified().ok());
        for _ in 0..3 {
            let before = tokio::fs::symlink_metadata(local)
                .await
                .map_err(|e| format!("{}: {e}", local.display()))?;
            if !before.file_type().is_file() {
                return Err(format!(
                    "{} isn't a regular file; nothing was uploaded",
                    local.display()
                )
                .into());
            }
            let (path, mut dst) = create_local_part(dir, &name).await?;
            let ident = dst
                .metadata()
                .await
                .map(|m| file_id(&m))
                .map_err(|e| e.to_string());
            let copied = async {
                let mut src = tokio::fs::File::open(local).await?;
                let n = tokio::io::copy(&mut src, &mut dst).await?;
                dst.flush().await?;
                Ok::<u64, std::io::Error>(n)
            }
            .await;
            drop(dst);
            let after = tokio::fs::symlink_metadata(local).await;
            match (copied, after, ident) {
                (Ok(n), Ok(after), Ok(ident))
                    if n == before.len() && stamp(&after) == stamp(&before) =>
                {
                    return Ok(Snapshot {
                        path,
                        ident,
                        len: n,
                        mtime: mtime_secs(&before),
                    });
                }
                (Err(e), ..) => {
                    let _ = tokio::fs::remove_file(&path).await;
                    return Err(format!("couldn't read {}: {e}", local.display()).into());
                }
                // Saved again while it was copied: take it again.
                _ => {
                    let _ = tokio::fs::remove_file(&path).await;
                }
            }
        }
        Err(
            "the local copy kept changing while it was read; nothing was uploaded (try again)"
                .into(),
        )
    }

    async fn remove(self) {
        if still_ours(&self.path, self.ident).await {
            let _ = tokio::fs::remove_file(&self.path).await;
        }
    }
}

/// Uploads the local copy `local` onto `baseline.path` (see the module docs). `approvals` are the user's answers so far.
pub(crate) async fn upload_edit<F: RemoteFs>(
    ctx: &Ctx<'_, F>,
    local: &Path,
    baseline: &EditBaseline,
    approvals: &EditApprovals,
    id: u64,
    name: &str,
) -> Result<Done, Stop> {
    let fs = ctx.fs;
    edit_capable(fs.caps())?;
    if let Some(root) = fs.as_root() {
        only_roots_folders(fs, &baseline.path, root.uid).await?;
    }
    // Before anything is written: is the server's file still the one that was opened?
    let landing = admit(
        ctx,
        id,
        name,
        baseline,
        approvals,
        verdict(ctx, baseline, id).await?,
    )?;
    let snapshot = Snapshot::take(local).await?;
    let result = async {
        let mut src = (tokio::fs::File::open(&snapshot.path).await).map_err(|e| e.to_string())?;
        let what = (snapshot.len, snapshot.mtime);
        put(ctx, &mut src, what, baseline, approvals, landing, id, name).await
    }
    .await;
    snapshot.remove().await;
    result
}

/// Writes `contents` onto `baseline.path`, with the questions and checks of [`upload_edit`]. The time of the new file is
/// the server's.
async fn save_contents<F: RemoteFs>(
    ctx: &Ctx<'_, F>,
    contents: &Contents,
    baseline: &EditBaseline,
    approvals: &EditApprovals,
    id: u64,
    name: &str,
) -> Result<Done, Stop> {
    let fs = ctx.fs;
    edit_capable(fs.caps())?;
    if let Some(root) = fs.as_root() {
        only_roots_folders(fs, &baseline.path, root.uid).await?;
    }
    let found = verdict(ctx, baseline, id).await?;
    let landing = admit(ctx, id, name, baseline, approvals, found)?;
    let mut src = contents.bytes();
    let what = (src.len() as u64, None);
    put(ctx, &mut src, what, baseline, approvals, landing, id, name).await
}

/// Uploads the `total` bytes of `src` onto `baseline.path`; `mtime`: the time the new file gets.
#[allow(clippy::too_many_arguments)]
async fn put<F: RemoteFs, R: tokio::io::AsyncRead + Unpin>(
    ctx: &Ctx<'_, F>,
    src: &mut R,
    (total, mtime): (u64, Option<u32>),
    baseline: &EditBaseline,
    approvals: &EditApprovals,
    landing: Landing,
    id: u64,
    name: &str,
) -> Result<Done, Stop> {
    use sha2::Digest;
    let fs = ctx.fs;
    let target = &baseline.path;
    let dir = parent_remote(target);
    // The replaced file's mode (else the baseline's), and its owner where the server lets us keep it (R1 M4).
    let mode = landing
        .as_ref()
        .and_then(|m| m.permissions)
        .or(baseline.permissions)
        .map(|p| p & 0o7777);
    let owner = match (&landing, fs.as_root()) {
        // As it is now: somebody may have given the file to another owner since it was opened.
        (Some(m), Some(_)) => m.uid.zip(m.gid),
        _ => baseline.uid.zip(baseline.gid),
    };
    let (part, mut dst) = create_remote_part(fs, &dir, &basename(target)).await?;
    let result: Result<(Verified, Commit, EditBaseline), Stop> = async {
        let mut hasher = sha2::Sha256::new();
        let done = pump(ctx, src, &mut dst, id, name, total, Some(&mut hasher), true).await?;
        drain(ctx, &mut dst, id).await?;
        if done != total {
            return Err("the local copy changed during the upload; nothing was replaced".into());
        }
        let written = fs.finish(&mut dst).await.map_err(|e| e.to_string())?;
        if written != total {
            return Err(format!("size mismatch on the server: {written} of {total} bytes").into());
        }
        let seal = Seal {
            mtime,
            mode,
            owner,
        };
        let times_set = fs
            .seal(&mut dst, &part, seal)
            .await
            .map_err(|e| e.to_string())?;
        // Our own file's attributes, taken before the rename: the next baseline (R1 M3).
        let mut m = fs.lstat(&part).await.map_err(|e| e.to_string())?;
        if !m.is_regular() || m.size.unwrap_or(0) != total {
            return Err("the temporary file changed on the server; nothing was replaced".into());
        }
        if times_set
            && let (Some(got), Some(want)) = (m.mtime, mtime)
            && got.abs_diff(want) > 2
        {
            return Err(
                "the server didn't keep the modification time; the upload is not trusted".into(),
            );
        }
        let sha256 = hex(&hasher.finalize());
        let verified = check(ctx, &sha256, &part, total, id).await?;
        if let (Some(root), Some(old)) = (fs.as_root(), &landing) {
            m = as_the_old_one(ctx, root, old, target, &part, approvals, id, name).await?;
            // The keeper's programs are the server's: one that empties or rewrites the file must not get into place
            // (R2 N1).
            if m.size != Some(total) {
                return Err("the temporary file changed on the server; nothing was replaced".into());
            }
            check(ctx, &sha256, &part, total, id).await?;
        }
        // R1 M4: the new file is ours; if the old owner couldn't be kept, the user decides.
        let from = (baseline.uid, baseline.gid);
        let to = (m.uid, m.gid);
        if fs.as_root().is_none() && from != (None, None) && from != to && approvals.owner != Some((from, to)) {
            let show = |o: Owner| {
                let id = |v: Option<u32>| v.map_or_else(|| "?".to_string(), |v| v.to_string());
                format!("{}:{}", id(o.0), id(o.1))
            };
            let detail = format!(
                "replacing {target} would change its owner from {} to {} (the server didn't let MyXterm keep it)",
                show(from),
                show(to)
            );
            return Err(ask(
                ctx,
                id,
                name,
                target,
                EditQuestionKind::OwnerChange { from, to },
                EditShown::Owner(from, to),
                detail,
            ));
        }
        let next = EditBaseline {
            path: target.clone(),
            size: m.size.unwrap_or(total),
            mtime: m.mtime,
            sha256,
            uid: m.uid,
            gid: m.gid,
            permissions: m.permissions,
        };
        // Right before the rename: still what was approved? (The full check again, hash included.)
        for attempt in 0.. {
            let landing = admit(ctx, id, name, baseline, approvals, verdict(ctx, baseline, id).await?)?;
            if fs.as_root().is_some() && landing.as_ref().and_then(identity) != identity(&m) {
                return Err(format!(
                    "the owner or permissions of {target} changed just now; nothing was replaced, save again"
                )
                .into());
            }
            match commit_remote(ctx, &part, target, landing.is_some()).await {
                // Appeared in the instant before a no-clobber commit: check again (it asks).
                Err(e) if e.appeared && attempt < 3 => continue,
                Err(e) => return Err(e.into()),
                Ok(commit) => return Ok((verified, commit, next)),
            }
        }
        unreachable!("the loop returns")
    }
    .await;
    match result {
        Ok((verified, commit, next)) => Ok(Done {
            continued: None,
            changed: false,
            at: target.clone(),
            bytes: total,
            verified,
            commit,
            source: Seen::new(total, mtime),
            edit: Some(next),
        }),
        Err(e) => {
            fs.abort(&mut dst).await;
            drop(dst);
            if !matches!(e, Stop::FailedKeep(_)) {
                let removed = matches!(
                    tokio::time::timeout(CLEANUP_WAIT, fs.remove(&part)).await,
                    Ok(Ok(()))
                );
                if !removed {
                    ctx.control.strand(Stranded {
                        path: part.clone(),
                        owner: None,
                        what: Rest::File,
                    });
                }
                if !removed && let Stop::Failed(message) | Stop::Stalled(message) = e {
                    return Err(Stop::Failed(format!(
                        "{message}; the temporary file {part} couldn't be removed"
                    )));
                }
            }
            Err(e)
        }
    }
}

// ---- Files edited in this program (EDIT-001): never a copy on this computer's disk. ----

/// The bytes of a file. They exist in memory only and never reach a log.
#[derive(Clone, PartialEq, Eq)]
pub struct Contents(Arc<Vec<u8>>);

impl Contents {
    pub fn new(bytes: Vec<u8>) -> Contents {
        Contents(Arc::new(bytes))
    }

    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
}

impl std::fmt::Debug for Contents {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Contents({} bytes)", self.0.len())
    }
}

/// What [`crate::Files::read_edit`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditRead {
    /// All of the file, and what to compare it with when it is saved.
    Whole {
        contents: Contents,
        baseline: Box<EditBaseline>,
        verified: Verified,
    },
    /// More than [`MAX_EDIT_BYTES`]: nothing was read.
    TooLarge {
        /// The real file's path (links resolved).
        path: String,
        size: u64,
    },
}

/// Requests for files edited in memory.
#[derive(Debug)]
pub(crate) enum Ask {
    Read { id: u64, remote: String },
    Save(Save),
    Answer { id: u64, answer: EditAnswer },
    Cancel(u64),
}

#[derive(Debug, Clone)]
pub(crate) struct Save {
    pub id: u64,
    pub contents: Contents,
    pub baseline: Box<EditBaseline>,
    pub approvals: EditApprovals,
}

impl Ask {
    /// The transfer it starts, and its name.
    pub(crate) fn starts(&self) -> Option<(u64, String)> {
        match self {
            Ask::Read { id, remote } => Some((*id, basename(remote))),
            Ask::Save(s) => Some((s.id, basename(&s.baseline.path))),
            Ask::Answer { .. } | Ask::Cancel(_) => None,
        }
    }
}

/// Files waiting to be read or saved this way, per connection.
pub(crate) const MAX_ASKS: usize = 64;

/// Reads and saves files that are edited in memory, one after the other, beside the queue of transfers: a file someone
/// waits for doesn't stand behind a long download, and pausing the queue doesn't hold it.
pub(crate) async fn serve<F: RemoteFs>(ctx: &Ctx<'_, F>, mut asks: mpsc::Receiver<Ask>) {
    let control = ctx.control;
    let mut waiting: VecDeque<Ask> = VecDeque::new();
    let mut parked: HashMap<u64, (Save, EditShown)> = HashMap::new();
    let end = |id: u64, e: Event| {
        control.finish(id);
        (ctx.notify)(e);
    };
    let skipped = |s: &Save| Event::TransferSkipped {
        id: s.id,
        name: basename(&s.baseline.path),
        reason: "kept your copy; nothing was written on the server".into(),
    };
    let cancelled = |id: u64, name: String| Event::TransferCancelled { id, name };
    // What doesn't start anything is done at once.
    let sort = |ask: Ask,
                waiting: &mut VecDeque<Ask>,
                parked: &mut HashMap<u64, (Save, EditShown)>| match ask {
        Ask::Answer { id, answer } => {
            let Some((mut s, shown)) = parked.remove(&id) else {
                return;
            };
            if answer == EditAnswer::Keep {
                end(id, skipped(&s));
            } else if s.approvals.approve(&shown) {
                waiting.push_front(Ask::Save(s));
            } else {
                parked.insert(id, (s, shown));
            }
        }
        // One that waits or runs sees it by itself.
        Ask::Cancel(id) => {
            if let Some((s, _)) = parked.remove(&id) {
                end(id, cancelled(id, basename(&s.baseline.path)));
            }
        }
        ask => waiting.push_back(ask),
    };
    let mut open = true;
    loop {
        let Some(ask) = waiting.pop_front() else {
            if !open {
                break;
            }
            match asks.recv().await {
                Some(ask) => sort(ask, &mut waiting, &mut parked),
                None => open = false,
            }
            continue;
        };
        let Some((id, name)) = ask.starts() else {
            continue;
        };
        if control.stopped(id) {
            end(id, cancelled(id, name));
            continue;
        }
        // Closed: the connection ended, or nobody listens any more.
        if !open {
            let message = "the SSH connection ended".into();
            end(id, Event::TransferFailed { id, name, message });
            continue;
        }
        let run = async {
            match &ask {
                Ask::Read { remote, .. } => {
                    let read = read_contents(ctx, remote, id, &name).await?;
                    Ok(Event::EditRead { id, read })
                }
                Ask::Save(s) => {
                    let done =
                        save_contents(ctx, &s.contents, &s.baseline, &s.approvals, id, &name)
                            .await?;
                    let baseline = done.edit.ok_or("the save ended without a result")?;
                    Ok(Event::EditUploaded {
                        id,
                        name: name.clone(),
                        baseline,
                        verified: done.verified,
                        commit: done.commit,
                    })
                }
                Ask::Answer { .. } | Ask::Cancel(_) => Err(Stop::Cancelled),
            }
        };
        let result = {
            let mut run = std::pin::pin!(run);
            loop {
                tokio::select! {
                    r = &mut run => break r,
                    next = asks.recv(), if open => match next {
                        Some(next) => sort(next, &mut waiting, &mut parked),
                        None => open = false,
                    },
                }
            }
        };
        match (result, ask) {
            (Ok(e), _) => end(id, e),
            (Err(Stop::Ask(shown)), Ask::Save(s)) => {
                parked.insert(id, (s, *shown));
            }
            (Err(Stop::Cancelled), _) => end(id, cancelled(id, name)),
            (Err(stop), _) => {
                let message = stop.into_message();
                end(id, Event::TransferFailed { id, name, message });
            }
        }
    }
    for (id, (s, _)) in parked {
        let name = basename(&s.baseline.path);
        let message = "the SSH connection ended".into();
        end(id, Event::TransferFailed { id, name, message });
    }
}

async fn read_contents<F: RemoteFs>(
    ctx: &Ctx<'_, F>,
    remote: &str,
    id: u64,
    name: &str,
) -> Result<EditRead, Stop> {
    let mut from = open_editable(ctx, remote).await?;
    let size = from.size();
    let Some(mut src) = from.src.take() else {
        return Ok(EditRead::TooLarge {
            path: from.path,
            size,
        });
    };
    let mut dst = std::io::Cursor::new(Vec::with_capacity(size as usize));
    let (sha256, verified) = fetch_editable(ctx, &from, &mut src, &mut dst, id, name).await?;
    Ok(EditRead::Whole {
        contents: Contents::new(dst.into_inner()),
        baseline: Box::new(from.baseline(sha256)),
        verified,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sftp_caps() -> Caps {
        Caps {
            exclusive_create: true,
            verify_by_handle: true,
            noclobber_commit: NoclobberCommit::Link,
            atomic_replace: true,
            hash: HashCap::Sha256,
            exact_mtime: true,
            set_mtime: true,
            set_mode: true,
            lstat: true,
            concurrent_ops: true,
            utf8_names: true,
            in_place_new: false,
            staged_upload: false,
            implicit_folders: false,
            read_from: false,
        }
    }

    #[test]
    fn only_a_back_end_with_a_checked_replace_can_edit() {
        assert!(edit_capable(sftp_caps()).is_ok());
        // FTP: no exclusive create, no handles, no atomic replace.
        let ftp = Caps {
            exclusive_create: false,
            verify_by_handle: false,
            noclobber_commit: NoclobberCommit::CheckedRename,
            atomic_replace: false,
            lstat: false,
            ..sftp_caps()
        };
        // SCP: writes in place, no rename at all.
        let scp = Caps {
            noclobber_commit: NoclobberCommit::None,
            in_place_new: true,
            read_from: false,
            ..ftp
        };
        for caps in [ftp, scp] {
            match edit_capable(caps) {
                Err(Stop::Failed(m)) => assert!(m.contains("needs SFTP"), "{m}"),
                other => panic!("expected a refusal, got {other:?}"),
            }
        }
    }

    #[test]
    fn an_approval_covers_exactly_what_the_question_showed() {
        let sig = Sig {
            size: 3,
            mtime: Some(9),
            sha256: Some("ab".into()),
        };
        let mut a = EditApprovals::default();
        assert!(a.approve(&EditShown::Changed(sig.clone())));
        assert_eq!(a.replace.as_ref(), Some(&sig));
        assert!(!a.recreate && a.owner.is_none());
        assert!(a.approve(&EditShown::Missing));
        assert!(a.recreate);
        let (from, to) = ((Some(0), Some(0)), (Some(1), Some(1)));
        assert!(a.approve(&EditShown::Owner(from, to)));
        assert_eq!(a.owner, Some((from, to)));
        let before = a.clone();
        assert!(
            !a.approve(&EditShown::Retargeted),
            "a changed path is only ever answered with keep"
        );
        assert_eq!(a, before);
    }
}
