//! The sockets between MyXterm and its X server: a pair on 127.0.0.1 on Windows, an unnamed pair of Unix sockets elsewhere,
//! where nothing has to listen for it, not even for a moment.
//!
//! A Unix socket can carry open files, and on macOS even a plain `read` puts them into the reader's table, where nobody
//! knows their numbers and nobody closes them (measured on macOS 26). A server that a remote program has taken over could
//! fill MyXterm's table that way, and then no tab could open anything. So whatever comes from the server is read with
//! [`take`] and never with `read`.

#[cfg(not(unix))]
pub use std::net::TcpStream as Socket;
#[cfg(unix)]
pub use std::os::unix::net::UnixStream as Socket;
#[cfg(not(unix))]
pub use tokio::net::TcpStream as Near;
#[cfg(unix)]
pub use unix::{Near, take};

/// Pairs of sockets that no program started meanwhile gets: macOS can't make them closed-on-start in one step, so there
/// MyXterm starts no program for that moment.
#[cfg(unix)]
pub fn pairs<const N: usize>() -> std::io::Result<[(Socket, Socket); N]> {
    let make = || {
        let all: std::io::Result<Vec<_>> = (0..N).map(|_| Socket::pair()).collect();
        all?.try_into()
            .map_err(|_| std::io::ErrorKind::Other.into())
    };
    #[cfg(target_os = "macos")]
    return match myxterm_spawn_lock::start_alone(TURN, |_| {}, make) {
        Ok((made, _)) => made,
        Err(_) => Err(std::io::ErrorKind::ResourceBusy.into()),
    };
    #[cfg(not(target_os = "macos"))]
    make()
}

#[cfg(target_os = "macos")]
const TURN: std::time::Duration = std::time::Duration::from_secs(3);

/// (our end, the end for the server), and nobody else is part of it.
#[cfg(unix)]
pub async fn checked_pair() -> std::io::Result<(Near, Socket)> {
    // It may have to wait for its turn.
    let made = tokio::task::spawn_blocking(pairs::<1>).await;
    let [(ours, theirs)] = made.map_err(std::io::Error::other)??;
    ours.set_nonblocking(true)?;
    theirs.set_nonblocking(true)?;
    Ok((Near::from_std(ours)?, theirs))
}

#[cfg(not(unix))]
pub use crate::pair::checked_pair;

#[cfg(unix)]
mod unix {
    use super::Socket;
    use rustix::io::Errno;
    use rustix::net::{RecvAncillaryBuffer, RecvFlags, ReturnFlags, recvmsg};
    use std::io::{self, IoSliceMut};
    use std::mem::MaybeUninit;
    use std::os::fd::AsFd;
    use std::pin::Pin;
    use std::task::{Context, Poll, ready};
    use tokio::io::{AsyncRead, AsyncWrite, Interest, ReadBuf};
    use tokio::net::UnixStream;

    /// More than one message can carry (macOS takes 254 descriptors in one, Linux 253).
    const SPACE: usize = 8192;

    /// `read`, but descriptors that come along are closed at once.
    pub fn take(from: impl AsFd, buf: &mut [u8]) -> io::Result<usize> {
        let mut space = [MaybeUninit::uninit(); SPACE];
        let mut rights = RecvAncillaryBuffer::new(&mut space);
        let got = loop {
            let mut to = [IoSliceMut::new(buf)];
            match recvmsg(&from, &mut to, &mut rights, RecvFlags::empty()) {
                Err(Errno::INTR) => {}
                r => break r?,
            }
        };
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

        /// A program that starts in that moment would get the pair, and its windows would never close.
        #[cfg(target_os = "macos")]
        #[tokio::test]
        async fn a_pair_waits_until_no_program_starts() {
            let (tell, starts) = std::sync::mpsc::channel();
            let other = std::thread::spawn(move || {
                myxterm_spawn_lock::start(|| {
                    tell.send(()).unwrap();
                    std::thread::sleep(Duration::from_millis(300));
                    std::time::Instant::now()
                })
            });
            starts.recv().unwrap();
            let _pair = crate::checked_pair().await.unwrap();
            let made = std::time::Instant::now();
            assert!(made >= other.join().unwrap(), "made during a start");
        }

        #[tokio::test]
        async fn also_on_the_way_through_tokio() {
            let (mut ours, theirs) = crate::checked_pair().await.unwrap();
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
}
