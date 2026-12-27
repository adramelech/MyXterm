//! Is a cookie still a *limited* one? Asked on a connection of our own, before a remote program gets through.
//!
//! Desktops let every program of the signed-in user in without a cookie (`SI:localuser:…`, both Xorg and XWayland). Such a
//! server also takes a cookie that it doesn't know, and then nothing limits the program. That happens when the X server was
//! started again since the cookie was made: XWayland does so whenever it is needed. The remote program would silently have
//! the whole display (measured on Rocky 9 with mutter, 2026-12-27).
//!
//! The SECURITY extension made the cookie, so the server has it, and hides it from every limited program. A connection that
//! can see it isn't limited.

use super::setup::{self, Header};
use std::io::{Error, ErrorKind, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const QUERY_EXTENSION: u8 = 98;
const NAME: &[u8; 8] = b"SECURITY";

/// What the X server makes of a cookie.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rights {
    Limited,
    /// Everything a program on this computer may do.
    Full,
    /// It doesn't let the cookie in at all.
    None,
}

/// Asks the X server at the other end of `s`, a fresh connection.
pub async fn rights(mut s: impl super::Duplex, cookie: &[u8]) -> Result<Rights> {
    let hello = Header {
        order: b'l',
        major: [11, 0],
        minor: [0, 0],
    };
    s.write_all(&setup::rewrite(hello, Some(cookie))).await?;
    let mut head = [0u8; 8];
    s.read_exact(&mut head).await?;
    if head[0] != 1 {
        return Ok(Rights::None);
    }
    // At most 256 KB, and nothing of it is kept.
    let rest = u64::from(u16::from_le_bytes([head[6], head[7]])) * 4;
    let mut about = (&mut s).take(rest);
    if tokio::io::copy(&mut about, &mut tokio::io::sink()).await? != rest {
        return Err(ErrorKind::UnexpectedEof.into());
    }
    let mut ask = vec![QUERY_EXTENSION, 0, 4, 0, NAME.len() as u8, 0, 0, 0];
    ask.extend_from_slice(NAME);
    s.write_all(&ask).await?;
    let mut answer = [0u8; 32];
    s.read_exact(&mut answer).await?;
    match (answer[0], answer[8]) {
        (1, 0) => Ok(Rights::Limited),
        (1, _) => Ok(Rights::Full),
        _ => Err(Error::new(ErrorKind::InvalidData, "a strange answer")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An X server that answers with these bytes: setup, then the reply.
    async fn asked(setup: Vec<u8>, reply: Vec<u8>) -> Result<Rights> {
        let (near, mut far) = tokio::io::duplex(1 << 20);
        let server = tokio::spawn(async move {
            let mut hello = [0u8; 48];
            far.read_exact(&mut hello).await.unwrap();
            assert_eq!(&hello[32..], &[9; 16]);
            far.write_all(&setup).await.unwrap();
            if !reply.is_empty() {
                let mut ask = [0u8; 16];
                far.read_exact(&mut ask).await.unwrap();
                assert_eq!(&ask, b"\x62\0\x04\0\x08\0\0\0SECURITY");
                far.write_all(&reply).await.unwrap();
            }
        });
        let r = rights(near, &[9; 16]).await;
        server.await.unwrap();
        r
    }

    fn let_in() -> Vec<u8> {
        let mut v = vec![1, 0, 11, 0, 0, 0, 0xff, 0xff];
        v.resize(8 + 0xffff * 4, 7);
        v
    }

    fn reply(first: u8, present: u8) -> Vec<u8> {
        let mut v = vec![0u8; 32];
        (v[0], v[8]) = (first, present);
        v
    }

    #[tokio::test]
    async fn only_a_server_that_hides_security_limits() {
        assert_eq!(asked(let_in(), reply(1, 0)).await.unwrap(), Rights::Limited);
        assert_eq!(asked(let_in(), reply(1, 1)).await.unwrap(), Rights::Full);
        let refused = vec![0, 0, 11, 0, 0, 0, 0, 0];
        assert_eq!(asked(refused, vec![]).await.unwrap(), Rights::None);
    }

    #[tokio::test]
    async fn a_strange_or_cut_answer_is_an_error() {
        assert!(asked(let_in(), reply(0, 0)).await.is_err());
        assert!(asked(let_in()[..100].to_vec(), vec![]).await.is_err());
        assert!(asked(vec![1, 0], vec![]).await.is_err());
    }
}
