//! Opens the passwords that Xshell saved in its session files under a master password, with the user's own master
//! password (SESS-133). Decrypt only; no IO, no clock, no logging.
//!
//! What is known of the format: the vendor says that passwords are kept with RC4 and SHA-256
//! (<https://netsarang.atlassian.net/wiki/spaces/ENFA/pages/1311742718>), and there is a public description of the
//! layout (<https://github.com/HyperSine/how-does-Xmanager-encrypt-password>; only its text was used, no code). A value
//! is the Base64 of the password encrypted with RC4, then the SHA-256 of the password in the clear. The key is the
//! SHA-256 of the master password. Checked with session files of Xshell 7.1, 8.0 and 8.1. Without a master password the
//! key comes from the Windows account; those values aren't opened.
//!
//! RC4 and an unsalted hash protect little: that is Xshell's choice and the reason why its files stay sensitive after an
//! import. RC4 is here to read them. Nothing is ever encrypted with it.
//!
//! Untrusted input: every size is bounded, a value that doesn't fit is `None`, and nothing here prints a secret.
#![forbid(unsafe_code)]

use base64::Engine as _;
use rc4::{KeyInit, StreamCipher};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

/// Longest password taken over, in bytes.
pub const MAX_PLAIN: usize = 1024;
/// The checksum behind the password.
const SUM: usize = 32;

/// One saved password as it is in the file. Ordered so that equal ones can be put together.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Sealed {
    body: Vec<u8>,
    sum: [u8; SUM],
}

impl std::fmt::Debug for Sealed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Sealed(..)")
    }
}

impl Sealed {
    /// The value of `Password=`; `None` if it can't be a saved password.
    pub fn parse(value: &str) -> Option<Sealed> {
        // Checked before anything is decoded.
        if value.len() > (MAX_PLAIN + SUM).div_ceil(3) * 4 {
            return None;
        }
        let mut body = base64::engine::general_purpose::STANDARD
            .decode(value.trim())
            .ok()?;
        let sum = body.split_off(body.len().checked_sub(SUM)?);
        let sum = <[u8; SUM]>::try_from(sum).ok()?;
        (1..=MAX_PLAIN)
            .contains(&body.len())
            .then_some(Sealed { body, sum })
    }
}

/// The key made from a master password. Wiped on drop; neither `Clone` nor printable.
pub struct Key(Zeroizing<[u8; 32]>);

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(..)")
    }
}

/// Why [`Key::open`] gives no password.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotOpened {
    /// The checksum doesn't fit: it was saved under another master password, or without one.
    OtherKey,
    /// The checksum fits, but a password field doesn't take it: a control character, or no UTF-8.
    NotText,
}

impl Key {
    pub fn derive(master: &[u8]) -> Key {
        let mut key = Zeroizing::new([0u8; 32]);
        Sha256::new_with_prefix(master).finalize_into((&mut *key).into());
        Key(key)
    }

    /// The password in `s`.
    pub fn open(&self, s: &Sealed) -> Result<Zeroizing<Vec<u8>>, NotOpened> {
        // Its own buffer: the plaintext exists once, and is wiped.
        let mut text = Zeroizing::new(s.body.clone());
        let mut cipher = rc4::Rc4::new_from_slice(&*self.0).map_err(|_| NotOpened::OtherKey)?;
        cipher.apply_keystream(&mut text);
        let is_text =
            |t: &[u8]| std::str::from_utf8(t).is_ok_and(|t| !t.contains(char::is_control));
        if Sha256::digest(&*text).as_slice() != s.sum {
            return Err(NotOpened::OtherKey);
        }
        is_text(&text).then_some(text).ok_or(NotOpened::NotText)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 6229, 256-bit key 0x01 to 0x20: the first 16 bytes of the key stream.
    #[test]
    fn rc4_is_the_one_of_the_rfc() {
        let key: [u8; 32] = std::array::from_fn(|i| i as u8 + 1);
        let mut data = [0u8; 16];
        let mut cipher = rc4::Rc4::new_from_slice(&key).expect("32 bytes");
        cipher.apply_keystream(&mut data);
        let want = 0xeaa6_bd25_880b_f93d_3f5d_1e4c_a261_1d91_u128;
        assert_eq!(u128::from_be_bytes(data), want);
    }

    // Written by Xshell 8.0 for made-up sessions and passwords.
    const MASTER: &str = "Master-Pass-1";
    const PLAIN: &str = "1QZPbMkJYYV10vekr/sWOtlfNZP0xvmwW4moEFv80mBBBZZH1j23WJU=";
    const LETTERS: &str = "7QpHaJEIPGvg7HhI7fKtKEOdwEPWxSWjnr0vf60rgRu0PqoChOLdqEqQM12z9RMrWVw1mWEkL7TauXn8xDlDWxb9PiM=";

    #[test]
    fn values_that_xshell_wrote_open_with_their_master_password_only() {
        let key = Key::derive(MASTER.as_bytes());
        for (value, want) in [
            (PLAIN, "made-up-1"),
            (
                LETTERS,
                "Umlaut-\u{e4}\u{f6}\u{fc}-\u{20ac}-\"quote\"-space end ",
            ),
        ] {
            let s = Sealed::parse(value).expect("a value");
            let got = key.open(&s).expect("the right one");
            assert_eq!(got.as_slice(), want.as_bytes());
            for wrong in ["", "master-pass-1", "Master-Pass-1 "] {
                let key = Key::derive(wrong.as_bytes());
                assert_eq!(key.open(&s).err(), Some(NotOpened::OtherKey), "{wrong:?}");
            }
        }
        // One byte changed: the checksum says so.
        let changed = Sealed::parse(&PLAIN.replacen('Q', "R", 1)).expect("a value");
        assert_eq!(key.open(&changed).err(), Some(NotOpened::OtherKey));
    }

    /// A value made as Xshell makes it, but not from text.
    #[test]
    fn what_is_not_text_is_no_password() {
        let key = Key::derive(b"x");
        let seal = |text: &[u8]| {
            let mut body = text.to_vec();
            let mut cipher = rc4::Rc4::new_from_slice(&*key.0).expect("32 bytes");
            cipher.apply_keystream(&mut body);
            let sum = Sha256::digest(text).into();
            Sealed { body, sum }
        };
        assert!(key.open(&seal("p\u{e4}ss".as_bytes())).is_ok());
        for bad in [&b"p\xe4ss"[..], b"pass\n", b"\x1b[2J", b"a\0b"] {
            let why = key.open(&seal(bad)).err();
            assert_eq!(why, Some(NotOpened::NotText), "{bad:?}");
        }
    }

    #[test]
    fn what_cannot_be_a_password_is_none() {
        let b64 = |n: usize| base64::engine::general_purpose::STANDARD.encode(vec![7u8; n]);
        let most = MAX_PLAIN + SUM;
        for bad in ["", "=", "not base64!", &b64(31), &b64(32), &b64(most + 1)] {
            assert_eq!(Sealed::parse(bad), None, "{bad}");
        }
        assert_eq!(Sealed::parse(&"A".repeat(1 << 20)), None);
        // The right size, but noise.
        for n in [33, most] {
            let noise = Sealed::parse(&b64(n)).expect("the right size");
            assert!(Key::derive(b"x").open(&noise).is_err());
        }
    }

    #[test]
    fn nothing_prints_a_secret() {
        let s = Sealed::parse(PLAIN).expect("a value");
        let text = format!("{s:?} {:?}", Key::derive(b"master"));
        assert_eq!(text, "Sealed(..) Key(..)");
    }
}
