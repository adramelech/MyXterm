//! Waiting for data or an urgent byte.

use std::io;
use std::time::Duration;

/// What a socket has to say. An error or the end of the data counts as data: the next read tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Ready {
    pub data: bool,
    pub urgent: bool,
}

fn timespec(limit: Option<Duration>) -> Option<rustix::event::Timespec> {
    limit.and_then(|d| rustix::event::Timespec::try_from(d).ok())
}

/// `poll` reports no urgent byte on macOS and iOS, whatever is asked for (tried on macOS 26.6: neither `POLLPRI` nor
/// `POLLRDBAND`); `select` does, as an exceptional condition. So does kqueue (`EVFILT_EXCEPT`), at the price of one more
/// descriptor for each tab and of more unsafe code.
///
/// C's `fd_set` ends at descriptor 1023. These sets don't: they are as long as the descriptor needs, and rustix calls the
/// `select` of Apple that has no limit.
#[cfg(target_vendor = "apple")]
#[allow(unsafe_code)]
pub(crate) fn wait(
    sock: &socket2::Socket,
    urgent: bool,
    limit: Option<Duration>,
) -> io::Result<Option<Ready>> {
    use rustix::event::{FdSetElement, FdSetIter, fd_set_insert, fd_set_num_elements, select};
    use std::os::fd::AsRawFd;
    /// Two sets for descriptors up to 1023; the heap only for higher ones.
    const NEAR: usize = 2 * 1024 / (8 * size_of::<FdSetElement>());
    let fd = sock.as_raw_fd();
    let len = fd_set_num_elements(1, fd + 1);
    let mut near = [FdSetElement::default(); NEAR];
    let mut far = Vec::new();
    let sets = if 2 * len <= NEAR {
        &mut near[..2 * len]
    } else {
        far.resize(2 * len, FdSetElement::default());
        &mut far[..]
    };
    let (read, except) = sets.split_at_mut(len);
    fd_set_insert(read, fd);
    if urgent {
        fd_set_insert(except, fd);
    }
    // SAFETY: `select` asks that every descriptor in the sets is open. The only one is that of `sock`, which is borrowed
    // and so stays open until this returns. The length of the sets is no part of it: rustix checks it and panics.
    let n = unsafe {
        select(
            fd + 1,
            Some(&mut *read),
            None,
            Some(&mut *except),
            timespec(limit).as_ref(),
        )
    }?;
    let has = |set: &[FdSetElement]| FdSetIter::new(set).next().is_some();
    Ok((n > 0).then(|| Ready {
        data: has(read),
        urgent: has(except),
    }))
}

#[cfg(not(target_vendor = "apple"))]
pub(crate) fn wait(
    sock: &socket2::Socket,
    urgent: bool,
    limit: Option<Duration>,
) -> io::Result<Option<Ready>> {
    use rustix::event::{PollFd, PollFlags, poll};
    /// `WSAPoll` refuses `POLLPRI`; there urgent data is the priority band.
    const URGENT: PollFlags = if cfg!(windows) {
        PollFlags::RDBAND
    } else {
        PollFlags::PRI
    };
    const DATA: PollFlags = if cfg!(windows) {
        PollFlags::RDNORM
    } else {
        PollFlags::IN
    };
    let want = if urgent { DATA | URGENT } else { DATA };
    let mut fds = [PollFd::new(sock, want)];
    if poll(&mut fds, timespec(limit).as_ref())? == 0 {
        return Ok(None);
    }
    let got = fds[0].revents();
    Ok(Some(Ready {
        data: got.intersects(DATA | PollFlags::HUP | PollFlags::ERR),
        urgent: got.contains(URGENT),
    }))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    use std::io::Write;
    use std::os::fd::AsRawFd;

    /// A program with many tabs gets there; C's `fd_set` would be written past its end.
    #[test]
    fn a_descriptor_past_1023_waits_like_any_other() {
        let had = getrlimit(Resource::Nofile);
        if had.current.is_some_and(|n| n < 4096) {
            let more = Rlimit {
                current: Some(4096),
                maximum: had.maximum,
            };
            setrlimit(Resource::Nofile, more).expect("more descriptors");
        }
        let door = std::net::TcpListener::bind("127.0.0.1:0").expect("door");
        let here = std::net::TcpStream::connect(door.local_addr().expect("address")).expect("in");
        let there = socket2::Socket::from(door.accept().expect("guest").0);
        for min in [1023, 1024, 1500, 3000] {
            let fd = rustix::io::fcntl_dupfd_cloexec(&here, min).expect("a high descriptor");
            let sock = socket2::Socket::from(fd);
            assert!(sock.as_raw_fd() >= min);
            let short = Some(Duration::from_millis(50));
            let long = Some(Duration::from_secs(10));
            assert_eq!(wait(&sock, true, short).expect("quiet"), None);
            there.send_out_of_band(&[0x80]).expect("urgent");
            let got = wait(&sock, true, long).expect("asked").expect("urgent");
            assert!(got.urgent, "{min}: {got:?}");
            let mut b = [0u8; 1];
            rustix::net::recv(&sock, &mut b[..], rustix::net::RecvFlags::OOB).expect("read");
            assert_eq!(b, [0x80]);
            (&there).write_all(b"x").expect("data");
            let got = wait(&sock, false, long).expect("text").expect("data");
            assert!(got.data && !got.urgent, "{min}: {got:?}");
            std::io::Read::read_exact(&mut &sock, &mut b).expect("x");
        }
    }
}
