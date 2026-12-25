//! The X setup packet of a client, and the check that a server really keeps to its mode.

use crate::{ANSWER_TIME, Cookie};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::timeout;
use zeroize::Zeroizing;

const NAME: &[u8; 18] = b"MIT-MAGIC-COOKIE-1";
const HEADER: usize = 12;
/// Header, 18-byte name padded to 20, 16 bytes of cookie. The only accepted form, so no more is ever read before the check.
const SETUP: usize = HEADER + 20 + 16;
const NO_COOKIE: &str = "MyXterm: no valid cookie";
/// Largest reply taken from the server during the mode check.
const REPLY_MAX: usize = 256 * 1024;

/// Limited clients may use only what the X SECURITY extension leaves an untrusted program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Limited,
    Full,
}

pub(crate) type Head = [u8; HEADER];

pub(crate) async fn read_setup<C>(client: &mut C, remote: &Cookie) -> Result<Head, &'static str>
where
    C: AsyncRead + Unpin,
{
    let mut head = [0u8; HEADER];
    client.read_exact(&mut head).await.map_err(|_| "")?;
    match head[0] {
        b'l' => {}
        b'B' => return Err("MyXterm: big-endian programs are not supported"),
        _ => return Err(""),
    }
    if [head[6], head[7], head[8], head[9]] != [18, 0, 16, 0] {
        return Err(NO_COOKIE);
    }
    let mut body = Zeroizing::new([0u8; SETUP - HEADER]);
    client.read_exact(&mut body[..]).await.map_err(|_| "")?;
    let mut diff = 0u8;
    for (a, b) in body[..18].iter().zip(NAME) {
        diff |= a ^ b;
    }
    for (a, b) in body[20..].iter().zip(remote.iter()) {
        diff |= a ^ b;
    }
    if std::hint::black_box(diff) == 0 {
        Ok(head)
    } else {
        Err(NO_COOKIE)
    }
}

/// The setup for the server: the client's version, the server's cookie, everything else built fresh.
pub(crate) fn setup(head: Head, cookie: &Cookie) -> Zeroizing<[u8; SETUP]> {
    let mut p = Zeroizing::new([0u8; SETUP]);
    p[0] = b'l';
    p[2..6].copy_from_slice(&head[2..6]);
    p[6] = 18;
    p[8] = 16;
    p[HEADER..HEADER + 18].copy_from_slice(NAME);
    p[HEADER + 20..].copy_from_slice(&cookie[..]);
    p
}

/// The X protocol's "failed" answer, always in the client's byte order for the only text that can go to a big-endian one.
pub(crate) fn refusal(why: &str) -> Vec<u8> {
    let big = why.contains("big-endian");
    let len = why.len().min(255);
    let words = len.div_ceil(4) as u16;
    let two = |n: u16| {
        if big {
            n.to_be_bytes()
        } else {
            n.to_le_bytes()
        }
    };
    let mut p = vec![0, len as u8];
    p.extend(two(11));
    p.extend(two(0));
    p.extend(two(words));
    p.extend(&why.as_bytes()[..len]);
    p.resize(8 + usize::from(words) * 4, 0);
    p
}

/// Whether the extensions a server offers fit the mode it was started in. Limited: exactly BIG-REQUESTS and XC-MISC; one
/// more name means that its clients are trusted. Full: RENDER is there. Never: XTEST and RECORD.
pub fn mode_is_right(mode: Mode, offered: &[impl AsRef<[u8]>]) -> bool {
    let has = |n: &[u8]| offered.iter().any(|o| o.as_ref() == n);
    if has(b"XTEST") || has(b"RECORD") {
        return false;
    }
    match mode {
        Mode::Limited => offered.len() == 2 && has(b"BIG-REQUESTS") && has(b"XC-MISC"),
        Mode::Full => has(b"RENDER"),
    }
}

/// Logs in with the server's cookie, as every later client will, and asks for its extensions. To be done at every start
/// before the first remote client; `false` (also: no answer in time, nonsense) means end the server.
pub async fn verify_mode<S>(server: &mut S, cookie: &Cookie, mode: Mode) -> bool
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let ask = async {
        let head = [b'l', 0, 11, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        server.write_all(&setup(head, cookie)[..]).await.ok()?;
        let mut r = [0u8; 8];
        server.read_exact(&mut r).await.ok()?;
        if r[0] != 1 {
            return None;
        }
        read_some(server, usize::from(u16::from_le_bytes([r[6], r[7]])) * 4).await?;
        server.write_all(&[99, 0, 1, 0]).await.ok()?; // ListExtensions
        let mut r = [0u8; 32];
        server.read_exact(&mut r).await.ok()?;
        if r[0] != 1 {
            return None;
        }
        let words = u32::from_le_bytes([r[4], r[5], r[6], r[7]]);
        let list = read_some(server, usize::try_from(words).ok()?.checked_mul(4)?).await?;
        let mut names = Vec::new();
        let mut rest = &list[..];
        for _ in 0..r[1] {
            let (&n, tail) = rest.split_first()?;
            let (name, tail) = tail.split_at_checked(usize::from(n))?;
            names.push(name.to_vec());
            rest = tail;
        }
        Some(mode_is_right(mode, &names))
    };
    timeout(ANSWER_TIME, ask)
        .await
        .ok()
        .flatten()
        .unwrap_or(false)
}

async fn read_some<S: AsyncRead + Unpin>(server: &mut S, n: usize) -> Option<Vec<u8>> {
    if n > REPLY_MAX {
        return None;
    }
    let mut b = vec![0u8; n];
    server.read_exact(&mut b).await.ok()?;
    Some(b)
}
