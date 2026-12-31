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
/// `POLLRDBAND`); `select` does, as an exceptional condition.
#[cfg(target_vendor = "apple")]
#[allow(unsafe_code)]
pub(crate) fn wait(
    sock: &socket2::Socket,
    urgent: bool,
    limit: Option<Duration>,
) -> io::Result<Option<Ready>> {
    use rustix::event::{FdSetElement, FdSetIter, fd_set_insert, fd_set_num_elements, select};
    use std::os::fd::AsRawFd;
    /// Room for 10,240 descriptors, the usual most of a program here, without the heap.
    const ROOM: usize = 320;
    let fd = sock.as_raw_fd();
    let len = fd_set_num_elements(1, fd + 1);
    if len > ROOM {
        return Err(io::Error::other("too many open files"));
    }
    let mut read = [FdSetElement::default(); ROOM];
    let mut except = [FdSetElement::default(); ROOM];
    let (read, except) = (&mut read[..len], &mut except[..len]);
    fd_set_insert(read, fd);
    if urgent {
        fd_set_insert(except, fd);
    }
    // SAFETY: the only descriptor in the sets is that of `sock`, which is borrowed and so open until this returns. Both
    // slices have the length that `fd_set_num_elements` gives for it.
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
