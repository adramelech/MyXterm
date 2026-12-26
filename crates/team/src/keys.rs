//! The keys of owners and editors. The private half stays in the OS keychain of one computer.

use ed25519_dalek::{Signature, Signer as _, SigningKey, VerifyingKey};
use sha2::Digest as _;
use zeroize::Zeroizing;

/// What a signature is for, so one can never stand for another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum For {
    List = 1,
    Session = 2,
}

const MAGIC: &[u8; 8] = b"MYXTEAM\0";
const FORMAT: u8 = 1;

/// The bytes that are signed for a content in its canonical form.
pub(crate) fn message(what: For, canon: &str) -> Vec<u8> {
    let mut m = MAGIC.to_vec();
    m.extend([FORMAT, what as u8]);
    m.extend(canon.as_bytes());
    m
}

const DIGITS: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";

/// Base 32 (Crockford's digits, lower case).
pub(crate) fn encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(5) * 8);
    let (mut acc, mut bits) = (0u32, 0);
    for b in bytes {
        acc = (acc << 8) | u32::from(*b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(char::from(DIGITS[(acc >> bits) as usize & 31]));
        }
        acc &= (1 << bits) - 1;
    }
    if bits > 0 {
        out.push(char::from(DIGITS[(acc << (5 - bits)) as usize & 31]));
    }
    out
}

/// Only the exact text [`encode`] makes of `N` bytes.
pub(crate) fn decode<const N: usize>(s: &str) -> Option<[u8; N]> {
    if s.len() != (N * 8).div_ceil(5) {
        return None;
    }
    let mut out = [0u8; N];
    let (mut acc, mut bits, mut n) = (0u32, 0, 0);
    for c in s.bytes() {
        let d = DIGITS.iter().position(|x| *x == c)?;
        acc = (acc << 5) | u32::try_from(d).ok()?;
        bits += 5;
        if bits >= 8 && n < N {
            bits -= 8;
            out[n] = u8::try_from(acc >> bits).ok()?;
            acc &= (1 << bits) - 1;
            n += 1;
        }
    }
    // What is left over must be nothing, or two texts would be one key.
    (n == N && acc == 0).then_some(out)
}

/// `text` in groups of five, for reading aloud.
pub(crate) fn grouped(text: &str) -> String {
    let c: Vec<char> = text.chars().collect();
    let parts: Vec<String> = c.chunks(5).map(|p| p.iter().collect()).collect();
    parts.join("-")
}

/// A public key.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Key([u8; 32]);

impl Key {
    /// `None`: not written as we write it, no key at all, or a weak one under which anything verifies.
    pub fn parse(text: &str) -> Option<Key> {
        let b = decode::<32>(text)?;
        let k = VerifyingKey::from_bytes(&b).ok()?;
        (!k.is_weak()).then_some(Key(b))
    }

    /// What two people compare to know that they mean the same key.
    pub fn code(&self) -> String {
        let mut h = sha2::Sha256::new();
        h.update(b"MYXTEAM key\0");
        h.update(self.0);
        grouped(&encode(&h.finalize())[..10])
    }

    pub(crate) fn verifies(&self, what: For, canon: &str, sig: &str) -> bool {
        let (Some(sig), Ok(k)) = (decode::<64>(sig), VerifyingKey::from_bytes(&self.0)) else {
            return false;
        };
        k.verify_strict(&message(what, canon), &Signature::from_bytes(&sig))
            .is_ok()
    }
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&encode(&self.0))
    }
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Key({self})")
    }
}

impl serde::Serialize for Key {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> serde::Deserialize<'de> for Key {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Key, D::Error> {
        let s = String::deserialize(d)?;
        Key::parse(&s).ok_or_else(|| serde::de::Error::custom("not a key"))
    }
}

/// A private key. Wiped when dropped.
pub struct Private(SigningKey);

impl Private {
    pub fn new() -> Result<Private, String> {
        let mut b = Zeroizing::new([0u8; 32]);
        getrandom::fill(&mut b[..]).map_err(|e| e.to_string())?;
        Ok(Private(SigningKey::from_bytes(&b)))
    }

    /// As it was kept in the keychain.
    pub fn from_bytes(b: &[u8]) -> Option<Private> {
        Some(Private(SigningKey::from_bytes(b.try_into().ok()?)))
    }

    pub fn to_bytes(&self) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(self.0.to_bytes())
    }

    pub fn key(&self) -> Key {
        Key(self.0.verifying_key().to_bytes())
    }

    pub(crate) fn sign(&self, what: For, canon: &str) -> String {
        encode(&self.0.sign(&message(what, canon)).to_bytes())
    }
}

impl std::fmt::Debug for Private {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Private(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_are_exact() {
        for n in 0..=255u8 {
            let b = [n; 32];
            let t = encode(&b);
            assert_eq!(t.len(), 52);
            assert_eq!(decode::<32>(&t), Some(b));
            assert_eq!(
                decode::<32>(&t.to_uppercase()).is_some(),
                t == t.to_uppercase()
            );
            // The last digit holds one bit of the key and four that must be nothing.
            let last = t.chars().last().unwrap();
            assert!(matches!(last, '0' | 'g'), "{last}");
            assert_eq!(
                decode::<32>(&format!(
                    "{}{}",
                    &t[..51],
                    if last == '0' { '1' } else { 'h' }
                )),
                None
            );
        }
        assert_eq!(decode::<64>(&encode(&[7; 64])), Some([7; 64]));
        assert_eq!(decode::<32>(""), None);
    }

    #[test]
    fn a_signature_is_for_one_thing() {
        let k = Private::from_bytes(&[3; 32]).unwrap();
        let s = k.sign(For::Session, "{}");
        assert!(k.key().verifies(For::Session, "{}", &s));
        assert!(!k.key().verifies(For::List, "{}", &s));
        assert!(!k.key().verifies(For::Session, "{ }", &s));
        assert!(
            !Private::from_bytes(&[4; 32])
                .unwrap()
                .key()
                .verifies(For::Session, "{}", &s)
        );
        assert_eq!(Key::parse(&k.key().to_string()), Some(k.key()));
    }

    /// Under a key of small order one signature fits every message.
    #[test]
    fn weak_keys_are_refused() {
        let mut one = [0u8; 32];
        one[0] = 1;
        assert_eq!(Key::parse(&encode(&one)), None);
        assert_eq!(Key::parse(&encode(&[0u8; 32])), None);
    }
}
