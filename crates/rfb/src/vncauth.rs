//! VNC authentication (security type 2): the client encrypts the server's 16-byte challenge with DES, keyed by the
//! password (RFC 6143 §7.2.2; rfbproto "VNC Authentication").
//!
//! - The key is the first 8 **bytes** of the password, padded with zero bytes. Longer passwords are cut by the
//!   protocol, not by us: the server checks only those 8 bytes. (A UTF-8 character may be cut in the middle; the
//!   server did the same when the password was set.)
//! - RFB takes the lowest bit of each key byte as DES's first bit, the reverse of standard DES, so each key byte is
//!   bit-reversed before the key schedule.
//! - Each 8-byte half of the challenge is encrypted on its own (ECB).
//!
//! DES here is RustCrypto's `des` crate, never our own code. The key copy and the key schedule are wiped.

use des::Des;
use des::cipher::{Block, BlockCipherEncrypt, KeyInit};
use zeroize::Zeroize;

/// The 16-byte response to `challenge` for `password`.
pub fn response(password: &[u8], challenge: &[u8; 16]) -> [u8; 16] {
    let mut key = [0u8; 8];
    for (k, p) in key.iter_mut().zip(password.iter()) {
        *k = p.reverse_bits();
    }
    let cipher = Des::new(&key.into());
    key.zeroize();
    let mut out = *challenge;
    let (halves, _) = out.as_chunks_mut::<8>();
    for half in halves {
        let block: &mut Block<Des> = half.into();
        cipher.encrypt_block(block);
    }
    // `cipher` wipes its key schedule when it drops here (the `zeroize` feature).
    out
}

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
mod tests {
    use super::response;

    fn hex(s: &str) -> [u8; 16] {
        let mut out = [0u8; 16];
        for (i, o) in out.iter_mut().enumerate() {
            *o = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap();
        }
        out
    }

    /// Known answers, computed independently with OpenSSL (`openssl enc -des-ecb -nopad`, legacy provider) and the
    /// bit-reversed, zero-padded key: rfbproto "VNC Authentication" (lowest bit first, padded with zeroes,
    /// truncated to 64 bits).
    #[test]
    fn known_answers() {
        let counting: [u8; 16] = core::array::from_fn(|i| i as u8);
        assert_eq!(
            response(b"password", &counting),
            hex("b866924125c8eebb9debc1db61c538e2")
        );
        let down: [u8; 16] = core::array::from_fn(|i| 0xff - 0x11 * i as u8);
        // Empty password: an all-zero key.
        assert_eq!(
            response(b"", &down),
            hex("70b9c395685e7d892e680dcd8db27f52")
        );
        // Exactly 8 bytes.
        assert_eq!(
            response(b"verylong", &down),
            hex("ffb3e940af46b136daa32a76f33c1778")
        );
        // Longer than 8 bytes: only the first 8 count.
        assert_eq!(
            response(b"verylongpassword", &down),
            response(b"verylong", &down)
        );
        // Non-ASCII UTF-8, cut inside "ö" (0xC3 0xB6) at byte 8.
        assert_eq!(
            response("pässwörd".as_bytes(), &down),
            hex("602fc54818e4391852095dca7a60a334")
        );
        // Shorter than 8 bytes is zero-padded: "pass" equals "pass\0\0\0\0".
        assert_eq!(response(b"pass", &down), response(b"pass\0\0\0\0", &down));
    }

    #[test]
    fn halves_are_encrypted_independently() {
        let mut c = [7u8; 16];
        let a = response(b"secret", &c);
        c[8..].copy_from_slice(&[9u8; 8]);
        let b = response(b"secret", &c);
        assert_eq!(a[..8], b[..8]);
        assert_ne!(a[8..], b[8..]);
    }
}
