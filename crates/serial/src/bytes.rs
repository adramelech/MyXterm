//! The other end of a virtual machine's serial port on macOS and Linux (SER-101): a Unix socket (QEMU, libvirt, VMware,
//! UTM) or a pseudo-terminal (QEMU's `-serial pty`, socat). Bytes in and out, nothing of a line.

use crate::{OpenError, WRITE_TIMEOUT};
use nix::poll::{PollFd, PollFlags, poll};
use std::fs::File;
use std::io::{self, Write as _};
use std::os::fd::{AsRawFd as _, OwnedFd};
use std::os::unix::fs::FileTypeExt as _;
use std::os::unix::net::UnixStream;

pub(crate) struct End {
    pub reader: File,
    pub writer: Writer,
}

/// `/dev/pts/3`, or `/dev/ttys003` on macOS.
pub(crate) fn is_pty(path: &str) -> bool {
    path.starts_with("/dev/pts/") || cfg!(target_os = "macos") && path.starts_with("/dev/ttys")
}

/// Opens `path` if it is a socket, or a pseudo-terminal that can't be opened as a port. `None`: a port, or nothing at all.
pub(crate) fn open(path: &str) -> Result<Option<End>, OpenError> {
    let Ok(meta) = std::fs::metadata(path) else {
        // Outside /dev nothing but a virtual port is meant.
        return if crate::is_virtual(path) && !is_pty(path) {
            Err(match std::fs::symlink_metadata(path).err() {
                Some(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                    OpenError::NotYours(path.into())
                }
                _ => OpenError::NobodyThere(path.into()),
            })
        } else {
            Ok(None)
        };
    };
    let file = if meta.file_type().is_socket() {
        let s = UnixStream::connect(path).map_err(|e| failed(path, e))?;
        s.set_nonblocking(true).map_err(|e| failed(path, e))?;
        File::from(OwnedFd::from(s))
    } else if meta.file_type().is_char_device() {
        // socat makes a link to one with a name of its own.
        let real = std::fs::canonicalize(path).unwrap_or_default();
        if !cfg!(target_os = "macos") || !is_pty(&real.to_string_lossy()) {
            return Ok(None);
        }
        pty(path).map_err(|e| failed(path, e))?
    } else {
        return Err(OpenError::Other(format!(
            "{path} is neither a serial port nor a socket"
        )));
    };
    let writer = Writer(file.try_clone().map_err(|e| failed(path, e))?);
    Ok(Some(End {
        reader: file,
        writer,
    }))
}

fn failed(path: &str, e: io::Error) -> OpenError {
    match e.kind() {
        io::ErrorKind::PermissionDenied => OpenError::NotYours(path.into()),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => {
            OpenError::NobodyThere(path.into())
        }
        _ => OpenError::Other(format!("couldn't open {path}: {e}")),
    }
}

/// macOS sets no speed on a pseudo-terminal, so `serialport` can't open one there. Raw, or it would echo and wait for lines.
fn pty(path: &str) -> io::Result<File> {
    use nix::sys::termios::{SetArg, cfmakeraw, tcgetattr, tcsetattr};
    use std::os::unix::fs::OpenOptionsExt as _;
    let f = File::options()
        .read(true)
        .write(true)
        .custom_flags(nix::libc::O_NOCTTY | nix::libc::O_NONBLOCK)
        .open(path)?;
    let mut t = tcgetattr(f.as_raw_fd())?;
    cfmakeraw(&mut t);
    tcsetattr(f.as_raw_fd(), SetArg::TCSANOW, &t)?;
    Ok(f)
}

/// The writing half: waits at most [`WRITE_TIMEOUT`] for a machine that takes nothing.
pub(crate) struct Writer(File);

impl Writer {
    pub(crate) fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        loop {
            match self.0.write(buf) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                other => return other,
            }
            let mut fds = [PollFd::new(self.0.as_raw_fd(), PollFlags::POLLOUT)];
            let ms = i32::try_from(WRITE_TIMEOUT.as_millis()).unwrap_or(i32::MAX);
            match poll(&mut fds, ms) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "the virtual machine takes no input",
                    ));
                }
                Ok(_) | Err(nix::errno::Errno::EINTR) => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
}
