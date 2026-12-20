//! The bridge's connector on macOS and Linux: a Unix socket in the checked per-user control directory (design 5.2).
//! No token: only a process of the same user can create a socket in a 0700 directory it owns, and against a same-user
//! process a token adds nothing (design 2.1).

use crate::bridge::{Conn, Connector};
use crate::endpoint::{self, check_control_dir};
use crate::wire::ErrorCode;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

/// Deadline for the handshake (review R2-M8).
pub const HANDSHAKE_DEADLINE: Duration = Duration::from_secs(5);

/// Connects to the socket at `path`, after checking its directory.
pub struct UnixConnector {
    pub path: PathBuf,
    pub uid: u32,
}

impl UnixConnector {
    pub fn new(path: PathBuf) -> UnixConnector {
        UnixConnector {
            path,
            uid: endpoint::current_uid(),
        }
    }
}

impl Connector for UnixConnector {
    fn open(&self) -> Result<Conn, ErrorCode> {
        let dir = self.path.parent().ok_or(ErrorCode::AppNotRunning)?;
        check_control_dir(dir, self.uid).map_err(|_| ErrorCode::AppNotRunning)?;
        let s = UnixStream::connect(&self.path).map_err(|_| ErrorCode::AppNotRunning)?;
        s.set_read_timeout(Some(HANDSHAKE_DEADLINE))
            .map_err(|_| ErrorCode::AppNotRunning)?;
        // Addendum 7.1 (review S2): an app that stops reading never holds the bridge's stdin thread; the call then
        // fails as not sent.
        s.set_write_timeout(Some(crate::bridge::IPC_WRITE_TIMEOUT))
            .map_err(|_| ErrorCode::AppNotRunning)?;
        let r = s.try_clone().map_err(|_| ErrorCode::AppNotRunning)?;
        let w = s.try_clone().map_err(|_| ErrorCode::AppNotRunning)?;
        let ctl = s.try_clone().map_err(|_| ErrorCode::AppNotRunning)?;
        Ok(Conn {
            reader: Box::new(r),
            writer: Box::new(w),
            shutdown: Box::new(move || {
                let _ = s.shutdown(std::net::Shutdown::Both);
            }),
            // The timeout is a property of the socket, shared by every handle to it.
            ready: Some(Box::new(move || {
                let _ = ctl.set_read_timeout(None);
            })),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::handshake;
    use crate::wire::{self, ToApp, ToBridge};
    use std::os::unix::net::UnixListener;

    #[test]
    fn connects_only_through_a_private_directory() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("run");
        endpoint::ensure_control_dir(&dir, endpoint::current_uid()).unwrap();
        let path = dir.join("x.sock");
        let l = UnixListener::bind(&path).unwrap();
        let app = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let b = wire::read_frame(&mut s, wire::PRE_AUTH_MAX)
                .unwrap()
                .unwrap();
            assert!(matches!(
                wire::parse::<ToApp>(&b).unwrap(),
                ToApp::Hello { .. }
            ));
            wire::write_frame(
                &mut s,
                &ToBridge::Challenge {
                    nonce_s: hex::encode([5u8; 32]),
                    proof: None,
                },
            )
            .unwrap();
            let b = wire::read_frame(&mut s, wire::PRE_AUTH_MAX)
                .unwrap()
                .unwrap();
            assert_eq!(
                wire::parse::<ToApp>(&b).unwrap(),
                ToApp::Proof { proof: None }
            );
            wire::write_frame(&mut s, &ToBridge::Welcome).unwrap();
        });
        let c = UnixConnector::new(path.clone());
        let conn = handshake(c.open().unwrap(), "opencode-7f3a", None).unwrap();
        (conn.ready.unwrap())();
        app.join().unwrap();
        // A directory others can read is refused before connecting.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(c.open(), Err(ErrorCode::AppNotRunning)));
    }

    #[test]
    fn a_silent_endpoint_hits_the_handshake_deadline() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("run");
        endpoint::ensure_control_dir(&dir, endpoint::current_uid()).unwrap();
        let path = dir.join("y.sock");
        let l = UnixListener::bind(&path).unwrap();
        let hold = std::thread::spawn(move || {
            let (s, _) = l.accept().unwrap();
            std::thread::sleep(HANDSHAKE_DEADLINE + Duration::from_secs(1));
            drop(s);
        });
        let started = std::time::Instant::now();
        let r = handshake(
            UnixConnector::new(path).open().unwrap(),
            "opencode-7f3a",
            None,
        );
        assert!(r.is_err());
        assert!(started.elapsed() < HANDSHAKE_DEADLINE + Duration::from_millis(900));
        hold.join().unwrap();
    }
}
