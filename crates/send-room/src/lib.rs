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

    unsafe extern "C" {
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        fn getsockopt(
            fd: c_int,
            level: c_int,
            name: c_int,
            value: *mut c_void,
            len: *mut u32,
        ) -> c_int;
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        fn ioctl(fd: c_int, request: std::ffi::c_ulong, ...) -> c_int;
    }

    /// Bytes in our send buffer: what the other side hasn't taken yet.
    fn waiting(s: &TcpStream) -> usize {
        let mut n: c_int = 0;
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        let r = {
            let mut len = size_of::<c_int>() as u32;
            // SAFETY: borrowed descriptor; the value (SOL_SOCKET, SO_NWRITE) is one writable `int` of the stated size.
            unsafe {
                getsockopt(
                    s.as_raw_fd(),
                    0xffff,
                    0x1024,
                    (&raw mut n).cast(),
                    &raw mut len,
                )
            }
        };
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        // SAFETY: borrowed descriptor; SIOCOUTQ writes one `int`.
        let r = unsafe { ioctl(s.as_raw_fd(), 0x5411, &raw mut n) };
        assert_eq!(r, 0, "{}", std::io::Error::last_os_error());
        usize::try_from(n).unwrap()
    }

    /// Writes 4 KiB at a time while there is room, to somebody who doesn't read. Returns what then waits with us.
    fn left_waiting(limit: Option<u32>) -> usize {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        fixed_receive_buffer(&l);
        let mut s = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let _peer = l.accept().unwrap();
        s.set_nonblocking(true).unwrap();
        if let Some(n) = limit {
            limit_unsent(&s, n).unwrap();
        }
        // Full means that it stays full: a moment later the other side may have taken some more.
        let (mut sent, mut quiet) = (0, 0);
        while sent < 64 << 20 && quiet < 20 {
            if !has_room(&s) {
                quiet += 1;
                std::thread::sleep(std::time::Duration::from_millis(5));
                continue;
            }
            quiet = 0;
            match s.write(&[0; 4096]) {
                Ok(n) => sent += n,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => panic!("{e}"),
            }
        }
        waiting(&s)
    }

    /// Asked of the socket itself. How much went out in all differs from run to run by more than the limit is.
    #[test]
    fn a_full_line_leaves_little_unsent() {
        let (free, limited) = (left_waiting(None), left_waiting(Some(8 << 10)));
        println!("limited {limited}, without a limit {free}");
        assert!(
            limited <= 32 << 10,
            "limited {limited}, without a limit {free}"
        );
        assert!(
            free > 2 * limited,
            "limited {limited}, without a limit {free}"
        );
    }
}
