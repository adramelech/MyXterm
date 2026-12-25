//! Opens the passwords a MobaXterm 25 or later saved under a master password, with the user's own master password
//! (VAULT-103, `docs/design/MOBAXTERM_SECRETS_IMPORT.md`). Decrypt only; no IO, no clock, no logging.
//!
//! Measured with MobaXterm Home 26.7, in `MobaXterm.ini` and in the registry; other versions aren't verified. A value is
//! `_@`, 16 ASCII characters that are the IV, 2 characters of filler, then the Base64 of the ciphertext with or without
//! padding. AES-256 in CFB-8, the key is the first half of SHA-512 of the master password. There is no MAC, so a wrong
//! key opens to random bytes. One entry of the password list, [`CHECK_NAME`], opens to a known pattern and tells whether
//! the master password is right.
//!
//! Untrusted input: every size is bounded, errors carry no data, and nothing here prints a secret.
#![forbid(unsafe_code)]

use cfb8::cipher::{BlockModeDecrypt, KeyIvInit};
use sha2::{Digest, Sha512};
use zeroize::{Zeroize, Zeroizing};

/// The name of the entry that [`Key::check`] opens: MobaXterm writes it when a master password is set.
pub const CHECK_NAME: &str = "mobauser@mobaserver";
/// Longest password taken over, in bytes.
pub const MAX_PLAIN: usize = 1024;
/// Longest value [`Sealed::parse`] looks at.
pub const MAX_VALUE: usize = 8 * 1024;

/// Why a value isn't one this crate opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// Nothing saved: MobaXterm without a master password writes `name=user:`.
    Empty,
    /// No `_@`: another layout, as MobaXterm wrote before version 25.
    Other,
    /// It starts like a value of version 25 or later, but the rest doesn't fit.
    Damaged,
}

/// One saved password as it is in the file.
#[derive(Clone, PartialEq, Eq)]
pub struct Sealed {
    iv: [u8; 16],
    body: Vec<u8>,
}

impl std::fmt::Debug for Sealed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Sealed(..)")
    }
}

impl Sealed {
    pub fn parse(value: &str) -> Result<Sealed, Form> {
        let v = value.trim().as_bytes();
        if v.is_empty() {
            return Err(Form::Empty);
        }
        let rest = v.strip_prefix(b"_@").ok_or(Form::Other)?;
        if v.len() > MAX_VALUE || !v.is_ascii() || rest.len() < 18 {
            return Err(Form::Damaged);
        }
        let (iv, rest) = rest.split_first_chunk::<16>().ok_or(Form::Damaged)?;
        let body = base64(&rest[2..]).ok_or(Form::Damaged)?;
        if body.is_empty() {
            return Err(Form::Damaged);
        }
        Ok(Sealed { iv: *iv, body })
    }
}

/// Strict Base64 (standard alphabet, padding optional but right when there, no spare bits, no white space). The value is
/// ciphertext, so its timing tells nothing.
fn base64(s: &[u8]) -> Option<Vec<u8>> {
    let end = s.iter().rposition(|c| *c != b'=').map_or(0, |i| i + 1);
    let (data, pad) = s.split_at(end);
    if data.len() % 4 == 1 || (!pad.is_empty() && (pad.len() > 2 || !s.len().is_multiple_of(4))) {
        return None;
    }
    let mut out = Vec::with_capacity(data.len() / 4 * 3 + 2);
    let (mut bits, mut held) = (0u32, 0u32);
    for c in data {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = (bits << 6) | u32::from(v);
        held += 6;
        if held >= 8 {
            held -= 8;
            out.push((bits >> held) as u8);
            bits &= (1 << held) - 1;
        }
    }
    (bits == 0).then_some(out)
}

/// What the check entry says about a master password.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    Right,
    Wrong,
    /// It opens to readable text that isn't the known pattern. A wrong key does that about once in 100 000: more likely
    /// the password is right and this version of MobaXterm writes another check text.
    UnknownVersion,
}

/// Why a password isn't taken over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bad {
    /// Letters outside printable ASCII. That is a password with such letters or an entry saved under another master
    /// password; nothing tells them apart.
    NotPlain,
    TooLong,
}

/// The key made from a master password. Wiped on drop; neither `Clone` nor printable.
pub struct Key(Zeroizing<[u8; 32]>);

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(..)")
    }
}

impl Key {
    pub fn derive(master: &[u8]) -> Key {
        let mut hash = Sha512::digest(master);
        let mut key = Zeroizing::new([0u8; 32]);
        key.copy_from_slice(&hash[..32]);
        hash.as_mut_slice().zeroize();
        Key(key)
    }

