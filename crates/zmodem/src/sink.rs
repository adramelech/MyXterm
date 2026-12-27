//! Local files: a download is written to its own hidden temporary file and only put in place, under a free name,
//! once complete; an upload reads one regular file opened once.

// That edition starts no program here.
#[cfg(all(target_os = "macos", feature = "mac-app-store"))]
use myxterm_spawn_lock as _;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// A file being received.
pub(crate) struct Download {
    pub(crate) part: PathBuf,
    file: Option<BufWriter<File>>,
    hasher: Sha256,
    pub(crate) written: u64,
    /// The size the remote end announced; 0 = unknown (ZMODEM can't tell 0 from absent).
    pub(crate) announced: u64,
    /// The name as the remote end sent it (lossy, controls stripped), for the summary.
    pub(crate) remote_name: String,
    /// The sanitized name we will try first.
    pub(crate) name: String,
    pub(crate) dir: PathBuf,
}

fn random_hex() -> String {
    let mut b = [0u8; 12];
    if getrandom::fill(&mut b).is_err() {
        // Exclusive create still protects us; the name is only less unpredictable.
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        b.copy_from_slice(&t.to_le_bytes()[..12]);
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl Download {
    /// Creates the temporary file `.name.myxterm-<random>.part` in `dir`: exclusive create, private (0600) while in
    /// flight. Nothing existing is ever opened or truncated.
    pub(crate) fn create(
        dir: &Path,
        name: &str,
        remote_name: String,
        announced: u64,
    ) -> io::Result<Download> {
        let mut last = None;
        for _ in 0..8 {
            let part = dir.join(format!(".{name}.myxterm-{}.part", random_hex()));
            let mut o = std::fs::OpenOptions::new();
            o.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
            match o.open(&part) {
                Ok(f) => {
                    return Ok(Download {
                        part,
                        file: Some(BufWriter::with_capacity(64 * 1024, f)),
                        hasher: Sha256::new(),
                        written: 0,
                        announced,
                        remote_name,
                        name: name.to_string(),
                        dir: dir.to_path_buf(),
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => last = Some(e),
                Err(e) => return Err(e),
            }
        }
        Err(last.unwrap_or_else(|| io::Error::other("couldn't create a temporary file")))
    }

    pub(crate) fn write(&mut self, data: &[u8]) -> io::Result<()> {
        let f = self
            .file
            .as_mut()
            .ok_or_else(|| io::Error::other("closed"))?;
        f.write_all(data)?;
        self.hasher.update(data);
        self.written += data.len() as u64;
        Ok(())
    }

    /// Flushes the buffer (cheap: one write call); [`Download::commit`] does the slow part on the worker.
    pub(crate) fn flush(&mut self) -> io::Result<()> {
        match self.file.as_mut() {
            Some(f) => f.flush(),
            None => Ok(()),
        }
    }

    /// Syncs the data, then puts the file in place under the first free name (`name`, `name (1)`, … `name (999)`):
    /// a hard link that fails rather than replace a file, with a checked rename where links aren't supported. Returns
    /// the final path and the SHA-256 (hex). The temporary file is removed either way.
    pub(crate) fn commit(mut self) -> (Result<PathBuf, String>, String) {
        let file = self.file.take();
        let (part, name, dir) = (self.part.clone(), self.name.clone(), self.dir.clone());
        let sha = self
            .hasher
            .clone()
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let result = (|| {
            let f = file
                .ok_or("already closed")?
                .into_inner()
                .map_err(|e| e.error().to_string())?;
            f.sync_all().map_err(|e| e.to_string())?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                // Readable like any download; never executable, whatever mode the remote end announced.
                let _ = f.set_permissions(std::fs::Permissions::from_mode(0o644));
            }
            drop(f);
            for n in 0..1000 {
                let target = dir.join(crate::name::numbered(&name, n));
                match std::fs::hard_link(&part, &target) {
                    Ok(()) => return Ok(target),
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(_) => {
                        // No hard links here (exFAT, many SMB shares): copy into an exclusively created file, which
                        // can't replace one that appeared meanwhile (a rename could, ZMODEM_R2).
                        let mut o = std::fs::OpenOptions::new();
                        o.write(true).create_new(true);
                        #[cfg(unix)]
                        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o644);
                        let mut dst = match o.open(&target) {
                            Ok(f) => f,
                            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                            Err(e) => return Err(format!("{}: {e}", target.display())),
                        };
                        let copied = File::open(&part)
                            .and_then(|mut src| io::copy(&mut src, &mut dst))
                            .and_then(|_| dst.sync_all());
                        return match copied {
                            Ok(()) => Ok(target.clone()),
                            Err(e) => {
                                drop(dst);
                                let _ = std::fs::remove_file(&target);
                                Err(format!("{}: {e}", target.display()))
                            }
                        };
                    }
                }
            }
            Err(format!("no free name for {name} in {}", dir.display()))
        })();
        let _ = std::fs::remove_file(&part);
        if let Ok(p) = &result {
            mark_downloaded(p);
            #[cfg(unix)]
            if let Ok(d) = File::open(&dir) {
                let _ = d.sync_all();
            }
        }
        (result, sha)
    }

    /// Removes the temporary file (cancel, failure). Dropping does the same.
    pub(crate) fn discard(self) {}
}

impl Drop for Download {
    /// A download that is dropped for any reason (cancel, failure, a second ZFILE, the worker unwinding) never
    /// leaves its temporary file behind; after a commit the name is already gone, so this does nothing.
    fn drop(&mut self) {
        drop(self.file.take());
        let _ = std::fs::remove_file(&self.part);
    }
}

/// Marks a received file as coming from elsewhere, like a browser download: macOS quarantine, the Windows Mark of
/// the Web. Best effort.
#[cfg_attr(feature = "mac-app-store", allow(unused_variables))]
fn mark_downloaded(path: &Path) {
    // In the App Store edition macOS marks what the sandboxed app writes by itself.
    #[cfg(all(target_os = "macos", not(feature = "mac-app-store")))]
    {
        use myxterm_spawn_lock::RunElsewhere as _;
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = std::process::Command::new("/usr/bin/xattr")
            .arg("-w")
            .arg("com.apple.quarantine")
            .arg(format!("0081;{secs:08x};MyXterm;"))
            .arg(path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status_elsewhere();
    }
    #[cfg(windows)]
    {
        let mut ads = path.as_os_str().to_owned();
        ads.push(":Zone.Identifier");
        let _ = std::fs::write(PathBuf::from(ads), "[ZoneTransfer]\r\nZoneId=3\r\n");
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = path;
}

/// A local file being sent: a regular file, opened once; its size is taken from the open handle.
pub(crate) struct Upload {
    file: File,
    pub(crate) size: u64,
    pub(crate) name: String,
    pub(crate) modified: Option<u32>,
    pub(crate) path: PathBuf,
    /// Bytes handed to the protocol, retransmissions included (capped against a receiver that rewinds forever).
    pub(crate) sent_total: u64,
    /// Highest offset handed to the protocol.
    pub(crate) high: u64,
}

impl Upload {
    pub(crate) fn open(path: &Path) -> Result<Upload, String> {
        let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let meta = file
            .metadata()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if !meta.is_file() {
            return Err(format!("{} is not a regular file", path.display()));
        }
        if meta.len() > u64::from(u32::MAX) {
            return Err(format!(
                "{} is larger than ZMODEM can send (4 GiB)",
                path.display()
            ));
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".into());
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .and_then(|d| u32::try_from(d.as_secs()).ok());
        Ok(Upload {
            file,
            size: meta.len(),
            name,
            modified,
            path: path.to_path_buf(),
            sent_total: 0,
            high: 0,
        })
    }

    /// Reads up to `max` bytes at `offset` into `buf`. Fails if the file shrank.
    pub(crate) fn read_at(
        &mut self,
        offset: u64,
        max: usize,
        buf: &mut Vec<u8>,
    ) -> Result<(), String> {
        let want = max.min(self.size.saturating_sub(offset) as usize);
        buf.resize(want, 0);
        self.file
            .seek(SeekFrom::Start(offset))
            .and_then(|_| self.file.read_exact(buf))
            .map_err(|e| {
                if e.kind() == io::ErrorKind::UnexpectedEof {
                    format!("{} changed while it was being sent", self.path.display())
                } else {
                    format!("{}: {e}", self.path.display())
                }
            })?;
        self.sent_total += want as u64;
        self.high = self.high.max(offset + want as u64);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("myxterm-zmodem-{tag}-{}", random_hex()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_download_never_replaces_an_existing_file() {
        let d = tmpdir("commit");
        std::fs::write(d.join("a.txt"), b"keep").unwrap();
        std::fs::write(d.join("a (1).txt"), b"keep too").unwrap();
        let mut dl = Download::create(&d, "a.txt", "a.txt".into(), 5).unwrap();
        dl.write(b"hello").unwrap();
        dl.flush().unwrap();
        let part = dl.part.clone();
        let (res, sha) = dl.commit();
        let path = res.unwrap();
        assert_eq!(path, d.join("a (2).txt"));
        assert_eq!(std::fs::read(&path).unwrap(), b"hello");
        assert_eq!(std::fs::read(d.join("a.txt")).unwrap(), b"keep");
        assert_eq!(
            sha,
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
        assert!(!part.exists(), "temporary file removed");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o644);
        }
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_discarded_download_leaves_nothing() {
        let d = tmpdir("discard");
        let mut dl = Download::create(&d, "b.bin", "b.bin".into(), 0).unwrap();
        dl.write(&[1, 2, 3]).unwrap();
        dl.discard();
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn an_upload_source_must_be_a_regular_file() {
        let d = tmpdir("upload");
        assert!(Upload::open(&d).is_err());
        std::fs::write(d.join("x"), b"0123456789").unwrap();
        let mut u = Upload::open(&d.join("x")).unwrap();
        let mut buf = Vec::new();
        u.read_at(8, 1024, &mut buf).unwrap();
        assert_eq!(buf, b"89");
        std::fs::write(d.join("x"), b"01").unwrap();
        assert!(u.read_at(0, 1024, &mut buf).is_err(), "shrank");
        std::fs::remove_dir_all(d).unwrap();
    }
}
