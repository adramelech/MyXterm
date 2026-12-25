//! How much of what an app wrote to a TCP socket may wait there unsent (shared folders in the RDP helper, review
//! RDP_FOLDERS_GATEWAY_R1 M6).
//!
//! A socket takes megabytes at once. On a slow line everything written after them, a key press included, waits until they
//! are sent. `TCP_NOTSENT_LOWAT` limits only what hasn't been sent, not what waits for an answer, so a fast line stays
//! fast: [`has_room`] says no while more than that is unsent, and bulk data waits with the app, behind the keys.
//!
//! macOS and Linux. Windows has no such option; there the caller makes the send buffer small.

#![cfg_attr(not(unix), forbid(unsafe_code))]
#![cfg(unix)]

use std::ffi::{c_int, c_short, c_void};
use std::os::fd::{AsFd, AsRawFd as _};

const IPPROTO_TCP: c_int = 6;
#[cfg(any(target_os = "macos", target_os = "ios"))]
const TCP_NOTSENT_LOWAT: c_int = 0x201;
#[cfg(not(any(target_os = "macos", target_os = "ios")))]
const TCP_NOTSENT_LOWAT: c_int = 25;
const POLLOUT: c_short = 4;

#[cfg(any(target_os = "macos", target_os = "ios"))]
type Count = std::ffi::c_uint;
#[cfg(not(any(target_os = "macos", target_os = "ios")))]
type Count = std::ffi::c_ulong;

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: c_short,
    revents: c_short,
}

unsafe extern "C" {
    fn setsockopt(fd: c_int, level: c_int, name: c_int, value: *const c_void, len: u32) -> c_int;
    fn poll(fds: *mut PollFd, count: Count, timeout: c_int) -> c_int;
}

/// At most about `bytes` wait unsent before the socket counts as full.
pub fn limit_unsent(socket: &impl AsFd, bytes: u32) -> std::io::Result<()> {
    let value = c_int::try_from(bytes).unwrap_or(c_int::MAX);
    // SAFETY: the descriptor is borrowed for the call; the value is one readable `int` of the stated size.
    let r = unsafe {
        setsockopt(
            socket.as_fd().as_raw_fd(),
            IPPROTO_TCP,
            TCP_NOTSENT_LOWAT,
            (&raw const value).cast(),
            size_of::<c_int>() as u32,
        )
    };
    if r == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Whether the socket takes more now (also when it is broken: the write then says so). Never waits.
pub fn has_room(socket: &impl AsFd) -> bool {
    let mut p = PollFd {
        fd: socket.as_fd().as_raw_fd(),
        events: POLLOUT,
        revents: 0,
    };
    // SAFETY: one valid entry, borrowed descriptor, no waiting.
    let n = unsafe { poll(&mut p, 1, 0) };
    n != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;
    use std::net::{TcpListener, TcpStream};

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    const RCVBUF: (c_int, c_int) = (0xffff, 0x1002);
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    const RCVBUF: (c_int, c_int) = (1, 8);

    /// The other side's buffer keeps this size. Left to the system it grows by itself, on a busy computer by more
    /// than our own buffer holds, and the two runs of a test can't be compared.
    fn fixed_receive_buffer(l: &TcpListener) {
        let size: c_int = 64 << 10;
        // SAFETY: the descriptor is borrowed for the call; the value is one readable `int` of the stated size.
        let r = unsafe {
            setsockopt(
                l.as_fd().as_raw_fd(),
                RCVBUF.0,
                RCVBUF.1,
                (&raw const size).cast(),
                size_of::<c_int>() as u32,
            )
        };
        assert_eq!(r, 0, "{}", std::io::Error::last_os_error());
    }

    /// Writes 4 KiB at a time while there is room, to somebody who doesn't read.
    fn taken(limit: Option<u32>) -> usize {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        fixed_receive_buffer(&l);
        let mut s = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let _peer = l.accept().unwrap();
        s.set_nonblocking(true).unwrap();
        if let Some(n) = limit {
            limit_unsent(&s, n).unwrap();
        }
        let mut sent = 0;
        while sent < 64 << 20 && has_room(&s) {
            match s.write(&[0; 4096]) {
                Ok(n) => sent += n,
                Err(_) => break,
            }
        }
        sent
    }

    /// Both fill the other side's buffer; only the unlimited one also fills ours.
    #[test]
    fn a_full_line_leaves_little_unsent() {
        let (free, limited) = (taken(None), taken(Some(8 << 10)));
        println!("limited {limited}, without a limit {free}");
        assert!(
            limited + (32 << 10) < free,
            "limited {limited}, without a limit {free}"
        );
    }
}
