//! Apple's sign-in with a Mac account (security type 30, "Diffie-Hellman authentication"): the server sends a generator,
//! a prime and its public key, the client answers with name and password under a key made of the shared secret.
//!
//! **This is weak, whatever is checked here.** The server proves nothing: whoever answers on that address can read the
//! name and the password, and nothing after the sign-in is encrypted. The bounds below keep a silly or hostile server from
//! causing a crash, a long computation or a constant key. They don't protect the password; `myxterm_vnc::policy` decides
//! where this type may be used at all.
//!
//! Wire format, from public descriptions and other open clients' behaviour (not from Apple). macOS 15.8.3
//! accepted such an answer (`tests/data/mac_15.txt`):
//!
//! ```text
//! server: u16 generator, u16 length, prime[length], public key[length]
//! client: AES-128-ECB(MD5(shared secret[length]), name[64] password[64]), public key[length]
//! ```
//!
//! - Every number is sent and hashed at its **full length**, with the zeros in front. Without them one sign-in in 256 fails.
//! - Name and password end with a zero byte; the rest of each field is random.
//! - MD5 and ECB are the protocol's, not a choice. The arithmetic is `crypto-bigint`'s, never our own.

use aes::Aes128;
use aes::cipher::{Block, BlockCipherEncrypt, KeyInit};
use crypto_bigint::modular::{BoxedMontyForm, BoxedMontyParams};
use crypto_bigint::{BoxedUint, Odd};
use md5::{Digest, Md5};
use zeroize::{Zeroize, Zeroizing};

/// Shortest and longest prime accepted, in bytes: 1024 bits is what Macs are said to send.
pub const MIN_LEN: usize = 128;
pub const MAX_LEN: usize = 512;
/// One of the two fields, with its closing zero.
const FIELD: usize = 64;
/// Longest name or password in bytes. A longer one is refused, never cut.
pub const MAX_FIELD: usize = FIELD - 1;
/// The encrypted name and password.
pub const SEALED: usize = 2 * FIELD;
/// The longest server message after its generator and length.
pub const MAX_OFFER: usize = 2 * MAX_LEN;
/// The longest answer.
pub const MAX_ANSWER: usize = SEALED + MAX_LEN;
/// Fresh random bytes for one answer: a private key of any length, and what fills the two fields.
pub const ENTROPY: usize = MAX_LEN + SEALED;

/// The length a server announced, when it is one this client takes.
pub fn length(len: u16) -> Option<usize> {
    let len = usize::from(len);
    ((MIN_LEN..=MAX_LEN).contains(&len) && len.is_multiple_of(8)).then_some(len)
}

/// Whether the server's numbers can be used: an odd prime of full length, `2 <= g`, `1 < y < p - 1`. That it is a prime
/// isn't tested: the server gets the password either way.
pub fn usable(g: u16, p: &[u8], y: &[u8]) -> bool {
    let full = p.first().is_some_and(|b| b & 0x80 != 0);
    let odd = p.last().is_some_and(|b| b & 1 == 1);
    full && odd && y.len() == p.len() && g >= 2 && inside(y, p)
}

/// `1 < n < p - 1` for numbers of one length, `p` odd.
fn inside(n: &[u8], p: &[u8]) -> bool {
    let (Some((low, high)), Some((p_low, p_high))) = (n.split_last(), p.split_last()) else {
        return false;
    };
    let above_one = *low > 1 || high.iter().any(|b| *b != 0);
    // `p` is odd, so `p - 1` differs in the last bit only.
    let below = (high, *low) < (p_high, p_low & !1);
    above_one && below
}

/// Whether the Mac reads this name or password as it is: not longer than its field, and no zero byte, which would end it
/// there. Anything else is refused, never cut.
pub fn fits(text: &[u8]) -> bool {
    text.len() <= MAX_FIELD && !text.contains(&0)
}

