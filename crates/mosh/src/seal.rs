//! The only code that touches the cipher: AES-128-OCB3 with a 12-byte nonce and a 16-byte tag, no associated data (W 2).
//!
//! **A nonce must never be used twice with one key** (RFC 7253, 5.1). So there is one [`Channel`] per key, made from the
//! key by value; the counter lives in it alone, goes up before a packet is sealed and never comes back, not even for a
//! packet that couldn't be sent. No function takes a number, and nothing here can be copied or written to disk.
//!
//! Crate `ocb3` 0.2.0, whose source was read on 2026-12-31 (lib.rs, SHA-256
//! 2e22f040383ac31879af43fcd3c8b03c54facdfda60b26a6d96c9e0c9ebd564e), because it was never
//! audited. Found: tags are compared in constant time (`ctutils`); tables are indexed by block numbers and shifted by
//! nonce bits only, both public; no panic for our lengths. Not good, and covered here: with a wrong tag the text stays
//! in the buffer, so it is wiped. Left over: values derived from the key aren't wiped when the cipher is dropped (AES's
//! own are).

#![deny(clippy::indexing_slicing, clippy::arithmetic_side_effects)]

use crate::key::SessionKey;
use crate::limits::{MAX_DATAGRAM, MAX_SENT, MIN_DATAGRAM};
use ocb3::Ocb3;
use ocb3::aead::array::Array;
use ocb3::aead::consts::{U12, U16};
use ocb3::{AeadInOut, KeyInit};
use zeroize::Zeroize;

/// 8 precomputed values are enough for 255 blocks (4,080 bytes).
type Cipher = Ocb3<aes::Aes128, U12, U16, 8>;

const CLEAR: usize = 8;
const TAG: usize = 16;
/// Set in packets to the client (W 2).
const TO_CLIENT: u64 = 1 << 63;
/// We stop here: 700 years at 50 packets a second, and far below what the cipher or the 63 bits allow.
pub(crate) const LAST_NUMBER: u64 = 1 << 40;
/// Text that fits into one datagram of ours.
pub(crate) const MAX_PLAIN: usize = MAX_SENT - CLEAR - TAG;

/// One datagram to send.
pub struct Datagram {
    buf: [u8; MAX_SENT],
    len: usize,
}

impl Default for Datagram {
    fn default() -> Self {
        Datagram {
            buf: [0; MAX_SENT],
            len: 0,
        }
    }
}

impl Datagram {
    pub fn bytes(&self) -> &[u8] {
        self.buf.get(..self.len).unwrap_or_default()
    }
}

/// Every number is used up. The session has to end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct UsedUp;

/// Why a packet was dropped. Never shown to the sender.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// Too short or too long.
    Length,
    /// One of our own, sent back to us.
    Direction,
    /// Not from the holder of the key.
    Tag,
    /// This number was here already, or is so old that we can't tell.
    Again,
}

/// An authentic packet.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Opened<'a> {
    /// Its number is higher than all before.
    pub fresh: bool,
    pub plain: &'a [u8],
}

pub(crate) struct Channel {
    cipher: Cipher,
    /// Direction bit of the packets we seal.
    out: u64,
    next: u64,
    seen: Window,
}

/// The highest number that came, and which of the 64 up to it.
#[derive(Default)]
struct Window {
    newest: Option<u64>,
    bits: u64,
}

impl Window {
    /// `Some(fresh)`, or `None` if it can't be told from a repeated one.
    fn look(&self, n: u64) -> Option<bool> {
        let Some(newest) = self.newest else {
            return Some(true);
        };
        if n > newest {
            return Some(true);
        }
        let back = newest.saturating_sub(n);
        (back < 64 && self.bits >> back & 1 == 0).then_some(false)
    }

    fn mark(&mut self, n: u64) {
        let newest = self.newest.unwrap_or(n);
        if n >= newest {
            let up = n.saturating_sub(newest);
            self.bits = if up < 64 { self.bits << up } else { 0 } | 1;
            self.newest = Some(n);
        } else {
            self.bits |= 1u64
                .checked_shl(u32::try_from(newest.saturating_sub(n)).unwrap_or(64))
                .unwrap_or(0);
        }
    }
}

impl Channel {
    pub(crate) fn client(key: SessionKey) -> Channel {
        Self::new(&key, 0)
    }

    /// The other side, for the fake server only.
    #[cfg(any(test, feature = "fake-server"))]
    pub(crate) fn server(key: &SessionKey) -> Channel {
        Self::new(key, TO_CLIENT)
    }

    fn new(key: &SessionKey, out: u64) -> Channel {
        Channel {
            cipher: Cipher::new(&Array(*key.bytes())),
            out,
            next: 0,
            seen: Window::default(),
        }
    }

    /// Seals what `write` puts into the buffer (it returns the length) under the next number.
    pub(crate) fn seal(
        &mut self,
        out: &mut Datagram,
        write: impl FnOnce(&mut [u8; MAX_PLAIN]) -> usize,
    ) -> Result<(), UsedUp> {
        let number = self.next;
        if number >= LAST_NUMBER {
            return Err(UsedUp);
        }
        self.next = number.saturating_add(1);
        out.len = 0;
        let clear = (number | self.out).to_be_bytes();
        let mut text = [0u8; MAX_PLAIN];
        let len = write(&mut text).min(MAX_PLAIN);
        let Some((head, body)) = out.buf.split_first_chunk_mut::<CLEAR>() else {
            return Ok(());
        };
        *head = clear;
        let (Some(plain), Some((body, rest))) = (text.get(..len), body.split_at_mut_checked(len))
        else {
            return Ok(());
        };
        body.copy_from_slice(plain);
        // Only a text over 4 KiB is refused.
        if let Ok(tag) = self
            .cipher
            .encrypt_inout_detached(&nonce(clear), b"", body.into())
            && let Some(to) = rest.get_mut(..TAG)
        {
            to.copy_from_slice(&tag);
            out.len = CLEAR.saturating_add(len).saturating_add(TAG);
        }
        text.zeroize();
        Ok(())
    }

    /// Opens a packet in its own buffer. On an error nothing of its text is left there.
    pub(crate) fn open<'a>(&mut self, packet: &'a mut [u8]) -> Result<Opened<'a>, Refused> {
        if !(MIN_DATAGRAM..=MAX_DATAGRAM).contains(&packet.len()) {
            return Err(Refused::Length);
        }
        let (clear, rest) = packet
            .split_first_chunk_mut::<CLEAR>()
            .ok_or(Refused::Length)?;
        let (body, tag) = rest.split_last_chunk_mut::<TAG>().ok_or(Refused::Length)?;
        let number = u64::from_be_bytes(*clear);
        if number & TO_CLIENT == self.out {
            return Err(Refused::Direction);
        }
        let number = number & !TO_CLIENT;
        // Known without the cipher; only a right tag marks a number.
        let fresh = self.seen.look(number).ok_or(Refused::Again)?;
        let good = self.cipher.decrypt_inout_detached(
            &nonce(*clear),
            b"",
            (&mut *body).into(),
            &Array(*tag),
        );
        if good.is_err() {
            body.zeroize();
            return Err(Refused::Tag);
        }
        self.seen.mark(number);
        Ok(Opened { fresh, plain: body })
    }
}

/// 4 zero bytes, then the 8 clear bytes (W 2).
fn nonce(clear: [u8; CLEAR]) -> Array<u8, U12> {
    let mut n = Array([0; 12]);
    for (to, from) in n.iter_mut().skip(4).zip(clear) {
        *to = from;
    }
    n
}

#[cfg(test)]
mod tests;
