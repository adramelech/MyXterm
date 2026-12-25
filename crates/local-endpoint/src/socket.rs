//! A listening socket that is never taken from a live owner and never removed on behalf of one.

use crate::{current_uid, ensure_control_dir};
use std::io;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How often, and how far apart, a taken name is tried: the instance before this one released the lock as it died, and
/// the system may close its socket a moment later.
const TRIES: u32 = 20;
const BETWEEN: Duration = Duration::from_millis(100);

/// The peer's uid, from the kernel.
pub fn peer_uid(s: &UnixStream) -> io::Result<u32> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use nix::sys::socket::{getsockopt, sockopt::PeerCredentials};
        getsockopt(s, PeerCredentials)
            .map(|c| c.uid())
            .map_err(io::Error::from)
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        nix::unistd::getpeereid(s)
            .map(|(uid, _)| uid.as_raw())
            .map_err(io::Error::from)
    }
}

/// Removes a socket left by a crashed instance. One that still answers is not stale, whatever the lock says: on some
/// network file systems two processes can hold it (OPEN_IN_RUNNING_464 review M6). Anything that is not this user's
/// socket is left alone and refused.
fn clear_stale(path: &Path, uid: u32) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_socket() && m.uid() == uid => {
            if UnixStream::connect(path).is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "another MyXterm answers on this endpoint",
                ));
            }
            std::fs::remove_file(path)
        }
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "the endpoint path is taken by something else",
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn id(path: &Path) -> io::Result<(u64, u64, i64, i64)> {
    let m = std::fs::symlink_metadata(path)?;
    Ok((m.dev(), m.ino(), m.ctime(), m.ctime_nsec()))
}

/// The name of a socket this process bound. Dropping it removes the name, unless it is another socket's by now.
#[derive(Debug)]
pub struct OwnedSocket {
    path: PathBuf,
    /// Device, inode and change time at bind (inode numbers are used again).
    id: (u64, u64, i64, i64),
}

impl OwnedSocket {
    /// Binds `path` (0600) in its checked control folder, created if missing. Call only while holding the endpoint's
    /// [`crate::Lock`]. Waits up to two seconds for a name that still answers.
    pub fn bind(path: &Path) -> io::Result<(OwnedSocket, UnixListener)> {
        let uid = current_uid();
        let dir = path
            .parent()
            .ok_or_else(|| io::Error::other("the socket path has no folder"))?;
        ensure_control_dir(dir, uid).map_err(|e| io::Error::other(e.to_string()))?;
        let mut tries = 1;
        while let Err(e) = clear_stale(path, uid) {
            if e.kind() != io::ErrorKind::AddrInUse || tries == TRIES {
                return Err(e);
            }
            tries += 1;
            std::thread::sleep(BETWEEN);
        }
        let listener = UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        let owned = OwnedSocket {
            path: path.to_owned(),
            id: id(path)?,
        };
        Ok((owned, listener))
    }
}

impl Drop for OwnedSocket {
    fn drop(&mut self) {
        if id(&self.path).is_ok_and(|now| now == self.id) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stale_socket_goes_a_live_one_stays() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("run/x.sock");
        let (a, listening) = OwnedSocket::bind(&p).unwrap();
        // Somebody answers: refused, and the socket is still theirs.
        let e = OwnedSocket::bind(&p).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AddrInUse);
        assert!(UnixStream::connect(&p).is_ok());
        // The owner crashed: its name is taken over, and its late drop leaves the new socket alone.
        // The system closes a dead process's descriptors one by one: the lock was free first.
        let dying = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(listening);
        });
        let (b, _listening) = OwnedSocket::bind(&p).unwrap();
        dying.join().unwrap();
        drop(a);
        assert!(p.exists());
        drop(b);
        assert!(!p.exists());
        // Not a socket: left alone.
        std::fs::write(&p, b"mine").unwrap();
        assert_eq!(
            OwnedSocket::bind(&p).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read(&p).unwrap(), b"mine");
    }
}
