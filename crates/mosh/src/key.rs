//! The key of one session, as `MOSH CONNECT` gives it.

use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

/// 128 bits, wiped when dropped. No `Clone`, no `Debug`: one session has it, and nothing prints it.
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct SessionKey([u8; 16]);

/// The text isn't a key. Says nothing about the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadKey;

impl std::fmt::Display for BadKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the session key isn't in the expected form")
    }
}

impl std::error::Error for BadKey {}

/// Characters of a key: base64 of 16 bytes without the two `=` (W 2).
pub const KEY_CHARS: usize = 22;

impl SessionKey {
    /// Exactly 22 characters of the standard alphabet, whose 4 spare bits are zero.
    pub fn from_text(text: &[u8]) -> Result<SessionKey, BadKey> {
        if text.len() != KEY_CHARS {
            return Err(BadKey);
        }
        // 22 x 6 = 132 bits: the 128 of the key, then the spare ones.
        let mut key = SessionKey([0; 16]);
        let mut bits = Zeroizing::new(0u32);
        let mut have = 0u32;
        let mut to = key.0.iter_mut();
        for &c in text {
            *bits = (*bits << 6 | u32::from(six(c).ok_or(BadKey)?)) & 0xffff;
            have += 6;
            if have >= 8 {
                have -= 8;
                if let Some(b) = to.next() {
                    *b = (*bits >> have) as u8;
                }
            }
        }
        if *bits & 0xf != 0 {
            return Err(BadKey);
        }
        Ok(key)
    }

    pub(crate) fn bytes(&self) -> &[u8; 16] {
        &self.0
    }
}

fn six(c: u8) -> Option<u8> {
    Some(match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_printed_form() {
        // RFC 7253's test key, 00 01 .. 0f.
        let k = SessionKey::from_text(b"AAECAwQFBgcICQoLDA0ODw").ok();
        let want: Vec<u8> = (0..16).collect();
        assert_eq!(k.map(|k| k.0.to_vec()), Some(want));
        assert!(SessionKey::from_text(b"/////////////////////w").is_ok_and(|k| k.0 == [0xff; 16]));
    }

    #[test]
    fn refuses_everything_else() {
        for bad in [
            &b""[..],
            b"AAECAwQFBgcICQoLDA0OD",
            b"AAECAwQFBgcICQoLDA0ODw=",
            b"AAECAwQFBgcICQoLDA0ODw==",
            b"AAECAwQFBgcICQoLDA0ODx",
            b"AAECAwQFBgcICQoLDA0-Dw",
            b"AAECAwQFBgcICQoL DA0Dw",
        ] {
            assert!(SessionKey::from_text(bad).is_err(), "{bad:?}");
        }
    }
}
