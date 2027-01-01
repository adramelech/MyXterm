//! Reading from an X server over a Unix socket.
//!
//! A Unix socket can carry open files, and on macOS even a plain `read` puts them into the reader's table, where nobody
//! knows their numbers and nobody closes them (measured on macOS 26). A remote program that makes the X server send some
//! could fill MyXterm's table that way, and then no tab could open anything. So whatever comes from an X server is read
//! with [`take`] and never with `read`.

use rustix::io::Errno;
use rustix::net::{RecvAncillaryBuffer, RecvFlags, RecvMsg, ReturnFlags, recvmsg};
use std::io::{self, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream as Socket;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use tokio::io::{AsyncRead, AsyncWrite, Interest, ReadBuf};
use tokio::net::UnixStream;

/// More than one message can carry (macOS takes 254 descriptors in one, Linux 253).
const SPACE: usize = 8192;

/// A program that another thread starts in the moment before they are closed doesn't get them either.
#[cfg(not(target_vendor = "apple"))]
const FLAGS: RecvFlags = RecvFlags::CMSG_CLOEXEC;
/// macOS has no such flag.
#[cfg(target_vendor = "apple")]
const FLAGS: RecvFlags = RecvFlags::empty();

/// One message and the descriptors that come along with it.
fn receive(
    from: impl AsFd,
    buf: &mut [u8],
    rights: &mut RecvAncillaryBuffer<'_>,
) -> io::Result<RecvMsg> {
    loop {
        let mut to = [IoSliceMut::new(buf)];
        match recvmsg(&from, &mut to, rights, FLAGS) {
            Err(Errno::INTR) => {}
            r => return Ok(r?),
        }
    }
}

/// `read`, but descriptors that come along are closed at once.
pub fn take(from: impl AsFd, buf: &mut [u8]) -> io::Result<usize> {
    let mut space = [MaybeUninit::uninit(); SPACE];
    let mut rights = RecvAncillaryBuffer::new(&mut space);
    let got = receive(from, buf, &mut rights)?;
    rights.drain().for_each(drop);
    match got.flags.contains(ReturnFlags::CTRUNC) {
        true => Err(io::ErrorKind::InvalidData.into()),
        false => Ok(got.bytes),
    }
}

/// Our end, for tokio. Reads with [`take`].
pub struct Near(UnixStream);

impl Near {
    pub fn from_std(s: Socket) -> io::Result<Near> {
        Ok(Near(UnixStream::from_std(s)?))
    }

    pub fn into_std(self) -> io::Result<Socket> {
        self.0.into_std()
    }
}

impl AsyncRead for Near {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        loop {
            ready!(self.0.poll_read_ready(cx))?;
            let to = buf.initialize_unfilled();
            match self.0.try_io(Interest::READABLE, || take(&self.0, to)) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Ok(n) => {
                    buf.advance(n);
                    return Poll::Ready(Ok(()));
                }
                Err(e) => return Poll::Ready(Err(e)),
            }
        }
    }
}

impl AsyncWrite for Near {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        b: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, b)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
    use std::io::{IoSlice, Read};
    use std::time::Duration;
    use tokio::io::AsyncReadExt;

    /// Sends one byte with `n` copies of `what`.
    fn send(to: &Socket, what: &Socket, n: usize) {
        let fds = vec![what.as_fd(); n];
        let rights = SendAncillaryMessage::ScmRights(&fds);
        let mut space = vec![MaybeUninit::uninit(); rights.size()];
        let mut with = SendAncillaryBuffer::new(&mut space);
        assert!(with.push(rights));
        sendmsg(to, &[IoSlice::new(b"x")], &mut with, SendFlags::empty())
            .unwrap_or_else(|e| panic!("{n}: {e}"));
    }

    /// The far end hears nothing until every copy is closed.
    fn all_closed(far: &mut Socket) {
        assert_eq!(far.read(&mut [0]).unwrap(), 0, "a copy is still open");
    }

    #[test]
    fn what_comes_along_is_closed() {
        let (theirs, ours) = Socket::pair().unwrap();
        let (mut far, near) = Socket::pair().unwrap();
        far.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        for n in [1, 253, 2] {
            send(&theirs, &near, n);
            let mut b = [0; 4096];
            assert_eq!(take(&ours, &mut b).unwrap(), 1);
        }
        drop(near);
        all_closed(&mut far);
        drop(theirs);
        assert_eq!(take(&ours, &mut [0; 9]).unwrap(), 0);
    }

    /// Between the read and the close another thread may start a program, which must not inherit them.
    #[cfg(not(target_vendor = "apple"))]
    #[test]
    fn what_comes_along_is_not_for_programs_started_meanwhile() {
        use rustix::io::{FdFlags, fcntl_getfd};
        use rustix::net::RecvAncillaryMessage;
        let (theirs, ours) = Socket::pair().unwrap();
        send(&theirs, &ours, 3);
        let mut space = [MaybeUninit::uninit(); SPACE];
        let mut rights = RecvAncillaryBuffer::new(&mut space);
        receive(&ours, &mut [0; 9], &mut rights).unwrap();
        let mut came = 0;
        for m in rights.drain() {
            if let RecvAncillaryMessage::ScmRights(fds) = m {
                for fd in fds {
                    assert!(fcntl_getfd(&fd).unwrap().contains(FdFlags::CLOEXEC));
                    came += 1;
                }
            }
        }
        assert_eq!(came, 3);
    }

    #[tokio::test]
    async fn also_on_the_way_through_tokio() {
        let (theirs, ours) = Socket::pair().unwrap();
        ours.set_nonblocking(true).unwrap();
        let mut ours = Near::from_std(ours).unwrap();
        let (mut far, near) = Socket::pair().unwrap();
        far.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        for _ in 0..20 {
            send(&theirs, &near, 200);
            assert_eq!(ours.read_u8().await.unwrap(), b'x');
        }
        drop(near);
        all_closed(&mut far);
        drop(theirs);
        assert_eq!(ours.read(&mut [0; 9]).await.unwrap(), 0);
    }
}