/// Writes the answer into `out` and returns its length. `None`: the numbers can't be used, or `entropy` isn't random.
pub fn answer(
    g: u16,
    p: &[u8],
    y: &[u8],
    user: &[u8],
    password: &[u8],
    entropy: &[u8; ENTROPY],
    out: &mut [u8; MAX_ANSWER],
) -> Option<usize> {
    let len = length(u16::try_from(p.len()).ok()?)?;
    if !usable(g, p, y) || !fits(user) || !fits(password) {
        return None;
    }
    let (for_key, for_fields) = entropy.split_at(MAX_LEN);

    // The private key, one bit shorter than the prime and so never above p - 2.
    let mut secret = Zeroizing::new([0u8; MAX_LEN]);
    let secret = secret.get_mut(..len)?;
    secret.copy_from_slice(for_key.get(..len)?);
    *secret.first_mut()? &= 0x7f;
    if !inside(secret, p) {
        return None;
    }

    let bits = u32::try_from(len.checked_mul(8)?).ok()?;
    let number = |b: &[u8]| BoxedUint::from_be_slice(b, bits).ok();
    // The Montgomery form exists for odd numbers only: checked above, and here by the type.
    let modulus = Option::<Odd<BoxedUint>>::from(Odd::new(number(p)?))?;
    let params = BoxedMontyParams::new_vartime(modulus);
    let mut exponent = Zeroizing::new(number(secret)?);
    let power = |base: BoxedUint, to: &mut [u8]| -> Option<()> {
        let mut form = BoxedMontyForm::new(base, &params).pow(&exponent);
        let mut n = form.retrieve();
        form.zeroize();
        let mut bytes = n.to_be_bytes();
        n.zeroize();
        // Full length, with the zeros in front.
        let from = bytes.len().checked_sub(len)?;
        to.copy_from_slice(bytes.get(from..)?);
        bytes.zeroize();
        Some(())
    };
    let mut base = [0u8; MAX_LEN];
    base.get_mut(len.checked_sub(2)?..len)?
        .copy_from_slice(&g.to_be_bytes());

    let end = SEALED.checked_add(len)?;
    power(number(base.get(..len)?)?, out.get_mut(SEALED..end)?)?;
    let mut shared = Zeroizing::new([0u8; MAX_LEN]);
    let shared = shared.get_mut(..len)?;
    power(number(y)?, shared)?;
    exponent.zeroize();
    if !inside(shared, p) {
        return None;
    }

    let mut hash = Md5::new();
    hash.update(&*shared);
    let mut key = hash.finalize();
    let cipher = Aes128::new_from_slice(&key);
    key.as_mut_slice().zeroize();
    let cipher = cipher.ok()?;

    let sealed = out.get_mut(..SEALED)?;
    sealed.copy_from_slice(for_fields);
    let (name, word) = sealed.split_at_mut(FIELD);
    for (field, text) in [(name, user), (word, password)] {
        field.get_mut(..text.len())?.copy_from_slice(text);
        *field.get_mut(text.len())? = 0;
    }
    let (blocks, _) = sealed.as_chunks_mut::<16>();
    for block in blocks {
        let block: &mut Block<Aes128> = block.into();
        cipher.encrypt_block(block);
    }
    // `cipher` and the hash wipe themselves (their `zeroize` features).
    Some(end)
}

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
pub(crate) mod tests {
    use super::*;
    use sha2::Sha256;

    /// RFC 2409, group 2: a published prime of 1024 bits.
    pub(crate) const PRIME: &str = "ffffffffffffffffc90fdaa22168c234c4c6628b80dc1cd129024e088a67cc74020bbea63b139b22514a08798e3404ddef9519b3cd3a431b302b0a6df25f14374fe1356d6d51c245e485b576625e7ec6f44c42e9a637ed6b0bff5cb6f406b7edee386bfb5a899fa5ae9f24117c4b1fe649286651ece65381ffffffffffffffff";
    /// The public key of the server the numbers below were made with.
    pub(crate) const SERVER: &str = "1e26eef4342fbfd85f676bac1ee533bb572b64cb612bc3bb8f08b57af0f63a2347d1d81dca2e1aaa98068e235919d6067d26866eb013d4874e5726a2af344569d7a6365c1641ab0e9c24b1bd0cd4be73982ce3d3f31f1c1432845c1713728771aa9a51d255bc2ef5419a4cac9f6103df5d8d132a12741e6e02510c8338ad9e9e";

    pub(crate) fn unhex(s: &str) -> Vec<u8> {
        (0..s.len() / 2)
            .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
            .collect()
    }

