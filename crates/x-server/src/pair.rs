//! A connected pair of sockets on 127.0.0.1 that no other program can be part of.

use std::io::{Error, ErrorKind, Result};
use std::net::{Ipv4Addr, TcpStream as StdStream};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

const PAIR_TIME: Duration = Duration::from_secs(2);

/// (our end, the end for the server). The port is open for the moment of one connect. A stranger that comes first is
/// closed; if another program took our connect, ours never arrives here and this fails.
///
/// The sockets of std and tokio are not inheritable on Windows, accepted ones included (measured with the C launcher;
/// the platform layer's start test has to show it for this code too).
pub async fn checked_pair() -> Result<(TcpStream, StdStream)> {
    timeout(PAIR_TIME, async {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let to = l.local_addr()?;
        let ours = TcpStream::connect(to).await?;
        let me = ours.local_addr()?;
        loop {
            let (theirs, from) = l.accept().await?;
            if from == me && theirs.local_addr()? == ours.peer_addr()? {
                ours.set_nodelay(true)?;
                theirs.set_nodelay(true)?;
                return Ok((ours, theirs.into_std()?));
            }
        }
    })
    .await
    .unwrap_or_else(|_| Err(Error::from(ErrorKind::TimedOut)))
}