    fn decrypt(&self, s: &Sealed) -> Zeroizing<Vec<u8>> {
        // Its own buffer: the plaintext exists once, and is wiped.
        let mut out = Zeroizing::new(s.body.clone());
        let mut mode = cfb8::Decryptor::<aes::Aes256>::new((&*self.0).into(), (&s.iv).into());
        for b in out.iter_mut() {
            mode.decrypt_block(std::array::from_mut(b).into());
        }
        out
    }

    /// Tells by the value of [`CHECK_NAME`] whether this is the file's master password.
    pub fn check(&self, entry: &Sealed) -> Check {
        let text = self.decrypt(entry);
        if fits(&text) {
            Check::Right
        } else if text.len() >= 12 && text.iter().all(|c| (0x20..0x7f).contains(c)) {
            Check::UnknownVersion
        } else {
            Check::Wrong
        }
    }

    /// The password in `s`.
    pub fn open(&self, s: &Sealed) -> Result<Zeroizing<Vec<u8>>, Bad> {
        if s.body.len() > MAX_PLAIN {
            return Err(Bad::TooLong);
        }
        let text = self.decrypt(s);
        if text.iter().all(|c| (0x20..0x7f).contains(c)) {
            Ok(text)
        } else {
            Err(Bad::NotPlain)
        }
    }
}

/// `<digits>moba<digits>pass<digits>`, 1 to 12 digits each, nothing else.
fn fits(text: &[u8]) -> bool {
    fn digits(t: &[u8]) -> Option<&[u8]> {
        let n = t.iter().take_while(|c| c.is_ascii_digit()).count();
        (1..=12).contains(&n).then(|| &t[n..])
    }
    let rest = |t| digits(t)?.strip_prefix(b"moba");
    let rest = |t| digits(rest(t)?)?.strip_prefix(b"pass");
    rest(text).and_then(digits).is_some_and(<[u8]>::is_empty)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_told_apart() {
        assert_eq!(Sealed::parse("  "), Err(Form::Empty));
        assert_eq!(Sealed::parse("AbCd0123=="), Err(Form::Other));
        for bad in [
            "_@",
            "_@0123456789abcdef",
            "_@0123456789abcdefXY",
            "_@0123456789abcdefXYA",
            "_@0123456789abcdefXYAB C",
            "_@0123456789abcdefXYAB===",
            "_@0123456789abcdefXYA=B=",
            "_@0123456789abcdefXYAé",
            "_@é123456789abcdefXYAB",
        ] {
            assert_eq!(Sealed::parse(bad), Err(Form::Damaged), "{bad}");
        }
        let long = format!("_@0123456789abcdefXY{}", "A".repeat(MAX_VALUE));
        assert_eq!(Sealed::parse(&long), Err(Form::Damaged));
        let s = Sealed::parse("_@0123456789abcdefXYAQID").expect("a value");
        assert_eq!(
            (&s.iv, s.body.as_slice()),
            (b"0123456789abcdef", &[1u8, 2, 3][..])
        );
        assert_eq!(
            Sealed::parse("_@0123456789abcdefXYAQI").map(|s| s.body),
            Ok(vec![1, 2])
        );
        assert_eq!(
            Sealed::parse("_@0123456789abcdefXYAQI=").map(|s| s.body),
            Ok(vec![1, 2])
        );
    }

    #[test]
    fn the_check_text() {
        for good in ["1moba2pass3", "123456moba12345pass123456"] {
            assert!(fits(good.as_bytes()), "{good}");
        }
        for bad in [
            "",
            "moba",
            "1moba2pass",
            "moba2pass3",
            "1moba2pass3x",
            " 1moba2pass3",
            "1mobapass3",
            "1MOBA2pass3",
            "1234567890123moba2pass3",
        ] {
            assert!(!fits(bad.as_bytes()), "{bad}");
        }
    }

    #[test]
    fn nothing_prints_a_secret() {
        let s = Sealed::parse("_@0123456789abcdefXYAQID").expect("a value");
        assert_eq!(
            format!("{s:?} {:?}", Key::derive(b"master")),
            "Sealed(..) Key(..)"
        );
    }

    /// Random input never panics, and a long value isn't opened.
    #[test]
    fn arbitrary_values() {
        let key = Key::derive(b"x");
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        for _ in 0..5_000 {
            let mut v = String::from("_@");
            for _ in 0..(x % 90) {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                v.push(b"ABCDwxyz0189+/=_@ "[(x % 18) as usize] as char);
            }
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
            if let Ok(s) = Sealed::parse(&v) {
                let _ = (key.check(&s), key.open(&s));
            }
        }
        let long = format!("_@0123456789abcdefXY{}", "AAAA".repeat(MAX_PLAIN / 3 + 1));
        let s = Sealed::parse(&long).expect("a value");
        assert_eq!(key.open(&s), Err(Bad::TooLong));
    }
}