    fn hex(b: &[u8]) -> String {
        b.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Fixed bytes in place of random ones, as the other calculation makes them: SHA-256 of a tag and a counter.
    pub(crate) fn fixed(tag: &str) -> [u8; ENTROPY] {
        let n = MIN_LEN + SEALED;
        let bytes: Vec<u8> = (0..n / 32)
            .flat_map(|i| Sha256::digest(format!("{tag}{i}")).to_vec())
            .collect();
        let mut out = [0; ENTROPY];
        out[..MIN_LEN].copy_from_slice(&bytes[..MIN_LEN]);
        out[MAX_LEN..].copy_from_slice(&bytes[MIN_LEN..n]);
        out
    }

    fn reply(g: u16, p: &[u8], y: &[u8], user: &[u8], word: &[u8], tag: &str) -> Option<Vec<u8>> {
        let mut out = [0; MAX_ANSWER];
        let n = answer(g, p, y, user, word, &fixed(tag), &mut out)?;
        Some(out[..n].to_vec())
    }

    /// The answers of an independent calculation (Python's own big numbers and MD5, OpenSSL's AES), whose simulated server
    /// read name and password back out of each. The second has a shared secret that begins with a zero byte, the third a
    /// public key that does. A real Mac's exchange is in
    /// `tests/handshake.rs`.
    #[test]
    fn known_answers() {
        let (p, y) = (unhex(PRIME), unhex(SERVER));
        for (tag, first, sum) in [
            (
                "client0-",
                "e3f91d26658c5d28d210c1a9d3565526",
                "86b8ad140193f4fb16b655578678bc04c4861cc29b8f5a730598d255879758e6",
            ),
            (
                "client53-",
                "ee4e52be70f9441ef7f3f98998d50610",
                "23f4daf71e489f2fef4d0ee0dda775590ff2757a21cb5e95c2b71677bcc601f4",
            ),
            (
                "client94-",
                "13b4ab160e9ab1cce3db2befa686782f",
                "7bed787b7ce78136d9bd6845fa655475d1e2cc425cc178accbf793897d635a96",
            ),
        ] {
            let a = reply(2, &p, &y, b"anna", "pässword of 9+".as_bytes(), tag).unwrap();
            assert_eq!(a.len(), SEALED + MIN_LEN);
            assert_eq!(hex(&a[..16]), first, "{tag}");
            assert_eq!(hex(&Sha256::digest(&a)), sum, "{tag}");
        }
        let a = reply(2, &p, &y, b"", b"", "client94-").unwrap();
        assert_eq!(a[SEALED], 0, "the public key keeps the zeros in front");
    }

    #[test]
    fn numbers_a_server_may_not_send() {
        let (p, y) = (unhex(PRIME), unhex(SERVER));
        let refused = |g: u16, p: &[u8], y: &[u8]| {
            assert_eq!(reply(g, p, y, b"anna", b"pw", "client0-"), None);
        };
        let small = |n: u8| {
            let mut v = vec![0; MIN_LEN];
            v[MIN_LEN - 1] = n;
            v
        };
        let mut below = p.clone();
        below[MIN_LEN - 1] &= !1;
        refused(0, &p, &y);
        refused(1, &p, &y);
        for y in [
            small(0),
            small(1),
            below.clone(),
            p.clone(),
            vec![0xff; MIN_LEN],
        ] {
            refused(2, &p, &y);
        }
        refused(2, &below, &y);
        let mut short = p.clone();
        short[0] = 0x7f;
        refused(2, &short, &y);
        refused(2, &p, &y[1..]);
        refused(2, &p[..64], &y[..64]);
        assert_eq!(length(127), None);
        assert_eq!(length(132), None);
        assert_eq!(length(520), None);
        assert_eq!(length(0), None);
        assert_eq!(length(u16::MAX), None);
        assert_eq!((length(128), length(512)), (Some(128), Some(512)));
        // Not prime, and still no panic: 2^1024 - 1.
        let _ = reply(3, &[0xff; MIN_LEN], &y, b"a", b"b", "client0-");
    }

    #[test]
    fn long_names_are_refused_and_never_cut() {
        let (p, y) = (unhex(PRIME), unhex(SERVER));
        let r = |u: usize, w: usize| {
            reply(2, &p, &y, &vec![b'u'; u], &vec![b'w'; w], "client0-").is_some()
        };
        assert!(r(MAX_FIELD, MAX_FIELD) && r(0, 0));
        assert!(!r(MAX_FIELD + 1, 1) && !r(1, MAX_FIELD + 1));
        // The Mac would read "pa" of "pa\0ss".
        for (user, word) in [
            (&b"an\0na"[..], &b"pw"[..]),
            (b"anna", b"pa\0ss"),
            (b"anna", b"pw\0"),
            (b"\0", b""),
        ] {
            assert_eq!(reply(2, &p, &y, user, word, "client0-"), None);
        }
    }

    /// Random bytes that aren't: refused rather than used.
    #[test]
    fn a_dead_random_source_sends_nothing() {
        let (p, y) = (unhex(PRIME), unhex(SERVER));
        let mut out = [0; MAX_ANSWER];
        assert_eq!(answer(2, &p, &y, b"a", b"b", &[0; ENTROPY], &mut out), None);
        assert_eq!(out, [0; MAX_ANSWER]);
    }

    /// The largest size a server may ask for is still quick enough for one sign-in.
    #[test]
    fn the_longest_prime_works() {
        let mut p = vec![0xff; MAX_LEN];
        p[MAX_LEN - 1] = 0xfb;
        let mut y = vec![0x11; MAX_LEN];
        y[0] = 0x01;
        let mut entropy = [0x5a; ENTROPY];
        entropy[0] = 0xff;
        let mut out = [0; MAX_ANSWER];
        let n = answer(2, &p, &y, b"a", b"b", &entropy, &mut out);
        assert_eq!(n, Some(MAX_ANSWER));
    }
}
